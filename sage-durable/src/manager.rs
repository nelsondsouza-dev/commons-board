//! The manager lifecycle. A manager is one instance per request for a project, built from its record.

use crate::error::{Machine, TransitionError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ManagerState {
    /// The project's single writer of new work.
    Active,
    /// Its request was handled.
    Released,
    /// Stopped from above: its project was paused or archived.
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ManagerEvent {
    Release,
    Stop,
}

impl ManagerState {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ManagerState::Active => "active",
            ManagerState::Released => "released",
            ManagerState::Stopped => "stopped",
        }
    }
}

impl ManagerEvent {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ManagerEvent::Release => "release",
            ManagerEvent::Stop => "stop",
        }
    }
}

/// # Errors
/// Returns [`TransitionError::Illegal`] for any pair not in the manager transition table.
pub fn next(state: ManagerState, event: ManagerEvent) -> Result<ManagerState, TransitionError> {
    match (state, event) {
        (ManagerState::Active, ManagerEvent::Release) => Ok(ManagerState::Released),
        (ManagerState::Active, ManagerEvent::Stop) => Ok(ManagerState::Stopped),
        _ => Err(TransitionError::Illegal {
            machine: Machine::Manager,
            state: state.name(),
            event: event.name(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ManagerEvent as E;
    use ManagerState as S;

    const STATES: [S; 3] = [S::Active, S::Released, S::Stopped];
    const EVENTS: [E; 2] = [E::Release, E::Stop];
    const LEGAL: [(S, E, S); 2] = [
        (S::Active, E::Release, S::Released),
        (S::Active, E::Stop, S::Stopped),
    ];

    #[test]
    fn every_pair_is_legal_exactly_when_listed() {
        for state in STATES {
            for event in EVENTS {
                let listed = LEGAL
                    .iter()
                    .find(|(s, e, _)| *s == state && *e == event)
                    .map(|(_, _, to)| *to);
                match listed {
                    Some(to) => assert_eq!(next(state, event), Ok(to), "{state:?} {event:?}"),
                    None => assert_eq!(
                        next(state, event),
                        Err(TransitionError::Illegal {
                            machine: Machine::Manager,
                            state: state.name(),
                            event: event.name(),
                        }),
                        "{state:?} {event:?}"
                    ),
                }
            }
        }
    }

    #[test]
    fn names_are_snake_case() {
        let names: Vec<_> = STATES.iter().map(|s| s.name()).collect();
        assert_eq!(names, ["active", "released", "stopped"]);
        let events: Vec<_> = EVENTS.iter().map(|e| e.name()).collect();
        assert_eq!(events, ["release", "stop"]);
        let err = next(S::Stopped, E::Release).expect_err("terminal");
        assert_eq!(
            err.to_string(),
            "manager: release is not allowed in stopped"
        );
    }
}
