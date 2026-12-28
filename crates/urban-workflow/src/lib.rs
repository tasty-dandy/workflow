//! Moteur de workflows événementiels décrits par un langage dédié.
//!
//! Un workflow est une machine à états écrite dans un script : les
//! événements qu'il écoute, les règles qui gardent ses transitions et les
//! actions qu'il pousse. Le moteur reçoit des événements JSON, fait avancer
//! les workflows du dossier concerné et produit les messages d'action.
//!
//! - [`WorkflowLoader`] compile les scripts, avec les règles
//!   ([`RuleRegistry`]), les schémas ([`SchemaRegistry`]) et les scripts
//!   ([`ScriptRegistry`]) de l'application ;
//! - [`Engine`] évalue les événements ;
//! - [`Storage`] et [`Output`] branchent la persistance et les bus.
//!
//! ```
#![doc = include_str!("../examples/quickstart.rs")]
//! ```

mod artifact;
mod config;
pub mod constants;
mod document;
pub mod dsl;
mod engine;
mod error;
mod io;
#[cfg(feature = "jslt")]
mod jslt;
mod lock;
mod model;
mod moment;
mod registry;
mod schema;
mod script;
#[cfg(any(feature = "postgres", feature = "sqlite"))]
mod sql;
mod storage;
#[cfg(feature = "jslt")]
mod templating;
mod text;
mod translator;
mod value;

pub use artifact::produce_artifact;
pub use config::{
    ActionConfig, DeclaredArtifact, DeclaredConstant, DeclaredEvent, DeclaredFunction,
    EventHandlerConfig, FunctionKind, Guard, InitializerConfig, RuleConfig, Span, StateConfig,
    TransitionConfig, WorkflowConfig, WorkflowsConfig,
};
pub use document::{DocumentSource, event_document, parse_incoming_event};
pub use dsl::{EXPRESSION_LANGUAGE, WorkflowLoader, WorkflowScript};
pub use engine::Engine;
pub use error::{BoxError, Error, ErrorKind, Result};
#[cfg(feature = "jslt")]
pub use jslt::{JSLT_LANGUAGE, JsltLanguage};
pub use lock::{LockGuard, Locker, MemoryLocker};
pub use model::{
    Datas, Event, IncomingEvent, PushedAction, ResultAction, RunContext, StateInstance, Workflow,
};
pub use moment::{Clock, Moment};
pub use registry::{RuleOutput, RuleRegistry, Signature};
pub use schema::{Schema, SchemaRegistry, base_event_schema, base_state_schema, dedup_hash};
pub use script::{
    CompiledScript, ParamType, RUST_LANGUAGE, Script, ScriptBinding, ScriptLanguage, ScriptOutput,
    ScriptRegistry,
};
#[cfg(any(feature = "postgres", feature = "sqlite"))]
pub use sql::SqlStorage;
#[cfg(feature = "postgres")]
pub use sql::{Postgres, PostgresLocker, PostgresStorage};
#[cfg(feature = "sqlite")]
pub use sql::{Sqlite, SqliteStorage};
pub use storage::{MemoryStorage, Output, Storage, Transaction, WorkflowStore};
#[cfg(feature = "jslt")]
pub use templating::{
    DEFAULT_ACTION_TEMPLATE, JsltActionTranslator, MetadataRegistry, REMINDER_TEMPLATE,
    TemplateRegistry, action_document,
};
pub use translator::{ActionTranslator, DefaultActionTranslator};
pub use value::{
    Args, ArgumentValue, ArtifactPath, Computed, ContextRef, DocumentPath, Segment, Value,
};

/// Le moteur JSLT utilisé, pour lui ajouter des fonctions.
#[cfg(feature = "jslt")]
pub use urban_json;

/// Le client PostgreSQL utilisé, pour régler ses connexions.
#[cfg(feature = "postgres")]
pub use postgres;
/// Le client SQLite utilisé, pour régler sa connexion.
#[cfg(feature = "sqlite")]
pub use rusqlite;
