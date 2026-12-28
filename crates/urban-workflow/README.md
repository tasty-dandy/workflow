# urban-workflow

Moteur de workflow piloté par un **langage dédié**. Un workflow est une machine
à états écrite dans un script ; le moteur reçoit des événements JSON, fait
avancer les dossiers et produit les messages à envoyer.

```bash
cargo add urban-workflow
```

```rust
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
```

## Brancher votre application

| Besoin | Point d'entrée |
|---|---|
| Règles écrites en Rust | `RuleRegistry` |
| Règles écrites dans des fichiers | `ScriptRegistry` |
| Valider les événements (JSON Schema en YAML) | `SchemaRegistry` |
| Charger un répertoire de workflows et leurs fragments | `WorkflowLoader::load_directory` |
| Stocker les dossiers | trait `Storage` |
| Envoyer les actions sur un bus | trait `Output` |
| Changer la forme des messages | trait `ActionTranslator` |
| Verrouiller entre plusieurs processus | trait `Locker` |

`MemoryStorage` et `MemoryLocker`, fournis, gardent tout dans le processus : ils
conviennent aux tests, pas à une production à plusieurs instances.

Un événement s'intègre une seule fois, et rien n'est écrit si son évaluation
échoue : il peut être renvoyé sans risque.

La fonctionnalité `schemas` (active par défaut) apporte la validation par JSON
Schema.

## Documentation

- [Guide du langage](https://github.com/tasty-dandy/workflow/blob/main/docs/guide-dsl.md)
- [Langage des règles](https://github.com/tasty-dandy/workflow/blob/main/docs/langage-expression.md)
- [Essayer dans le navigateur](https://tasty-dandy.github.io/workflow/)

## Licence

MIT
