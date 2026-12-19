//! The conversation lifecycle: an enum of states, an enum of events and one pure `next`.
//!
//! A conversation thread is open, or resolved by whom and when; a reply reopens it. Task threads
//! have their own machine ([`crate::task`]) and never reach this one. `next` is the only place a
//! conversation changes state, and the store writes the state it returns and the timeline event in
//! the same transaction (`store::conversations::apply`).

use crate::ids::{AgentId, Millis};
use serde::{Deserialize, Serialize};

/// One enum, no nullable pair standing in for a state: the store persists `Resolved` as the two
/// columns `resolved_by` and `resolved_at`, which are both NULL exactly when the thread is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ConversationState {
    Open,
    Resolved { by: AgentId, at: Millis },
}

impl ConversationState {
    /// The state name, as reads and refusals show it.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Resolved { .. } => "resolved",
        }
    }

    /// Who resolved it, when it is resolved.
    #[must_use]
    pub fn resolved(&self) -> Option<(&AgentId, Millis)> {
        match self {
            Self::Open => None,
            Self::Resolved { by, at } => Some((by, *at)),
        }
    }
}

/// Everything that can happen to a conversation thread. The actor writes the event message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversationEvent {
    Resolve { by: AgentId },
    Reopen { by: AgentId },
}

impl ConversationEvent {
    /// The event name, as the timeline's `event` JSON shows it.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Resolve { .. } => "resolved",
            Self::Reopen { .. } => "reopened",
        }
    }

    /// The identity whose name carries the event message.
    #[must_use]
    pub fn actor(&self) -> &AgentId {
        match self {
            Self::Resolve { by } | Self::Reopen { by } => by,
        }
    }
}

/// Why `next` refused. A resolved conversation has no edge for another resolve, an open one none
/// for a reopen: the store turns each into a refusal naming the thread, the resolver and the fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionError {
    NoEdge { state: &'static str },
}

/// The one transition function. An event not listed is an error, never a no-op.
///
/// # Errors
/// [`TransitionError`] when the state has no edge for the event.
pub fn next(
    state: &ConversationState,
    event: &ConversationEvent,
    now: Millis,
) -> Result<ConversationState, TransitionError> {
    match (state, event) {
        (ConversationState::Open, ConversationEvent::Resolve { by }) => {
            Ok(ConversationState::Resolved { by: *by, at: now })
        }
        (ConversationState::Resolved { .. }, ConversationEvent::Reopen { .. }) => {
            Ok(ConversationState::Open)
        }
        _ => Err(TransitionError::NoEdge {
            state: state.name(),
        }),
    }
}

#[cfg(test)]
mod conversation_tests;
