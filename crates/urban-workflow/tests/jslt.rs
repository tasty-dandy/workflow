//! Artefacts et messages d'action en JSLT.
#![cfg(feature = "jslt")]

use std::fs;
use std::path::PathBuf;

use serde_json::{Value as Json, json};
use urban_workflow::constants::{EXPIRED_EVENT, PUSH_REMINDER};
use urban_workflow::{
    Clock, Engine, Error, ErrorKind, JsltActionTranslator, MemoryStorage, MetadataRegistry, Moment,
    Result, ScriptRegistry, TemplateRegistry, WorkflowLoader, WorkflowsConfig,
};

const SCRIPT: &str = "
NAME Commandes
DEFINE EVENT Valider;
DEFINE ACTION Facturer (TEXT corps, TEXT client) 'demande de facture';
DEFINE CONST devise 'EUR';
DEFINE ARTIFACT Requete USING @requete;
INITIALIZE WORKFLOW ON EVENT Valider SWITCH Facturee
DEFINE STATE Facturee
    ON ENTER STATE EXECUTE Facturer(corps = @artifact.Requete, client = @artifact.Requete.client)
    EXPIRE AFTER 2 DAY SWITCH Facturee;
";
const REQUEST: &str = r#"{
    "reference": $.Workflow.ExternalId, "client": upper($.IncomingEvent.Client),
    "total": $.IncomingEvent.Montant * 2, "devise": $.constants.devise,
    "etat": $.state.Name, "le": $.now
}"#;
const NOW: &str = "2026-01-02T03:04:05+00:00";

/// Messages produits par l'événement `Valider`, dans l'ordre.
fn messages(source: &str, translator: Option<JsltActionTranslator>) -> Result<Vec<Json>> {
    let mut scripts = ScriptRegistry::new();
    scripts.add_script("requete", "jslt", source)?;
    let config = WorkflowLoader::new().scripts(scripts).load(SCRIPT)?;
    let storage = MemoryStorage::new();
    let now = Moment::parse(NOW).unwrap_or_else(Moment::now);
    let mut engine = Engine::new(WorkflowsConfig::new().with(config)?, storage.clone())
        .with_clock(Clock::fixed(now));
    if let Some(translator) = translator {
        engine = engine.with_translator(translator);
    }
    engine.evaluate(json!({
        "Name": "Valider", "ExternalId": "C-1", "Client": "acme", "Montant": 21,
    }))?;
    let actions = storage.actions().into_iter();
    Ok(actions
        .filter_map(|action| action.execute_message)
        .collect())
}

#[test]
fn an_artifact_reaches_the_action() -> Result<()> {
    let sent = &messages(REQUEST, None)?[0]["Body"]["Arguments"];
    let expected = json!({
        "reference": "C-1", "client": "ACME", "total": 42, "devise": "EUR",
        "etat": "Facturee", "le": NOW,
    });
    assert_eq!(sent["corps"], expected);
    assert_eq!(sent["client"], "ACME");
    Ok(())
}

#[test]
fn a_failing_script_stops_the_event() {
    let error = messages(r#"{ "x": inconnue($.a) }"#, None).err();
    let error = error.map(|e| (e.kind(), e.to_string().contains("inconnue")));
    assert_eq!(error, Some((ErrorKind::Artifact, true)));
}

#[test]
fn a_syntax_error_is_positioned_in_the_script() {
    let mut scripts = ScriptRegistry::new();
    let error = scripts
        .add_script("requete", "jslt", "{\n  \"a\": $.x +\n}")
        .err();
    let position = error.as_ref().map(|e| (e.kind(), &e.syntax_errors()[0]));
    let position = position.map(|(kind, e)| (kind, e.filename.as_str(), e.line, e.column));
    assert_eq!(position, Some((ErrorKind::Syntax, "requete", 3, 0)));
}

#[test]
fn messages_follow_their_template_and_headers() -> Result<()> {
    let mut templates = TemplateRegistry::new()?;
    templates.add_template(
        "Facturer",
        r#"{ "pour": $.action.arguments.client, "libelle": $.action.label,
             "dossier": $.workflow.external_id, "montant": $.incoming.Montant,
             "etat": $.event.to_state, "le": $.now }"#,
    )?;
    let metadatas = MetadataRegistry::new()
        .with_default([("canal", "bus")])
        .with("Facturer", [("canal", "http"), ("ttl", "60")])
        .with("Facturer", [("ttl", "30")]);
    let translator = JsltActionTranslator::new(templates, metadatas);
    let sent = messages(REQUEST, Some(translator))?;

    assert_eq!(sent[0]["Header"], json!({"canal": "http", "ttl": "30"}));
    let expected = json!({
        "pour": "ACME", "libelle": "demande de facture", "dossier": "C-1", "montant": 21,
        "etat": "Facturee", "le": NOW,
    });
    assert_eq!(sent[0]["Body"], expected);

    // Action différée : enveloppe de rappel, corps au template par défaut.
    assert_eq!(sent[1]["Header"], json!({"canal": "bus"}));
    let reminder = &sent[1]["Body"];
    assert_eq!(reminder["Name"], PUSH_REMINDER);
    assert_eq!(reminder["Delay"], 2 * 24 * 60);
    assert_eq!(reminder["Message"]["Name"], EXPIRED_EVENT);
    let keys = reminder["Message"]
        .as_object()
        .map(|m| m.keys().cloned().collect::<Vec<_>>());
    let expected = "Uuid Name PushedAt Arguments WorkflowId EventId From_State To_State";
    assert_eq!(keys.unwrap_or_default().join(" "), expected);
    Ok(())
}

#[test]
fn templates_are_loaded_from_a_directory() -> Result<()> {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("templates");
    fs::create_dir_all(&directory)
        .and_then(|()| fs::write(directory.join("Facturer.jslt"), r#"{ "a": $.action.name }"#))
        .and_then(|()| fs::write(directory.join("default.jslt"), r#"{ "b": $.action.name }"#))
        .map_err(|error| Error::new(ErrorKind::Io, error.to_string()))?;
    let mut templates = TemplateRegistry::new()?;
    templates.add_directory(&directory)?;
    assert!(templates.contains("Facturer"));
    let document = json!({"action": {"name": "X"}});
    assert_eq!(
        templates.transform("Facturer", document.clone())?,
        json!({"a": "X"})
    );
    assert_eq!(
        templates.transform("Autre", document.clone())?,
        json!({"b": "X"})
    );

    templates.remove_default();
    let kind = templates
        .transform("Autre", document)
        .map_err(|error| error.kind());
    assert_eq!(kind, Err(ErrorKind::Template));
    Ok(())
}
