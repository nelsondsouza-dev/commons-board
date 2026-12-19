//! ADR-0038, Decisions applied: a refused step result fails the task at once, and a paused
//! project stops new claims and starts while running work finishes.

use super::testkit::{cmd, key, project, sleep_on, step_events, who, World, LEASE, NO_LIMIT, T0};
use super::{Finish, Owner, SignalOutcome, StepResult};
use crate::effect::{EffectKind, EffectState};
use crate::error::{Machine, Refusal, StoreError, TransitionError};
use crate::ids::{EffectId, Millis, ProjectId, TaskId};
use crate::project::ProjectEvent;
use crate::task::{FailReason, TaskState};
use serde_json::json;

fn refused(refusal: Refusal) -> TaskState {
    TaskState::Failed {
        reason: FailReason::Refused { refusal },
    }
}

fn pause(w: &mut World, name: &str) {
    let id = w.fresh();
    w.store
        .project_event(&id, &project(name), ProjectEvent::Pause, T0)
        .expect("pause");
}

fn resume(w: &mut World, name: &str) {
    let id = w.fresh();
    w.store
        .project_event(&id, &project(name), ProjectEvent::Resume, T0)
        .expect("resume");
}

#[test]
fn a_used_signal_key_fails_the_task_at_once_and_the_step_never_runs_again() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    let signal = w
        .store
        .signal(&cmd("s"), t, &key("go"), &json!(1), T0)
        .expect("signal");
    assert_eq!(signal.value, SignalOutcome::Delivered);
    assert_eq!(
        w.run_step(t, sleep_on("go", None)),
        TaskState::Pending,
        "the held value woke the sleep and consumed the key"
    );
    w.start(t);
    let claim = w.claim("w1");
    let again = Finish::Step {
        result: sleep_on("go", None),
    };
    let receipt = w
        .store
        .finish_effect(&cmd("again"), &claim, &again, T0)
        .expect("a refused result finishes the claim");
    let failed = refused(Refusal::KeyUsed { key: "go".into() });
    assert_eq!(receipt.value, Some(failed.clone()));
    assert_eq!(w.state(t), failed);

    let kinds: Vec<_> = w.effects().into_iter().map(|e| (e.2, e.3)).collect();
    assert_eq!(
        kinds[1],
        (EffectKind::RunStep, EffectState::Done),
        "claimed once, finished, never released"
    );
    assert_eq!(
        kinds[2],
        (EffectKind::Interrupt, EffectState::Pending { attempts: 0 }),
        "whatever still works on the task is told to stop"
    );
    assert_eq!(
        step_events(&w, t).last().map(String::as_str),
        Some(
            r#"{"event":"fail","reason":{"reason":"refused","refusal":{"refusal":"key_used","key":"go"}}}"#
        )
    );

    let after = w
        .store
        .claim_effect(&who("w2"), Millis(T0.0 + 10 * LEASE.0), LEASE)
        .expect("claim")
        .expect("only the interrupt is left");
    assert_eq!(after.kind, EffectKind::Interrupt);
    let retry = w
        .store
        .finish_effect(&cmd("again"), &claim, &again, T0)
        .expect("the same command returns its receipt");
    assert_eq!(retry, receipt);
}

#[test]
fn completing_with_live_children_fails_the_task_and_aborts_them_without_a_retry() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let parent = w.task(m, Owner::Project);
    let child = w.task(m, Owner::Task { task: parent });
    w.start(parent);
    let claim = w.claim("w1");
    let done = Finish::Step {
        result: StepResult::Complete,
    };
    let receipt = w
        .store
        .finish_effect(&cmd("c"), &claim, &done, T0)
        .expect("a refused result finishes the claim");
    assert_eq!(receipt.value, Some(refused(Refusal::ChildrenLive)));
    assert_eq!(w.state(child), TaskState::Aborted);
    assert_eq!(claim.attempt, 1);
    assert_eq!(
        w.effects()[0].3,
        EffectState::Done,
        "the refused step is finished, not left to expire and rerun"
    );
}

#[test]
fn a_transient_failure_is_not_a_refusal_and_the_claim_stays_to_be_retried() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.start(t);
    let claim = w.claim("w1");
    let steps = |w: &World| -> i64 {
        w.store
            .conn()
            .query_row("SELECT COUNT(*) FROM steps", [], |r| r.get(0))
            .expect("count")
    };
    let before = steps(&w);
    w.store
        .conn()
        .execute_batch(
            "CREATE TRIGGER no_task_writes BEFORE UPDATE ON tasks
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .expect("arm");
    let done = Finish::Step {
        result: StepResult::Complete,
    };
    let err = w
        .store
        .finish_effect(&cmd("c"), &claim, &done, T0)
        .expect_err("storage fails");
    assert!(matches!(err, StoreError::Sqlite(_)), "{err}");
    assert_eq!(err.refusal(), None);
    w.store
        .conn()
        .execute_batch("DROP TRIGGER no_task_writes")
        .expect("disarm");
    assert_eq!(steps(&w), before, "nothing of the finish committed");
    assert_eq!(w.state(t), TaskState::Running);
    assert!(matches!(w.effects()[0].3, EffectState::Claimed { .. }));
    w.store
        .finish_effect(&cmd("c2"), &claim, &done, T0)
        .expect("the retry succeeds");
    assert_eq!(w.state(t), TaskState::Completed);
}

#[test]
fn only_errors_of_applying_a_task_event_are_refusals() {
    let illegal = StoreError::Transition(TransitionError::Illegal {
        machine: Machine::Task,
        state: "pending",
        event: "complete",
    });
    assert_eq!(
        illegal.refusal(),
        Some(Refusal::IllegalTransition {
            state: "pending".into(),
            event: "complete".into()
        })
    );
    let mismatch = StoreError::Transition(TransitionError::WakeMismatch);
    assert_eq!(mismatch.refusal(), Some(Refusal::WakeMismatch));
    assert_eq!(
        StoreError::ChildrenLive(TaskId(1)).refusal(),
        Some(Refusal::ChildrenLive)
    );
    let used = StoreError::KeyUsed {
        task: TaskId(1),
        key: "k".into(),
    };
    assert_eq!(used.refusal(), Some(Refusal::KeyUsed { key: "k".into() }));
    let transient = [
        StoreError::Sqlite(rusqlite::Error::InvalidQuery),
        StoreError::Transition(TransitionError::StaleClaim),
        StoreError::Transition(TransitionError::Illegal {
            machine: Machine::Effect,
            state: "done",
            event: "finish",
        }),
        StoreError::Transition(TransitionError::Illegal {
            machine: Machine::Signal,
            state: "absent",
            event: "consume",
        }),
        StoreError::WrongEffectKind(EffectId(1)),
        StoreError::ProjectNotActive(ProjectId::new("alpha").expect("slug")),
    ];
    for err in transient {
        assert_eq!(err.refusal(), None, "{err}");
    }
}

#[test]
fn pausing_stops_new_claims_and_resuming_allows_them() {
    let mut w = World::new();
    let (a, b) = (w.manager("alpha"), w.manager("beta"));
    let ta = w.task(a, Owner::Project);
    let tb = w.task(b, Owner::Project);
    w.start(ta);
    w.start(tb);
    pause(&mut w, "alpha");
    let claim = w.claim("w1");
    assert_eq!(
        claim.task, tb,
        "the other project's effect is still claimed"
    );
    assert!(
        w.store
            .claim_effect(&who("w2"), T0, LEASE)
            .expect("claim")
            .is_none(),
        "alpha's pending run_step is not claimable while paused"
    );
    assert_eq!(w.effects()[0].3, EffectState::Pending { attempts: 0 });
    resume(&mut w, "alpha");
    let claim = w.claim("w2");
    assert_eq!((claim.task, claim.attempt), (ta, 1));
}

#[test]
fn work_already_running_finishes_while_the_project_is_paused() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.start(t);
    let claim = w.claim("w1");
    pause(&mut w, "alpha");
    let done = Finish::Step {
        result: StepResult::Complete,
    };
    assert_eq!(w.finish(&claim, &done), Some(TaskState::Completed));
}

#[test]
fn a_lease_that_ends_in_a_paused_project_is_released_not_reclaimed() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.start(t);
    let lost = w.claim("w1");
    pause(&mut w, "alpha");
    let late = Millis(T0.0 + 10 * LEASE.0);
    assert!(w
        .store
        .claim_effect(&who("w2"), late, LEASE)
        .expect("claim")
        .is_none());
    assert_eq!(w.effects()[0].3, EffectState::Pending { attempts: 1 });
    resume(&mut w, "alpha");
    let again = w
        .store
        .claim_effect(&who("w2"), late, LEASE)
        .expect("claim")
        .expect("claimable again");
    assert_eq!((again.effect, again.attempt), (lost.effect, 2));
}

#[test]
fn a_paused_project_starts_no_task_until_it_resumes() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    pause(&mut w, "alpha");
    let err = w
        .store
        .start_task(&cmd("s"), m, t, NO_LIMIT, T0)
        .expect_err("paused project");
    assert!(matches!(err, StoreError::ProjectNotActive(p) if p == project("alpha")));
    assert_eq!(w.state(t), TaskState::Pending);
    assert!(w.effects().is_empty(), "no intent was committed");
    resume(&mut w, "alpha");
    let m = w.manager("alpha");
    assert_eq!(
        w.store
            .start_task(&cmd("s2"), m, t, NO_LIMIT, T0)
            .expect("start")
            .value,
        TaskState::Running
    );
}

#[test]
fn interrupts_stay_claimable_while_paused_because_they_only_stop_work() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.start(t);
    w.claim("w1");
    pause(&mut w, "alpha");
    w.store.abort_task(&cmd("a"), t, T0).expect("abort");
    let interrupt = w.claim("w2");
    assert_eq!(interrupt.kind, EffectKind::Interrupt);
}
