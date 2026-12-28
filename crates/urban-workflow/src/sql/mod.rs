//! Stockage dans une base SQL, commun à SQLite et à PostgreSQL.
//!
//! Quatre tables : `workflows`, `workflow_events`, `workflow_actions` et
//! `workflow_states`. Les dates sont du texte ISO 8601 (le fuseau est
//! conservé), les données métier et les messages du texte JSON. Un workflow
//! s'écrit en entier, et le réécrire ne crée pas de doublon.

#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "sqlite")]
mod sqlite;

use std::fmt;
use std::sync::Arc;

use serde_json::Value as Json;
use uuid::Uuid;

#[cfg(feature = "postgres")]
pub use self::postgres::{Postgres, PostgresLocker, PostgresStorage};
#[cfg(feature = "sqlite")]
pub use self::sqlite::{Sqlite, SqliteStorage};
use crate::error::{BoxError, Error, ErrorKind, Result};
use crate::model::{Datas, Event, PushedAction, RunContext, StateInstance, Workflow};
use crate::moment::Moment;
use crate::storage::{Output, Transaction, WorkflowStore};

/// Création des tables. L'identité d'un événement est celle de l'émetteur :
/// plusieurs workflows peuvent l'intégrer, d'où les clés à deux colonnes.
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS workflows (
    uuid             TEXT PRIMARY KEY,
    external_id      TEXT NOT NULL,
    workflow_name    TEXT NOT NULL,
    version          BIGINT NOT NULL,
    concurrency      BIGINT NOT NULL,
    recursive        BIGINT NOT NULL,
    current_state    TEXT NOT NULL,
    creation_date    TEXT,
    last_update_date TEXT,
    extended_datas   TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_workflows_external_id ON workflows (external_id);
CREATE TABLE IF NOT EXISTS workflow_events (
    workflow_uuid    TEXT NOT NULL REFERENCES workflows (uuid) ON DELETE CASCADE,
    uuid             TEXT NOT NULL,
    position         BIGINT NOT NULL,
    name             TEXT NOT NULL,
    from_state       TEXT NOT NULL,
    to_state         TEXT NOT NULL,
    creation_date    TEXT,
    event_date       TEXT,
    integration_date TEXT,
    dedup_hash       TEXT NOT NULL,
    extended_datas   TEXT NOT NULL,
    PRIMARY KEY (workflow_uuid, uuid)
);
CREATE TABLE IF NOT EXISTS workflow_actions (
    workflow_uuid    TEXT NOT NULL REFERENCES workflows (uuid) ON DELETE CASCADE,
    uuid             TEXT NOT NULL,
    event_uuid       TEXT NOT NULL,
    position         BIGINT NOT NULL,
    name             TEXT NOT NULL,
    kind             TEXT NOT NULL,
    execute_message  TEXT,
    result_message   TEXT,
    PRIMARY KEY (workflow_uuid, uuid)
);
CREATE TABLE IF NOT EXISTS workflow_states (
    workflow_uuid    TEXT NOT NULL REFERENCES workflows (uuid) ON DELETE CASCADE,
    uuid             TEXT NOT NULL,
    position         BIGINT NOT NULL,
    name             TEXT NOT NULL,
    creation_date    TEXT,
    event_uuid       TEXT,
    extended_datas   TEXT NOT NULL,
    PRIMARY KEY (workflow_uuid, uuid)
);
";

struct Table {
    name: &'static str,
    /// Nombre de colonnes de la clé, en tête de `columns`.
    key: usize,
    /// Colonnes, dans l'ordre où les lignes s'écrivent et se relisent.
    columns: &'static [&'static str],
}

const WORKFLOWS: Table = Table {
    name: "workflows",
    key: 1,
    columns: &[
        "uuid",
        "external_id",
        "workflow_name",
        "version",
        "concurrency",
        "recursive",
        "current_state",
        "creation_date",
        "last_update_date",
        "extended_datas",
    ],
};
const EVENTS: Table = Table {
    name: "workflow_events",
    key: 2,
    columns: &[
        "workflow_uuid",
        "uuid",
        "position",
        "name",
        "from_state",
        "to_state",
        "creation_date",
        "event_date",
        "integration_date",
        "dedup_hash",
        "extended_datas",
    ],
};
const ACTIONS: Table = Table {
    name: "workflow_actions",
    key: 2,
    columns: &[
        "workflow_uuid",
        "uuid",
        "event_uuid",
        "position",
        "name",
        "kind",
        "execute_message",
        "result_message",
    ],
};
const STATES: Table = Table {
    name: "workflow_states",
    key: 2,
    columns: &[
        "workflow_uuid",
        "uuid",
        "position",
        "name",
        "creation_date",
        "event_uuid",
        "extended_datas",
    ],
};

/// Lignes écrites par requête : les bases limitent le nombre de paramètres.
const BATCH: usize = 500;

/// Valeur d'une colonne.
#[derive(Debug, Clone)]
pub enum Cell {
    /// Absente.
    Null,
    /// Entier.
    Int(i64),
    /// Texte.
    Text(String),
}

impl From<&str> for Cell {
    fn from(text: &str) -> Self {
        Self::Text(text.into())
    }
}

impl From<Uuid> for Cell {
    fn from(uuid: Uuid) -> Self {
        Self::Text(uuid.to_string())
    }
}

impl From<Option<Uuid>> for Cell {
    fn from(uuid: Option<Uuid>) -> Self {
        uuid.map_or(Self::Null, Into::into)
    }
}

impl From<Option<Moment>> for Cell {
    fn from(date: Option<Moment>) -> Self {
        date.map_or(Self::Null, |date| Self::Text(date.to_string()))
    }
}

impl From<Option<&Json>> for Cell {
    fn from(json: Option<&Json>) -> Self {
        json.map_or(Self::Null, |json| Self::Text(json.to_string()))
    }
}

impl From<&Datas> for Cell {
    fn from(datas: &Datas) -> Self {
        Self::Text(Json::Object(datas.clone()).to_string())
    }
}

impl From<u32> for Cell {
    fn from(value: u32) -> Self {
        Self::Int(value.into())
    }
}

fn position(index: usize) -> Cell {
    Cell::Int(i64::try_from(index).unwrap_or(i64::MAX))
}

/// Une base de données prise en charge.
pub trait Database: Send + Sync {
    /// Instructions exécutées avant la création des tables.
    const BEFORE_SCHEMA: &'static str = "";

    /// Ouvre une transaction ; la détruire sans [`Session::commit`] l'annule.
    fn begin(&self, write: bool) -> Result<Box<dyn Session + '_>, BoxError>;
}

/// Transaction ouverte sur une base.
pub trait Session {
    /// Exécute des instructions sans paramètre.
    fn batch(&mut self, sql: &str) -> Result<(), BoxError>;

    /// Exécute une instruction ; les paramètres s'écrivent `$1`, `$2`…, dans
    /// l'ordre.
    fn execute(&mut self, sql: &str, params: &[Cell]) -> Result<(), BoxError>;

    /// Lit des lignes.
    fn query(&mut self, sql: &str, params: &[Cell]) -> Result<Vec<Vec<Cell>>, BoxError>;

    /// Valide la transaction.
    fn commit(self: Box<Self>) -> Result<(), BoxError>;
}

/// Stockage des workflows dans une base SQL. Un clone partage les mêmes
/// connexions.
///
/// Les tables doivent exister : voir [`SqlStorage::create_schema`].
pub struct SqlStorage<D>(Arc<D>);

impl<D> Clone for SqlStorage<D> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<D> fmt::Debug for SqlStorage<D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SqlStorage")
    }
}

fn storage_error(source: BoxError) -> Error {
    Error::new(ErrorKind::Output, format!("storage failed: {source}")).with_source(source)
}

impl<D: Database> SqlStorage<D> {
    /// Crée les tables qui n'existent pas encore.
    pub fn create_schema(&self) -> Result<()> {
        let create = || {
            let mut session = self.0.begin(true)?;
            session.batch(D::BEFORE_SCHEMA)?;
            session.batch(SCHEMA)?;
            session.commit()
        };
        create().map_err(storage_error)
    }

    /// Tous les workflows, du plus ancien au plus récent.
    pub fn workflows(&self) -> Result<Vec<Workflow>> {
        self.select("w.uuid IS NOT NULL", &[])
            .map_err(storage_error)
    }

    /// Le workflow `uuid`.
    pub fn workflow(&self, uuid: Uuid) -> Result<Option<Workflow>> {
        let found = self.select("w.uuid = $1", &[uuid.into()]);
        found.map(|mut found| found.pop()).map_err(storage_error)
    }

    /// Écrit un workflow hors du moteur (reprise de données, tests).
    pub fn save(&self, workflow: &Workflow) -> Result<()> {
        let save = || {
            let mut session = self.0.begin(true)?;
            write(&mut *session, workflow)?;
            session.commit()
        };
        save().map_err(storage_error)
    }

    fn select(&self, filter: &str, params: &[Cell]) -> Result<Vec<Workflow>, BoxError> {
        // Une seule transaction : les quatre lectures voient le même état.
        let mut session = self.0.begin(false)?;
        let workflows = read(&mut *session, filter, params)?;
        session.commit()?;
        Ok(workflows)
    }
}

impl<D: Database> WorkflowStore for SqlStorage<D> {
    fn load(&self, external_id: &str) -> Result<Vec<Workflow>, BoxError> {
        self.select("w.external_id = $1", &[external_id.into()])
    }
}

impl<D: Database> Output for SqlStorage<D> {
    fn begin(&self) -> Result<Box<dyn Transaction + '_>, BoxError> {
        Ok(Box::new(SqlTransaction {
            session: self.0.begin(true)?,
            failed: false,
        }))
    }
}

struct SqlTransaction<'a> {
    session: Box<dyn Session + 'a>,
    /// Une écriture a échoué : PostgreSQL transformerait alors la validation
    /// en annulation, sans le dire.
    failed: bool,
}

impl Transaction for SqlTransaction<'_> {
    fn write(&mut self, ctx: &RunContext) -> Result<(), BoxError> {
        write(&mut *self.session, &ctx.workflow).inspect_err(|_| self.failed = true)
    }

    fn commit(self: Box<Self>) -> Result<(), BoxError> {
        if self.failed {
            return Err("a previous write failed in this transaction".into());
        }
        self.session.commit()
    }
}

// ----- écriture -----

fn upsert(session: &mut dyn Session, table: &Table, rows: &[Vec<Cell>]) -> Result<(), BoxError> {
    let (key, updated) = table.columns.split_at(table.key);
    let width = table.columns.len();
    for rows in rows.chunks(BATCH) {
        let values: Vec<_> = (0..rows.len())
            .map(|row| {
                let params: Vec<_> = (1..=width)
                    .map(|column| format!("${}", row * width + column))
                    .collect();
                format!("({})", params.join(", "))
            })
            .collect();
        let updates: Vec<_> = updated
            .iter()
            .map(|column| format!("{column} = excluded.{column}"))
            .collect();
        let sql = format!(
            "INSERT INTO {} ({}) VALUES {} ON CONFLICT ({}) DO UPDATE SET {}",
            table.name,
            table.columns.join(", "),
            values.join(", "),
            key.join(", "),
            updates.join(", "),
        );
        session.execute(&sql, &rows.concat())?;
    }
    Ok(())
}

fn write(session: &mut dyn Session, workflow: &Workflow) -> Result<(), BoxError> {
    let id = workflow.uuid;
    let row = vec![
        id.into(),
        workflow.external_id.as_str().into(),
        workflow.workflow_name.as_str().into(),
        workflow.version.into(),
        workflow.concurrency.into(),
        u32::from(workflow.recursive).into(),
        workflow.current_state().into(),
        workflow.creation_date.into(),
        workflow.last_update_date.into(),
        (&workflow.extended_datas).into(),
    ];
    upsert(session, &WORKFLOWS, &[row])?;

    let events = workflow.events.iter().enumerate();
    let rows: Vec<_> = events
        .map(|(index, event)| {
            vec![
                id.into(),
                event.uuid.into(),
                position(index),
                event.name.as_str().into(),
                event.from_state.as_str().into(),
                event.to_state.as_str().into(),
                event.creation_date.into(),
                event.event_date.into(),
                event.integration_date.into(),
                event.dedup_hash.as_str().into(),
                (&event.extended_datas).into(),
            ]
        })
        .collect();
    upsert(session, &EVENTS, &rows)?;

    let actions = workflow.events.iter().flat_map(|event| {
        let actions = event.actions.iter().enumerate();
        actions.map(move |(index, action)| (event.uuid, index, action))
    });
    let rows: Vec<_> = actions
        .map(|(event, index, action)| {
            vec![
                id.into(),
                action.uuid.into(),
                event.into(),
                position(index),
                action.name.as_str().into(),
                action.kind.as_str().into(),
                action.execute_message.as_ref().into(),
                action.result_message.as_ref().into(),
            ]
        })
        .collect();
    upsert(session, &ACTIONS, &rows)?;

    let states = workflow.states.iter().enumerate();
    let rows: Vec<_> = states
        .map(|(index, state)| {
            vec![
                id.into(),
                state.uuid.into(),
                position(index),
                state.name.as_str().into(),
                state.creation_date.into(),
                state.event_id.into(),
                (&state.extended_datas).into(),
            ]
        })
        .collect();
    upsert(session, &STATES, &rows)
}

// ----- lecture -----

/// Une ligne, lue colonne après colonne dans l'ordre de sa table.
struct Row {
    table: &'static Table,
    cells: std::vec::IntoIter<Cell>,
}

impl Row {
    fn invalid(&self) -> BoxError {
        let column = self.table.columns.len() - self.cells.len() - 1;
        let column = self.table.columns.get(column).unwrap_or(&"?");
        format!("invalid value in column {}.{column}", self.table.name).into()
    }

    /// Colonne facultative, convertie par `read`.
    fn optional<T>(&mut self, read: impl Fn(&str) -> Option<T>) -> Result<Option<T>, BoxError> {
        match self.cells.next() {
            Some(Cell::Null) => Ok(None),
            Some(Cell::Text(text)) => read(&text).map(Some).ok_or_else(|| self.invalid()),
            _ => Err(self.invalid()),
        }
    }

    fn required<T>(&mut self, read: impl Fn(&str) -> Option<T>) -> Result<T, BoxError> {
        self.optional(read)?.ok_or_else(|| self.invalid())
    }

    fn text(&mut self) -> Result<String, BoxError> {
        self.required(|text| Some(text.to_owned()))
    }

    fn uuid(&mut self) -> Result<Uuid, BoxError> {
        self.required(|text| Uuid::parse_str(text).ok())
    }

    fn date(&mut self) -> Result<Option<Moment>, BoxError> {
        self.optional(Moment::parse)
    }

    fn json(&mut self) -> Result<Option<Json>, BoxError> {
        self.optional(|text| serde_json::from_str(text).ok())
    }

    fn datas(&mut self) -> Result<Datas, BoxError> {
        self.required(|text| serde_json::from_str(text).ok())
    }

    fn u32(&mut self) -> Result<u32, BoxError> {
        match self.cells.next() {
            Some(Cell::Int(value)) => u32::try_from(value).map_err(|_| self.invalid()),
            _ => Err(self.invalid()),
        }
    }
}

fn rows(
    session: &mut dyn Session,
    table: &'static Table,
    filter: &str,
    params: &[Cell],
) -> Result<Vec<Row>, BoxError> {
    let columns: Vec<_> = table.columns.iter().map(|c| format!("t.{c}")).collect();
    let columns = columns.join(", ");
    let sql = if table.key == 1 {
        let columns = columns.replace("t.", "w.");
        format!("SELECT {columns} FROM {} w WHERE {filter}", table.name)
    } else {
        format!(
            "SELECT {columns} FROM {} t JOIN workflows w ON w.uuid = t.workflow_uuid \
             WHERE {filter} ORDER BY t.position",
            table.name
        )
    };
    let found = session.query(&sql, params)?.into_iter();
    Ok(found
        .map(|cells| Row {
            table,
            cells: cells.into_iter(),
        })
        .collect())
}

fn read(
    session: &mut dyn Session,
    filter: &str,
    params: &[Cell],
) -> Result<Vec<Workflow>, BoxError> {
    let mut workflows = indexmap::IndexMap::new();
    for mut row in rows(session, &WORKFLOWS, filter, params)? {
        let uuid = row.uuid()?;
        let external_id = row.text()?;
        let mut workflow = Workflow::new(row.text()?, row.u32()?, external_id);
        workflow.uuid = uuid;
        workflow.concurrency = row.u32()?;
        workflow.recursive = row.u32()? != 0;
        row.text()?; // current_state : se déduit de l'historique.
        workflow.creation_date = row.date()?;
        workflow.last_update_date = row.date()?;
        workflow.extended_datas = row.datas()?;
        workflows.insert(uuid, workflow);
    }
    // Trié ici : l'ordre des textes dépend de la langue de la base.
    workflows.sort_by_cached_key(|uuid, workflow| {
        let created = workflow.creation_date.map(|date| date.to_string());
        (created, workflow.concurrency, *uuid)
    });

    for mut row in rows(session, &EVENTS, filter, params)? {
        let Some(workflow) = workflows.get_mut(&row.uuid()?) else {
            continue;
        };
        let uuid = row.uuid()?;
        row.u32()?;
        workflow.events.push(Event {
            uuid,
            name: row.text()?,
            from_state: row.text()?,
            to_state: row.text()?,
            creation_date: row.date()?,
            event_date: row.date()?,
            integration_date: row.date()?,
            dedup_hash: row.text()?,
            extended_datas: row.datas()?,
            actions: Vec::new(),
        });
    }
    for mut row in rows(session, &ACTIONS, filter, params)? {
        let (workflow, uuid, event) = (row.uuid()?, row.uuid()?, row.uuid()?);
        let events = workflows.get_mut(&workflow).map(|w| w.events.iter_mut());
        let Some(event) = events.and_then(|mut events| events.find(|e| e.uuid == event)) else {
            continue;
        };
        row.u32()?;
        event.actions.push(PushedAction {
            uuid,
            name: row.text()?,
            kind: row.text()?,
            execute_message: row.json()?,
            result_message: row.json()?,
        });
    }
    for mut row in rows(session, &STATES, filter, params)? {
        let Some(workflow) = workflows.get_mut(&row.uuid()?) else {
            continue;
        };
        let uuid = row.uuid()?;
        row.u32()?;
        workflow.states.push(StateInstance {
            uuid,
            name: row.text()?,
            creation_date: row.date()?,
            event_id: row.optional(|text| Uuid::parse_str(text).ok())?,
            extended_datas: row.datas()?,
        });
    }
    Ok(workflows.into_values().collect())
}
