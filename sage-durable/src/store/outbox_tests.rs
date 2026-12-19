//! The effect outbox, parking, child tasks and bottom-up abort against a real SQLite store.

use super::testkit::{cmd, step_events, who, World, LEASE, T0};
use super::{Finish, Owner, StepResult};
use crate::effect::{EffectKind, EffectState, MAX_ATTEMPTS};
use crate::error::{StoreError, TransitionError};
use crate::ids::Millis;
use crate::task::{FailReason, TaskState};

#[test]
fn starting_a_task_commits_the_intent_before_anything_can_claim_it() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    assert!(w
        .store
        .claim_effect(&who("w1"), T0, LEASE)
        .expect("claim")
        .is_none());
    w.start(t);
    let rows = w.effects();
    assert_eq!(rows.len(), 1);
    let (id, task, kind, state) = &rows[0];
    assert_eq!(
        (*task, *kind, state),
        (
            t,
            EffectKind::RunStep,
            &EffectState::Pending { attempts: 0 }
        )
    );
    let effect = w.store.effect(crate::ids::EffectId(*id)).expect("effect");
    let intent: String = w
        .store
        .conn()
        .query_row(
            "SELECT event FROM steps WHERE seq = ?1",
            [effect.intent.0],
            |r| r.get(0),
        )
        .expect("the intent step exists");
    assert_eq!(intent, r#"{"event":"start"}"#);
    assert_eq!(w.state(t), TaskState::Running);
}

#[test]
fn a_step_result_commits_with_the_claim_that_produced_it() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    assert_eq!(w.run_step(t, StepResult::Complete), TaskState::Completed);
    assert_eq!(w.effects()[0].3, EffectState::Done);
    assert_eq!(
        step_events(&w, t),
        [
            r#"{"event":"created"}"#,
            r#"{"event":"start"}"#,
            r#"{"event":"complete"}"#
        ]
    );
}

#[test]
fn a_finish_by_a_worker_whose_lease_was_taken_over_is_refused() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.start(t);
    let stale = w.claim("w1");
    let later = Millis(T0.0 + LEASE.0);
    let current = w
        .store
        .claim_effect(&who("w2"), later, LEASE)
        .expect("take over")
        .expect("claim");
    assert_eq!((current.attempt, current.owner.as_str()), (2, "w2"));
    let finish = Finish::Step {
        result: StepResult::Complete,
    };
    let err = w
        .store
        .finish_effect(&cmd("late"), &stale, &finish, later)
        .expect_err("fenced");
    assert!(matches!(
        err,
        StoreError::Transition(TransitionError::StaleClaim)
    ));
    assert_eq!(w.state(t), TaskState::Running);
    w.store
        .finish_effect(&cmd("ok"), &current, &finish, later)
        .expect("the current claim finishes");
    assert_eq!(w.state(t), TaskState::Completed);
}

#[test]
fn a_live_lease_is_not_claimable_and_an_ended_one_is() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.start(t);
    w.claim("w1");
    let during = Millis(T0.0 + LEASE.0 - 1);
    assert!(w
        .store
        .claim_effect(&who("w2"), during, LEASE)
        .expect("claim")
        .is_none());
    let ended = Millis(T0.0 + LEASE.0);
    assert!(w
        .store
        .claim_effect(&who("w2"), ended, LEASE)
        .expect("claim")
        .is_some());
}

#[test]
fn an_effect_claimed_the_maximum_times_without_finishing_fails_its_task() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.start(t);
    let mut now = T0;
    for attempt in 1..=MAX_ATTEMPTS {
        let claim = w
            .store
            .claim_effect(&who("w"), now, LEASE)
            .expect("claim")
            .expect("claimable");
        assert_eq!(claim.attempt, attempt);
        now = Millis(now.0 + LEASE.0);
    }
    assert!(w
        .store
        .claim_effect(&who("w"), now, LEASE)
        .expect("claim")
        .is_some());
    assert_eq!(
        w.state(t),
        TaskState::Failed {
            reason: FailReason::Exhausted
        }
    );
    let rows = w.effects();
    assert_eq!(rows[0].3, EffectState::Exhausted);
    assert_eq!(
        (rows[1].2, &rows[1].3),
        (
            EffectKind::Interrupt,
            &EffectState::Claimed {
                owner: who("w"),
                attempt: 1,
                until: Millis(now.0 + LEASE.0),
            }
        )
    );
}

#[test]
fn opening_the_store_again_releases_claims_and_exhausts_the_spent_ones() {
    let mut w = World::on_disk();
    let m = w.manager("alpha");
    let (a, b) = (w.task(m, Owner::Project), w.task(m, Owner::Project));
    w.start(a);
    w.start(b);
    let (first, second) = (w.claim("w1"), w.claim("w1"));
    assert_eq!((first.task, second.task), (a, b));
    w.store
        .conn()
        .execute(
            "UPDATE effects SET state = json_set(state, '$.attempt', ?1) WHERE id = ?2",
            rusqlite::params![MAX_ATTEMPTS, second.effect.0],
        )
        .expect("age the second claim");
    w.restart(Millis(T0.0 + 1));
    assert_eq!(w.effects()[0].3, EffectState::Pending { attempts: 1 });
    assert_eq!(w.effects()[1].3, EffectState::Exhausted);
    assert_eq!(
        w.state(b),
        TaskState::Failed {
            reason: FailReason::Exhausted
        }
    );
    assert_eq!(w.state(a), TaskState::Running);
    let again = w
        .store
        .claim_effect(&who("w2"), T0, LEASE)
        .expect("claim")
        .expect("the released effect");
    assert_eq!((again.effect, again.attempt), (first.effect, 2));
}

#[test]
fn every_claim_gets_a_fresh_high_entropy_fence() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.start(t);

    let first = w.claim("w1");
    assert_eq!(first.fence.len(), 64);
    assert!(first.fence.chars().all(|ch| ch.is_ascii_hexdigit()));

    let later = Millis(T0.0 + LEASE.0);
    let second = w
        .store
        .claim_effect(&who("w2"), later, LEASE)
        .expect("take over")
        .expect("claim");
    assert_eq!(second.attempt, 2);
    assert_ne!(first.fence, second.fence, "a fence must never be reused");
}

#[test]
fn a_forged_fence_with_the_current_attempt_is_refused() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.start(t);
    let claim = w.claim("w1");

    let mut forged = claim.clone();
    forged.fence = "0".repeat(64);
    let finish = Finish::Step {
        result: StepResult::Complete,
    };
    let err = w
        .store
        .finish_effect(&cmd("forged"), &forged, &finish, T0)
        .expect_err("a wrong fence must not finish the claim");
    assert!(matches!(
        err,
        StoreError::Transition(TransitionError::StaleClaim)
    ));
    assert_eq!(w.state(t), TaskState::Running);

    w.store
        .finish_effect(&cmd("real"), &claim, &finish, T0)
        .expect("the real fence finishes");
    assert_eq!(w.state(t), TaskState::Completed);
}

#[test]
fn finishing_with_the_wrong_kind_of_result_is_refused() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.start(t);
    let claim = w.claim("w1");
    let err = w
        .store
        .finish_effect(&cmd("c"), &claim, &Finish::Interrupted, T0)
        .expect_err("kind");
    assert!(matches!(err, StoreError::WrongEffectKind(_)));
}
