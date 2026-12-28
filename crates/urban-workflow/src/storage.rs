//! Persistance des workflows et sorties des actions.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use indexmap::IndexMap;
use uuid::Uuid;

use crate::constants;
use crate::error::BoxError;
use crate::model::{PushedAction, RunContext, Workflow};

/// Relit les workflows d'un dossier.
pub trait WorkflowStore: Send + Sync {
    /// Les workflows dont l'identifiant de dossier est `external_id`.
    fn load(&self, external_id: &str) -> Result<Vec<Workflow>, BoxError>;
}

/// Destination du résultat d'une évaluation : stockage, bus de messages…
pub trait Output: Send + Sync {
    /// Ouvre une transaction, une par événement traité.
    fn begin(&self) -> Result<Box<dyn Transaction + '_>, BoxError>;
}

/// Transaction d'une [`Output`]. La détruire sans [`Transaction::commit`]
/// annule ce qui a été écrit.
pub trait Transaction {
    /// Écrit un contexte évalué : `ctx.workflow` à jour, et les messages à
    /// pousser dans `ctx.event.actions`.
    fn write(&mut self, ctx: &RunContext) -> Result<(), BoxError>;

    /// Valide les écritures.
    fn commit(self: Box<Self>) -> Result<(), BoxError>;
}

/// Un stockage relit les workflows qu'il a écrits.
pub trait Storage: WorkflowStore + Output {}

impl<T: WorkflowStore + Output> Storage for T {}

#[derive(Debug, Default)]
struct Memory {
    workflows: IndexMap<Uuid, Workflow>,
    actions: Vec<PushedAction>,
}

/// Stockage en mémoire, pour les tests et la mise au point. Un clone partage
/// le même contenu.
#[derive(Debug, Clone, Default)]
pub struct MemoryStorage(Arc<Mutex<Memory>>);

impl MemoryStorage {
    /// Un stockage vide.
    pub fn new() -> Self {
        Self::default()
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Les workflows enregistrés, dans l'ordre de création.
    pub fn workflows(&self) -> Vec<Workflow> {
        self.memory().workflows.values().cloned().collect()
    }

    /// Les actions poussées (`EXECUTE`), dans l'ordre.
    pub fn actions(&self) -> Vec<PushedAction> {
        self.memory().actions.clone()
    }
}

impl WorkflowStore for MemoryStorage {
    fn load(&self, external_id: &str) -> Result<Vec<Workflow>, BoxError> {
        let memory = self.memory();
        let workflows = memory.workflows.values();
        Ok(workflows
            .filter(|workflow| workflow.external_id == external_id)
            .cloned()
            .collect())
    }
}

impl Output for MemoryStorage {
    fn begin(&self) -> Result<Box<dyn Transaction + '_>, BoxError> {
        Ok(Box::new(MemoryTransaction {
            storage: self,
            pending: Memory::default(),
        }))
    }
}

struct MemoryTransaction<'a> {
    storage: &'a MemoryStorage,
    pending: Memory,
}

impl Transaction for MemoryTransaction<'_> {
    fn write(&mut self, ctx: &RunContext) -> Result<(), BoxError> {
        self.pending
            .workflows
            .insert(ctx.workflow.uuid, ctx.workflow.clone());
        let pushed = ctx.event.actions.iter();
        self.pending.actions.extend(
            pushed
                .filter(|action| action.kind == constants::PUSH_ACTION)
                .cloned(),
        );
        Ok(())
    }

    fn commit(self: Box<Self>) -> Result<(), BoxError> {
        let mut memory = self.storage.memory();
        memory.workflows.extend(self.pending.workflows);
        memory.actions.extend(self.pending.actions);
        Ok(())
    }
}
