//! Comportements du moteur autour de l'évaluation : écriture, verrous,
//! rappels, résultats d'actions. L'évaluation elle-même est comparée à la
//! version Python par `apps/playground-web/tests/golden.rs`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value as Json, json};
use urban_workflow::constants::{EXPIRED_EVENT, PUSH_REMINDER, RESULT_EVENT};
use urban_workflow::{
    BoxError, Clock, Engine, ErrorKind, Locker, MemoryLocker, MemoryStorage, Moment, Output,
    Result, RunContext, Transaction, WorkflowLoader, WorkflowsConfig,
};

const SCRIPT: &str = "
NAME Dossier VERSION 1 CONCURENCY 2
DEFINE EVENT Ouvrir; DEFINE EVENT Avancer;
DEFINE ACTION Prevenir (TEXT qui);
INITIALIZE WORKFLOW ON EVENT Ouvrir SWITCH Attente
DEFINE STATE Attente
    ON ENTER STATE EXECUTE Prevenir(qui = @IncomingEvent.Qui)
    ON EVENT Avancer STORE (etape = 'deux') SWITCH Fini
    EXPIRE AFTER 2 DAY SWITCH Expire;
DEFINE STATE Fini;
DEFINE STATE Expire;
";

fn engine(script: &str) -> Result<(Engine, MemoryStorage)> {
    let storage = MemoryStorage::new();
    let configs = WorkflowsConfig::new().with(WorkflowLoader::new().load(script)?)?;
    Ok((Engine::new(configs, storage.clone()), storage))
}

fn event(name: &str) -> Json {
    json!({"Name": name, "ExternalId": "D-1", "Qui": "Ana"})
}

/// Corps du message de la nième action poussée.
fn body(storage: &MemoryStorage, index: usize) -> Json {
    let message = storage.actions()[index].execute_message.clone();
    message.unwrap_or_default()["Body"].clone()
}

#[test]
fn concurrency_limits_the_number_of_instances() -> Result<()> {
    let (engine, storage) = engine(SCRIPT)?;
    for _ in 0..3 {
        engine.evaluate(event("Ouvrir"))?;
    }
    let instances: Vec<_> = storage.workflows().iter().map(|w| w.concurrency).collect();
    assert_eq!(instances, [1, 2]);
    Ok(())
}

#[test]
fn an_event_is_integrated_once() -> Result<()> {
    let (engine, storage) = engine(SCRIPT)?;
    let mut open = event("Ouvrir");
    open["Uuid"] = json!("11111111-1111-4111-8111-111111111111");
    assert_eq!(engine.evaluate(open.clone())?.len(), 1);
    assert!(engine.evaluate(open)?.is_empty());
    assert_eq!(storage.workflows().len(), 1);
    Ok(())
}

#[test]
fn actions_carry_their_context_and_store_updates_the_workflow() -> Result<()> {
    let (engine, storage) = engine(SCRIPT)?;
    let now = Moment::parse("2026-01-02T03:04:05Z").unwrap_or_else(Moment::now);
    let engine = engine.with_clock(Clock::fixed(now));
    engine.evaluate(event("Ouvrir"))?;
    engine.evaluate(event("Avancer"))?;

    let sent = body(&storage, 0);
    assert_eq!(sent["Name"], "Prevenir");
    assert_eq!(sent["Arguments"], json!({"qui": "Ana"}));
    assert_eq!(sent["PushedAt"], now.to_string());
    let workflow = &storage.workflows()[0];
    assert_eq!(sent["WorkflowId"], workflow.uuid.to_string());
    assert_eq!(workflow.current_state(), "Fini");
    assert_eq!(workflow.extended_datas["etape"], "deux");
    Ok(())
}

#[test]
fn expiration_is_a_reminder_that_comes_back_as_an_event() -> Result<()> {
    let (engine, storage) = engine(SCRIPT)?;
    engine.evaluate(event("Ouvrir"))?;
    let reminder = body(&storage, 1);
    assert_eq!(reminder["Name"], PUSH_REMINDER);
    assert_eq!(reminder["Delay"], 2 * 24 * 60);
    assert_eq!(reminder["Message"]["Name"], EXPIRED_EVENT);

    let mut expired = event(EXPIRED_EVENT);
    expired["WorkflowId"] = json!(storage.workflows()[0].uuid.to_string());
    // Rappel périmé : le dossier a changé d'état depuis.
    expired["CurrentState"] = json!("Fini");
    engine.evaluate(expired.clone())?;
    assert_eq!(storage.workflows()[0].current_state(), "Attente");

    expired["CurrentState"] = json!("Attente");
    engine.evaluate(expired)?;
    assert_eq!(storage.workflows()[0].current_state(), "Expire");
    Ok(())
}

#[test]
fn a_result_is_attached_to_its_action() -> Result<()> {
    let (engine, storage) = engine(SCRIPT)?;
    engine.evaluate(event("Ouvrir"))?;
    let origin = storage.workflows()[0].events[0].clone();
    let mut result = event(RESULT_EVENT);
    result["EventId"] = json!(origin.uuid.to_string());
    result["TaskId"] = json!(origin.actions[0].uuid.to_string());
    result["Status"] = json!("done");
    engine.evaluate(result.clone())?;

    let workflow = &storage.workflows()[0];
    assert_eq!(
        workflow.events.len(),
        1,
        "un résultat n'entre pas dans l'historique"
    );
    let message = workflow.events[0].actions[0].result_message.clone();
    assert_eq!(message.unwrap_or_default()["Status"], "done");

    result["TaskId"] = json!("illisible");
    let kind = engine.evaluate(result).map_err(|error| error.kind());
    assert_eq!(kind.err(), Some(ErrorKind::InvalidIncomingEventFormat));
    Ok(())
}

/// Sortie qui note ce qu'elle a validé, et refuse d'écrire sur demande.
#[derive(Clone, Default)]
struct Bus {
    broken: bool,
    committed: Arc<Mutex<Vec<String>>>,
}

struct Sending<'a>(&'a Bus, Vec<String>);

impl Output for Bus {
    fn begin(&self) -> Result<Box<dyn Transaction + '_>, BoxError> {
        Ok(Box::new(Sending(self, Vec::new())))
    }
}

impl Transaction for Sending<'_> {
    fn write(&mut self, ctx: &RunContext) -> Result<(), BoxError> {
        if self.0.broken {
            return Err("bus indisponible".into());
        }
        self.1
            .extend(ctx.event.actions.iter().map(|a| a.name.clone()));
        Ok(())
    }

    fn commit(self: Box<Self>) -> Result<(), BoxError> {
        self.0
            .committed
            .lock()
            .map_err(|e| e.to_string())?
            .extend(self.1);
        Ok(())
    }
}

#[test]
fn outputs_receive_the_actions() -> Result<()> {
    let bus = Bus::default();
    let (engine, _) = engine(SCRIPT)?;
    engine.with_output(bus.clone()).evaluate(event("Ouvrir"))?;
    let sent = bus.committed.lock().map(|sent| sent.clone());
    assert_eq!(sent.unwrap_or_default()[0], "Prevenir");
    Ok(())
}

#[test]
fn nothing_is_written_when_an_output_fails() -> Result<()> {
    let bus = Bus {
        broken: true,
        ..Bus::default()
    };
    let (engine, storage) = engine(SCRIPT)?;
    let kind = engine
        .with_output(bus)
        .evaluate(event("Ouvrir"))
        .map_err(|e| e.kind());
    assert_eq!(kind.err(), Some(ErrorKind::Output));
    assert!(storage.workflows().is_empty());
    assert!(storage.actions().is_empty());
    Ok(())
}

/// Verrou partagé avec le test, pour l'occuper.
struct Shared(Arc<MemoryLocker>);

impl Locker for Shared {
    fn lock(&self, key: u32) -> Result<Box<dyn urban_workflow::LockGuard + '_>> {
        self.0.lock(key)
    }
}

#[test]
fn a_busy_case_is_refused_after_the_timeout() -> Result<()> {
    let locker = Arc::new(MemoryLocker::new(Duration::from_millis(10)));
    let (engine, storage) = engine(SCRIPT)?;
    let engine = engine.with_locker(Shared(locker.clone()));
    let guard = locker.lock(crc32fast::hash(b"D-1"))?;
    let kind = engine
        .evaluate(event("Ouvrir"))
        .map_err(|error| error.kind());
    assert_eq!(kind.err(), Some(ErrorKind::LockFailed));
    assert!(storage.workflows().is_empty());
    drop(guard);
    engine.evaluate(event("Ouvrir"))?;
    assert_eq!(storage.workflows().len(), 1);
    Ok(())
}

#[test]
fn concurrent_events_on_a_case_are_serialized() -> Result<()> {
    let (engine, storage) = engine(&SCRIPT.replace("CONCURENCY 2", "CONCURENCY 1"))?;
    let created = std::thread::scope(|scope| {
        let evaluate = || engine.evaluate(event("Ouvrir")).is_ok();
        let threads: Vec<_> = (0..8).map(|_| scope.spawn(evaluate)).collect();
        threads
            .into_iter()
            .all(|thread| thread.join().unwrap_or(false))
    });
    assert!(created);
    assert_eq!(storage.workflows().len(), 1);
    Ok(())
}

#[test]
fn quoted_keys_keep_their_spaces() -> Result<()> {
    // La version Python retire les espaces de la clé : écart assumé.
    let script = SCRIPT.replace("@IncomingEvent.Qui", "@IncomingEvent.Client['nom complet']");
    let (engine, storage) = engine(&script)?;
    let mut open = event("Ouvrir");
    open["Client"] = json!({"nom complet": "Ana B."});
    engine.evaluate(open)?;
    assert_eq!(body(&storage, 0)["Arguments"]["qui"], "Ana B.");
    Ok(())
}
