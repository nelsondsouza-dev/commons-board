//! The task lifecycle (ADR-0045): an enum of states, an enum of events and one pure `next`.
//!
//! `next` is the only place a task changes state, and its edges are the `Edges` table of
//! `.agents/skills/verify-commons/model/Commons.tla` (the conformance test reads that table). A
//! lease is lazy: a claim whose `until <= now` is not held, whether or not the sweeper has run.
//! The caller-dependent counts (an agent's live claims, open dependents) are checked by the store
//! in the same transaction, before the event reaches `next`.

use crate::ids::{AgentId, Epoch, Millis};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;

/// The holding of a task: who, under which fencing number, until when.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub holder: AgentId,
    pub epoch: Epoch,
    pub until: Millis,
}

impl Claim {
    /// A lapsed claim is not held, whatever the sweeper has done.
    #[must_use]
    pub fn live(&self, now: Millis) -> bool {
        self.until > now
    }
}

/// One enum, no parallel flags. `Ready` carries the last epoch issued, so a new holding after a
/// release or a send-back still gets a number never issued before for the task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TaskState {
    Blocked { waiting: NonZeroU32 },
    Ready { last_epoch: Epoch },
    Claimed(Claim),
    Review { submitter: AgentId, epoch: Epoch },
    Done { accepted_by: AgentId },
    Cancelled { by: AgentId },
}

impl TaskState {
    /// The state a task is born in: blocked on every dependency that is not done, else ready.
    #[must_use]
    pub fn born(not_done: usize) -> Self {
        // A count beyond u32 saturates: such a task stays blocked, it never starts early.
        NonZeroU32::new(u32::try_from(not_done).unwrap_or(u32::MAX)).map_or(
            Self::Ready {
                last_epoch: Epoch(0),
            },
            |waiting| Self::Blocked { waiting },
        )
    }

    /// The holding, when the task is claimed.
    #[must_use]
    pub fn claim(&self) -> Option<&Claim> {
        match self {
            Self::Claimed(c) => Some(c),
            _ => None,
        }
    }

    /// The model's state name (`Commons.tla` `States`).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Blocked { .. } => "blocked",
            Self::Ready { .. } => "ready",
            Self::Claimed(_) => "claimed",
            Self::Review { .. } => "review",
            Self::Done { .. } => "done",
            Self::Cancelled { .. } => "cancelled",
        }
    }
}

/// Everything that can happen to a task. `lease` is the claimant's stated length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskEvent {
    DepDone,
    Claim {
        by: AgentId,
        lease: Millis,
    },
    Renew {
        by: AgentId,
        epoch: Epoch,
        lease: Millis,
    },
    Release {
        by: AgentId,
        epoch: Epoch,
    },
    Submit {
        by: AgentId,
        epoch: Epoch,
    },
    Expire,
    Revoke {
        holder: AgentId,
    },
    /// `owner` marks Nelson: he may accept his own submission, agents may not (ADR-0045
    /// decision 2).
    Accept {
        by: AgentId,
        owner: bool,
    },
    SendBack {
        by: AgentId,
        owner: bool,
    },
    Cancel {
        by: AgentId,
    },
}

impl TaskEvent {
    /// The model's event name (`Commons.tla` `Edges`).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::DepDone => "deps_done",
            Self::Claim { .. } => "claim",
            Self::Renew { .. } => "renew",
            Self::Release { .. } => "release",
            Self::Submit { .. } => "submit",
            Self::Expire => "expire",
            Self::Revoke { .. } => "revoke",
            Self::Accept { .. } => "accept",
            Self::SendBack { .. } => "send_back",
            Self::Cancel { .. } => "cancel",
        }
    }
}

/// Why `next` refused. The store turns each into a refusal that names the ids and the fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionError {
    /// The state has no edge for this event (terminal states have none at all).
    NoEdge { state: &'static str },
    /// A live claim by another agent holds the task.
    HeldByOther { claim: Claim },
    /// The caller's claim lapsed (or the sweeper ended it); `until` is when.
    LeaseLapsed { epoch: Epoch, until: Millis },
    /// The caller does not hold the claim, or quoted a stale epoch.
    NotYourClaim { holder: AgentId, epoch: Epoch },
    /// The reviewer submitted the work they would be judging.
    SelfReview,
}

/// The one transition function. An event not listed is an error, never a no-op.
///
/// # Errors
/// [`TransitionError`] when the state has no edge for the event or a guard refuses it.
pub fn next(
    state: &TaskState,
    event: &TaskEvent,
    now: Millis,
) -> Result<TaskState, TransitionError> {
    use TaskEvent as E;
    use TaskState as S;
    let no_edge = || TransitionError::NoEdge {
        state: state.name(),
    };
    match (state, event) {
        (S::Blocked { waiting }, E::DepDone) => Ok(NonZeroU32::new(waiting.get() - 1).map_or(
            S::Ready {
                last_epoch: Epoch(0),
            },
            |waiting| S::Blocked { waiting },
        )),
        (S::Ready { last_epoch }, E::Claim { by, lease }) => {
            Ok(claimed(*by, last_epoch.next(), now, *lease))
        }
        (S::Claimed(c), E::Claim { by, lease }) if !c.live(now) => {
            Ok(claimed(*by, c.epoch.next(), now, *lease))
        }
        (S::Claimed(c), E::Claim { by, lease }) if c.holder == *by => {
            Ok(claimed(*by, c.epoch, now, *lease))
        }
        (S::Claimed(c), E::Claim { .. }) => Err(TransitionError::HeldByOther { claim: *c }),
        (S::Claimed(c), E::Renew { by, epoch, lease }) => {
            holds(c, *by, *epoch, now)?;
            Ok(claimed(c.holder, c.epoch, now, *lease))
        }
        (S::Claimed(c), E::Release { by, epoch }) => {
            holds(c, *by, *epoch, now)?;
            Ok(S::Ready {
                last_epoch: c.epoch,
            })
        }
        (S::Claimed(c), E::Submit { by, epoch }) => {
            holds(c, *by, *epoch, now)?;
            Ok(S::Review {
                submitter: c.holder,
                epoch: c.epoch,
            })
        }
        (S::Claimed(c), E::Expire) if !c.live(now) => Ok(S::Ready {
            last_epoch: c.epoch,
        }),
        (S::Claimed(c), E::Revoke { holder }) if c.holder == *holder => Ok(S::Ready {
            last_epoch: c.epoch,
        }),
        (S::Review { submitter, .. }, E::Accept { by, owner }) => {
            reviewer_ok(*submitter, *by, *owner)?;
            Ok(S::Done { accepted_by: *by })
        }
        (S::Review { submitter, epoch }, E::SendBack { by, owner }) => {
            reviewer_ok(*submitter, *by, *owner)?;
            Ok(S::Ready { last_epoch: *epoch })
        }
        (
            S::Blocked { .. } | S::Ready { .. } | S::Claimed(_) | S::Review { .. },
            E::Cancel { by },
        ) => Ok(S::Cancelled { by: *by }),
        _ => Err(no_edge()),
    }
}

fn claimed(holder: AgentId, epoch: Epoch, now: Millis, lease: Millis) -> TaskState {
    TaskState::Claimed(Claim {
        holder,
        epoch,
        until: now.plus(lease),
    })
}

/// What renew, release and submit require: the caller's own claim, the quoted epoch, still live.
fn holds(c: &Claim, by: AgentId, epoch: Epoch, now: Millis) -> Result<(), TransitionError> {
    if c.holder != by || c.epoch != epoch {
        Err(TransitionError::NotYourClaim {
            holder: c.holder,
            epoch: c.epoch,
        })
    } else if !c.live(now) {
        Err(TransitionError::LeaseLapsed {
            epoch: c.epoch,
            until: c.until,
        })
    } else {
        Ok(())
    }
}

fn reviewer_ok(submitter: AgentId, by: AgentId, owner: bool) -> Result<(), TransitionError> {
    if by == submitter && !owner {
        Err(TransitionError::SelfReview)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod task_tests;
