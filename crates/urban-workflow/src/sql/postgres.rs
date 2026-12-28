//! Base PostgreSQL.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use postgres::error::SqlState;
use postgres::types::{ToSql, Type};
use postgres::{Client, NoTls};

use super::{Cell, Database, Session, SqlStorage, storage_error};
use crate::error::{BoxError, Error, ErrorKind, Result};
use crate::lock::{LockGuard, Locker};

/// Premier nombre des verrous consultatifs du moteur ; le second est la clé
/// du dossier.
const LOCK_SPACE: i32 = 0x7577_666c;

type Connect = Box<dyn Fn() -> Result<Client, BoxError> + Send + Sync>;

/// Des connexions PostgreSQL, ouvertes selon les besoins puis réutilisées.
pub struct Postgres {
    connect: Connect,
    idle: Mutex<Vec<Client>>,
}

impl fmt::Debug for Postgres {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Postgres")
    }
}

/// Stockage dans une base PostgreSQL.
///
/// Si plusieurs processus évaluent les mêmes dossiers, donner aussi au moteur
/// le verrou de la base, [`PostgresStorage::locker`].
///
/// Les appels sont bloquants. Dans une application asynchrone (Tokio),
/// appeler le moteur depuis `spawn_blocking`.
///
/// ```no_run
/// use urban_workflow::{Engine, PostgresStorage, WorkflowsConfig};
///
/// # let configs = WorkflowsConfig::new();
/// let storage = PostgresStorage::connect("postgres://app@localhost/workflows")?;
/// storage.create_schema()?;
/// let engine = Engine::new(configs, storage.clone()).with_locker(storage.locker());
/// # Ok::<(), urban_workflow::Error>(())
/// ```
pub type PostgresStorage = SqlStorage<Postgres>;

impl PostgresStorage {
    /// Se connecte **sans chiffrement** à l'adresse donnée (`postgres://…` ou
    /// `host=… user=…`). Pour une connexion chiffrée, voir
    /// [`PostgresStorage::with_connector`].
    pub fn connect(url: &str) -> Result<Self> {
        let url = url.to_owned();
        let storage = Self::with_connector(move || Ok(Client::connect(&url, NoTls)?));
        // Une mauvaise adresse se voit tout de suite.
        let client = (storage.0.connect)().map_err(storage_error)?;
        storage.0.release(client);
        Ok(storage)
    }

    /// Ouvre ses connexions avec `connect`, par exemple pour les chiffrer.
    pub fn with_connector(
        connect: impl Fn() -> Result<Client, BoxError> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(Postgres {
            connect: Box::new(connect),
            idle: Mutex::default(),
        }))
    }

    /// Verrou par dossier partagé par tous les processus qui utilisent cette
    /// base.
    pub fn locker(&self) -> PostgresLocker {
        PostgresLocker {
            database: Arc::clone(&self.0),
            timeout: Duration::from_secs(3),
        }
    }
}

impl Postgres {
    fn idle(&self) -> Option<Client> {
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        idle.pop()
    }

    fn release(&self, client: Client) {
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        idle.push(client);
    }

    fn open(&self, begin: &str) -> Result<PostgresSession<'_>, BoxError> {
        // Une connexion au repos a pu être coupée : on passe à la suivante.
        while let Some(mut client) = self.idle() {
            if client.batch_execute(begin).is_ok() {
                return Ok(PostgresSession::new(self, client));
            }
        }
        let mut client = (self.connect)()?;
        client.batch_execute(begin)?;
        Ok(PostgresSession::new(self, client))
    }
}

impl Database for Postgres {
    /// Deux processus qui démarrent ensemble créent les tables l'un après
    /// l'autre.
    const BEFORE_SCHEMA: &'static str = "SELECT pg_advisory_xact_lock(8608480567731124332)";

    fn begin(&self, write: bool) -> Result<Box<dyn Session + '_>, BoxError> {
        Ok(Box::new(self.open(if write {
            "BEGIN"
        } else {
            "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY"
        })?))
    }
}

/// Transaction ouverte. La connexion ne revient au repos que propre.
struct PostgresSession<'a> {
    database: &'a Postgres,
    client: Option<Client>,
}

/// Le message de `postgres::Error` ne dit pas la cause : on l'y ajoute.
fn explain(error: postgres::Error) -> BoxError {
    match error.as_db_error() {
        Some(cause) => cause.to_string().into(),
        None => error.into(),
    }
}

impl<'a> PostgresSession<'a> {
    fn new(database: &'a Postgres, client: Client) -> Self {
        Self {
            database,
            client: Some(client),
        }
    }

    fn client(&mut self) -> Result<&mut Client, BoxError> {
        self.client.as_mut().ok_or_else(|| "connection lost".into())
    }

    fn finish(&mut self, sql: &str) -> Result<(), BoxError> {
        if let Some(mut client) = self.client.take() {
            client.batch_execute(sql).map_err(explain)?;
            self.database.release(client);
        }
        Ok(())
    }
}

/// Paramètres typés : la requête part en un seul aller-retour.
fn typed(params: &[Cell]) -> Vec<(&(dyn ToSql + Sync), Type)> {
    let typed = params.iter().map(|cell| match cell {
        Cell::Null => (&None::<&str> as &(dyn ToSql + Sync), Type::TEXT),
        Cell::Int(value) => (value as _, Type::INT8),
        Cell::Text(text) => (text as _, Type::TEXT),
    });
    typed.collect()
}

impl Session for PostgresSession<'_> {
    fn batch(&mut self, sql: &str) -> Result<(), BoxError> {
        self.client()?.batch_execute(sql).map_err(explain)
    }

    fn execute(&mut self, sql: &str, params: &[Cell]) -> Result<(), BoxError> {
        let done = self.client()?.execute_typed(sql, &typed(params));
        done.map(|_| ()).map_err(explain)
    }

    fn query(&mut self, sql: &str, params: &[Cell]) -> Result<Vec<Vec<Cell>>, BoxError> {
        let rows = self.client()?.query_typed(sql, &typed(params));
        let mut found = Vec::new();
        for row in rows.map_err(explain)? {
            let mut cells = Vec::with_capacity(row.len());
            for (index, column) in row.columns().iter().enumerate() {
                cells.push(if *column.type_() == Type::INT8 {
                    let value: Option<i64> = row.try_get(index)?;
                    value.map_or(Cell::Null, Cell::Int)
                } else {
                    let text: Option<String> = row.try_get(index)?;
                    text.map_or(Cell::Null, Cell::Text)
                });
            }
            found.push(cells);
        }
        Ok(found)
    }

    fn commit(mut self: Box<Self>) -> Result<(), BoxError> {
        self.finish("COMMIT")
    }
}

impl Drop for PostgresSession<'_> {
    fn drop(&mut self) {
        // En cas d'échec la connexion est fermée, et le serveur annule.
        let _ = self.finish("ROLLBACK");
    }
}

/// Verrou par dossier tenu par la base PostgreSQL (verrou consultatif).
///
/// Il est libéré avec sa connexion : un processus arrêté brutalement ne
/// bloque pas les autres. Chaque verrou tenu occupe une connexion.
#[derive(Debug, Clone)]
pub struct PostgresLocker {
    database: Arc<Postgres>,
    timeout: Duration,
}

impl PostgresLocker {
    /// Change la durée d'attente maximale (3 secondes par défaut).
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

impl Locker for PostgresLocker {
    fn lock(&self, key: u32) -> Result<Box<dyn LockGuard + '_>> {
        let failed = |source: BoxError| {
            Error::new(
                ErrorKind::LockFailed,
                format!("lock failed for key {key}: {source}"),
            )
            .with_source(source)
        };
        let mut session = self.database.open("BEGIN").map_err(failed)?;
        // 0 voudrait dire « sans limite ».
        let timeout = self.timeout.as_millis().clamp(1, 0x7fff_ffff);
        let sql = format!(
            "SET LOCAL lock_timeout = {timeout}; SELECT pg_advisory_xact_lock({LOCK_SPACE}, {})",
            key.cast_signed()
        );
        let locked = session.client().map_err(failed)?.batch_execute(&sql);
        match locked {
            Ok(()) => Ok(Box::new(session)),
            Err(error) if error.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) => Err(Error::new(
                ErrorKind::LockFailed,
                format!("lock failed for key {key}"),
            )),
            Err(error) => Err(failed(explain(error))),
        }
    }
}
