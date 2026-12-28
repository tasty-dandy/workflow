use std::path::Path;

use super::ast::Script;
use super::compiler::{Registries, compile, declarations};
use super::error::SyntaxError;
use super::parser::parse_script;
use crate::config::{WorkflowConfig, WorkflowsConfig};
use crate::error::{Error, ErrorKind, Result};
use crate::io;
use crate::registry::RuleRegistry;
use crate::schema::SchemaRegistry;
use crate::script::ScriptRegistry;

/// Un script DSL dont la syntaxe est correcte, pas encore compilé.
#[derive(Debug, Clone)]
pub struct WorkflowScript {
    pub(crate) filename: String,
    crc: u32,
    pub(crate) script: Script,
}

impl WorkflowScript {
    /// Analyse un script ; `filename`, éventuellement vide, sert aux
    /// positions d'erreur et aux `INCLUDE`.
    pub fn parse(filename: impl Into<String>, source: &str) -> Result<Self> {
        let filename = filename.into();
        let script = parse_script(source, &filename).map_err(|errors| {
            let details: Vec<_> = errors.iter().map(SyntaxError::to_string).collect();
            let message = format!(
                "{} syntax error(s) in workflow script: {}",
                errors.len(),
                details.join("; ")
            );
            Error::syntax(message, errors)
        })?;
        Ok(Self {
            filename,
            crc: crc32fast::hash(source.as_bytes()),
            script,
        })
    }

    /// Analyse un fichier.
    pub fn parse_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        Self::parse(path.to_string_lossy(), &io::read(path)?)
    }

    /// Vrai pour un `FRAGMENT`, destiné à être inclus.
    pub fn is_fragment(&self) -> bool {
        self.script.is_fragment
    }

    /// Nom du workflow ou du fragment.
    pub fn name(&self) -> &str {
        &self.script.name
    }

    /// Fichiers inclus.
    pub fn includes(&self) -> &[String] {
        &self.script.includes
    }

    /// Vrai si `include` désigne ce fragment : chemin complet, ou nom du
    /// fichier.
    fn is_target_of(&self, include: &str) -> bool {
        self.filename == include
            || Path::new(&self.filename).file_name() == Path::new(include).file_name()
    }
}

/// Compile des scripts DSL avec les règles, schémas et scripts de
/// l'application.
///
/// ```
/// use urban_workflow::{RuleRegistry, WorkflowLoader};
///
/// let rules = RuleRegistry::new()
///     .with("IsMajor", ["age"], |_, args| args.i64("age") >= Some(18))?;
/// let config = WorkflowLoader::new().rules(rules).load(
///     "NAME Inscription
///      DEFINE EVENT Demande;
///      DEFINE RULE IsMajor (INTEGER age);
///      INITIALIZE WORKFLOW
///          ON EVENT Demande WHEN IsMajor(age = @IncomingEvent.Age) SWITCH Acceptee
///      DEFINE STATE Acceptee;",
/// )?;
/// assert_eq!(config.name, "Inscription");
/// # Ok::<(), urban_workflow::Error>(())
/// ```
#[derive(Debug, Clone, Default)]
pub struct WorkflowLoader {
    rules: RuleRegistry,
    schemas: Option<SchemaRegistry>,
    scripts: Option<ScriptRegistry>,
    fragments: Vec<WorkflowScript>,
}

impl WorkflowLoader {
    /// Un chargeur sans registre.
    pub fn new() -> Self {
        Self::default()
    }

    /// Règles écrites en Rust.
    #[must_use]
    pub fn rules(mut self, rules: RuleRegistry) -> Self {
        self.rules = rules;
        self
    }

    /// Schémas désignés par `AS @nom`. Sans registre, ces références sont
    /// gardées sans être résolues, et rien n'est validé.
    #[must_use]
    pub fn schemas(mut self, schemas: SchemaRegistry) -> Self {
        self.schemas = Some(schemas);
        self
    }

    /// Scripts des règles et des artefacts. Sans registre, appeler une règle
    /// ou un artefact à script est refusé.
    #[must_use]
    pub fn scripts(mut self, scripts: ScriptRegistry) -> Self {
        self.scripts = Some(scripts);
        self
    }

    /// Rend un fragment disponible aux `INCLUDE`, sous son nom de fichier.
    #[must_use]
    pub fn fragment(mut self, fragment: WorkflowScript) -> Self {
        self.fragments.push(fragment);
        self
    }

    /// Analyse et compile le texte d'un workflow.
    pub fn load(&self, source: &str) -> Result<WorkflowConfig> {
        self.compile(&WorkflowScript::parse("", source)?)
    }

    /// Analyse et compile un fichier.
    pub fn load_file(&self, path: impl AsRef<Path>) -> Result<WorkflowConfig> {
        self.compile(&WorkflowScript::parse_file(path)?)
    }

    /// Contrôle les déclarations d'un fragment, hors de tout workflow.
    pub fn check_fragment(&self, fragment: &WorkflowScript) -> Result<WorkflowConfig> {
        declarations(self.registries(), &fragment.filename, &fragment.script)
    }

    fn registries(&self) -> Registries<'_> {
        Registries {
            rules: &self.rules,
            schemas: self.schemas.as_ref(),
            scripts: self.scripts.as_ref(),
        }
    }

    /// Compile un script analysé.
    pub fn compile(&self, script: &WorkflowScript) -> Result<WorkflowConfig> {
        self.compile_with(script, &self.fragments)
    }

    fn compile_with(
        &self,
        script: &WorkflowScript,
        available: &[WorkflowScript],
    ) -> Result<WorkflowConfig> {
        if script.is_fragment() {
            return Err(Error::new(
                ErrorKind::Syntax,
                format!("fragment {} is not a workflow: INCLUDE it", script.name()),
            ));
        }
        let mut fragments = Vec::new();
        for include in script.includes() {
            // Le chemin exact l'emporte sur le seul nom de fichier.
            let exact = available
                .iter()
                .find(|fragment| fragment.filename == *include);
            let fragment = exact
                .or_else(|| available.iter().rfind(|f| f.is_target_of(include)))
                .filter(|fragment| fragment.is_fragment())
                .ok_or_else(|| Error::new(ErrorKind::Io, format!("missing file {include}")))?;
            fragments.push((fragment.filename.as_str(), &fragment.script));
        }
        let mut config = compile(
            self.registries(),
            &fragments,
            &script.filename,
            &script.script,
        )?;
        config.crc = script.crc;
        Ok(config)
    }

    /// Charge tous les workflows d'un répertoire portant l'extension donnée
    /// (`"wf"`), avec leurs fragments.
    pub fn load_directory(
        &self,
        path: impl AsRef<Path>,
        extension: &str,
    ) -> Result<WorkflowsConfig> {
        let mut scripts = Vec::new();
        for file in io::files(path.as_ref())? {
            if file.extension().is_some_and(|found| found == extension) {
                scripts.push(WorkflowScript::parse_file(file)?);
            }
        }
        let mut available = self.fragments.clone();
        available.extend(scripts.iter().filter(|s| s.is_fragment()).cloned());
        let mut configs = WorkflowsConfig::new();
        for script in scripts.iter().filter(|script| !script.is_fragment()) {
            configs.add(self.compile_with(script, &available)?)?;
        }
        Ok(configs)
    }
}
