//! The identity document and its lifecycle (ADR-0047).
//!
//! The document is `docs/adr/contracts/agent-identity.v1.json`; a test validates every document
//! Commons emits against that schema. The lifecycle is an enum of states, an enum of events and one
//! pure `next`; its edges are the `Edges` table of `.agents/skills/verify-commons/model/Identity.tla`.

pub mod kinds;
pub mod pool;
pub mod wiki;

use crate::ids::{AgentId, Grant, Handle, Kind, Millis, Slug};
use serde::{Deserialize, Serialize};

/// Where an identity is in its life. The JSON shape is the contract's `lifecycle`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Life {
    Issued {
        at: Millis,
    },
    Active {
        at: Millis,
    },
    Retired {
        at: Millis,
        by: AgentId,
        reason: String,
    },
}

impl Life {
    /// The model's state name (`Identity.tla` `life`).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Issued { .. } => "issued",
            Self::Active { .. } => "active",
            Self::Retired { .. } => "retired",
        }
    }

    #[must_use]
    pub fn is_live(&self) -> bool {
        !matches!(self, Self::Retired { .. })
    }
}

/// What can happen to an identity after it is issued. Issuing itself is the birth, not an edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifeEvent {
    /// The first accepted command carrying its token.
    FirstUse { at: Millis },
    /// A new token for an identity never used: the response that carried the first was lost.
    ReissueToken,
    /// `live_crew` is the number of live identities that have this one as their manager.
    Retire {
        at: Millis,
        by: AgentId,
        reason: String,
        live_crew: usize,
    },
}

impl LifeEvent {
    /// The model's event name (`Identity.tla` `Edges`).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::FirstUse { .. } => "first_use",
            Self::ReissueToken => "reissue_token",
            Self::Retire { .. } => "retire",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifeError {
    /// The state has no edge for this event (`Retired` has none at all).
    NoEdge { state: &'static str },
    /// Live identities have this one as their manager (`has_live_crew`).
    HasLiveCrew { count: usize },
}

/// The one identity transition function. An event not listed is an error, never a no-op.
///
/// # Errors
/// [`LifeError`] when the state has no edge for the event or the crew guard refuses a retire.
pub fn next(state: &Life, event: &LifeEvent) -> Result<Life, LifeError> {
    match (state, event) {
        (Life::Issued { .. }, LifeEvent::FirstUse { at }) => Ok(Life::Active { at: *at }),
        (Life::Issued { at }, LifeEvent::ReissueToken) => Ok(Life::Issued { at: *at }),
        (
            Life::Issued { .. } | Life::Active { .. },
            LifeEvent::Retire {
                live_crew: count, ..
            },
        ) if *count > 0 => Err(LifeError::HasLiveCrew { count: *count }),
        (Life::Issued { .. } | Life::Active { .. }, LifeEvent::Retire { at, by, reason, .. }) => {
            Ok(Life::Retired {
                at: *at,
                by: *by,
                reason: reason.clone(),
            })
        }
        _ => Err(LifeError::NoEdge {
            state: state.name(),
        }),
    }
}

/// The adapter and model an identity runs on. `model` is null for a standing agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Runtime {
    pub harness: Slug,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantRow {
    /// A channel slug, or `*` for the owner and the chief.
    pub channel: String,
    pub grant: Grant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub max_claims: u32,
    pub crew_limit: u32,
}

/// One participant, in the shape of the contract. Every field has a reader (ADR-0047).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub schema_version: u32,
    pub id: AgentId,
    pub handle: Handle,
    pub name: String,
    pub note: String,
    pub kind: Kind,
    pub project: Option<Slug>,
    pub manager: Option<AgentId>,
    pub runtime: Runtime,
    pub grants: Vec<GrantRow>,
    pub limits: Limits,
    pub created_by: AgentId,
    pub created_at: Millis,
    pub lifecycle: Life,
}

#[cfg(test)]
mod identity_tests;
