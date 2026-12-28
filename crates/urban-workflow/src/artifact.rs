//! Artefacts : un JSON nommé, produit par un script et validé par un schéma.

use std::sync::Arc;

use crate::config::{DeclaredArtifact, WorkflowConfig};
use crate::document::DocumentSource;
use crate::dsl::Position;
use crate::error::{Error, ErrorKind, Result};
use crate::model::RunContext;
use crate::script::{ScriptBinding, ScriptRegistry};
use crate::text;
use crate::value::{Args, ArgumentValue, Producer};

type Paths<'a> = &'a dyn Fn(&str, Position) -> Result<ArgumentValue>;

/// Compile le script d'un artefact en producteur `(contexte) -> JSON`.
pub(crate) fn producer(
    declared: &DeclaredArtifact,
    scripts: &ScriptRegistry,
    document: DocumentSource,
    paths: Paths<'_>,
) -> Result<Producer> {
    let script = scripts.get(&declared.script_ref)?;
    let compiled = scripts.compile(&ScriptBinding {
        owner: &format!("artifact {}", declared.name),
        parameters: &Default::default(),
        document,
        script,
        paths,
    })?;
    let name = text::repr(&declared.name);
    let origin = script.origin.clone();
    let schema = declared.schema.clone();
    let schema_ref = declared.schema_ref.clone();
    Ok(Arc::new(move |ctx| {
        let value = compiled(ctx, &Args::default()).map_err(|error| {
            Error::new(
                ErrorKind::Artifact,
                format!("artifact {name}: script {origin} failed: {error}"),
            )
            .with_source(error)
        })?;
        let value = value.into_json();
        if let Some(schema) = &schema {
            schema.validate(&value).map_err(|error| {
                let violations = error.details().to_vec();
                let shown = if violations.is_empty() {
                    error.to_string()
                } else {
                    violations.join(" ; ")
                };
                Error::new(
                    ErrorKind::Artifact,
                    format!("artifact {name} does not match schema @{schema_ref}: {shown}"),
                )
                .with_details(violations)
            })?;
        }
        Ok(value)
    }))
}

/// Produit l'artefact `name` hors d'une action (aperçu, tests) : même
/// script, même document d'entrée et même validation que pendant le
/// traitement. `state` est le bloc `DEFINE STATE` simulé, vide sinon.
pub fn produce_artifact(
    config: &WorkflowConfig,
    name: &str,
    scripts: &ScriptRegistry,
    ctx: &RunContext,
    state: &str,
) -> Result<serde_json::Value> {
    let declared = config.artifacts.get(name).ok_or_else(|| {
        Error::new(
            ErrorKind::Artifact,
            format!("unknown artifact {}", text::repr(name)),
        )
    })?;
    let document = DocumentSource {
        state: state.to_owned(),
        constants: config.constant_values(),
    };
    let paths = |raw: &str, _: Position| crate::dsl::lazy_path(raw, state);
    producer(declared, scripts, document, &paths)?(ctx)
}
