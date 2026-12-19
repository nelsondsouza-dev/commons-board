//! Admission: a manager starts its project's tasks, at most `limit` admitted at once, and the
//! count and the start are one transaction.

use super::testkit::{cmd, project, World, T0};
use super::Owner;
use crate::error::StoreError;
use crate::manager::ManagerEvent;
use crate::task::TaskState;
use std::num::NonZeroU32;

fn limit(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).expect("non-zero")
}

#[test]
fn a_start_over_the_limit_is_refused_and_changes_nothing() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let (a, b) = (w.task(m, Owner::Project), w.task(m, Owner::Project));
    w.store
        .start_task(&cmd("a"), m, a, limit(1), T0)
        .expect("room for one");
    let steps = w.store.task(b).expect("task");
    let err = w
        .store
        .start_task(&cmd("b"), m, b, limit(1), T0)
        .expect_err("one is admitted already");
    assert!(matches!(err, StoreError::AtCapacity(p) if p == project("alpha")));
    assert_eq!(w.store.task(b).expect("task"), steps);
    assert_eq!(w.state(b), TaskState::Pending);
    assert_eq!(w.effects().len(), 1, "no intent for the refused start");
}

#[test]
fn an_ended_task_makes_room_and_a_pending_one_does_not_take_any() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let (a, b, c) = (
        w.task(m, Owner::Project),
        w.task(m, Owner::Project),
        w.task(m, Owner::Project),
    );
    w.store
        .start_task(&cmd("a"), m, a, limit(1), T0)
        .expect("a starts; b and c are pending and not counted");
    w.store.abort_task(&cmd("abort"), a, T0).expect("a ends");
    w.store
        .start_task(&cmd("b"), m, b, limit(1), T0)
        .expect("room again");
    assert!(w.store.start_task(&cmd("c"), m, c, limit(1), T0).is_err());
}

#[test]
fn only_the_active_manager_of_the_tasks_project_starts_them() {
    let mut w = World::new();
    let (alpha, beta) = (w.manager("alpha"), w.manager("beta"));
    let t = w.task(alpha, Owner::Project);
    let err = w
        .store
        .start_task(&cmd("foreign"), beta, t, limit(9), T0)
        .expect_err("another project's manager");
    assert!(matches!(err, StoreError::ForeignTask(task) if task == t));
    w.store
        .manager_event(&cmd("release"), alpha, ManagerEvent::Release, T0)
        .expect("release");
    let err = w
        .store
        .start_task(&cmd("stale"), alpha, t, limit(9), T0)
        .expect_err("a released manager");
    assert!(matches!(err, StoreError::ManagerNotActive(m) if m == alpha));
    assert_eq!(w.state(t), TaskState::Pending);
}

#[test]
fn a_retry_of_a_start_returns_its_receipt_and_the_limit_is_part_of_the_request() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    let first = w
        .store
        .start_task(&cmd("s"), m, t, limit(2), T0)
        .expect("start");
    let again = w
        .store
        .start_task(&cmd("s"), m, t, limit(2), T0)
        .expect("a retry");
    assert_eq!(first, again);
    let other = w.store.start_task(&cmd("s"), m, t, limit(3), T0);
    assert!(matches!(other, Err(StoreError::ReceiptConflict(_))));
}
