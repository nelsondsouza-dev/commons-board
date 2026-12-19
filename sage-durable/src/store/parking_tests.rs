//! Parking on time and signals, waiting on child tasks, bottom-up abort and the step limit.

use super::testkit::{cmd, effect_rows, key, sleep_on, step_events, World, T0};
use super::{Finish, Owner, SignalOutcome, StepResult};
use crate::effect::{EffectKind, EffectState};
use crate::error::Refusal;
use crate::ids::{Millis, TaskId};
use crate::task::{FailReason, Park, TaskState};
use serde_json::json;

#[test]
fn a_sleeping_task_wakes_when_its_deadline_passes_and_not_before() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    let until = Millis(T0.0 + 100);
    assert!(matches!(
        w.run_step(
            t,
            StepResult::Sleep {
                park: Park::Until { until }
            }
        ),
        TaskState::Sleeping { .. }
    ));
    assert_eq!(w.store.wake_due(Millis(until.0 - 1)).expect("early"), 0);
    assert_eq!(w.store.wake_due(until).expect("due"), 1);
    assert_eq!(w.state(t), TaskState::Pending);
    assert_eq!(
        w.store.wake_due(until).expect("again"),
        0,
        "waking converges"
    );
}

#[test]
fn a_signal_wakes_a_task_sleeping_on_its_key_and_a_deadline_expires_the_key() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let (woken, expired, other) = (
        w.task(m, Owner::Project),
        w.task(m, Owner::Project),
        w.task(m, Owner::Project),
    );
    for t in [woken, expired, other] {
        let result = sleep_on("ci", if t == expired { Some(T0.0 + 10) } else { None });
        w.run_step(t, result);
    }
    let value = json!({"green": true});
    let out = w
        .store
        .signal(&cmd("s1"), woken, &key("ci"), &value, T0)
        .expect("signal")
        .value;
    assert_eq!(out, SignalOutcome::Delivered);
    assert_eq!(w.state(woken), TaskState::Pending);
    assert_eq!(
        w.store.signal_value(woken, &key("ci")).expect("value"),
        Some(value.clone())
    );
    let wrong = w
        .store
        .signal(&cmd("s2"), other, &key("nope"), &value, T0)
        .expect("signal")
        .value;
    assert_eq!(
        wrong,
        SignalOutcome::Delivered,
        "held for a later sleep, it does not wake this park"
    );
    assert!(matches!(w.state(other), TaskState::Sleeping { .. }));

    assert_eq!(w.store.wake_due(Millis(T0.0 + 10)).expect("due"), 1);
    assert_eq!(w.state(expired), TaskState::Pending);
    let late = w
        .store
        .signal(&cmd("s3"), expired, &key("ci"), &value, T0)
        .expect("signal")
        .value;
    assert_eq!(late, SignalOutcome::Closed);
    assert_eq!(
        w.store.signal_value(expired, &key("ci")).expect("value"),
        None
    );
}

#[test]
fn an_early_signal_is_held_and_wakes_the_next_sleep_at_once_and_a_key_serves_one_wait() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.start(t);
    let value = json!(1);
    assert_eq!(
        w.store
            .signal(&cmd("a"), t, &key("go"), &value, T0)
            .expect("signal")
            .value,
        SignalOutcome::Delivered
    );
    assert_eq!(
        w.store
            .signal(&cmd("b"), t, &key("go"), &json!(2), T0)
            .expect("signal")
            .value,
        SignalOutcome::Duplicate
    );
    let claim = w.claim("w1");
    let result = sleep_on("go", None);
    let settled = w.finish(&claim, &Finish::Step { result }).expect("state");
    assert_eq!(
        settled,
        TaskState::Pending,
        "the held value woke it in the same transaction"
    );
    assert_eq!(
        w.store.signal_value(t, &key("go")).expect("value"),
        Some(value)
    );

    w.start(t);
    let claim = w.claim("w1");
    let again = Finish::Step {
        result: sleep_on("go", None),
    };
    let failed = w
        .store
        .finish_effect(&cmd("again"), &claim, &again, T0)
        .expect("a refused result finishes the claim")
        .value;
    assert_eq!(
        failed,
        Some(TaskState::Failed {
            reason: FailReason::Refused {
                refusal: Refusal::KeyUsed { key: "go".into() }
            }
        })
    );
}

#[test]
fn signals_for_ended_or_unknown_tasks_say_so() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.store.abort_task(&cmd("ab"), t, T0).expect("abort");
    let closed = w
        .store
        .signal(&cmd("s"), t, &key("k"), &json!(0), T0)
        .expect("signal");
    assert_eq!(closed.value, SignalOutcome::Closed);
    let gone = w
        .store
        .signal(&cmd("n"), TaskId(404), &key("k"), &json!(0), T0)
        .expect("signal");
    assert_eq!(gone.value, SignalOutcome::NotFound);
}

#[test]
fn a_parent_waits_for_all_children_and_wakes_when_the_last_one_ends() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let parent = w.task(m, Owner::Project);
    let (c1, c2) = (
        w.task(m, Owner::Task { task: parent }),
        w.task(m, Owner::Task { task: parent }),
    );
    assert_eq!(w.run_step(parent, StepResult::Wait), TaskState::Waiting);
    w.store.abort_task(&cmd("a1"), c1, T0).expect("abort c1");
    assert_eq!(w.state(parent), TaskState::Waiting);
    w.run_step(c2, StepResult::Complete);
    assert_eq!(w.state(parent), TaskState::Pending);
    assert_eq!(
        step_events(&w, parent).last().map(String::as_str),
        Some(r#"{"event":"children_settled"}"#)
    );
}

#[test]
fn waiting_with_nothing_live_wakes_at_once_and_completing_with_live_children_fails_the_task() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let lone = w.task(m, Owner::Project);
    assert_eq!(w.run_step(lone, StepResult::Wait), TaskState::Pending);
    let parent = w.task(m, Owner::Project);
    let child = w.task(m, Owner::Task { task: parent });
    w.start(parent);
    let claim = w.claim("w1");
    let finish = Finish::Step {
        result: StepResult::Complete,
    };
    let failed = w
        .store
        .finish_effect(&cmd("c"), &claim, &finish, T0)
        .expect("a refused result finishes the claim")
        .value;
    assert_eq!(
        failed,
        Some(TaskState::Failed {
            reason: FailReason::Refused {
                refusal: Refusal::ChildrenLive
            }
        })
    );
    assert_eq!(w.state(child), TaskState::Aborted);
}

#[test]
fn aborting_a_task_aborts_its_subtree_deepest_first_and_interrupts_the_running() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let root = w.task(m, Owner::Project);
    let mid = w.task(m, Owner::Task { task: root });
    let leaf = w.task(m, Owner::Task { task: mid });
    let idle = w.task(m, Owner::Task { task: root });
    w.run_step(leaf, sleep_on("never", None));
    w.start(root);
    w.start(mid);
    w.store.abort_task(&cmd("abort"), root, T0).expect("abort");
    for t in [root, mid, leaf, idle] {
        assert_eq!(w.state(t), TaskState::Aborted, "{t:?}");
    }
    let order: Vec<(TaskId, EffectKind)> = w
        .effects()
        .into_iter()
        .filter(|(_, _, _, state)| *state == EffectState::Pending { attempts: 0 })
        .map(|(_, task, kind, _)| (task, kind))
        .collect();
    assert_eq!(
        order,
        [(mid, EffectKind::Interrupt), (root, EffectKind::Interrupt)]
    );
    assert!(effect_rows(w.store.conn())
        .iter()
        .filter(|e| e.2 == EffectKind::RunStep)
        .all(|e| e.3 == EffectState::Done || e.3 == EffectState::Cancelled));
    let first = w.claim("w1");
    assert_eq!((first.task, first.kind), (mid, EffectKind::Interrupt));
}

#[test]
fn a_failed_task_aborts_what_it_owns_and_a_waiting_parent_is_not_resumed_by_its_own_cascade() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let parent = w.task(m, Owner::Project);
    let child = w.task(m, Owner::Task { task: parent });
    w.run_step(parent, StepResult::Wait);
    w.start(child);
    let claim = w.claim("w1");
    assert_eq!(claim.task, child);
    let fail = Finish::Step {
        result: StepResult::Fail {
            message: "boom".into(),
        },
    };
    w.finish(&claim, &fail);
    assert_eq!(
        w.state(parent),
        TaskState::Pending,
        "its only child ended, so it wakes"
    );
    let blocked = w.task(m, Owner::Task { task: parent });
    w.run_step(parent, StepResult::Wait);
    w.store.abort_task(&cmd("x"), parent, T0).expect("abort");
    assert_eq!(w.state(blocked), TaskState::Aborted);
    assert_eq!(w.state(parent), TaskState::Aborted);
}

#[test]
fn a_task_stops_at_the_step_limit_instead_of_growing_its_log() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    let limit = super::tasks::MAX_TASK_STEPS;
    let mut cycles = 0;
    while !w.state(t).is_terminal() {
        assert!(cycles <= limit, "the task must stop by itself");
        w.start(t);
        let claim = w.claim("w1");
        let park = StepResult::Sleep {
            park: Park::Until { until: T0 },
        };
        w.finish(&claim, &Finish::Step { result: park });
        w.store.wake_due(T0).expect("wake");
        cycles += 1;
    }
    assert_eq!(
        w.state(t),
        TaskState::Failed {
            reason: FailReason::StepLimit
        }
    );
    assert_eq!(step_events(&w, t).len() as i64, limit);
}
