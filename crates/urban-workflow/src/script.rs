//! Scripts référencés par le DSL (`DEFINE RULE … AS @nom`,
//! `DEFINE ARTIFACT … USING @nom`).
//!
//! Le document de workflow ne porte pas de code : une règle ou un artefact
//! **désigne** sa méthode par un nom, et le script vit à côté. Trois langages
//! sont fournis : `expression` (fichiers `.expr`), `jslt` (fichiers `.jslt`,
//! avec la fonctionnalité `jslt`) et `rust` (une fonction enregistrée par
//! l'application). D'autres s'ajoutent par
//! [`ScriptRegistry::register_language`], sans toucher au DSL.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use indexmap::IndexMap;
use serde_json::Value as Json;

use crate::document::DocumentSource;
use crate::dsl::ast::Position;
use crate::dsl::expression::ExpressionLanguage;
use crate::error::{BoxError, Error, ErrorKind, Result};
use crate::io;
use crate::model::RunContext;
use crate::registry::Signature;
use crate::text;
use crate::value::{Args, ArgumentValue, Value};

/// Type d'un paramètre déclaré dans le DSL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamType {
    /// `TEXT`.
    Text,
    /// `INTEGER`.
    Integer,
    /// `DECIMAL`.
    Decimal,
}

impl ParamType {
    /// Le mot du DSL.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "TEXT",
            Self::Integer => "INTEGER",
            Self::Decimal => "DECIMAL",
        }
    }
}

/// Ce que peut retourner une fonction de script.
pub trait ScriptOutput {
    /// Convertit le résultat de la fonction.
    fn into_result(self) -> Result<Value, BoxError>;
}

impl ScriptOutput for bool {
    fn into_result(self) -> Result<Value, BoxError> {
        Ok(self.into())
    }
}

impl ScriptOutput for Json {
    fn into_result(self) -> Result<Value, BoxError> {
        Ok(self.into())
    }
}

impl ScriptOutput for Value {
    fn into_result(self) -> Result<Value, BoxError> {
        Ok(self)
    }
}

impl<T: ScriptOutput, E: Into<BoxError>> ScriptOutput for Result<T, E> {
    fn into_result(self) -> Result<Value, BoxError> {
        self.map_err(Into::into).and_then(T::into_result)
    }
}

type ScriptFunction = Arc<dyn Fn(&RunContext, &Args) -> Result<Value, BoxError> + Send + Sync>;

/// Un script nommé du registre.
#[derive(Clone)]
pub struct Script {
    /// Nom, celui de la référence `@nom`.
    pub name: String,
    /// Langage qui sait le compiler.
    pub language: String,
    /// Texte source (vide pour une fonction).
    pub source: String,
    /// Nom cité dans les positions d'erreur : chemin du fichier, sinon le
    /// nom du script.
    pub origin: String,
    function: Option<(Signature, ScriptFunction)>,
}

impl Script {
    /// Un script textuel.
    pub fn new(
        name: impl Into<String>,
        language: impl Into<String>,
        source: impl Into<String>,
    ) -> Self {
        let name = name.into();
        Self {
            origin: name.clone(),
            name,
            language: language.into(),
            source: source.into(),
            function: None,
        }
    }

    /// Fixe le nom cité dans les positions d'erreur.
    #[must_use]
    pub fn with_origin(mut self, origin: impl Into<String>) -> Self {
        self.origin = origin.into();
        self
    }

    /// Paramètres d'une fonction de l'application ; `None` pour un texte.
    pub fn signature(&self) -> Option<&Signature> {
        self.function.as_ref().map(|(signature, _)| signature)
    }
}

impl fmt::Debug for Script {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Script")
            .field("name", &self.name)
            .field("language", &self.language)
            .finish_non_exhaustive()
    }
}

/// Méthode compilée.
pub type CompiledScript = Arc<dyn Fn(&RunContext, &Args) -> Result<Value> + Send + Sync>;

/// Ce que le chargeur fournit pour compiler un script à **un** site d'appel.
pub struct ScriptBinding<'a> {
    /// Règle ou artefact qui utilise le script.
    pub owner: &'a str,
    /// Paramètres typés de la déclaration.
    pub parameters: &'a IndexMap<String, ParamType>,
    /// Document d'entrée des langages de transformation, avec les constantes
    /// du workflow.
    pub document: DocumentSource,
    pub(crate) script: &'a Script,
    pub(crate) paths: &'a dyn Fn(&str, Position) -> Result<ArgumentValue>,
}

impl ScriptBinding<'_> {
    /// Interprète un chemin `@…` écrit dans le script, en le contrôlant
    /// contre les schémas du bloc appelant.
    pub fn path(&self, raw: &str, position: Position) -> Result<ArgumentValue> {
        (self.paths)(raw, position)
    }

    /// Erreur positionnée **dans** le script.
    pub fn error(&self, kind: ErrorKind, position: Position, message: &str) -> Error {
        Error::new(
            kind,
            format!("{}:{position}: {message}", self.script.origin),
        )
    }
}

/// Un langage de script.
pub trait ScriptLanguage: Send + Sync {
    /// Nom du langage.
    fn name(&self) -> &str;

    /// Extensions de fichier reconnues, sans le point.
    fn extensions(&self) -> &[&str] {
        &[]
    }

    /// Contrôle à l'enregistrement (syntaxe).
    fn check(&self, _script: &Script) -> Result<()> {
        Ok(())
    }

    /// Compile le script pour un site d'appel.
    fn compile(&self, script: &Script, binding: &ScriptBinding<'_>) -> Result<CompiledScript>;
}

/// Nom du langage des fonctions de l'application.
pub const RUST_LANGUAGE: &str = "rust";

struct RustLanguage;

impl ScriptLanguage for RustLanguage {
    fn name(&self) -> &str {
        RUST_LANGUAGE
    }

    fn check(&self, script: &Script) -> Result<()> {
        match script.function {
            Some(_) => Ok(()),
            None => Err(Error::new(
                ErrorKind::UnknownScript,
                format!("rust script {} needs a function", text::repr(&script.name)),
            )),
        }
    }

    fn compile(&self, script: &Script, binding: &ScriptBinding<'_>) -> Result<CompiledScript> {
        self.check(script)?;
        let Some((signature, function)) = script.function.clone() else {
            unreachable!("contrôlé par check")
        };
        let provided: Vec<_> = binding.parameters.keys().map(String::as_str).collect();
        let owner = format!(
            "script for {} {}",
            text::repr(binding.owner),
            text::repr(&script.name)
        );
        signature.check(&owner, &provided)?;
        let name = script.name.clone();
        Ok(Arc::new(move |ctx, args| {
            function(ctx, args).map_err(|source| {
                Error::new(ErrorKind::Rule, format!("script {name} failed: {source}"))
                    .with_source(source)
            })
        }))
    }
}

/// Registre nommé des scripts.
///
/// ```
/// use urban_workflow::ScriptRegistry;
///
/// let mut scripts = ScriptRegistry::new();
/// scripts.add_script("montant_eleve", "expression", "@IncomingEvent.Montant > seuil")?;
/// scripts.add_function("solvable", ["client"], |_, args| args.str("client").is_some())?;
/// # Ok::<(), urban_workflow::Error>(())
/// ```
#[derive(Clone)]
pub struct ScriptRegistry {
    languages: IndexMap<String, Arc<dyn ScriptLanguage>>,
    scripts: IndexMap<String, Script>,
}

impl Default for ScriptRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for ScriptRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.scripts.values()).finish()
    }
}

impl ScriptRegistry {
    /// Un registre vide, avec les langages fournis.
    pub fn new() -> Self {
        let fournis: Vec<Arc<dyn ScriptLanguage>> = vec![
            Arc::new(ExpressionLanguage),
            #[cfg(feature = "jslt")]
            Arc::new(crate::jslt::JsltLanguage::default()),
            Arc::new(RustLanguage),
        ];
        Self {
            languages: fournis
                .into_iter()
                .map(|language| (language.name().to_owned(), language))
                .collect(),
            scripts: IndexMap::new(),
        }
    }

    /// Ajoute un langage.
    pub fn register_language(&mut self, language: impl ScriptLanguage + 'static) -> Result<()> {
        let name = language.name().to_owned();
        if self.languages.contains_key(&name) {
            return Err(Error::new(
                ErrorKind::DuplicatedName,
                format!(
                    "script language {} is already registered",
                    text::repr(&name)
                ),
            ));
        }
        self.languages.insert(name, Arc::new(language));
        Ok(())
    }

    /// Remplace un langage du même nom (ou l'ajoute), par exemple `jslt` avec
    /// des fonctions propres à l'application. À faire avant d'enregistrer les
    /// scripts, qui sont contrôlés par le langage en place.
    pub fn replace_language(&mut self, language: impl ScriptLanguage + 'static) {
        self.languages
            .insert(language.name().to_owned(), Arc::new(language));
    }

    fn language(&self, name: &str) -> Result<&Arc<dyn ScriptLanguage>> {
        self.languages.get(name).ok_or_else(|| {
            Error::new(
                ErrorKind::UnknownScript,
                format!(
                    "unknown script language {}; known: {}",
                    text::repr(name),
                    text::sorted_names(self.languages.keys())
                ),
            )
        })
    }

    /// Enregistre un script, contrôlé par son langage.
    pub fn add(&mut self, script: Script) -> Result<()> {
        if self.scripts.contains_key(&script.name) {
            return Err(Error::new(
                ErrorKind::DuplicatedName,
                format!("script {} is already registered", text::repr(&script.name)),
            ));
        }
        self.language(&script.language)?.check(&script)?;
        self.scripts.insert(script.name.clone(), script);
        Ok(())
    }

    /// Enregistre un script depuis son texte.
    pub fn add_script(&mut self, name: &str, language: &str, source: &str) -> Result<()> {
        self.add(Script::new(name, language, source))
    }

    /// Enregistre une fonction de l'application.
    pub fn add_function<R: ScriptOutput>(
        &mut self,
        name: &str,
        signature: impl Into<Signature>,
        function: impl Fn(&RunContext, &Args) -> R + Send + Sync + 'static,
    ) -> Result<()> {
        let mut script = Script::new(name, RUST_LANGUAGE, "");
        let function: ScriptFunction = Arc::new(move |ctx, args| function(ctx, args).into_result());
        script.function = Some((signature.into(), function));
        self.add(script)
    }

    fn language_for(&self, path: &Path) -> Option<&str> {
        let extension = path.extension()?.to_str()?;
        self.languages
            .values()
            .find(|language| language.extensions().contains(&extension))
            .map(|language| language.name())
    }

    /// Charge un fichier : le langage vient de l'extension, le nom du nom de
    /// fichier.
    pub fn add_file(&mut self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        let Some(language) = self.language_for(path).map(str::to_owned) else {
            let known = self.languages.values().flat_map(|l| l.extensions().iter());
            return Err(Error::new(
                ErrorKind::UnknownScript,
                format!(
                    "no script language for {}; known extensions: {}",
                    path.display(),
                    text::sorted_names(known)
                ),
            ));
        };
        let source = io::read(path)?;
        self.add(Script::new(io::stem(path), language, source).with_origin(path.to_string_lossy()))
    }

    /// Charge les fichiers d'un répertoire dont l'extension est connue.
    pub fn add_directory(&mut self, path: impl AsRef<Path>) -> Result<()> {
        for file in io::files(path.as_ref())? {
            if self.language_for(&file).is_some() {
                self.add_file(file)?;
            }
        }
        Ok(())
    }

    /// Vrai si le script est enregistré.
    pub fn contains(&self, name: &str) -> bool {
        self.scripts.contains_key(name)
    }

    /// Les scripts enregistrés.
    pub fn scripts(&self) -> impl Iterator<Item = &Script> {
        self.scripts.values()
    }

    /// Le script `name`.
    pub fn get(&self, name: &str) -> Result<&Script> {
        self.scripts.get(name).ok_or_else(|| {
            Error::new(
                ErrorKind::UnknownScript,
                format!(
                    "no script registered under name {}; known: {}",
                    text::repr(name),
                    text::sorted_names(self.scripts.keys())
                ),
            )
        })
    }

    pub(crate) fn compile(&self, binding: &ScriptBinding<'_>) -> Result<CompiledScript> {
        self.language(&binding.script.language)?
            .compile(binding.script, binding)
    }
}
