//! Le moteur : évalue un événement sur les workflows existants du dossier et
//! sur ceux qu'il peut créer, puis écrit le résultat d'un bloc.

use std::sync::Arc;

use serde_json::Value as Json;
use uuid::Uuid;

use crate::config::{
    Guard, RuleConfig, StateConfig, TransitionConfig, WorkflowConfig, WorkflowsConfig,
};
use crate::constants;
use crate::document::{event_document, parse_incoming_event};
use crate::error::{BoxError, Error, ErrorKind, Result};
use crate::lock::{Locker, MemoryLocker};
use crate::model::{Datas, IncomingEvent, RunContext, StateInstance, Workflow};
use crate::moment::Clock;
use crate::schema::{base_event_schema, dedup_hash};
use crate::storage::{Output, Storage};
use crate::text;
use crate::translator::{ActionTranslator, DefaultActionTranslator};

type LockKey = Box<dyn Fn(&IncomingEvent) -> String + Send + Sync>;
type ContextInitializer = Box<dyn Fn(&mut RunContext) + Send + Sync>;

/// Moteur de workflows.
///
/// ```
/// use serde_json::json;
/// use urban_workflow::{Engine, MemoryStorage, WorkflowLoader, WorkflowsConfig};
///
/// let config = WorkflowLoader::new().load(
///     "NAME Commande
///      DEFINE EVENT Payee;
///      DEFINE EVENT Expediee;
///      INITIALIZE WORKFLOW ON EVENT Payee SWITCH EnPreparation
///      DEFINE STATE EnPreparation ON EVENT Expediee SWITCH Livraison;
///      DEFINE STATE Livraison;",
/// )?;
/// let storage = MemoryStorage::new();
/// let engine = Engine::new(WorkflowsConfig::new().with(config)?, storage.clone());
///
/// engine.evaluate(json!({"Name": "Payee", "ExternalId": "C-1"}))?;
/// engine.evaluate(json!({"Name": "Expediee", "ExternalId": "C-1"}))?;
/// assert_eq!(storage.workflows()[0].current_state(), "Livraison");
/// # Ok::<(), urban_workflow::Error>(())
/// ```
pub struct Engine {
    configs: WorkflowsConfig,
    storage: Box<dyn Storage>,
    outputs: Vec<Box<dyn Output>>,
    translator: Box<dyn ActionTranslator>,
    locker: Box<dyn Locker>,
    clock: Clock,
    lock_key: LockKey,
    context_initializer: ContextInitializer,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("configs", &self.configs)
            .finish_non_exhaustive()
    }
}

/// Résultat du contrôle d'un `SWITCH` : une fois dans l'état cible,
/// l'événement courant doit y trouver une route.
enum Route<'a> {
    /// L'état ne gère pas cet événement : rien de plus à faire.
    Unhandled,
    /// La première branche qui passe.
    Branch(&'a TransitionConfig),
    /// L'état le gère, mais aucune branche ne passe : le `SWITCH` est ignoré.
    DeadEnd,
}

fn output_error(source: BoxError) -> Error {
    Error::new(ErrorKind::Output, format!("output failed: {source}")).with_source(source)
}

impl Engine {
    /// Un moteur qui relit et écrit les workflows dans `storage`.
    pub fn new(configs: WorkflowsConfig, storage: impl Storage + 'static) -> Self {
        Self {
            configs,
            storage: Box::new(storage),
            outputs: Vec::new(),
            translator: Box::new(DefaultActionTranslator),
            locker: Box::new(MemoryLocker::default()),
            clock: Clock::system(),
            lock_key: Box::new(|event| event.external_id.clone()),
            context_initializer: Box::new(|_| {}),
        }
    }

    /// Ajoute une sortie (bus de messages…). Toutes les sorties écrivent
    /// avant la première validation ; le stockage est validé en premier.
    #[must_use]
    pub fn with_output(mut self, output: impl Output + 'static) -> Self {
        self.outputs.push(Box::new(output));
        self
    }

    /// Remplace la construction des messages d'action.
    #[must_use]
    pub fn with_translator(mut self, translator: impl ActionTranslator + 'static) -> Self {
        self.translator = Box::new(translator);
        self
    }

    /// Remplace le verrou par dossier.
    #[must_use]
    pub fn with_locker(mut self, locker: impl Locker + 'static) -> Self {
        self.locker = Box::new(locker);
        self
    }

    /// Remplace l'horloge.
    #[must_use]
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// Remplace la clé de verrouillage (l'`ExternalId` par défaut).
    #[must_use]
    pub fn with_lock_key(
        mut self,
        key: impl Fn(&IncomingEvent) -> String + Send + Sync + 'static,
    ) -> Self {
        self.lock_key = Box::new(key);
        self
    }

    /// Complète chaque contexte avant son évaluation, par exemple avec des
    /// données lues par `@Nom`.
    #[must_use]
    pub fn with_context_initializer(
        mut self,
        initializer: impl Fn(&mut RunContext) + Send + Sync + 'static,
    ) -> Self {
        self.context_initializer = Box::new(initializer);
        self
    }

    /// Les configurations chargées.
    pub fn configs(&self) -> &WorkflowsConfig {
        &self.configs
    }

    /// Évalue un événement reçu en JSON ; retourne les contextes concernés.
    pub fn evaluate(&self, payload: Json) -> Result<Vec<RunContext>> {
        self.evaluate_event(parse_incoming_event(payload)?)
    }

    /// Évalue un événement. En cas d'erreur, rien n'est écrit.
    pub fn evaluate_event(&self, mut event: IncomingEvent) -> Result<Vec<RunContext>> {
        let key = crc32fast::hash((self.lock_key)(&event).as_bytes());
        let _guard = self.locker.lock(key)?;

        // Posée avant la validation : le document validé la porte déjà.
        event
            .integration_date
            .get_or_insert_with(|| self.clock.now());

        let workflows = self.load(&event)?;
        let mut contexts = self.evaluate_existing(&event, &workflows)?;
        let created = self.evaluate_creations(&event, &workflows, &contexts)?;
        contexts.extend(created);
        for ctx in &mut contexts {
            self.integrate(ctx)?;
        }
        if !contexts.is_empty() {
            self.write(&contexts).map_err(output_error)?;
        }
        Ok(contexts)
    }

    fn load(&self, event: &IncomingEvent) -> Result<Vec<Workflow>> {
        let mut workflows = self
            .storage
            .load(&event.external_id)
            .map_err(output_error)?;
        // Un événement portant WorkflowId ne concerne que ce workflow.
        let target = event.extended_datas.get(constants::WORKFLOW_ID_PROPERTY);
        if let Some(target) = target.filter(|target| !target.is_null()) {
            let target = text::display(target).to_lowercase();
            workflows.retain(|workflow| workflow.uuid.to_string() == target);
        }
        Ok(workflows)
    }

    fn context(&self, workflow: Workflow, event: &IncomingEvent) -> RunContext {
        let mut ctx = RunContext::new(workflow, event.clone(), self.clock.clone());
        (self.context_initializer)(&mut ctx);
        ctx
    }

    // ----- workflows existants -----

    fn evaluate_existing(
        &self,
        event: &IncomingEvent,
        workflows: &[Workflow],
    ) -> Result<Vec<RunContext>> {
        let mut contexts = Vec::new();
        for workflow in workflows {
            // Un événement ne s'intègre pas deux fois.
            if workflow.event(event.uuid).is_some() {
                continue;
            }
            let config = self
                .configs
                .get(&workflow.workflow_name, workflow.version)?;
            if !config.events.contains_key(&event.name) {
                continue;
            }
            let hash = gate(config, event)?;
            if already_integrated(workflow, event, &hash) {
                continue;
            }
            let mut ctx = self.context(workflow.clone(), event);
            ctx.event.dedup_hash = hash;
            ctx.event.from_state = workflow.current_state().to_owned();
            ctx.event.to_state.clone_from(&ctx.event.from_state);
            evaluate_transitions(config, &mut ctx)?;
            contexts.push(ctx);
        }
        Ok(contexts)
    }

    // ----- créations -----

    fn evaluate_creations(
        &self,
        event: &IncomingEvent,
        workflows: &[Workflow],
        existing: &[RunContext],
    ) -> Result<Vec<RunContext>> {
        let mut created = Vec::new();
        for config in self.configs.matching(event) {
            if !config.initializers.contains_key(&event.name) {
                continue;
            }
            let hash = gate(config, event)?;
            let replayed = workflows
                .iter()
                .filter(|workflow| workflow.workflow_name == config.name)
                .any(|workflow| already_integrated(workflow, event, &hash));
            if replayed {
                continue;
            }
            let Some((mut ctx, route)) = self.create(config, event)? else {
                continue;
            };
            ctx.event.dedup_hash = hash;

            let siblings = existing
                .iter()
                .filter(|sibling| sibling.workflow.workflow_name == config.name);
            if let Some(last) = siblings.map(|sibling| sibling.workflow.concurrency).max() {
                if last >= config.concurrency {
                    continue;
                }
                ctx.workflow.concurrency = last + 1;
            }

            let state = config.state(&ctx.event.to_state)?;
            collect(&state.enter_rules, &mut ctx)?;
            if ctx.workflow.recursive
                && let Route::Branch(transition) = route
            {
                // Route déjà trouvée : ses gardes ne sont pas réévaluées.
                let target = config.state(&transition.target_state)?;
                let instance = instance(&ctx, target);
                follow(state, transition, target, instance, &mut ctx)?;
            }
            created.push(ctx);
        }
        Ok(created)
    }

    /// Contexte du workflow à créer, avec la route de l'événement dans son
    /// état initial ; `None` si aucune création n'a lieu.
    fn create<'c>(
        &self,
        config: &'c WorkflowConfig,
        event: &IncomingEvent,
    ) -> Result<Option<(RunContext, Route<'c>)>> {
        let Some(initializer) = config.initializers.get(&event.name) else {
            return Ok(None);
        };
        let mut workflow = Workflow::new(&config.name, config.version, &event.external_id);
        workflow.creation_date = Some(self.clock.now());
        workflow.last_update_date = workflow.creation_date;
        workflow.recursive = initializer.recursive;
        workflow.extended_datas.clone_from(&event.extended_datas);
        let mut ctx = self.context(workflow, event);
        if !evaluate(initializer.guard.as_ref(), &mut ctx)? {
            return Ok(None);
        }
        let target = config.state(&initializer.target_state)?;
        let entered = instance(&ctx, target);
        ctx.pending_states.push(entered);
        ctx.event.from_state.clone_from(&target.name);
        ctx.event.to_state.clone_from(&target.name);
        Ok(match find_route(target, &mut ctx)? {
            Route::DeadEnd => None,
            route => Some((ctx, route)),
        })
    }

    // ----- intégration et écriture -----

    /// Verse l'événement à l'historique, construit les messages des actions,
    /// puis applique les `STORE`.
    fn integrate(&self, ctx: &mut RunContext) -> Result<()> {
        let is_result = ctx.event.name == constants::RESULT_EVENT;
        if is_result {
            attach_result(ctx)?;
        } else {
            ctx.workflow.events.push(ctx.event.clone());
            ctx.workflow.states.append(&mut ctx.pending_states);
        }
        ctx.workflow.last_update_date = Some(self.clock.now());

        let pushed = ctx
            .actions
            .iter()
            .map(|action| self.translator.translate(ctx, action))
            .collect::<Result<Vec<_>>>()?;
        if !is_result && let Some(event) = ctx.workflow.events.last_mut() {
            event.actions.clone_from(&pushed);
        }
        ctx.event.actions = pushed;

        let mut stored = Datas::new();
        for action in &ctx.actions {
            if action.kind == constants::SET_VALUE_ACTION {
                let mut arguments = action.resolve_arguments(ctx)?;
                let key = arguments.get("key").map(text::display);
                if let Some((key, value)) = key.zip(arguments.shift_remove("value")) {
                    stored.insert(key, value);
                }
            }
        }
        ctx.workflow.extended_datas.extend(stored);
        Ok(())
    }

    fn write(&self, contexts: &[RunContext]) -> Result<(), BoxError> {
        let mut transactions = vec![self.storage.begin()?];
        for output in &self.outputs {
            transactions.push(output.begin()?);
        }
        for transaction in &mut transactions {
            for ctx in contexts {
                transaction.write(ctx)?;
            }
        }
        transactions.into_iter().try_for_each(|t| t.commit())
    }
}

/// Valide l'événement contre son schéma et calcule son empreinte
/// anti-doublon, vide si rien ne permet de l'identifier.
///
/// L'empreinte porte, au premier choix possible, sur : `DedupKey` ; les
/// propriétés `UNIQUE` ; l'`Uuid` de l'émetteur ; le nom, la date et le
/// dossier. Sans date, deux événements de même nom ne sont pas présumés
/// identiques : mieux vaut un doublon qu'un événement perdu.
fn gate(config: &WorkflowConfig, event: &IncomingEvent) -> Result<String> {
    let Some(declared) = config.events.get(&event.name) else {
        return Ok(String::new());
    };
    let document = event_document(event);
    if let Some(schema) = &declared.schema {
        let document = Json::Object(document.clone());
        base_event_schema().validate(&document)?;
        schema.validate(&document)?;
    }
    let keys: Vec<&str> = if !event.dedup_key.is_empty() {
        vec![constants::DEDUP_KEY_PROPERTY]
    } else if !declared.dedup_keys.is_empty() {
        declared.dedup_keys.iter().map(String::as_str).collect()
    } else if event.uuid_from_payload {
        vec!["Uuid"]
    } else if event.event_date.is_none() {
        return Ok(String::new());
    } else if event.external_id.is_empty() {
        vec!["Name", "EventDate"]
    } else {
        vec!["Name", "EventDate", "ExternalId"]
    };
    Ok(dedup_hash(&keys, &document))
}

fn already_integrated(workflow: &Workflow, event: &IncomingEvent, hash: &str) -> bool {
    workflow.event(event.uuid).is_some()
        || (!hash.is_empty() && workflow.events.iter().any(|e| e.dedup_hash == hash))
}

fn evaluate(guard: Option<&Arc<Guard>>, ctx: &mut RunContext) -> Result<bool> {
    let Some(guard) = guard else {
        return Ok(true);
    };
    ctx.current_guard = Some(guard.clone());
    let result = guard.condition.evaluate(ctx);
    ctx.current_guard = None;
    result
}

fn instance(ctx: &RunContext, state: &StateConfig) -> StateInstance {
    StateInstance {
        name: state.name.clone(),
        uuid: Uuid::new_v4(),
        creation_date: Some(ctx.clock.now()),
        event_id: Some(ctx.incoming_event.uuid),
        extended_datas: Datas::new(),
    }
}

/// Cherche la route de l'événement dans `state`, sans aller voir plus loin :
/// une boucle sur le même état ne finirait pas. Les gardes peuvent donc être
/// évaluées plusieurs fois ; elles doivent rester sans effet de bord.
fn find_route<'c>(state: &'c StateConfig, ctx: &mut RunContext) -> Result<Route<'c>> {
    let Some(handler) = state.events.get(&ctx.incoming_event.name) else {
        return Ok(Route::Unhandled);
    };
    for transition in &handler.transitions {
        if evaluate(transition.guard.as_ref(), ctx)? {
            return Ok(Route::Branch(transition));
        }
    }
    let event = &ctx.incoming_event.name;
    let message = format!(
        "SWITCH {0} ignored: no route for {event} in {0}",
        state.name
    );
    ctx.functional_log.push(message);
    Ok(Route::DeadEnd)
}

fn evaluate_transitions(config: &WorkflowConfig, ctx: &mut RunContext) -> Result<()> {
    let state = config.state(&ctx.event.from_state)?;
    let Some(handler) = state.events.get(&ctx.incoming_event.name) else {
        return Ok(());
    };
    for transition in &handler.transitions {
        if !evaluate(transition.guard.as_ref(), ctx)? {
            continue;
        }
        let target = config.state(&transition.target_state)?;
        // Les gardes de l'état cible voient déjà son instance ; les règles
        // de sortie, elles, lisent encore celle de l'état quitté.
        let entered = instance(ctx, target);
        ctx.pending_states.push(entered.clone());
        let route = find_route(target, ctx)?;
        ctx.pending_states.pop();
        if !matches!(route, Route::DeadEnd) {
            return follow(state, transition, target, entered, ctx);
        }
    }
    Ok(())
}

/// Actions de la branche, sortie de l'état, puis entrée dans le suivant.
fn follow(
    state: &StateConfig,
    transition: &TransitionConfig,
    target: &StateConfig,
    entered: StateInstance,
    ctx: &mut RunContext,
) -> Result<()> {
    collect(&transition.rules, ctx)?;
    collect(&state.exit_rules, ctx)?;
    ctx.event.to_state.clone_from(&target.name);
    ctx.pending_states.push(entered);
    collect(&target.enter_rules, ctx)
}

fn collect(rules: &[RuleConfig], ctx: &mut RunContext) -> Result<()> {
    for rule in rules {
        if evaluate(rule.guard.as_ref(), ctx)? {
            let actions: Vec<_> = rule.actions.iter().map(|a| a.collect(ctx)).collect();
            ctx.actions.extend(actions);
        }
    }
    Ok(())
}

/// `$_result` ne rejoint pas l'historique : il pose le message de résultat
/// sur l'action d'origine, si elle existe.
fn attach_result(ctx: &mut RunContext) -> Result<()> {
    let incoming = &ctx.incoming_event;
    let identifier = |property: &str| {
        let value = incoming
            .extended_datas
            .get(property)
            .filter(|v| !v.is_null());
        value
            .map(|value| {
                Uuid::parse_str(&text::display(value)).map_err(|_| {
                    Error::new(
                        ErrorKind::InvalidIncomingEventFormat,
                        format!("Invalid format: {property} is not a UUID: {value}"),
                    )
                })
            })
            .transpose()
    };
    let event_id = identifier(constants::EVENT_ID_PROPERTY)?;
    let task_id = identifier(constants::TASK_ID_PROPERTY)?;
    let date = |date: Option<crate::Moment>| date.map_or(Json::Null, |d| d.to_string().into());
    let mut body = Datas::new();
    body.insert("CreationDate".into(), date(incoming.creation_date));
    body.insert("EventDate".into(), date(incoming.event_date));
    body.extend(incoming.extended_datas.clone());

    let Some((event_id, task_id)) = event_id.zip(task_id) else {
        return Ok(());
    };
    let mut events = ctx.workflow.events.iter_mut();
    let event = events.find(|event| event.uuid == event_id);
    let action = event.and_then(|event| event.actions.iter_mut().find(|a| a.uuid == task_id));
    if let Some(action) = action {
        action.result_message = Some(body.into());
    }
    Ok(())
}
