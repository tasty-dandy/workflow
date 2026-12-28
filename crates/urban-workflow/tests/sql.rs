//! Stockage SQL : les mêmes tests sur SQLite et sur PostgreSQL.
//!
//! PostgreSQL n'est testé que si `URBAN_WORKFLOW_TEST_POSTGRES` donne
//! l'adresse d'une base (`postgres://…`) ; chaque test y a ses propres tables.
#![cfg(any(feature = "sqlite", feature = "postgres"))]

use serde_json::{Value as Json, json};
use urban_workflow::{
    BoxError, Engine, Error, ErrorKind, Moment, Output, RunContext, Storage, Transaction, Workflow,
    WorkflowLoader, WorkflowsConfig,
};

const ORDER: &str = "
NAME Commande
DEFINE EVENT Payee;
DEFINE EVENT Expediee;
DEFINE EVENT Relance;
DEFINE ACTION Preparer (TEXT client);
INITIALIZE WORKFLOW ON EVENT Payee SWITCH EnPreparation
DEFINE STATE EnPreparation
    ON ENTER STATE EXECUTE Preparer(client = @IncomingEvent.Client)
    ON EVENT Relance SWITCH EnPreparation
    ON EVENT Expediee STORE (Statut = 'partie') SWITCH Livraison;
DEFINE STATE Livraison;
";
const INVOICE: &str = "
NAME Facture
DEFINE EVENT Payee;
DEFINE EVENT Expediee;
INITIALIZE WORKFLOW ON EVENT Payee SWITCH Ouverte
DEFINE STATE Ouverte ON EVENT Expediee SWITCH Close;
DEFINE STATE Close;
";

type Test = Result<(), BoxError>;

fn engine(storage: impl Storage + 'static) -> Result<Engine, Error> {
    let configs = WorkflowsConfig::new()
        .with(WorkflowLoader::new().load(ORDER)?)?
        .with(WorkflowLoader::new().load(INVOICE)?)?;
    Ok(Engine::new(configs, storage))
}

/// Tout le contenu d'un workflow, dates et identités comprises.
fn content<'a>(workflows: impl IntoIterator<Item = &'a Workflow>) -> Vec<String> {
    let mut content: Vec<_> = workflows.into_iter().map(|w| format!("{w:#?}")).collect();
    content.sort();
    content
}

fn written(contexts: &[RunContext]) -> Vec<String> {
    content(contexts.iter().map(|ctx| &ctx.workflow))
}

fn event(name: &str) -> Json {
    json!({
        "Name": name, "ExternalId": "C-1", "Client": "L'Été 日本 \u{0}",
        "EventDate": format!("2026-01-0{}T10:00:00.5+02:00", name.len() % 9 + 1),
        "Montant": 1234.1, "Total": 0.1 + 0.2, "Grand": u64::MAX, "z": null, "a": [1, {"y": 1, "b": 2}],
    })
}

fn what_is_written_is_read_back(storage: impl Storage + Clone + 'static) -> Test {
    let engine = engine(storage.clone())?;
    // Le même événement fait avancer deux workflows.
    for name in ["Payee", "Relance", "Expediee"] {
        let contexts = engine.evaluate(event(name))?;
        let loaded = storage.load("C-1")?;
        assert_eq!(loaded.len(), 2);
        let touched = loaded
            .iter()
            .filter(|w| contexts.iter().any(|ctx| ctx.workflow.uuid == w.uuid));
        assert_eq!(content(touched), written(&contexts), "{name}");
    }
    let loaded = storage.load("C-1")?;
    let events: Vec<_> = loaded.iter().map(|w| w.events.len()).collect();
    assert_eq!(events.iter().sum::<usize>(), 5);
    let order = loaded.iter().find(|w| w.workflow_name == "Commande");
    let order = order.ok_or("Commande")?;
    assert_eq!(order.current_state(), "Livraison");
    assert_eq!(order.states.len(), 3);
    assert_eq!(order.extended_datas["Statut"], "partie");
    assert_eq!(order.extended_datas["Client"], "L'Été 日本 \u{0}");
    assert!(storage.load("autre")?.is_empty());
    Ok(())
}

fn a_replay_changes_nothing(storage: impl Storage + Clone + 'static) -> Test {
    let engine = engine(storage.clone())?;
    engine.evaluate(event("Payee"))?;
    let before = content(&storage.load("C-1")?);
    engine.evaluate(event("Payee"))?;
    assert_eq!(content(&storage.load("C-1")?), before);
    Ok(())
}

fn a_result_updates_its_action(storage: impl Storage + Clone + 'static) -> Test {
    let engine = engine(storage.clone())?;
    let contexts = engine.evaluate(event("Payee"))?;
    let ctx = contexts.iter().find(|ctx| !ctx.event.actions.is_empty());
    let ctx = ctx.ok_or("action")?;
    engine.evaluate(json!({
        "Name": "$_result", "ExternalId": "C-1", "WorkflowId": ctx.workflow.uuid.to_string(),
        "EventId": ctx.event.uuid.to_string(), "TaskId": ctx.event.actions[0].uuid.to_string(),
        "Status": "done",
    }))?;
    let loaded = storage.load("C-1")?;
    let order = loaded.iter().find(|w| w.uuid == ctx.workflow.uuid);
    let events = &order.ok_or("Commande")?.events;
    assert_eq!((events.len(), events[0].actions.len()), (1, 1));
    let result = events[0].actions[0].result_message.as_ref();
    assert_eq!(result.ok_or("résultat")?["Status"], "done");
    Ok(())
}

struct Broken;

impl Output for Broken {
    fn begin(&self) -> Result<Box<dyn Transaction + '_>, BoxError> {
        Ok(Box::new(Self))
    }
}

impl Transaction for Broken {
    fn write(&mut self, _: &RunContext) -> Result<(), BoxError> {
        Err("bus en panne".into())
    }

    fn commit(self: Box<Self>) -> Result<(), BoxError> {
        Ok(())
    }
}

fn a_failing_output_cancels_the_writes(storage: impl Storage + Clone + 'static) -> Test {
    let failing = engine(storage.clone())?.with_output(Broken);
    let error = failing.evaluate(event("Payee")).err();
    assert_eq!(error.map(|e| e.kind()), Some(ErrorKind::Output));
    assert!(storage.load("C-1")?.is_empty());
    // La base reste utilisable.
    engine(storage.clone())?.evaluate(event("Payee"))?;
    assert_eq!(storage.load("C-1")?.len(), 2);
    Ok(())
}

/// Un long historique dépasse une requête d'écriture.
fn long_workflow() -> Workflow {
    let mut workflow = Workflow::new("Long", 1, "L-1");
    let source = RunContext::new(
        workflow.clone(),
        urban_workflow::IncomingEvent::new("E", "L-1"),
        urban_workflow::Clock::system(),
    );
    for index in 0..1201 {
        let mut event = source.event.clone();
        event.uuid = uuid::Uuid::new_v4();
        event.name = format!("E{index}");
        workflow.events.push(event);
    }
    workflow
}

macro_rules! suite {
    ($database:ident, $feature:literal, $open:path) => {
        #[cfg(feature = $feature)]
        mod $database {
            use super::*;

            macro_rules! run {
                ($name:ident) => {
                    #[test]
                    fn $name() -> Test {
                        let Some(storage) = $open(stringify!($name))? else {
                            return Ok(());
                        };
                        storage.create_schema()?;
                        super::$name(storage)
                    }
                };
            }
            run!(what_is_written_is_read_back);
            run!(a_replay_changes_nothing);
            run!(a_result_updates_its_action);
            run!(a_failing_output_cancels_the_writes);

            #[test]
            fn workflows_are_saved_and_listed() -> Test {
                let Some(storage) = $open("workflows_are_saved_and_listed")? else {
                    return Ok(());
                };
                storage.create_schema()?;
                storage.create_schema()?;
                let mut old = long_workflow();
                old.creation_date = Moment::parse("2020-01-01T00:00:00Z");
                let mut recent = Workflow::new("Court", 2, "L-2");
                recent.creation_date = Moment::parse("2020-01-01T00:00:00.1Z");
                storage.save(&recent)?;
                storage.save(&old)?;
                storage.save(&old)?;
                let all = storage.workflows()?;
                assert_eq!(format!("{all:?}"), format!("{:?}", [&old, &recent]));
                let found = storage.workflow(recent.uuid)?;
                assert_eq!(found.map(|w| w.version), Some(2));
                assert!(storage.workflow(uuid::Uuid::new_v4())?.is_none());
                Ok(())
            }
        }
    };
}

suite!(sqlite, "sqlite", super::open_sqlite);
suite!(postgres, "postgres", super::open_postgres);

#[cfg(feature = "sqlite")]
fn open_sqlite(_: &str) -> Result<Option<urban_workflow::SqliteStorage>, BoxError> {
    Ok(Some(urban_workflow::SqliteStorage::in_memory()?))
}

#[cfg(feature = "sqlite")]
#[test]
fn a_sqlite_file_survives_its_storage() -> Test {
    let directory = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let path = directory.join(format!("{}.db", uuid::Uuid::new_v4()));
    let storage = urban_workflow::SqliteStorage::open(&path)?;
    // Sans tables, l'erreur est claire.
    let error = engine(storage.clone())?.evaluate(event("Payee")).err();
    let message = error.map(|e| e.to_string()).unwrap_or_default();
    assert!(message.contains("no such table"), "{message}");
    storage.create_schema()?;
    engine(storage)?.evaluate(event("Payee"))?;
    let reopened = urban_workflow::SqliteStorage::open(&path)?;
    assert_eq!(reopened.workflows()?.len(), 2);
    std::fs::remove_file(path)?;
    Ok(())
}

#[cfg(feature = "postgres")]
fn open_postgres(test: &str) -> Result<Option<urban_workflow::PostgresStorage>, BoxError> {
    use urban_workflow::postgres::{Client, NoTls};

    let Ok(url) = std::env::var("URBAN_WORKFLOW_TEST_POSTGRES") else {
        return Ok(None);
    };
    let mut client = Client::connect(&url, NoTls)?;
    client.batch_execute(&format!(
        "SET client_min_messages = warning;
         DROP SCHEMA IF EXISTS {test} CASCADE; CREATE SCHEMA {test};"
    ))?;
    let search_path = format!("SET application_name = {test}; SET search_path = {test}");
    let storage = urban_workflow::PostgresStorage::with_connector(move || {
        let mut client = Client::connect(&url, NoTls)?;
        client.batch_execute(&search_path)?;
        Ok(client)
    });
    Ok(Some(storage))
}

#[cfg(feature = "postgres")]
mod postgres_only {
    use std::time::Duration;

    use urban_workflow::{Locker, PostgresStorage};

    use super::*;

    #[test]
    fn a_key_is_held_across_connections() -> Test {
        let Some(storage) = open_postgres("a_key_is_held_across_connections")? else {
            return Ok(());
        };
        let locker = storage.locker().with_timeout(Duration::from_millis(50));
        let held = locker.lock(u32::MAX)?;
        assert!(locker.lock(1).is_ok());
        let refused = locker.lock(u32::MAX).err();
        assert_eq!(refused.map(|e| e.kind()), Some(ErrorKind::LockFailed));
        drop(held);
        assert!(locker.lock(u32::MAX).is_ok());
        Ok(())
    }

    /// Deux moteurs sans mémoire commune, comme deux processus : aucune
    /// évaluation ne part du même historique qu'une autre.
    #[test]
    fn two_engines_take_turns() -> Test {
        let Some(storage) = open_postgres("two_engines_take_turns")? else {
            return Ok(());
        };
        storage.create_schema()?;
        engine(storage.clone())?.evaluate(event("Payee"))?;
        let run = |number: usize| -> Result<Vec<usize>, BoxError> {
            let locker = storage.locker().with_timeout(Duration::from_secs(30));
            let engine = engine(storage.clone())?.with_locker(locker);
            let mut lengths = Vec::new();
            for index in 0..15 {
                let contexts = engine.evaluate(json!({
                    "Name": "Relance", "ExternalId": "C-1", "DedupKey": format!("{number}-{index}"),
                }))?;
                lengths.extend(contexts.iter().map(|ctx| ctx.workflow.events.len()));
            }
            Ok(lengths)
        };
        let results = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..2).map(|n| scope.spawn(move || run(n))).collect();
            let results = threads.into_iter().map(std::thread::ScopedJoinHandle::join);
            results.collect::<Vec<_>>()
        });
        let mut lengths = Vec::new();
        for result in results {
            lengths.extend(result.map_err(|_| "panique")??);
        }
        lengths.sort_unstable();
        assert_eq!(lengths, (2..=31).collect::<Vec<_>>());
        Ok(())
    }

    /// Le serveur coupe les connexions au repos : la suivante est neuve.
    #[test]
    fn a_lost_connection_is_replaced() -> Test {
        let test = "a_lost_connection_is_replaced";
        let Some(storage) = open_postgres(test)? else {
            return Ok(());
        };
        storage.create_schema()?;
        let url = std::env::var("URBAN_WORKFLOW_TEST_POSTGRES")?;
        let mut admin =
            urban_workflow::postgres::Client::connect(&url, urban_workflow::postgres::NoTls)?;
        let cut = admin.query(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = $1",
            &[&test],
        )?;
        assert_eq!(cut.len(), 1);
        assert!(storage.workflows()?.is_empty());
        Ok(())
    }

    #[test]
    fn a_wrong_address_is_refused_at_once() {
        let error = PostgresStorage::connect("host=127.0.0.1 port=1 user=x").err();
        assert_eq!(error.map(|e| e.kind()), Some(ErrorKind::Output));
    }
}
