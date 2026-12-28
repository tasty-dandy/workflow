//! Base SQLite.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};

use super::{Cell, Database, Session, SqlStorage, storage_error};
use crate::error::{BoxError, Result};

/// Une connexion SQLite, partagée : les transactions passent une par une.
#[derive(Debug)]
pub struct Sqlite(Mutex<Connection>);

/// Stockage dans une base SQLite.
///
/// Convient à une application d'un seul processus : le verrou par dossier du
/// moteur ([`MemoryLocker`](crate::MemoryLocker)) n'en couvre pas plusieurs.
///
/// ```
/// use serde_json::json;
/// use urban_workflow::{Engine, SqliteStorage, WorkflowLoader, WorkflowsConfig};
///
/// let storage = SqliteStorage::in_memory()?; // ou SqliteStorage::open("workflows.db")?
/// storage.create_schema()?;
/// let config = WorkflowLoader::new().load(
///     "NAME Commande
///      DEFINE EVENT Payee;
///      INITIALIZE WORKFLOW ON EVENT Payee SWITCH EnPreparation
///      DEFINE STATE EnPreparation;",
/// )?;
/// let engine = Engine::new(WorkflowsConfig::new().with(config)?, storage.clone());
/// engine.evaluate(json!({"Name": "Payee", "ExternalId": "C-1"}))?;
/// assert_eq!(storage.workflows()?[0].current_state(), "EnPreparation");
/// # Ok::<(), urban_workflow::Error>(())
/// ```
pub type SqliteStorage = SqlStorage<Sqlite>;

impl SqliteStorage {
    /// Ouvre un fichier, créé au besoin.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let connection = Connection::open(path).map_err(|e| storage_error(e.into()))?;
        Ok(Self::new(connection))
    }

    /// Une base en mémoire, perdue avec le stockage.
    pub fn in_memory() -> Result<Self> {
        let connection = Connection::open_in_memory().map_err(|e| storage_error(e.into()))?;
        Ok(Self::new(connection))
    }

    /// Utilise une connexion déjà réglée par l'application.
    pub fn new(connection: Connection) -> Self {
        Self(Arc::new(Sqlite(Mutex::new(connection))))
    }
}

impl Database for Sqlite {
    fn begin(&self, write: bool) -> Result<Box<dyn Session + '_>, BoxError> {
        let connection = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        connection.execute_batch(if write { "BEGIN IMMEDIATE" } else { "BEGIN" })?;
        Ok(Box::new(SqliteSession(connection)))
    }
}

struct SqliteSession<'a>(MutexGuard<'a, Connection>);

fn values(params: &[Cell]) -> impl Iterator<Item = Value> {
    params.iter().map(|cell| match cell {
        Cell::Null => Value::Null,
        Cell::Int(value) => Value::Integer(*value),
        Cell::Text(text) => Value::Text(text.clone()),
    })
}

impl Session for SqliteSession<'_> {
    fn batch(&mut self, sql: &str) -> Result<(), BoxError> {
        Ok(self.0.execute_batch(sql)?)
    }

    fn execute(&mut self, sql: &str, params: &[Cell]) -> Result<(), BoxError> {
        self.0
            .prepare_cached(sql)?
            .execute(params_from_iter(values(params)))?;
        Ok(())
    }

    fn query(&mut self, sql: &str, params: &[Cell]) -> Result<Vec<Vec<Cell>>, BoxError> {
        let mut statement = self.0.prepare_cached(sql)?;
        let columns = statement.column_count();
        let mut rows = statement.query(params_from_iter(values(params)))?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            let mut cells = Vec::with_capacity(columns);
            for column in 0..columns {
                cells.push(match row.get(column)? {
                    Value::Null => Cell::Null,
                    Value::Integer(value) => Cell::Int(value),
                    Value::Text(text) => Cell::Text(text),
                    other => return Err(format!("unexpected value {other:?}").into()),
                });
            }
            found.push(cells);
        }
        Ok(found)
    }

    fn commit(self: Box<Self>) -> Result<(), BoxError> {
        Ok(self.0.execute_batch("COMMIT")?)
    }
}

impl Drop for SqliteSession<'_> {
    fn drop(&mut self) {
        if !self.0.is_autocommit() {
            // Rien d'autre à tenter si l'annulation échoue : la prochaine
            // transaction sera refusée par la base.
            let _ = self.0.execute_batch("ROLLBACK");
        }
    }
}
