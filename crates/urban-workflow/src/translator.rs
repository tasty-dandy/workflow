//! Construction des messages d'action.

use serde_json::json;

use crate::constants;
use crate::error::Result;
use crate::model::{PushedAction, ResultAction, RunContext};

/// Transforme une action collectée en message prêt à pousser.
pub trait ActionTranslator: Send + Sync {
    /// Construit le message de `action`.
    fn translate(&self, ctx: &RunContext, action: &ResultAction) -> Result<PushedAction>;
}

/// Message par défaut : identité de l'action, arguments résolus, identité du
/// workflow et de l'événement. Une action différée est enveloppée dans un
/// message `$_reminder`.
#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultActionTranslator;

impl ActionTranslator for DefaultActionTranslator {
    fn translate(&self, ctx: &RunContext, action: &ResultAction) -> Result<PushedAction> {
        let mut body = json!({
            "Uuid": action.uuid.to_string(),
            "Name": action.name,
            "Kind": action.kind,
            "PushedAt": ctx.clock.now().to_string(),
            "Arguments": action.resolve_arguments(ctx)?,
            "WorkflowId": ctx.workflow.uuid.to_string(),
            "ExternalId": ctx.workflow.external_id,
            "EventId": ctx.event.uuid.to_string(),
            "FromState": ctx.event.from_state,
            "ToState": ctx.event.to_state,
        });
        if action.delay > 0 {
            body = json!({
                "Uuid": action.uuid.to_string(),
                "Name": constants::PUSH_REMINDER,
                "Kind": constants::PUSH_ACTION,
                "Delay": action.delay,
                "Message": body,
            });
        }
        Ok(PushedAction {
            uuid: action.uuid,
            name: action.name.clone(),
            kind: action.kind.clone(),
            execute_message: Some(json!({"Header": {}, "Body": body})),
            result_message: None,
        })
    }
}
