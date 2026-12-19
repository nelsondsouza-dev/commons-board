//! Crash and restart: the store is dropped mid-sequence and reopened from its file. A restart
//! loses nothing, repeats nothing, and a resumed sequence converges.

use super::sim::{ops, Op, Sim};
use super::testkit::{cmd, who, World, LEASE, T0};
use super::{Finish, Owner, SignalOutcome, StepResult};
use crate::effect::EffectState;
use crate::ids::{Millis, SignalKey};
use crate::task::{Park, TaskState};
use proptest::prelude::*;
use serde_json::json;

#[test]
fn a_crash_between_commit_and_effect_reruns_the_step_once_more_not_twice() {
    let mut w = World::on_disk();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.start(t);
    let lost = w.claim("w1");
    w.restart(Millis(T0.0 + 1));
    assert_eq!(w.effects()[0].3, EffectState::Pending { attempts: 1 });
    assert_eq!(
        w.state(t),
        TaskState::Running,
        "the task kept its place across the restart"
    );

    let retry = w
        .store
        .claim_effect(&who("w2"), T0, LEASE)
        .expect("claim")
        .expect("pending effect");
    assert_eq!((retry.effect, retry.attempt), (lost.effect, 2));
    let finish = Finish::Step {
        result: StepResult::Complete,
    };
    let stale = w.store.finish_effect(&cmd("old"), &lost, &finish, T0);
    assert!(
        stale.is_err(),
        "the worker that died cannot finish the step"
    );
    w.store
        .finish_effect(&cmd("new"), &retry, &finish, T0)
        .expect("finish");
    assert_eq!(w.state(t), TaskState::Completed);
    w.restart(T0);
    assert_eq!(w.state(t), TaskState::Completed);
    assert!(w
        .store
        .claim_effect(&who("w3"), T0, LEASE)
        .expect("claim")
        .is_none());
}

#[test]
fn a_finish_that_committed_before_the_crash_returns_its_receipt_on_retry() {
    let mut w = World::on_disk();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.start(t);
    let claim = w.claim("w1");
    let finish = Finish::Step {
        result: StepResult::Complete,
    };
    let first = w
        .store
        .finish_effect(&cmd("f"), &claim, &finish, T0)
        .expect("finish");
    w.restart(T0);
    let again = w
        .store
        .finish_effect(&cmd("f"), &claim, &finish, T0)
        .expect("retry after restart");
    assert_eq!(first, again);
}

#[test]
fn sleeping_waiting_and_held_signals_survive_a_restart() {
    let mut w = World::on_disk();
    let m = w.manager("alpha");
    let (sleeper, parent, child) = (
        w.task(m, Owner::Project),
        w.task(m, Owner::Project),
        w.task(m, Owner::Project),
    );
    let key = SignalKey::new("ci").expect("key");
    let until = Millis(T0.0 + 50);
    w.run_step(
        sleeper,
        StepResult::Sleep {
            park: Park::SignalOrUntil {
                key: key.clone(),
                until,
            },
        },
    );
    let kid = w.task(m, Owner::Task { task: parent });
    w.run_step(parent, StepResult::Wait);
    w.restart(until);
    assert!(matches!(w.state(sleeper), TaskState::Sleeping { .. }));
    assert_eq!(w.state(parent), TaskState::Waiting);

    let held = w
        .store
        .signal(&cmd("early"), child, &key, &json!(7), T0)
        .expect("signal");
    assert_eq!(held.value, SignalOutcome::Delivered);
    w.restart(until);
    assert_eq!(
        w.store.signal_value(child, &key).expect("value"),
        Some(json!(7))
    );
    assert_eq!(
        w.store.wake_due(until).expect("wake"),
        1,
        "the deadline survived too"
    );
    assert_eq!(w.state(sleeper), TaskState::Pending);
    w.run_step(kid, StepResult::Complete);
    assert_eq!(w.state(parent), TaskState::Pending);
}

#[test]
fn a_restart_between_two_commands_of_a_cascade_cannot_split_it() {
    let mut w = World::on_disk();
    let m = w.manager("alpha");
    let root = w.task(m, Owner::Project);
    let leaf = w.task(m, Owner::Task { task: root });
    w.start(root);
    w.start(leaf);
    w.store.abort_task(&cmd("abort"), root, T0).expect("abort");
    w.restart(T0);
    assert_eq!(w.state(root), TaskState::Aborted);
    assert_eq!(w.state(leaf), TaskState::Aborted);
    let pending = w
        .effects()
        .iter()
        .filter(|e| matches!(e.3, EffectState::Pending { .. }))
        .count();
    assert_eq!(pending, 2, "both interrupts were committed with the abort");
}

/// The sequence the property test found: boot recovery exhausts a parent's last attempt, which
/// fails the parent and cancels its child's effect, one recovery had already listed as claimed.
#[test]
fn recovery_skips_a_claim_that_an_earlier_release_cancelled() {
    let mut w = World::on_disk();
    let m = w.manager("alpha");
    let parent = w.task(m, Owner::Project);
    let child = w.task(m, Owner::Task { task: parent });
    w.start(parent);
    w.start(child);
    for _ in 0..crate::effect::MAX_ATTEMPTS {
        let (a, b) = (w.claim("w1"), w.claim("w2"));
        assert_eq!((a.task, b.task), (parent, child));
        w.restart(T0);
    }
    assert_eq!(w.effects()[0].3, EffectState::Exhausted);
    assert_eq!(w.effects()[1].3, EffectState::Cancelled);
    assert!(matches!(w.state(parent), TaskState::Failed { .. }));
    assert_eq!(w.state(child), TaskState::Aborted);
}

/// A restart after every command that leaves no claim outstanding changes nothing: the
/// reopened store holds exactly the rows a store that never restarted holds.
fn assert_restarting_without_claims_is_invisible(seq: &[Op]) -> Result<(), TestCaseError> {
    let mut steady = Sim::new(World::new());
    let mut crashy = Sim::new(World::on_disk());
    for op in seq {
        steady.apply(op);
        crashy.apply(op);
        if !crashy.has_claims() {
            crashy.restart();
        }
    }
    prop_assert_eq!(steady.dump(), crashy.dump());
    Ok(())
}

/// Restarts anywhere, claims in flight or not, keep every invariant, and the outbox then
/// drains to a state with no live task and no open effect.
fn assert_restarts_anywhere_converge(seq: &[Op], every: usize) -> Result<(), TestCaseError> {
    let mut sim = Sim::new(World::on_disk());
    for (i, op) in seq.iter().enumerate() {
        sim.apply(op);
        if i % every == 0 {
            sim.restart();
        }
    }
    sim.restart();
    sim.drain();
    let live: i64 = sim
        .w
        .store
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM tasks WHERE status NOT IN ('completed', 'failed', 'aborted')",
            [],
            |r| r.get(0),
        )
        .expect("count");
    let open: i64 = sim
        .w
        .store
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM effects WHERE status IN ('pending', 'claimed')",
            [],
            |r| r.get(0),
        )
        .expect("count");
    prop_assert_eq!((live, open), (0, 0));
    Ok(())
}

/// Each property runs 24 cases in all, as six tests of four, so a runner that runs tests in parallel
/// spends the time of four cases (each reopens an on-disk database, which waits on the disk), not 24.
macro_rules! property_shards {
    ($($a:ident, $b:ident);* $(;)?) => {
        proptest! {
            #![proptest_config(ProptestConfig::with_cases(4))]
            $(
                #[test]
                fn $a(seq in ops()) {
                    assert_restarting_without_claims_is_invisible(&seq)?;
                }

                #[test]
                fn $b(seq in ops(), every in 1usize..6) {
                    assert_restarts_anywhere_converge(&seq, every)?;
                }
            )*
        }
    };
}

property_shards! {
    restarting_without_claims_in_flight_is_invisible_shard_0, restarts_anywhere_keep_invariants_and_resume_converges_shard_0;
    restarting_without_claims_in_flight_is_invisible_shard_1, restarts_anywhere_keep_invariants_and_resume_converges_shard_1;
    restarting_without_claims_in_flight_is_invisible_shard_2, restarts_anywhere_keep_invariants_and_resume_converges_shard_2;
    restarting_without_claims_in_flight_is_invisible_shard_3, restarts_anywhere_keep_invariants_and_resume_converges_shard_3;
    restarting_without_claims_in_flight_is_invisible_shard_4, restarts_anywhere_keep_invariants_and_resume_converges_shard_4;
    restarting_without_claims_in_flight_is_invisible_shard_5, restarts_anywhere_keep_invariants_and_resume_converges_shard_5;
}
