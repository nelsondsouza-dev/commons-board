use super::*;
use proptest::prelude::*;

fn who() -> (AgentId, AgentId) {
    (AgentId::mint(), AgentId::mint())
}

const NOW: Millis = Millis(10_000);
const LEASE: Millis = Millis(60_000);

fn live(holder: AgentId, epoch: u32) -> TaskState {
    TaskState::Claimed(Claim {
        holder,
        epoch: Epoch(epoch),
        until: Millis(NOW.0 + 1),
    })
}

fn lapsed(holder: AgentId, epoch: u32) -> TaskState {
    TaskState::Claimed(Claim {
        holder,
        epoch: Epoch(epoch),
        until: NOW,
    })
}

fn ready(last: u32) -> TaskState {
    TaskState::Ready {
        last_epoch: Epoch(last),
    }
}

#[test]
fn a_task_is_born_blocked_on_what_is_not_done_else_ready() {
    assert_eq!(TaskState::born(0), ready(0));
    assert_eq!(
        TaskState::born(3),
        TaskState::Blocked {
            waiting: NonZeroU32::new(3).expect("3")
        }
    );
    assert_eq!(
        TaskState::born(usize::MAX).name(),
        "blocked",
        "a count too large for u32 still blocks"
    );
}

#[test]
fn blocked_counts_down_and_readies_on_the_last_dependency() {
    let two = TaskState::Blocked {
        waiting: NonZeroU32::new(2).expect("2"),
    };
    let one = TaskState::Blocked {
        waiting: NonZeroU32::new(1).expect("1"),
    };
    assert_eq!(next(&two, &TaskEvent::DepDone, NOW), Ok(one));
    assert_eq!(next(&one, &TaskEvent::DepDone, NOW), Ok(ready(0)));
}

#[test]
fn a_claim_takes_a_fresh_epoch_from_ready_and_from_a_lapsed_lease_and_renews_your_own_live_one() {
    let (a, b) = who();
    let claim = |by| TaskEvent::Claim { by, lease: LEASE };
    let until = Millis(NOW.0 + LEASE.0);
    assert_eq!(
        next(&ready(0), &claim(a), NOW),
        Ok(TaskState::Claimed(Claim {
            holder: a,
            epoch: Epoch(1),
            until
        }))
    );
    assert_eq!(
        next(&ready(4), &claim(a), NOW),
        Ok(TaskState::Claimed(Claim {
            holder: a,
            epoch: Epoch(5),
            until
        })),
        "after a release the epoch keeps growing"
    );
    assert_eq!(
        next(&lapsed(a, 2), &claim(b), NOW),
        Ok(TaskState::Claimed(Claim {
            holder: b,
            epoch: Epoch(3),
            until
        }))
    );
    assert_eq!(
        next(&lapsed(a, 2), &claim(a), NOW),
        Ok(TaskState::Claimed(Claim {
            holder: a,
            epoch: Epoch(3),
            until
        })),
        "a lapsed claim is gone even for its holder"
    );
    assert_eq!(
        next(&live(a, 2), &claim(a), NOW),
        Ok(TaskState::Claimed(Claim {
            holder: a,
            epoch: Epoch(2),
            until
        })),
        "your own live claim renews under the same epoch"
    );
    let held = Claim {
        holder: a,
        epoch: Epoch(2),
        until: Millis(NOW.0 + 1),
    };
    assert_eq!(
        next(&live(a, 2), &claim(b), NOW),
        Err(TransitionError::HeldByOther { claim: held })
    );
}

#[test]
fn a_lease_is_live_only_before_its_end() {
    let (a, _) = who();
    let claim = Claim {
        holder: a,
        epoch: Epoch(1),
        until: Millis(100),
    };
    assert!(claim.live(Millis(99)) && !claim.live(Millis(100)) && !claim.live(Millis(101)));
}

#[test]
fn renew_release_and_submit_need_the_holder_the_epoch_and_a_live_lease() {
    let (a, b) = who();
    let until = Millis(NOW.0 + LEASE.0);
    assert_eq!(
        next(
            &live(a, 1),
            &TaskEvent::Renew {
                by: a,
                epoch: Epoch(1),
                lease: LEASE
            },
            NOW
        ),
        Ok(TaskState::Claimed(Claim {
            holder: a,
            epoch: Epoch(1),
            until
        }))
    );
    assert_eq!(
        next(
            &live(a, 1),
            &TaskEvent::Release {
                by: a,
                epoch: Epoch(1)
            },
            NOW
        ),
        Ok(ready(1))
    );
    assert_eq!(
        next(
            &live(a, 3),
            &TaskEvent::Submit {
                by: a,
                epoch: Epoch(3)
            },
            NOW
        ),
        Ok(TaskState::Review {
            submitter: a,
            epoch: Epoch(3)
        })
    );
    for event in [
        |by, epoch| TaskEvent::Renew {
            by,
            epoch,
            lease: LEASE,
        },
        |by, epoch| TaskEvent::Release { by, epoch },
        |by, epoch| TaskEvent::Submit { by, epoch },
    ] {
        let stale = Err(TransitionError::NotYourClaim {
            holder: a,
            epoch: Epoch(2),
        });
        assert_eq!(
            next(&live(a, 2), &event(b, Epoch(2)), NOW),
            stale,
            "another agent quoting the right epoch"
        );
        assert_eq!(
            next(&live(a, 2), &event(a, Epoch(1)), NOW),
            stale,
            "the holder quoting a stale epoch"
        );
        assert_eq!(
            next(&live(a, 2), &event(b, Epoch(1)), NOW),
            stale,
            "neither"
        );
        assert_eq!(
            next(&lapsed(a, 2), &event(a, Epoch(2)), NOW),
            Err(TransitionError::LeaseLapsed {
                epoch: Epoch(2),
                until: NOW
            })
        );
    }
}

#[test]
fn the_sweeper_ends_only_a_lapsed_lease_and_a_revoke_only_its_holders() {
    let (a, b) = who();
    assert_eq!(next(&lapsed(a, 2), &TaskEvent::Expire, NOW), Ok(ready(2)));
    assert_eq!(
        next(&live(a, 2), &TaskEvent::Expire, NOW),
        Err(TransitionError::NoEdge { state: "claimed" })
    );
    assert_eq!(
        next(&live(a, 2), &TaskEvent::Revoke { holder: a }, NOW),
        Ok(ready(2))
    );
    assert_eq!(
        next(&lapsed(a, 2), &TaskEvent::Revoke { holder: a }, NOW),
        Ok(ready(2))
    );
    assert_eq!(
        next(&live(a, 2), &TaskEvent::Revoke { holder: b }, NOW),
        Err(TransitionError::NoEdge { state: "claimed" }),
        "revoking someone else's identity does not touch this claim"
    );
}

#[test]
fn review_is_by_someone_else_except_for_the_owner() {
    let (a, b) = who();
    let review = TaskState::Review {
        submitter: a,
        epoch: Epoch(3),
    };
    assert_eq!(
        next(
            &review,
            &TaskEvent::Accept {
                by: b,
                owner: false
            },
            NOW
        ),
        Ok(TaskState::Done { accepted_by: b })
    );
    assert_eq!(
        next(
            &review,
            &TaskEvent::SendBack {
                by: b,
                owner: false
            },
            NOW
        ),
        Ok(ready(3))
    );
    assert_eq!(
        next(
            &review,
            &TaskEvent::Accept {
                by: a,
                owner: false
            },
            NOW
        ),
        Err(TransitionError::SelfReview)
    );
    assert_eq!(
        next(
            &review,
            &TaskEvent::SendBack {
                by: a,
                owner: false
            },
            NOW
        ),
        Err(TransitionError::SelfReview)
    );
    assert_eq!(
        next(&review, &TaskEvent::Accept { by: a, owner: true }, NOW),
        Ok(TaskState::Done { accepted_by: a })
    );
    assert_eq!(
        next(&review, &TaskEvent::SendBack { by: a, owner: true }, NOW),
        Ok(ready(3))
    );
}

#[test]
fn every_open_state_cancels_and_a_terminal_one_has_no_edge() {
    let (a, b) = who();
    let open = [
        TaskState::Blocked {
            waiting: NonZeroU32::new(1).expect("1"),
        },
        ready(0),
        live(a, 1),
        TaskState::Review {
            submitter: a,
            epoch: Epoch(1),
        },
    ];
    for state in open {
        assert_eq!(
            next(&state, &TaskEvent::Cancel { by: b }, NOW),
            Ok(TaskState::Cancelled { by: b }),
            "{}",
            state.name()
        );
    }
    for terminal in [
        TaskState::Done { accepted_by: b },
        TaskState::Cancelled { by: b },
    ] {
        assert_eq!(
            next(&terminal, &TaskEvent::Cancel { by: a }, NOW),
            Err(TransitionError::NoEdge {
                state: terminal.name()
            })
        );
    }
}

#[test]
fn an_event_a_state_does_not_list_is_an_error_naming_the_state() {
    let (a, _) = who();
    let cases = [
        (
            ready(0),
            TaskEvent::Renew {
                by: a,
                epoch: Epoch(1),
                lease: LEASE,
            },
        ),
        (
            ready(0),
            TaskEvent::Submit {
                by: a,
                epoch: Epoch(1),
            },
        ),
        (ready(0), TaskEvent::Accept { by: a, owner: true }),
        (
            TaskState::Blocked {
                waiting: NonZeroU32::new(1).expect("1"),
            },
            TaskEvent::Claim {
                by: a,
                lease: LEASE,
            },
        ),
        (live(a, 1), TaskEvent::DepDone),
        (live(a, 1), TaskEvent::Accept { by: a, owner: true }),
    ];
    for (state, event) in cases {
        assert_eq!(
            next(&state, &event, NOW),
            Err(TransitionError::NoEdge {
                state: state.name()
            }),
            "{} {}",
            state.name(),
            event.name()
        );
    }
}

/// An event from plain numbers, so proptest can shrink them: `kind` picks the event, `agent` the
/// actor from a pool of three, `epoch` the quoted claim number.
fn event(
    pool: &[AgentId],
    kind: u8,
    agent: usize,
    epoch: u32,
    flag: bool,
    lease_s: i64,
) -> TaskEvent {
    let by = pool[agent % pool.len()];
    let lease = Millis(lease_s * 1_000);
    let epoch = Epoch(epoch);
    match kind % 10 {
        0 => TaskEvent::DepDone,
        1 => TaskEvent::Claim { by, lease },
        2 => TaskEvent::Renew { by, epoch, lease },
        3 => TaskEvent::Release { by, epoch },
        4 => TaskEvent::Submit { by, epoch },
        5 => TaskEvent::Expire,
        6 => TaskEvent::Revoke { holder: by },
        7 => TaskEvent::Accept { by, owner: flag },
        8 => TaskEvent::SendBack { by, owner: flag },
        _ => TaskEvent::Cancel { by },
    }
}

fn carried_epoch(state: &TaskState) -> Option<u32> {
    match state {
        TaskState::Ready { last_epoch } => Some(last_epoch.0),
        TaskState::Claimed(c) => Some(c.epoch.0),
        TaskState::Review { epoch, .. } => Some(epoch.0),
        _ => None,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Whatever the events and the clock: the epoch never goes down, a new holding gets a fresh one,
    /// a terminal state never changes, and a claimed task is left claimed only by a claim or a renew.
    #[test]
    fn proptest_random_event_sequences_keep_the_machines_invariants(
        steps in proptest::collection::vec((0..5_i64, any::<u8>(), 0..3_usize, 0..5_u32, any::<bool>(), 1..3_i64), 1..80),
    ) {
        let pool: Vec<AgentId> = (0..3).map(|_| AgentId::mint()).collect();
        let mut state = TaskState::born(1);
        let mut now = 0_i64;
        for (tick, kind, agent, epoch, flag, lease_s) in steps {
            now += tick * 500;
            let ev = event(&pool, kind, agent, epoch, flag, lease_s);
            let Ok(to) = next(&state, &ev, Millis(now)) else { continue };
            prop_assert!(!matches!(state, TaskState::Done { .. } | TaskState::Cancelled { .. }), "a terminal state changed");
            if let (Some(before), Some(after)) = (carried_epoch(&state), carried_epoch(&to)) {
                prop_assert!(after >= before, "epoch fell from {before} to {after}");
                let renews_own = matches!((&state, &ev), (TaskState::Claimed(c), TaskEvent::Claim { by, .. }) if c.live(Millis(now)) && *by == c.holder);
                if matches!(ev, TaskEvent::Claim { .. }) && !renews_own {
                    prop_assert_eq!(after, before + 1, "a new holding gets a fresh epoch");
                }
            }
            if let TaskState::Claimed(c) = &to {
                prop_assert!(matches!(ev, TaskEvent::Claim { .. } | TaskEvent::Renew { .. }), "only a claim or a renew leaves a task claimed");
                prop_assert!(c.until.0 > now, "a new or renewed lease ends in the future");
            }
            state = to;
        }
    }
}
