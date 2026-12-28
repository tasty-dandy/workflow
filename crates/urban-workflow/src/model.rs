//! Modèles d'exécution : événements, instances de workflow, contexte.

use std::sync::Arc;

use indexmap::IndexMap;
use serde_json::{Map, Value as Json};
use uuid::Uuid;

use crate::config::Guard;
use crate::error::Result;
use crate::moment::{Clock, Moment};
use crate::value::ArgumentValue;

/// Données métier d'un objet : un objet JSON.
pub type Datas = Map<String, Json>;

/// Événement entrant, lu depuis un payload externe.
#[derive(Debug, Clone)]
pub struct IncomingEvent {
    /// Nom de l'événement (`Name`).
    pub name: String,
    /// Identité de l'événement ; tirée au hasard si l'émetteur n'en donne pas.
    pub uuid: Uuid,
    /// Identifiant du dossier métier concerné (`ExternalId`).
    pub external_id: String,
    /// Date de création chez l'émetteur.
    pub creation_date: Option<Moment>,
    /// Date fonctionnelle de l'événement.
    pub event_date: Option<Moment>,
    /// Date d'entrée dans le système, posée par le moteur. Une valeur
    /// envoyée par l'émetteur est ignorée.
    pub integration_date: Option<Moment>,
    /// Clé d'idempotence de l'émetteur (`DedupKey`), prioritaire sur `UNIQUE`.
    pub dedup_key: String,
    /// Vrai si `uuid` vient de l'émetteur : le repli anti-doublon ne se
    /// fie qu'à celui-là. À poser soi-même sur un événement construit à la
    /// main dont l'Uuid a un sens.
    pub uuid_from_payload: bool,
    /// Données métier.
    pub extended_datas: Datas,
}

impl IncomingEvent {
    /// Un événement nommé, sans donnée métier.
    pub fn new(name: impl Into<String>, external_id: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            uuid: Uuid::new_v4(),
            external_id: external_id.into(),
            creation_date: None,
            event_date: None,
            integration_date: None,
            dedup_key: String::new(),
            uuid_from_payload: false,
            extended_datas: Datas::new(),
        }
    }
}

/// Action matérialisée : un message prêt à pousser.
#[derive(Debug, Clone)]
pub struct PushedAction {
    /// Identité de l'action.
    pub uuid: Uuid,
    /// Nom de l'action.
    pub name: String,
    /// Nature ([`crate::constants::PUSH_ACTION`], …).
    pub kind: String,
    /// Message à exécuter : `{"Header": …, "Body": …}`.
    pub execute_message: Option<Json>,
    /// Résultat reçu par un événement `$_result`.
    pub result_message: Option<Json>,
}

/// Événement intégré dans l'historique d'un workflow.
#[derive(Debug, Clone)]
pub struct Event {
    /// Nom de l'événement.
    pub name: String,
    /// Uuid de l'événement entrant : c'est ce qui permet de refuser un rejeu.
    pub uuid: Uuid,
    /// Date d'ajout à l'historique.
    pub creation_date: Option<Moment>,
    /// Date fonctionnelle reprise de l'événement entrant.
    pub event_date: Option<Moment>,
    /// Date d'intégration reprise de l'événement entrant.
    pub integration_date: Option<Moment>,
    /// État du workflow avant l'événement.
    pub from_state: String,
    /// État du workflow après l'événement.
    pub to_state: String,
    /// Empreinte anti-doublon ; vide si aucune clé ne s'applique.
    pub dedup_hash: String,
    /// Actions produites par l'événement.
    pub actions: Vec<PushedAction>,
    /// Données métier.
    pub extended_datas: Datas,
}

impl Event {
    /// L'action `uuid` de cet événement.
    pub fn action(&self, uuid: Uuid) -> Option<&PushedAction> {
        self.actions.iter().find(|action| action.uuid == uuid)
    }
}

/// Instance d'état, créée à **chaque** `SWITCH`, même vers l'état courant.
#[derive(Debug, Clone)]
pub struct StateInstance {
    /// Nom de l'état.
    pub name: String,
    /// Identité de l'instance.
    pub uuid: Uuid,
    /// Date d'entrée dans l'état.
    pub creation_date: Option<Moment>,
    /// Événement entrant qui a créé l'instance.
    pub event_id: Option<Uuid>,
    /// Données métier de l'état.
    pub extended_datas: Datas,
}

/// Instance de workflow : son identité et son historique.
#[derive(Debug, Clone)]
pub struct Workflow {
    /// Nom du workflow (`NAME`).
    pub workflow_name: String,
    /// Version de la configuration qui l'a créé.
    pub version: u32,
    /// Identité de l'instance.
    pub uuid: Uuid,
    /// Identifiant du dossier métier.
    pub external_id: String,
    /// Rang de l'instance parmi celles du même dossier.
    pub concurrency: u32,
    /// Date de création.
    pub creation_date: Option<Moment>,
    /// Date du dernier événement intégré.
    pub last_update_date: Option<Moment>,
    /// Vrai si la création était `RECURSIVE`.
    pub recursive: bool,
    /// Historique des événements.
    pub events: Vec<Event>,
    /// Historique des instances d'état, dans l'ordre des `SWITCH`.
    pub states: Vec<StateInstance>,
    /// Données métier (données de l'événement créateur, puis `STORE`).
    pub extended_datas: Datas,
}

impl Workflow {
    /// Une instance neuve, sans historique.
    pub fn new(name: impl Into<String>, version: u32, external_id: impl Into<String>) -> Self {
        Self {
            workflow_name: name.into(),
            version,
            uuid: Uuid::new_v4(),
            external_id: external_id.into(),
            concurrency: 1,
            creation_date: None,
            last_update_date: None,
            recursive: false,
            events: Vec::new(),
            states: Vec::new(),
            extended_datas: Datas::new(),
        }
    }

    /// Le dernier événement intégré.
    pub fn last_event(&self) -> Option<&Event> {
        self.events.last()
    }

    /// L'état courant ; vide si aucun événement n'est intégré.
    pub fn current_state(&self) -> &str {
        self.events.last().map_or("", |event| &event.to_state)
    }

    /// L'événement `uuid` de l'historique.
    pub fn event(&self, uuid: Uuid) -> Option<&Event> {
        self.events.iter().find(|event| event.uuid == uuid)
    }
}

/// Action collectée pendant l'évaluation, avant d'être matérialisée. Ses
/// arguments ne sont résolus qu'à la construction du message.
#[derive(Debug, Clone)]
pub struct ResultAction {
    /// Identité de l'action.
    pub uuid: Uuid,
    /// Nom de l'action.
    pub name: String,
    /// Libellé de l'action.
    pub label: String,
    /// Délai avant exécution, en **minutes** (0 = immédiat).
    pub delay: u64,
    /// Nature de l'action.
    pub kind: String,
    /// Date de collecte.
    pub event_date: Moment,
    /// Arguments non résolus.
    pub arguments: IndexMap<String, ArgumentValue>,
}

impl ResultAction {
    /// Résout les arguments contre le contexte.
    pub fn resolve_arguments(&self, ctx: &RunContext) -> Result<Datas> {
        self.arguments
            .iter()
            .map(|(name, value)| Ok((name.clone(), value.resolve(ctx)?.into_json())))
            .collect()
    }
}

/// Contexte d'évaluation d'un événement sur un workflow : c'est l'objet que
/// reçoivent les règles métier, et sur lequel se résolvent les chemins `@…`.
#[derive(Debug, Clone)]
pub struct RunContext {
    /// Le workflow évalué.
    pub workflow: Workflow,
    /// L'événement entrant.
    pub incoming_event: IncomingEvent,
    /// L'événement d'historique correspondant.
    pub event: Event,
    /// Données libres de l'application, lisibles par `@Nom`.
    pub extended_datas: Datas,
    /// Actions collectées.
    pub actions: Vec<ResultAction>,
    /// Journal lisible des règles évaluées.
    pub functional_log: Vec<String>,
    /// Garde `WHEN` en cours d'évaluation (diagnostic).
    pub current_guard: Option<Arc<Guard>>,
    /// Instances d'état créées par cette évaluation, pas encore versées à
    /// l'historique : les règles de l'état cible voient déjà `@state`.
    pub pending_states: Vec<StateInstance>,
    /// Horloge du moteur.
    pub clock: Clock,
}

impl RunContext {
    /// Contexte d'évaluation de `incoming` sur `workflow`.
    pub fn new(workflow: Workflow, incoming: IncomingEvent, clock: Clock) -> Self {
        let event = Event {
            name: incoming.name.clone(),
            uuid: incoming.uuid,
            creation_date: Some(clock.now()),
            event_date: incoming.event_date,
            integration_date: incoming.integration_date,
            from_state: String::new(),
            to_state: String::new(),
            dedup_hash: String::new(),
            actions: Vec::new(),
            extended_datas: incoming.extended_datas.clone(),
        };
        Self {
            workflow,
            incoming_event: incoming,
            event,
            extended_datas: Datas::new(),
            actions: Vec::new(),
            functional_log: Vec::new(),
            current_guard: None,
            pending_states: Vec::new(),
            clock,
        }
    }

    /// L'instance la plus récente de l'état `name`.
    pub fn state_instance(&self, name: &str) -> Option<&StateInstance> {
        let mut instances = self.workflow.states.iter().chain(&self.pending_states);
        instances.rfind(|instance| instance.name == name)
    }
}
