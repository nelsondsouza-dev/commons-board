//! The signal slot lifecycle: the one slot a task has per signal key.

use crate::error::{Machine, TransitionError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A key serves one wait. `Absent` is the state of a key nothing has touched, and is never stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "slot", rename_all = "snake_case")]
pub enum SlotState {
    Absent,
    /// A value arrived and no task has taken it.
    Held {
        value: Value,
    },
    /// A task slept on the key and took the value.
    Consumed {
        value: Value,
    },
    /// A task's deadline passed while it slept on the key.
    Expired,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SlotEvent {
    Deliver { value: Value },
    Consume,
    Expire,
}

impl SlotState {
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            SlotState::Absent => "absent",
            SlotState::Held { .. } => "held",
            SlotState::Consumed { .. } => "consumed",
            SlotState::Expired => "expired",
        }
    }

    /// A consumed or expired key has served its one wait.
    #[must_use]
    pub fn is_used(&self) -> bool {
        matches!(self, SlotState::Consumed { .. } | SlotState::Expired)
    }

    /// The value a signal delivered, held or consumed.
    #[must_use]
    pub fn value(&self) -> Option<&Value> {
        match self {
            SlotState::Held { value } | SlotState::Consumed { value } => Some(value),
            SlotState::Absent | SlotState::Expired => None,
        }
    }
}

impl SlotEvent {
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            SlotEvent::Deliver { .. } => "deliver",
            SlotEvent::Consume => "consume",
            SlotEvent::Expire => "expire",
        }
    }
}

/// # Errors
/// [`TransitionError::Illegal`] for every pair not in ADR-0038's signal table (ADR-0044).
pub fn next(state: &SlotState, event: &SlotEvent) -> Result<SlotState, TransitionError> {
    match (state, event) {
        (SlotState::Absent, SlotEvent::Deliver { value }) => Ok(SlotState::Held {
            value: value.clone(),
        }),
        (SlotState::Held { value }, SlotEvent::Consume) => Ok(SlotState::Consumed {
            value: value.clone(),
        }),
        (SlotState::Absent, SlotEvent::Expire) => Ok(SlotState::Expired),
        _ => Err(TransitionError::Illegal {
            machine: Machine::Signal,
            state: state.name(),
            event: event.name(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn states() -> Vec<SlotState> {
        vec![
            SlotState::Absent,
            SlotState::Held { value: json!(1) },
            SlotState::Consumed { value: json!(1) },
            SlotState::Expired,
        ]
    }

    fn events() -> Vec<SlotEvent> {
        vec![
            SlotEvent::Deliver { value: json!(2) },
            SlotEvent::Consume,
            SlotEvent::Expire,
        ]
    }

    #[test]
    fn every_pair_is_legal_exactly_when_listed() {
        let legal = [
            (0, 0, SlotState::Held { value: json!(2) }),
            (1, 1, SlotState::Consumed { value: json!(1) }),
            (0, 2, SlotState::Expired),
        ];
        for (si, state) in states().iter().enumerate() {
            for (ei, event) in events().iter().enumerate() {
                let got = next(state, event);
                match legal.iter().find(|(s, e, _)| *s == si && *e == ei) {
                    Some((_, _, to)) => assert_eq!(got.as_ref(), Ok(to), "{state:?} {event:?}"),
                    None => assert_eq!(
                        got,
                        Err(TransitionError::Illegal {
                            machine: Machine::Signal,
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
    fn a_used_slot_has_no_outgoing_edge() {
        for state in states().iter().filter(|s| s.is_used()) {
            assert!(
                events().iter().all(|e| next(state, e).is_err()),
                "{state:?}"
            );
        }
    }

    #[test]
    fn only_a_delivered_value_is_readable() {
        let values: Vec<_> = states().iter().map(|s| s.value().cloned()).collect();
        assert_eq!(values, [None, Some(json!(1)), Some(json!(1)), None]);
    }

    #[test]
    fn a_refused_slot_transition_names_the_signal_machine() {
        let err = next(&SlotState::Expired, &SlotEvent::Consume).expect_err("expired is used");
        assert_eq!(err.to_string(), "signal: consume is not allowed in expired");
    }
}
