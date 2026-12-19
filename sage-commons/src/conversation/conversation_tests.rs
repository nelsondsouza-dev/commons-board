use super::*;
use proptest::prelude::*;

const NOW: Millis = Millis(10_000);

fn resolved(by: AgentId, at: i64) -> ConversationState {
    ConversationState::Resolved { by, at: Millis(at) }
}

/// The edge table: every (state, action) pair is either the one allowed transition or the named
/// refusal. Two states, two actions, four cells.
#[test]
fn every_state_and_action_pair_is_the_allowed_transition_or_the_named_refusal() {
    let (a, b) = (AgentId::mint(), AgentId::mint());
    let states = [ConversationState::Open, resolved(a, NOW.0)];
    let resolve = ConversationEvent::Resolve { by: b };
    let reopen = ConversationEvent::Reopen { by: b };
    for (state, event) in states.iter().flat_map(|s| [(s, &resolve), (s, &reopen)]) {
        let expected = match (state, event) {
            (ConversationState::Open, ConversationEvent::Resolve { by }) => {
                Ok(resolved(*by, NOW.0))
            }
            (ConversationState::Resolved { .. }, ConversationEvent::Reopen { .. }) => {
                Ok(ConversationState::Open)
            }
            (ConversationState::Open, ConversationEvent::Reopen { .. }) => {
                Err(TransitionError::NoEdge { state: "open" })
            }
            (ConversationState::Resolved { .. }, ConversationEvent::Resolve { .. }) => {
                Err(TransitionError::NoEdge { state: "resolved" })
            }
        };
        assert_eq!(
            next(state, event, NOW),
            expected,
            "{} {}",
            state.name(),
            event.name()
        );
    }
}

#[test]
fn resolving_records_who_and_when_and_reopening_clears_both() {
    let (a, b) = (AgentId::mint(), AgentId::mint());
    let done = resolved(a, NOW.0);
    assert_eq!(done.name(), "resolved");
    assert_eq!(done.resolved(), Some((&a, NOW)));
    assert_eq!(ConversationState::Open.resolved(), None);
    assert_eq!(
        next(
            &ConversationState::Open,
            &ConversationEvent::Resolve { by: a },
            NOW
        ),
        Ok(done)
    );
    assert_eq!(
        next(
            &done,
            &ConversationEvent::Reopen { by: b },
            Millis(NOW.0 + 5)
        ),
        Ok(ConversationState::Open),
        "the reopen of whoever is a return to open, with nothing carried"
    );
    assert_eq!(
        next(
            &done,
            &ConversationEvent::Resolve { by: b },
            Millis(NOW.0 + 5)
        ),
        Err(TransitionError::NoEdge { state: "resolved" }),
        "resolving a resolved thread is refused, not renewed"
    );
    assert_eq!(
        next(
            &ConversationState::Open,
            &ConversationEvent::Reopen { by: b },
            NOW
        ),
        Err(TransitionError::NoEdge { state: "open" }),
        "reopening an open thread is refused, not a no-op"
    );
}

/// An event from plain numbers, so proptest can shrink them.
fn event(pool: &[AgentId], kind: u8) -> ConversationEvent {
    let by = pool[kind as usize % pool.len()];
    if kind.is_multiple_of(2) {
        ConversationEvent::Resolve { by }
    } else {
        ConversationEvent::Reopen { by }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Whatever the events and the clock: a resolution is stamped with the `now` it happened at, an
    /// open thread is left open only by a resolve, and no event can both keep and change a state.
    #[test]
    fn proptest_random_event_sequences_keep_the_machines_invariants(
        steps in proptest::collection::vec((0..5_i64, any::<u8>()), 1..40),
    ) {
        let pool: Vec<AgentId> = (0..3).map(|_| AgentId::mint()).collect();
        let mut state = ConversationState::Open;
        let mut now = 0_i64;
        for (tick, kind) in steps {
            now += tick * 500;
            let ev = event(&pool, kind);
            let Ok(to) = next(&state, &ev, Millis(now)) else { continue };
            match &ev {
                ConversationEvent::Resolve { .. } => {
                    prop_assert_eq!(to, resolved(*ev.actor(), now), "a resolve stamps who and when");
                }
                ConversationEvent::Reopen { .. } => {
                    prop_assert_eq!(to, ConversationState::Open);
                }
            }
            if let (Some((_, was)), Some((_, is))) = (state.resolved(), to.resolved()) {
                prop_assert!(is >= was, "a resolution moves forward in time");
            }
            state = to;
        }
    }
}
