//! The project lifecycle.

use crate::error::{Machine, TransitionError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ProjectState {
    /// Managers may be built and tasks created.
    Active,
    /// No manager runs and no new task is created until it resumes.
    Paused,
    /// Ended; its work was aborted.
    Archived,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ProjectEvent {
    Pause,
    Resume,
    Archive,
}

impl ProjectState {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ProjectState::Active => "active",
            ProjectState::Paused => "paused",
            ProjectState::Archived => "archived",
        }
    }
}

impl ProjectEvent {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ProjectEvent::Pause => "pause",
            ProjectEvent::Resume => "resume",
            ProjectEvent::Archive => "archive",
        }
    }
}

/// # Errors
/// Returns [`TransitionError::Illegal`] for any pair not in the project transition table.
pub fn next(state: ProjectState, event: ProjectEvent) -> Result<ProjectState, TransitionError> {
    use ProjectEvent as E;
    use ProjectState as S;
    match (state, event) {
        (S::Active, E::Pause) => Ok(S::Paused),
        (S::Paused, E::Resume) => Ok(S::Active),
        (S::Active | S::Paused, E::Archive) => Ok(S::Archived),
        _ => Err(TransitionError::Illegal {
            machine: Machine::Project,
            state: state.name(),
            event: event.name(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProjectEvent as E;
    use ProjectState as S;

    const STATES: [S; 3] = [S::Active, S::Paused, S::Archived];
    const EVENTS: [E; 3] = [E::Pause, E::Resume, E::Archive];
    const LEGAL: [(S, E, S); 4] = [
        (S::Active, E::Pause, S::Paused),
        (S::Paused, E::Resume, S::Active),
        (S::Active, E::Archive, S::Archived),
        (S::Paused, E::Archive, S::Archived),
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
                            machine: Machine::Project,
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
    fn archived_has_no_outgoing_edges() {
        assert!(EVENTS.iter().all(|e| next(S::Archived, *e).is_err()));
    }

    #[test]
    fn names_and_json_are_snake_case() {
        let names: Vec<_> = STATES.iter().map(|s| s.name()).collect();
        assert_eq!(names, ["active", "paused", "archived"]);
        let events: Vec<_> = EVENTS.iter().map(|e| e.name()).collect();
        assert_eq!(events, ["pause", "resume", "archive"]);
        assert_eq!(
            serde_json::to_string(&S::Paused).ok().as_deref(),
            Some(r#"{"status":"paused"}"#)
        );
        let err = next(S::Archived, E::Resume).expect_err("terminal");
        assert_eq!(
            err.to_string(),
            "project: resume is not allowed in archived"
        );
    }
}
