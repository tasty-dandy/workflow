//! Langage de script `jslt` : transformations JSON → JSON d'urban-json.

use std::sync::Arc;

use serde_json::Value as Json;
use urban_json::{FunctionRegistry, Options, Template, Value as JsltValue};

use crate::dsl::SyntaxError;
use crate::error::{Error, ErrorKind, Result};
use crate::script::{CompiledScript, Script, ScriptBinding, ScriptLanguage};
use crate::text;

/// Nom du langage des transformations JSON.
pub const JSLT_LANGUAGE: &str = "jslt";

/// Transformations urban-json (fichiers `.jslt`) : le texte du script est la
/// forme du JSON produit, ses valeurs se lisent dans le document d'entrée
/// décrit par [`DocumentSource`](crate::DocumentSource).
///
/// ```
/// use urban_workflow::urban_json::{FunctionInfo, FunctionRegistry, Value};
/// use urban_workflow::{JsltLanguage, ScriptRegistry};
///
/// let mut functions = FunctionRegistry::builtin().clone();
/// functions.register(FunctionInfo::new("crier(texte!)", |_, args| {
///     Ok(Value::from(args.get(0).to_text().to_uppercase()))
/// }));
/// let mut scripts = ScriptRegistry::new();
/// scripts.replace_language(JsltLanguage::new(functions));
/// scripts.add_script("avis", "jslt", r#"{ "nom": crier($.IncomingEvent.Nom) }"#)?;
/// # Ok::<(), urban_workflow::Error>(())
/// ```
#[derive(Debug, Clone)]
pub struct JsltLanguage {
    functions: FunctionRegistry,
}

impl Default for JsltLanguage {
    fn default() -> Self {
        Self::new(FunctionRegistry::builtin().clone())
    }
}

impl JsltLanguage {
    /// Le langage, avec les fonctions données au lieu de celles d'urban-json.
    pub fn new(functions: FunctionRegistry) -> Self {
        Self { functions }
    }
}

impl ScriptLanguage for JsltLanguage {
    fn name(&self) -> &str {
        JSLT_LANGUAGE
    }

    fn extensions(&self) -> &[&str] {
        &["jslt"]
    }

    fn check(&self, script: &Script) -> Result<()> {
        parse(&script.source, &script.origin).map(|_| ())
    }

    fn compile(&self, script: &Script, binding: &ScriptBinding<'_>) -> Result<CompiledScript> {
        let template = parse(&script.source, &script.origin)?;
        let document = binding.document.clone();
        let functions = self.functions.clone();
        Ok(Arc::new(move |ctx, args| {
            transform(&template, document.build(ctx, args), &functions).map(Into::into)
        }))
    }
}

/// Analyse un template ; les erreurs sont positionnées dans `origin`.
pub(crate) fn parse(source: &str, origin: &str) -> Result<Template> {
    Template::parse(source).map_err(|error| {
        let (line, column, index) = match &error {
            urban_json::Error::Syntax { line, column, .. } => (*line, *column, 0),
            urban_json::Error::Semantic {
                location: Some(location),
                ..
            } => (location.line, location.column, location.start),
            _ => (1, 0, 0),
        };
        let (message, offending) = match &error {
            // Le texte affiché de l'erreur répète sa position.
            urban_json::Error::Syntax {
                message, offending, ..
            } => (message.clone(), offending.clone()),
            _ => (error.to_string(), None),
        };
        let error = SyntaxError {
            message,
            filename: origin.to_owned(),
            line: line.max(1),
            column,
            index,
            text: offending.unwrap_or_default(),
        };
        Error::syntax(
            format!(
                "1 syntax error(s) in script {}: {error}",
                text::repr(origin)
            ),
            vec![error],
        )
    })
}

/// Applique un template à un document.
pub(crate) fn transform(
    template: &Template,
    document: Json,
    functions: &FunctionRegistry,
) -> Result<Json> {
    let options = Options {
        functions: Some(functions),
        parameters: None,
    };
    template
        .transform_with(&JsltValue::from(document), options)
        .map(|value| Json::from(&value))
        .map_err(|error| Error::new(ErrorKind::Template, error.to_string()).with_source(error))
}
