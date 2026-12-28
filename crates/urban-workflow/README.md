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
| Stocker les dossiers en SQL | `SqliteStorage`, `PostgresStorage` |
| Les stocker autrement | trait `Storage` |
| Envoyer les actions sur un bus | trait `Output` |
| Mettre en forme les messages en JSLT | `JsltActionTranslator` et `TemplateRegistry` |
| Les construire autrement | trait `ActionTranslator` |
| Verrouiller entre plusieurs processus | `PostgresLocker`, ou trait `Locker` |

`MemoryStorage` et `MemoryLocker`, fournis, gardent tout dans le processus : ils
conviennent aux tests, pas à une production à plusieurs instances.
Voir le [guide du stockage](https://github.com/tasty-dandy/workflow/blob/main/docs/guide-stockage.md).

Un événement s'intègre une seule fois, et rien n'est écrit si son évaluation
échoue : il peut être renvoyé sans risque.

## Fonctionnalités du crate

| Nom | Apport | Par défaut |
|---|---|---|
| `schemas` | validation par JSON Schema | oui |
| `jslt` | artefacts et messages, avec [urban-json](https://crates.io/crates/urban-json) | oui |
| `sqlite` | stockage SQLite, compilé avec le crate (demande un compilateur C) | non |
| `postgres` | stockage et verrou PostgreSQL | non |

## Documentation

- [Guide du langage](https://github.com/tasty-dandy/workflow/blob/main/docs/guide-dsl.md)
- [Langage des règles](https://github.com/tasty-dandy/workflow/blob/main/docs/langage-expression.md)
- [Artefacts](https://github.com/tasty-dandy/workflow/blob/main/docs/guide-artefacts.md)
  et [messages d'action](https://github.com/tasty-dandy/workflow/blob/main/docs/guide-messages.md)
- [Stockage SQL](https://github.com/tasty-dandy/workflow/blob/main/docs/guide-stockage.md)
- [Essayer dans le navigateur](https://tasty-dandy.github.io/workflow/)

## Licence

MIT
