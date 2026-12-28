# Guide des messages d'action

Quand une branche exécute une action (`EXECUTE Notifier(…)`), le moteur construit
un message `{"Header": …, "Body": …}`. Sans réglage, `Body` a une forme générale.
Avec `JsltActionTranslator`, chaque action a son **template JSLT**.

## Brancher les templates

```rust
use urban_workflow::{Engine, JsltActionTranslator, MetadataRegistry, TemplateRegistry};

let mut templates = TemplateRegistry::new()?;
templates.add_directory("templates/")?; // Notifier.jslt, default.jslt…
let metadatas = MetadataRegistry::new()
    .with_default([("canal", "bus-achats")])
    .with("Notifier", [("canal", "mail"), ("ttl", "3600")]);

let engine = Engine::new(configs, storage)
    .with_translator(JsltActionTranslator::new(templates, metadatas));
```

- `Body` vient du template portant le nom de l'action, sinon de `default.jslt`,
  sinon du template fourni (`DEFAULT_ACTION_TEMPLATE`).
- `Header` vient du `MetadataRegistry`.

## Écrire un template

```
{
    "Ordre":   "notifier",
    "Niveau":  $.action.arguments.niveau,
    "Dossier": $.workflow.external_id,
    "Etat":    $.workflow.state,
    "Montant": $.incoming.Montant,
    "EmisLe":  $.now
}
```

| Chemin | Contenu |
|---|---|
| `$.action` | `uuid`, `name`, `label`, `kind`, `delay`, `arguments` déjà calculés |
| `$.workflow` | `uuid`, `name`, `version`, `external_id`, `state` et les données du dossier |
| `$.event` | `uuid`, `name`, `from_state`, `to_state`, dates et données de l'événement |
| `$.incoming` | `uuid`, `name`, `external_id`, dates et données reçues |
| `$.now` | l'heure du moteur |

Ces noms diffèrent de ceux des artefacts (`$.IncomingEvent`, `$.Workflow`…), comme
dans la version Python.

## Actions différées

Une action `WAITING … BEFORE`, ou le rappel d'un `EXPIRE AFTER`, part dans une
enveloppe `{"Name": "$_reminder", "Delay": minutes, "Message": corps}`. Le template
et les en-têtes de `$_reminder` peuvent être remplacés comme ceux d'une action.

Un template qui échoue interrompt l'événement (`ErrorKind::Template`), et rien
n'est écrit.
