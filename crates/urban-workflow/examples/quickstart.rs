use serde_json::json;
use urban_workflow::{Engine, MemoryStorage, RuleRegistry, WorkflowLoader, WorkflowsConfig};

const SCRIPT: &str = "
NAME Inscription
DEFINE EVENT Demande 'demande reçue';
DEFINE EVENT Validee 'dossier validé';
DEFINE RULE EstMajeur (INTEGER age) 'le demandeur est majeur';
DEFINE ACTION EnvoyerCourriel (TEXT adresse) 'prévient le demandeur';

INITIALIZE WORKFLOW
    ON EVENT Demande WHEN EstMajeur(age = @IncomingEvent.Age) SWITCH EnAttente

DEFINE STATE EnAttente 'en attente de validation'
    ON EVENT Validee
        EXECUTE EnvoyerCourriel(adresse = @Workflow.Courriel)
        SWITCH Inscrit;

DEFINE STATE Inscrit 'inscription terminée';
";

fn main() -> urban_workflow::Result<()> {
    let rules =
        RuleRegistry::new().with("EstMajeur", ["age"], |_, args| args.i64("age") >= Some(18))?;
    let config = WorkflowLoader::new().rules(rules).load(SCRIPT)?;

    let storage = MemoryStorage::new();
    let engine = Engine::new(WorkflowsConfig::new().with(config)?, storage.clone());

    engine.evaluate(json!({
        "Name": "Demande", "ExternalId": "D-1", "Age": 34, "Courriel": "a@exemple.fr",
    }))?;
    engine.evaluate(json!({"Name": "Validee", "ExternalId": "D-1"}))?;

    let dossier = &storage.workflows()[0];
    assert_eq!(dossier.current_state(), "Inscrit");
    assert_eq!(storage.actions()[0].name, "EnvoyerCourriel");
    Ok(())
}
