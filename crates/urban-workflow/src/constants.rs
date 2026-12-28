//! Noms techniques réservés du moteur.

/// Nature des actions `STORE`.
pub const SET_VALUE_ACTION: &str = "$_update";
/// Nature des actions `EXECUTE`.
pub const PUSH_ACTION: &str = "$_push";
/// Enveloppe d'une action différée (`WAITING … BEFORE`).
pub const PUSH_REMINDER: &str = "$_reminder";
/// Événement technique : résultat d'une action poussée.
pub const RESULT_EVENT: &str = "$_result";
/// Événement technique : expiration d'un état (`EXPIRE AFTER`).
pub const EXPIRED_EVENT: &str = "__expired";
/// Action technique : annulation du rappel d'expiration.
pub const CANCEL_REMINDER_ACTION: &str = "__cancelReminderAction";
/// Propriété de `$_result` : événement qui portait l'action.
pub const EVENT_ID_PROPERTY: &str = "EventId";
/// Propriété de `$_result` : action dont c'est le résultat.
pub const TASK_ID_PROPERTY: &str = "TaskId";
/// Propriété restreignant un événement à un seul workflow.
pub const WORKFLOW_ID_PROPERTY: &str = "WorkflowId";
/// Clé d'idempotence facultative fournie par l'émetteur.
pub const DEDUP_KEY_PROPERTY: &str = "DedupKey";
