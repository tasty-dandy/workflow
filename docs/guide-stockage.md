# Guide du stockage SQL

Le moteur relit et enregistre les dossiers dans un *stockage*. Deux bases sont
prises en charge, chacune derrière une fonctionnalité du crate :

```bash
cargo add urban-workflow --features sqlite
```

```bash
cargo add urban-workflow --features postgres
```

## SQLite

Pour une application d'un seul processus.

```rust
use urban_workflow::{Engine, SqliteStorage};

let storage = SqliteStorage::open("workflows.db")?;
storage.create_schema()?; // crée les tables manquantes
let engine = Engine::new(configs, storage.clone());
```

## PostgreSQL

```rust
use urban_workflow::{Engine, PostgresStorage};

let storage = PostgresStorage::connect("postgres://app@localhost/workflows")?;
storage.create_schema()?;
let engine = Engine::new(configs, storage.clone()).with_locker(storage.locker());
```

- **Le verrou** (`with_locker`) est indispensable si plusieurs processus traitent
  les mêmes dossiers : deux événements d'un dossier passent alors l'un après
  l'autre. Il se libère seul si un processus s'arrête.
- **Chiffrement** : `connect` ne chiffre pas. Pour TLS, ouvrir soi-même les
  connexions avec `PostgresStorage::with_connector` ; le client utilisé est
  réexporté (`urban_workflow::postgres`).
- **Connexions** : ouvertes au besoin puis réutilisées. Compter deux connexions
  par événement traité en même temps (verrou et stockage).
- **Tokio** : les appels sont bloquants. Appeler le moteur depuis
  `tokio::task::spawn_blocking`.

## Ce qui est garanti

Tout ce que produit un événement s'écrit dans **une seule transaction** : si une
étape échoue, rien n'est enregistré et l'événement peut être renvoyé.

Les autres sorties (`Engine::with_output`) sont validées juste après le stockage.
Si l'une échoue à ce moment précis, les messages restent dans
`workflow_actions` : c'est là qu'il faut les reprendre.

## Les tables

| Table | Une ligne par | Clé |
|---|---|---|
| `workflows` | dossier suivi, avec son état courant | `uuid` |
| `workflow_events` | événement intégré | `workflow_uuid`, `uuid` |
| `workflow_actions` | action produite, message et résultat compris | `workflow_uuid`, `uuid` |
| `workflow_states` | passage dans un état | `workflow_uuid`, `uuid` |

Les dates sont du texte ISO 8601, qui garde le fuseau d'origine. Les données
métier et les messages sont du texte JSON. Exemple sous PostgreSQL :

```sql
SELECT external_id, extended_datas::json ->> 'Montant'
FROM workflows
WHERE current_state = 'Facturee';
```

Supprimer une ligne de `workflows` supprime son historique (avec SQLite,
seulement si `PRAGMA foreign_keys = ON`).

`storage.workflows()`, `storage.workflow(uuid)` et `storage.save(&workflow)`
permettent de lire et d'écrire hors du moteur.
