//! The effect lifecycle: one side effect a committed task transition authorised.

use crate::error::{Machine, TransitionError};
use crate::ids::{LeaseOwner, Millis};
use serde::{Deserialize, Serialize};

/// Claims per effect before it is exhausted: pi-durable's `settings.restartLimit` default
/// (README, "Failures and Recovery").
///
/// Provisional: borrowed, not measured (ADR-0038, Bounds). Remove when managers run real workers
/// (ADR-0035 step 3): replace it with a value measured from how often real steps lose their lease.
pub const MAX_ATTEMPTS: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    /// Run the task's current step and finish the claim with its result.
    RunStep,
    /// Stop whatever is still working on the task. Interrupting nothing is not an error.
    Interrupt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum EffectState {
    Pending {
        attempts: u32,
    },
    Claimed {
        owner: LeaseOwner,
        attempt: u32,
        until: Millis,
    },
    Done,
    Exhausted,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum EffectEvent {
    Claim {
        owner: LeaseOwner,
        now: Millis,
        lease: Millis,
    },
    Finish {
        owner: LeaseOwner,
        attempt: u32,
    },
    /// The lease ended, or the process that held it restarted.
    Release,
    /// Its task ended.
    Cancel,
}

impl EffectState {
    /// The attempt number while claimed.
    #[must_use]
    pub fn claimed_attempt(&self) -> Option<u32> {
        match self {
            EffectState::Claimed { attempt, .. } => Some(*attempt),
            _ => None,
        }
    }

    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            EffectState::Pending { .. } => "pending",
            EffectState::Claimed { .. } => "claimed",
            EffectState::Done => "done",
            EffectState::Exhausted => "exhausted",
            EffectState::Cancelled => "cancelled",
        }
    }
}

impl EffectEvent {
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            EffectEvent::Claim { .. } => "claim",
            EffectEvent::Finish { .. } => "finish",
            EffectEvent::Release => "release",
            EffectEvent::Cancel => "cancel",
        }
    }
}

/// # Errors
/// Returns [`TransitionError::StaleClaim`] for a finish by anyone but the current claim, and
/// [`TransitionError::Illegal`] for any other pair not in ADR-0038's effect table.
pub fn next(state: &EffectState, event: &EffectEvent) -> Result<EffectState, TransitionError> {
    use EffectEvent as E;
    use EffectState as S;
    match (state, event) {
        (S::Pending { attempts }, E::Claim { owner, now, lease }) => Ok(S::Claimed {
            owner: owner.clone(),
            attempt: attempts + 1,
            until: now.plus(*lease),
        }),
        (
            S::Claimed { owner, attempt, .. },
            E::Finish {
                owner: by,
                attempt: at,
            },
        ) => {
            if owner == by && attempt == at {
                Ok(S::Done)
            } else {
                Err(TransitionError::StaleClaim)
            }
        }
        (S::Claimed { attempt, .. }, E::Release) if *attempt >= MAX_ATTEMPTS => Ok(S::Exhausted),
        (S::Claimed { attempt, .. }, E::Release) => Ok(S::Pending { attempts: *attempt }),
        (S::Pending { .. } | S::Claimed { .. }, E::Cancel) => Ok(S::Cancelled),
        _ => Err(TransitionError::Illegal {
            machine: Machine::Effect,
            state: state.name(),
            event: event.name(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use EffectEvent as E;
    use EffectState as S;

    fn owner(name: &str) -> LeaseOwner {
        LeaseOwner::new(name).expect("non-empty owner")
    }

    #[test]
    fn only_a_claimed_effect_has_an_attempt() {
        assert_eq!(claimed(3).claimed_attempt(), Some(3));
        for state in [
            S::Pending { attempts: 2 },
            S::Done,
            S::Exhausted,
            S::Cancelled,
        ] {
            assert_eq!(state.claimed_attempt(), None, "{}", state.name());
        }
    }

    fn claimed(attempt: u32) -> S {
        S::Claimed {
            owner: owner("w1"),
            attempt,
            until: Millis(150),
        }
    }

    fn states() -> Vec<S> {
        vec![
            S::Pending { attempts: 0 },
            S::Pending { attempts: 2 },
            claimed(1),
            claimed(MAX_ATTEMPTS),
            S::Done,
            S::Exhausted,
            S::Cancelled,
        ]
    }

    fn events() -> Vec<E> {
        vec![
            E::Claim {
                owner: owner("w1"),
                now: Millis(100),
                lease: Millis(50),
            },
            E::Finish {
                owner: owner("w1"),
                attempt: 1,
            },
            E::Finish {
                owner: owner("w2"),
                attempt: 1,
            },
            E::Release,
            E::Cancel,
        ]
    }

    #[test]
    fn every_pair_is_legal_exactly_when_listed() {
        let legal: Vec<(usize, usize, S)> = vec![
            (0, 0, claimed(1)),
            (1, 0, claimed(3)),
            (2, 1, S::Done),
            (2, 3, S::Pending { attempts: 1 }),
            (3, 3, S::Exhausted),
            (0, 4, S::Cancelled),
            (1, 4, S::Cancelled),
            (2, 4, S::Cancelled),
            (3, 4, S::Cancelled),
        ];
        let stale = [(2, 2), (3, 1), (3, 2)];
        let (states, events) = (states(), events());
        for (si, state) in states.iter().enumerate() {
            for (ei, event) in events.iter().enumerate() {
                let got = next(state, event);
                if let Some((_, _, to)) = legal.iter().find(|(s, e, _)| *s == si && *e == ei) {
                    assert_eq!(got.as_ref(), Ok(to), "{state:?} {event:?}");
                } else if stale.contains(&(si, ei)) {
                    assert_eq!(got, Err(TransitionError::StaleClaim), "{state:?} {event:?}");
                } else {
                    assert_eq!(
                        got,
                        Err(TransitionError::Illegal {
                            machine: Machine::Effect,
                            state: state.name(),
                            event: event.name(),
                        }),
                        "{state:?} {event:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn release_exhausts_exactly_at_the_attempt_limit() {
        assert_eq!(
            next(&claimed(MAX_ATTEMPTS - 1), &E::Release),
            Ok(S::Pending {
                attempts: MAX_ATTEMPTS - 1
            })
        );
        assert_eq!(next(&claimed(MAX_ATTEMPTS), &E::Release), Ok(S::Exhausted));
    }

    #[test]
    fn names_and_json_are_stable() {
        let names: Vec<_> = states().iter().map(EffectState::name).collect();
        assert_eq!(
            names,
            [
                "pending",
                "pending",
                "claimed",
                "claimed",
                "done",
                "exhausted",
                "cancelled"
            ]
        );
        let events: Vec<_> = events().iter().map(EffectEvent::name).collect();
        assert_eq!(events, ["claim", "finish", "finish", "release", "cancel"]);
        assert_eq!(
            serde_json::to_string(&claimed(2)).ok().as_deref(),
            Some(r#"{"status":"claimed","owner":"w1","attempt":2,"until":150}"#)
        );
        assert_eq!(
            serde_json::to_string(&EffectKind::RunStep).ok().as_deref(),
            Some(r#""run_step""#)
        );
    }
}
