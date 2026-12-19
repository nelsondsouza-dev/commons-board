//! The task lifecycle: one bounded unit of work, owned by its project or by another task.

use crate::effect::EffectKind;
use crate::error::{Machine, Refusal, TransitionError};
use crate::ids::{Millis, SignalKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a sleeping task waits for. A park with neither a deadline nor a key cannot be built.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Park {
    Until { until: Millis },
    Signal { key: SignalKey },
    SignalOrUntil { key: SignalKey, until: Millis },
}

impl Park {
    #[must_use]
    pub fn until(&self) -> Option<Millis> {
        match self {
            Park::Until { until } | Park::SignalOrUntil { until, .. } => Some(*until),
            Park::Signal { .. } => None,
        }
    }

    #[must_use]
    pub fn key(&self) -> Option<&SignalKey> {
        match self {
            Park::Signal { key } | Park::SignalOrUntil { key, .. } => Some(key),
            Park::Until { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum FailReason {
    /// The worker reported the failure with its step result.
    Reported { message: String },
    /// Its step was claimed the maximum number of times without finishing.
    Exhausted,
    /// It reached the step limit (ADR-0038, Bounds).
    StepLimit,
    /// The store deterministically refused the worker's step result (ADR-0038, Decisions applied).
    Refused { refusal: Refusal },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TaskState {
    /// Waiting to be admitted to run.
    Pending,
    /// Its step is in the outbox or being worked on.
    Running,
    Sleeping {
        park: Park,
    },
    /// Waiting for every task it owns to end.
    Waiting,
    Completed,
    Failed {
        reason: FailReason,
    },
    Aborted,
}

/// Why a sleeping task wakes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Wake {
    Due { now: Millis },
    Signal { key: SignalKey },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum TaskEvent {
    Start,
    /// The step ended and the task runs another, from `checkpoint`: the step program's own
    /// state, opaque to the store and written by the claim that finished the step.
    Continue {
        checkpoint: Value,
    },
    Sleep {
        park: Park,
    },
    Wait,
    Wake {
        wake: Wake,
    },
    ChildrenSettled,
    Complete,
    Fail {
        reason: FailReason,
    },
    Abort,
}

impl TaskState {
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            TaskState::Pending => "pending",
            TaskState::Running => "running",
            TaskState::Sleeping { .. } => "sleeping",
            TaskState::Waiting => "waiting",
            TaskState::Completed => "completed",
            TaskState::Failed { .. } => "failed",
            TaskState::Aborted => "aborted",
        }
    }

    #[must_use]
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            TaskState::Completed | TaskState::Failed { .. } | TaskState::Aborted
        )
    }
}

impl TaskEvent {
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            TaskEvent::Start => "start",
            TaskEvent::Continue { .. } => "continue",
            TaskEvent::Sleep { .. } => "sleep",
            TaskEvent::Wait => "wait",
            TaskEvent::Wake { .. } => "wake",
            TaskEvent::ChildrenSettled => "children_settled",
            TaskEvent::Complete => "complete",
            TaskEvent::Fail { .. } => "fail",
            TaskEvent::Abort => "abort",
        }
    }
}

fn wake_matches(park: &Park, wake: &Wake) -> bool {
    match wake {
        Wake::Due { now } => park.until().is_some_and(|until| until <= *now),
        Wake::Signal { key } => park.key() == Some(key),
    }
}

/// # Errors
/// Returns [`TransitionError::WakeMismatch`] for a wake its park does not wait for, and
/// [`TransitionError::Illegal`] for any other pair not in ADR-0038's task table.
pub fn next(state: &TaskState, event: &TaskEvent) -> Result<TaskState, TransitionError> {
    use TaskEvent as E;
    use TaskState as S;
    match (state, event) {
        (S::Pending, E::Start) | (S::Running, E::Continue { .. }) => Ok(S::Running),
        (S::Running, E::Sleep { park }) => Ok(S::Sleeping { park: park.clone() }),
        (S::Running, E::Wait) => Ok(S::Waiting),
        (S::Sleeping { park }, E::Wake { wake }) if wake_matches(park, wake) => Ok(S::Pending),
        (S::Sleeping { .. }, E::Wake { .. }) => Err(TransitionError::WakeMismatch),
        (S::Waiting, E::ChildrenSettled) => Ok(S::Pending),
        (S::Running, E::Complete) => Ok(S::Completed),
        (live, E::Fail { reason }) if !live.is_terminal() => Ok(S::Failed {
            reason: reason.clone(),
        }),
        (live, E::Abort) if !live.is_terminal() => Ok(S::Aborted),
        _ => Err(TransitionError::Illegal {
            machine: Machine::Task,
            state: state.name(),
            event: event.name(),
        }),
    }
}

/// The effect an accepted transition authorises, committed with it.
#[must_use]
pub fn effect_of(from: &TaskState, event: &TaskEvent) -> Option<EffectKind> {
    match (from, event) {
        (TaskState::Pending, TaskEvent::Start)
        | (TaskState::Running, TaskEvent::Continue { .. }) => Some(EffectKind::RunStep),
        (
            TaskState::Running,
            TaskEvent::Abort
            | TaskEvent::Fail {
                reason: FailReason::Exhausted | FailReason::StepLimit | FailReason::Refused { .. },
            },
        ) => Some(EffectKind::Interrupt),
        _ => None,
    }
}

#[cfg(test)]
#[path = "task_tests.rs"]
mod tests;
