//! Documents JSON « format fil » : lecture d'un événement entrant, et forme
//! des objets que voient les schémas, les chemins `@…` et les scripts.

use indexmap::IndexMap;
use serde_json::{Map, Value as Json, json};
use uuid::Uuid;

use crate::error::{Error, ErrorKind, Result};
use crate::model::{IncomingEvent, RunContext};
use crate::moment::Moment;
use crate::text;
use crate::value::Args;

/// Lit un événement entrant dans un objet JSON.
///
/// Les propriétés du socle (`Name`, `Uuid`, `ExternalId`, `CreationDate`,
/// `EventDate`, `DedupKey`) alimentent les champs typés ; une valeur `null`
/// vaut absence. `IntegrationDate` est ignorée : seul le moteur la pose. Le
/// reste forme les données métier.
pub fn parse_incoming_event(payload: Json) -> Result<IncomingEvent> {
    let invalid = |detail: String| {
        Error::new(
            ErrorKind::InvalidIncomingEventFormat,
            format!("Invalid format: {detail}"),
        )
    };
    let Json::Object(payload) = payload else {
        return Err(invalid(
            "incoming event payload must be a JSON object".into(),
        ));
    };
    let date = |key: &str, value: &Json| {
        value
            .as_str()
            .and_then(|text| Moment::parse(text.trim()))
            .ok_or_else(|| invalid(format!("{key} is not an ISO 8601 date: {value}")))
    };

    let mut event = IncomingEvent::new("", "");
    for (key, value) in payload {
        let known = matches!(
            key.as_str(),
            "Name" | "Uuid" | "ExternalId" | "CreationDate" | "EventDate" | "DedupKey"
        );
        if key == "IntegrationDate" || (known && value.is_null()) {
            continue;
        }
        match key.as_str() {
            "Name" => event.name = text::display(&value),
            "ExternalId" => event.external_id = text::display(&value),
            "DedupKey" => event.dedup_key = text::display(&value),
            "CreationDate" => event.creation_date = Some(date(&key, &value)?),
            "EventDate" => event.event_date = Some(date(&key, &value)?),
            "Uuid" => {
                event.uuid = value
                    .as_str()
                    .and_then(|text| Uuid::parse_str(text).ok())
                    .ok_or_else(|| invalid(format!("Uuid is not a UUID: {value}")))?;
                event.uuid_from_payload = true;
            }
            _ => {
                event.extended_datas.insert(key, value);
            }
        }
    }
    Ok(event)
}

fn insert_date(document: &mut Map<String, Json>, key: &str, date: Option<Moment>) {
    if let Some(date) = date {
        document.insert(key.into(), date.to_string().into());
    }
}

/// Document d'un événement entrant : socle et données métier. C'est lui que
/// valident les schémas et que lit `@IncomingEvent`.
pub fn event_document(event: &IncomingEvent) -> Map<String, Json> {
    let mut document = event.extended_datas.clone();
    document.insert("Name".into(), event.name.clone().into());
    document.insert("Uuid".into(), event.uuid.to_string().into());
    document.insert("ExternalId".into(), event.external_id.clone().into());
    insert_date(&mut document, "CreationDate", event.creation_date);
    insert_date(&mut document, "EventDate", event.event_date);
    insert_date(&mut document, "IntegrationDate", event.integration_date);
    if !event.dedup_key.is_empty() {
        document.insert("DedupKey".into(), event.dedup_key.clone().into());
    }
    document
}

/// Document de l'instance la plus récente de l'état `name`. Sans instance
/// (workflow antérieur à leur suivi), seul le nom est connu.
pub(crate) fn state_document(ctx: &RunContext, name: &str) -> Map<String, Json> {
    let instance = ctx.state_instance(name);
    let mut document = instance.map_or_else(Map::new, |i| i.extended_datas.clone());
    document.insert("Name".into(), name.into());
    if let Some(instance) = instance {
        document.insert("Uuid".into(), instance.uuid.to_string().into());
        insert_date(&mut document, "CreationDate", instance.creation_date);
        if let Some(event_id) = instance.event_id {
            document.insert("EventId".into(), event_id.to_string().into());
        }
    }
    document
}

/// Fabrique du document d'entrée d'un script de transformation, liée au bloc
/// qui utilise le script.
///
/// Le document porte les mêmes objets que les chemins du DSL :
/// `IncomingEvent`, `state` (nul hors d'un `DEFINE STATE`), `Workflow`,
/// `constants`, `params` et `now`.
#[derive(Debug, Clone, Default)]
pub struct DocumentSource {
    /// État du bloc appelant ; vide hors d'un `DEFINE STATE`.
    pub state: String,
    /// Constantes du workflow (`DEFINE CONST`).
    pub constants: IndexMap<String, Json>,
}

impl DocumentSource {
    /// Construit le document pour un contexte et des paramètres donnés.
    pub fn build(&self, ctx: &RunContext, params: &Args) -> Json {
        let state = if self.state.is_empty() {
            Json::Null
        } else {
            state_document(ctx, &self.state).into()
        };
        let mut workflow = ctx.workflow.extended_datas.clone();
        for (key, value) in [
            ("Uuid", Json::from(ctx.workflow.uuid.to_string())),
            ("ExternalId", ctx.workflow.external_id.clone().into()),
            ("CurrentState", ctx.workflow.current_state().into()),
            ("WorkflowName", ctx.workflow.workflow_name.clone().into()),
            ("Version", ctx.workflow.version.into()),
        ] {
            workflow.insert(key.into(), value);
        }
        json!({
            "IncomingEvent": event_document(&ctx.incoming_event),
            "state": state,
            "Workflow": workflow,
            "constants": self.constants,
            "params": params.to_json(),
            "now": ctx.clock.now().to_string(),
        })
    }
}
