//! Errors of the pure transition functions and of the store.

use crate::ids::{CommandId, EffectId, InvalidId, ManagerId, ProjectId, TaskId};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use thiserror::Error;

/// The state machine an error came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Machine {
    Project,
    Manager,
    Task,
    Effect,
    Signal,
}

impl std::fmt::Display for Machine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Machine::Project => "project",
            Machine::Manager => "manager",
            Machine::Task => "task",
            Machine::Effect => "effect",
            Machine::Signal => "signal",
        })
    }
}

/// A transition the machine does not allow.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TransitionError {
    #[error("{machine}: {event} is not allowed in {state}")]
    Illegal {
        machine: Machine,
        state: &'static str,
        event: &'static str,
    },
    #[error("task: the wake does not match its park")]
    WakeMismatch,
    #[error("effect: the claim is not held by this owner and attempt")]
    StaleClaim,
}

/// A store command that was refused or could not run. A refused command changed nothing.
#[derive(Debug, Error)]
pub enum StoreError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("stored value does not decode: {0}")]
    Corrupt(#[from] serde_json::Error),
    #[error("stored id does not decode: {0}")]
    CorruptId(#[from] InvalidId),
    #[error("store schema version {found} is not {expected}")]
    SchemaVersion { found: i64, expected: i64 },
    #[error("could not generate a claim fence: {0}")]
    FenceUnavailable(String),
    #[error(transparent)]
    Transition(#[from] TransitionError),
    #[error("command {0:?} was already used for a different request")]
    ReceiptConflict(CommandId),
    #[error("unknown project {0}")]
    UnknownProject(ProjectId),
    #[error("unknown manager {0:?}")]
    UnknownManager(ManagerId),
    #[error("unknown task {0:?}")]
    UnknownTask(TaskId),
    #[error("unknown effect {0:?}")]
    UnknownEffect(EffectId),
    #[error("project {0} is not active")]
    ProjectNotActive(ProjectId),
    #[error("project {0} has as many admitted tasks as its limit allows")]
    AtCapacity(ProjectId),
    #[error("manager {0:?} is not active")]
    ManagerNotActive(ManagerId),
    #[error("task {0:?} belongs to another project")]
    ForeignTask(TaskId),
    #[error("task {0:?} has ended and cannot own new work")]
    OwnerEnded(TaskId),
    #[error("task {0:?} still owns live tasks")]
    ChildrenLive(TaskId),
    #[error("task {task:?} already used signal key {key:?}")]
    KeyUsed { task: TaskId, key: String },
    #[error("effect {0:?} is not the kind this result is for")]
    WrongEffectKind(EffectId),
    #[error("memory path {0} does not exist")]
    MemoryMissing(PathBuf),
    #[error("memory path resolves to {0}, outside the repository")]
    MemoryEscapes(PathBuf),
}

/// Why the store deterministically refused a worker's step result. Running the step again
/// cannot change the answer, so a refusal fails the task at once instead of retrying the effect.
/// Everything else a command can fail with (storage errors above all) is transient.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "refusal", rename_all = "snake_case")]
pub enum Refusal {
    /// The task's state has no edge for the result.
    IllegalTransition { state: String, event: String },
    /// The result woke the task on a park it does not wait for.
    WakeMismatch,
    /// The task completed while it still owned live tasks.
    ChildrenLive,
    /// The task slept on a signal key it had already used.
    KeyUsed { key: String },
}

impl StoreError {
    /// The refusal this error is, or `None` for a transient error that a retry may clear.
    /// Only errors of applying a task event are refusals: a stale claim is fencing, not a
    /// verdict on the result.
    #[must_use]
    pub fn refusal(&self) -> Option<Refusal> {
        match self {
            StoreError::Transition(TransitionError::Illegal {
                machine: Machine::Task,
                state,
                event,
            }) => Some(Refusal::IllegalTransition {
                state: (*state).to_owned(),
                event: (*event).to_owned(),
            }),
            StoreError::Transition(TransitionError::WakeMismatch) => Some(Refusal::WakeMismatch),
            StoreError::ChildrenLive(_) => Some(Refusal::ChildrenLive),
            StoreError::KeyUsed { key, .. } => Some(Refusal::KeyUsed { key: key.clone() }),
            _ => None,
        }
    }
}
