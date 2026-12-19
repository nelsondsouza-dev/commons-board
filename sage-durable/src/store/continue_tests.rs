//! Continuing a task from a checkpoint (ADR-0040), and listing a project's live tasks.

use super::testkit::{project, step_events, who, World, LEASE, T0};
use super::{Finish, Owner, StepResult};
use crate::effect::{EffectKind, EffectState};
use crate::error::{StoreError, TransitionError};
use crate::ids::Millis;
use crate::task::TaskState;
use serde_json::json;

fn next_step(checkpoint: serde_json::Value) -> Finish {
    Finish::Step {
        result: StepResult::Continue { checkpoint },
    }
}

#[test]
fn continuing_keeps_the_task_running_with_a_new_step_from_the_checkpoint() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    assert_eq!(w.store.task(t).expect("task").checkpoint, None);
    assert_eq!(w.store.task(t).expect("task").input, json!({}));
    let state = w.run_step(
        t,
        StepResult::Continue {
            checkpoint: json!({"phase": "prepared"}),
        },
    );
    assert_eq!(state, TaskState::Running);
    let view = w.store.task(t).expect("task");
    assert_eq!(view.checkpoint, Some(json!({"phase": "prepared"})));
    let effects = w.effects();
    assert_eq!(effects.len(), 2);
    assert_eq!(effects[0].3, EffectState::Done);
    assert_eq!(
        (effects[1].1, effects[1].2, &effects[1].3),
        (
            t,
            EffectKind::RunStep,
            &EffectState::Pending { attempts: 0 }
        )
    );
    let intent = w
        .store
        .effect(crate::ids::EffectId(effects[1].0))
        .expect("effect")
        .intent;
    let event: String = w
        .store
        .conn()
        .query_row("SELECT event FROM steps WHERE seq = ?1", [intent.0], |r| {
            r.get(0)
        })
        .expect("the continue step authorised the new effect");
    assert_eq!(
        event,
        r#"{"event":"continue","checkpoint":{"phase":"prepared"}}"#
    );

    let claim = w.claim("w1");
    w.finish(&claim, &next_step(json!({"phase": "done"})));
    assert_eq!(
        w.store.task(t).expect("task").checkpoint,
        Some(json!({"phase": "done"})),
        "the latest checkpoint replaces the previous one"
    );
    let claim = w.claim("w1");
    let done = Finish::Step {
        result: StepResult::Complete,
    };
    assert_eq!(w.finish(&claim, &done), Some(TaskState::Completed));
    assert_eq!(
        w.store.task(t).expect("task").checkpoint,
        Some(json!({"phase": "done"})),
        "completing keeps the last checkpoint"
    );
    assert_eq!(step_events(&w, t).len(), 5);
}

#[test]
fn a_claim_that_lost_its_lease_cannot_write_a_checkpoint() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.start(t);
    let first = w.claim("w1");
    let later = Millis(T0.0 + LEASE.0);
    let second = w
        .store
        .claim_effect(&who("w2"), later, LEASE)
        .expect("claim")
        .expect("the expired claim is claimable again");
    let id = w.fresh();
    let stale = w
        .store
        .finish_effect(&id, &first, &next_step(json!("stale")), later)
        .expect_err("fenced");
    assert!(matches!(
        stale,
        StoreError::Transition(TransitionError::StaleClaim)
    ));
    assert_eq!(w.store.task(t).expect("task").checkpoint, None);
    w.finish(&second, &next_step(json!("fresh")));
    assert_eq!(
        w.store.task(t).expect("task").checkpoint,
        Some(json!("fresh"))
    );
}

#[test]
fn a_continue_committed_before_a_crash_resumes_at_the_next_step() {
    let mut w = World::on_disk();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.run_step(
        t,
        StepResult::Continue {
            checkpoint: json!(1),
        },
    );
    w.restart(T0);
    assert_eq!(w.store.task(t).expect("task").checkpoint, Some(json!(1)));
    let claim = w.claim("w2");
    assert_eq!(
        (claim.task, claim.kind, claim.attempt),
        (t, EffectKind::RunStep, 1)
    );
}

#[test]
fn live_tasks_lists_unended_work_of_one_project_in_creation_order() {
    let mut w = World::new();
    let alpha = w.manager("alpha");
    let beta = w.manager("beta");
    let first = w.task(alpha, Owner::Project);
    let ended = w.task(alpha, Owner::Project);
    let child = w.task(alpha, Owner::Task { task: first });
    w.task(beta, Owner::Project);
    w.start(first);
    let id = w.fresh();
    w.store.abort_task(&id, ended, T0).expect("abort");
    assert_eq!(
        w.store.live_tasks(&project("alpha")).expect("live"),
        [(first, TaskState::Running), (child, TaskState::Pending)]
    );
}
