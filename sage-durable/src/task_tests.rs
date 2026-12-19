use super::*;
use TaskEvent as E;
use TaskState as S;

fn key(k: &str) -> SignalKey {
    SignalKey::new(k).expect("non-empty key")
}

fn states() -> Vec<S> {
    vec![
        S::Pending,
        S::Running,
        S::Sleeping {
            park: Park::Until { until: Millis(10) },
        },
        S::Sleeping {
            park: Park::Signal { key: key("a") },
        },
        S::Sleeping {
            park: Park::SignalOrUntil {
                key: key("a"),
                until: Millis(10),
            },
        },
        S::Waiting,
        S::Completed,
        S::Failed {
            reason: FailReason::Reported {
                message: "boom".into(),
            },
        },
        S::Aborted,
    ]
}

fn due(now: i64) -> E {
    E::Wake {
        wake: Wake::Due { now: Millis(now) },
    }
}

fn signal(k: &str) -> E {
    E::Wake {
        wake: Wake::Signal { key: key(k) },
    }
}

fn events() -> Vec<E> {
    vec![
        E::Start,
        E::Sleep {
            park: Park::Until { until: Millis(10) },
        },
        E::Wait,
        due(5),
        due(10),
        due(15),
        signal("a"),
        signal("b"),
        E::ChildrenSettled,
        E::Complete,
        E::Fail {
            reason: FailReason::Reported {
                message: "boom".into(),
            },
        },
        E::Fail {
            reason: FailReason::Exhausted,
        },
        E::Abort,
        E::Continue {
            checkpoint: serde_json::json!({"phase": 2}),
        },
    ]
}

/// The legal (state index, event index, result) triples of the task transition table.
fn legal() -> Vec<(usize, usize, S)> {
    let (pending, running, until, sig, both, waiting) = (0, 1, 2, 3, 4, 5);
    let failed = |m: &str| S::Failed {
        reason: FailReason::Reported { message: m.into() },
    };
    let exhausted = S::Failed {
        reason: FailReason::Exhausted,
    };
    let mut rows = vec![
        (pending, 0, S::Running),
        (
            running,
            1,
            S::Sleeping {
                park: Park::Until { until: Millis(10) },
            },
        ),
        (running, 2, S::Waiting),
        (until, 4, S::Pending),
        (until, 5, S::Pending),
        (sig, 6, S::Pending),
        (both, 4, S::Pending),
        (both, 5, S::Pending),
        (both, 6, S::Pending),
        (waiting, 8, S::Pending),
        (running, 9, S::Completed),
        (running, 13, S::Running),
    ];
    for live in [pending, running, until, sig, both, waiting] {
        rows.push((live, 10, failed("boom")));
        rows.push((live, 11, exhausted.clone()));
        rows.push((live, 12, S::Aborted));
    }
    rows
}

/// Wakes a sleeping state receives that its park does not wait for.
fn mismatched() -> Vec<(usize, usize)> {
    vec![
        (2, 3),
        (2, 6),
        (2, 7),
        (3, 3),
        (3, 4),
        (3, 5),
        (3, 7),
        (4, 3),
        (4, 7),
    ]
}

#[test]
fn every_pair_is_legal_exactly_when_listed() {
    let (states, events, legal, mismatched) = (states(), events(), legal(), mismatched());
    for (si, state) in states.iter().enumerate() {
        for (ei, event) in events.iter().enumerate() {
            let got = next(state, event);
            if let Some((_, _, to)) = legal.iter().find(|(s, e, _)| *s == si && *e == ei) {
                assert_eq!(got.as_ref(), Ok(to), "{state:?} {event:?}");
            } else if mismatched.contains(&(si, ei)) {
                assert_eq!(
                    got,
                    Err(TransitionError::WakeMismatch),
                    "{state:?} {event:?}"
                );
            } else {
                assert_eq!(
                    got,
                    Err(TransitionError::Illegal {
                        machine: Machine::Task,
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
fn terminal_states_have_no_outgoing_edges() {
    for state in states().iter().filter(|s| s.is_terminal()) {
        assert!(
            events().iter().all(|e| next(state, e).is_err()),
            "{state:?}"
        );
    }
    let terminal: Vec<_> = states().iter().map(TaskState::is_terminal).collect();
    assert_eq!(
        terminal,
        [false, false, false, false, false, false, true, true, true]
    );
}

#[test]
fn start_commits_a_step_and_cutting_off_a_running_task_interrupts_it() {
    let running = S::Running;
    assert_eq!(effect_of(&S::Pending, &E::Start), Some(EffectKind::RunStep));
    assert_eq!(effect_of(&running, &E::Abort), Some(EffectKind::Interrupt));
    let refused = FailReason::Refused {
        refusal: Refusal::ChildrenLive,
    };
    for reason in [FailReason::Exhausted, FailReason::StepLimit, refused] {
        let fail = E::Fail { reason };
        assert_eq!(effect_of(&running, &fail), Some(EffectKind::Interrupt));
    }
    let reported = E::Fail {
        reason: FailReason::Reported {
            message: "worker said so".into(),
        },
    };
    assert_eq!(effect_of(&running, &reported), None);
    assert_eq!(effect_of(&S::Pending, &E::Abort), None);
    assert_eq!(effect_of(&S::Waiting, &E::Abort), None);
    assert_eq!(effect_of(&running, &E::Complete), None);
    assert_eq!(effect_of(&running, &E::Start), None);
    let next_step = E::Continue {
        checkpoint: serde_json::json!(null),
    };
    assert_eq!(effect_of(&running, &next_step), Some(EffectKind::RunStep));
}

#[test]
fn names_and_json_are_stable() {
    let names: Vec<_> = states().iter().map(TaskState::name).collect();
    assert_eq!(
        names,
        [
            "pending",
            "running",
            "sleeping",
            "sleeping",
            "sleeping",
            "waiting",
            "completed",
            "failed",
            "aborted"
        ]
    );
    let events: Vec<_> = events().iter().map(TaskEvent::name).collect();
    assert_eq!(
        events,
        [
            "start",
            "sleep",
            "wait",
            "wake",
            "wake",
            "wake",
            "wake",
            "wake",
            "children_settled",
            "complete",
            "fail",
            "fail",
            "abort",
            "continue"
        ]
    );
    let sleeping = S::Sleeping {
        park: Park::SignalOrUntil {
            key: key("ci-1"),
            until: Millis(7),
        },
    };
    assert_eq!(
        serde_json::to_string(&sleeping).ok().as_deref(),
        Some(r#"{"status":"sleeping","park":{"kind":"signal_or_until","key":"ci-1","until":7}}"#)
    );
}
