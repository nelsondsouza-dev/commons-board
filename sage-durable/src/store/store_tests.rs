//! Projects, managers, receipts and task creation against a real SQLite store.

use super::testkit::{cmd, project, registry, World, T0};
use super::Owner;
use crate::error::{StoreError, TransitionError};
use crate::ids::{ManagerId, Millis, TaskId};
use crate::manager::{ManagerEvent, ManagerState};
use crate::project::{ProjectEvent, ProjectState};
use crate::task::TaskState;
use serde_json::json;

fn count(w: &World, sql: &str) -> i64 {
    w.store
        .conn()
        .query_row(sql, [], |r| r.get(0))
        .expect("count")
}

#[test]
fn seeding_registers_projects_once_and_keeps_their_state() {
    let mut w = World::new();
    let reg = registry(w.dir.path());
    assert_eq!(w.store.seed_projects(&reg, T0).expect("reseed"), 0);
    let steps = count(&w, "SELECT COUNT(*) FROM steps");
    assert_eq!(
        steps, 2,
        "one creation step per project, none for the reseed"
    );

    let paused = w
        .store
        .project_event(&cmd("p"), &project("alpha"), ProjectEvent::Pause, T0)
        .expect("pause")
        .value;
    assert_eq!(paused, ProjectState::Paused);
    assert_eq!(w.store.seed_projects(&reg, T0).expect("reseed"), 0);
    let view = w.store.project(&project("alpha")).expect("project");
    assert_eq!(view.state, ProjectState::Paused);
    assert_eq!(view.record, reg.projects[0]);
}

#[test]
fn unknown_projects_are_refused_without_a_trace() {
    let mut w = World::new();
    let before = count(&w, "SELECT COUNT(*) FROM steps");
    let err = w
        .store
        .project_event(&cmd("x"), &project("nope"), ProjectEvent::Pause, T0)
        .expect_err("unknown");
    assert!(matches!(err, StoreError::UnknownProject(_)));
    assert!(matches!(
        w.store.ensure_manager(&cmd("y"), &project("nope"), T0),
        Err(StoreError::UnknownProject(_))
    ));
    assert_eq!(count(&w, "SELECT COUNT(*) FROM steps"), before);
    assert_eq!(count(&w, "SELECT COUNT(*) FROM receipts"), 0);
}

#[test]
fn a_retried_command_returns_the_same_receipt_without_running_again() {
    let mut w = World::new();
    let first = w
        .store
        .ensure_manager(&cmd("c1"), &project("alpha"), T0)
        .expect("first");
    let steps = count(&w, "SELECT COUNT(*) FROM steps");
    let later = Millis(T0.0 + 99);
    let again = w
        .store
        .ensure_manager(&cmd("c1"), &project("alpha"), later)
        .expect("retry");
    assert_eq!(first, again);
    assert_eq!(count(&w, "SELECT COUNT(*) FROM steps"), steps);

    let released = ManagerEvent::Release;
    let done = w
        .store
        .manager_event(&cmd("c2"), first.value, released, T0)
        .expect("release");
    assert_eq!(done.value, ManagerState::Released);
    let retry = w
        .store
        .manager_event(&cmd("c2"), first.value, released, T0)
        .expect("retry");
    assert_eq!(
        done, retry,
        "the retry returns the stored outcome, not an illegal-transition error"
    );
}

#[test]
fn a_command_id_reused_for_another_request_is_refused() {
    let mut w = World::new();
    w.store
        .ensure_manager(&cmd("c1"), &project("alpha"), T0)
        .expect("first");
    let err = w
        .store
        .ensure_manager(&cmd("c1"), &project("beta"), T0)
        .expect_err("different request");
    assert!(matches!(err, StoreError::ReceiptConflict(id) if id == cmd("c1")));
    assert_eq!(w.store.live_manager(&project("beta")).expect("query"), None);
}

#[test]
fn a_refused_command_stores_no_receipt_and_changes_nothing() {
    let mut w = World::new();
    let m = w.manager("alpha");
    w.store
        .manager_event(&cmd("r"), m, ManagerEvent::Release, T0)
        .expect("release");
    let steps = count(&w, "SELECT COUNT(*) FROM steps");
    let receipts = count(&w, "SELECT COUNT(*) FROM receipts");
    let err = w
        .store
        .manager_event(&cmd("again"), m, ManagerEvent::Release, T0)
        .expect_err("released is terminal");
    assert!(matches!(
        err,
        StoreError::Transition(TransitionError::Illegal { .. })
    ));
    assert_eq!(count(&w, "SELECT COUNT(*) FROM steps"), steps);
    assert_eq!(count(&w, "SELECT COUNT(*) FROM receipts"), receipts);
}

#[test]
fn a_project_has_one_live_manager_and_a_released_one_is_replaced() {
    let mut w = World::new();
    let first = w.manager("alpha");
    assert_eq!(w.manager("alpha"), first, "ensure returns the live manager");
    assert_ne!(w.manager("beta"), first);
    w.store
        .manager_event(&cmd("rel"), first, ManagerEvent::Release, T0)
        .expect("release");
    let second = w.manager("alpha");
    assert_ne!(second, first);
    assert_eq!(
        w.store.manager_state(first).expect("state"),
        ManagerState::Released
    );
    assert_eq!(
        w.store.live_manager(&project("alpha")).expect("live"),
        Some(second)
    );
}

#[test]
fn the_database_itself_refuses_a_second_active_manager() {
    let w = World::new();
    let insert =
        "INSERT INTO managers (project_id, state) VALUES ('alpha', '{\"status\":\"active\"}')";
    w.store.conn().execute(insert, []).expect("first");
    assert!(w.store.conn().execute(insert, []).is_err());
}

#[test]
fn pausing_stops_the_manager_and_blocks_new_managers_and_tasks_until_resume() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let alpha = project("alpha");
    w.store
        .project_event(&cmd("pause"), &alpha, ProjectEvent::Pause, T0)
        .expect("pause");
    assert_eq!(
        w.store.manager_state(m).expect("state"),
        ManagerState::Stopped
    );
    assert!(matches!(
        w.store.ensure_manager(&cmd("e"), &alpha, T0),
        Err(StoreError::ProjectNotActive(_))
    ));
    let made = w
        .store
        .create_task(&cmd("t"), m, Owner::Project, "x", &json!({}), T0);
    assert!(matches!(made, Err(StoreError::ManagerNotActive(_))));
    w.store
        .project_event(&cmd("resume"), &alpha, ProjectEvent::Resume, T0)
        .expect("resume");
    assert_ne!(w.manager("alpha"), m, "a stopped manager is never revived");
}

#[test]
fn instantiating_a_manager_checks_the_record_memory_before_writing() {
    let mut w = World::new();
    let alpha = project("alpha");
    let seed = w
        .store
        .instantiate_manager(&cmd("i1"), &alpha, T0)
        .expect("instantiate");
    assert_eq!(seed.record.id, alpha);
    assert_eq!(seed.memory.len(), 1);
    assert!(seed.memory[0].path.ends_with("alpha/TODO.md"));
    let retry = w
        .store
        .instantiate_manager(&cmd("i1"), &alpha, T0)
        .expect("retry");
    assert_eq!(retry.manager, seed.manager);

    std::fs::remove_file(&seed.memory[0].path).expect("remove memory file");
    let beta_todo = w.dir.path().join("beta/TODO.md");
    std::fs::remove_file(&beta_todo).expect("remove beta memory");
    let steps = count(&w, "SELECT COUNT(*) FROM steps");
    let err = w
        .store
        .instantiate_manager(&cmd("i2"), &project("beta"), T0)
        .expect_err("memory is gone");
    assert!(matches!(err, StoreError::MemoryMissing(p) if p == beta_todo));
    assert_eq!(count(&w, "SELECT COUNT(*) FROM steps"), steps);
    assert_eq!(w.store.live_manager(&project("beta")).expect("live"), None);
}

#[test]
fn only_the_active_manager_creates_tasks_and_owners_must_be_live_and_local() {
    let mut w = World::new();
    let (ma, mb) = (w.manager("alpha"), w.manager("beta"));
    let root = w.task(ma, Owner::Project);
    let child = w.task(ma, Owner::Task { task: root });
    assert_eq!(w.store.task(child).expect("child").parent, Some(root));
    assert_eq!(w.store.task(root).expect("root").parent, None);

    let foreign = w.store.create_task(
        &cmd("f"),
        mb,
        Owner::Task { task: root },
        "x",
        &json!({}),
        T0,
    );
    assert!(matches!(foreign, Err(StoreError::ForeignTask(t)) if t == root));
    let ghost = Owner::Task { task: TaskId(999) };
    assert!(matches!(
        w.store
            .create_task(&cmd("g"), ma, ghost, "x", &json!({}), T0),
        Err(StoreError::UnknownTask(_))
    ));
    assert!(matches!(
        w.store.create_task(
            &cmd("h"),
            ManagerId(999),
            Owner::Project,
            "x",
            &json!({}),
            T0
        ),
        Err(StoreError::UnknownManager(_))
    ));

    w.store.abort_task(&cmd("a"), root, T0).expect("abort");
    let ended = w.store.create_task(
        &cmd("e"),
        ma,
        Owner::Task { task: root },
        "x",
        &json!({}),
        T0,
    );
    assert!(matches!(ended, Err(StoreError::OwnerEnded(t)) if t == root));
    w.store
        .manager_event(&cmd("rel"), ma, ManagerEvent::Release, T0)
        .expect("release");
    let late = w
        .store
        .create_task(&cmd("l"), ma, Owner::Project, "x", &json!({}), T0);
    assert!(matches!(late, Err(StoreError::ManagerNotActive(_))));
}

#[test]
fn a_task_belongs_to_its_project_and_survives_its_manager() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    w.store
        .manager_event(&cmd("rel"), m, ManagerEvent::Release, T0)
        .expect("release");
    let view = w.store.task(t).expect("task");
    assert_eq!(
        (view.project, view.state),
        (project("alpha"), TaskState::Pending)
    );
}

#[test]
fn archiving_aborts_live_tasks_stops_the_manager_and_is_final() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let a = w.task(m, Owner::Project);
    let b = w.task(m, Owner::Project);
    w.store.abort_task(&cmd("ab"), b, T0).expect("abort b");
    let alpha = project("alpha");
    let archived = w
        .store
        .project_event(&cmd("arch"), &alpha, ProjectEvent::Archive, T0)
        .expect("archive");
    assert_eq!(archived.value, ProjectState::Archived);
    assert_eq!(w.state(a), TaskState::Aborted);
    assert_eq!(
        w.store.manager_state(m).expect("state"),
        ManagerState::Stopped
    );
    let resume = w
        .store
        .project_event(&cmd("res"), &alpha, ProjectEvent::Resume, T0);
    assert!(matches!(
        resume,
        Err(StoreError::Transition(TransitionError::Illegal { .. }))
    ));
    assert!(matches!(
        w.store.ensure_manager(&cmd("e"), &alpha, T0),
        Err(StoreError::ProjectNotActive(_))
    ));
}

#[test]
fn the_sql_status_matches_the_rust_notion_of_a_live_task_for_every_state() {
    use crate::task::{FailReason, Park};
    let key = crate::ids::SignalKey::new("k").expect("key");
    let states = [
        TaskState::Pending,
        TaskState::Running,
        TaskState::Sleeping {
            park: Park::Signal { key },
        },
        TaskState::Waiting,
        TaskState::Completed,
        TaskState::Failed {
            reason: FailReason::Exhausted,
        },
        TaskState::Aborted,
    ];
    let mut w = World::new();
    let m = w.manager("alpha");
    for state in states {
        let t = w.task(m, Owner::Project);
        let text = serde_json::to_string(&state).expect("state json");
        w.store
            .conn()
            .execute(
                "UPDATE tasks SET state = ?2 WHERE id = ?1",
                rusqlite::params![t.0, text],
            )
            .expect("set");
        let live: i64 = w
            .store
            .conn()
            .query_row(
                &format!(
                    "SELECT COUNT(*) FROM tasks WHERE id = {} AND {}",
                    t.0,
                    super::schema::live_task!()
                ),
                [],
                |r| r.get(0),
            )
            .expect("live");
        assert_eq!(live == 1, !state.is_terminal(), "{state:?}");
    }
}

#[test]
fn an_illegal_task_event_is_an_error_not_a_noop() {
    let mut w = World::new();
    let m = w.manager("alpha");
    let t = w.task(m, Owner::Project);
    let before = count(&w, "SELECT COUNT(*) FROM steps");
    let aborted = w
        .store
        .abort_task(&cmd("a"), t, T0)
        .expect("abort pending")
        .value;
    assert_eq!(aborted, TaskState::Aborted);
    let again = w
        .store
        .abort_task(&cmd("b"), t, T0)
        .expect_err("terminal absorbs");
    assert!(matches!(
        again,
        StoreError::Transition(TransitionError::Illegal {
            state: "aborted",
            event: "abort",
            ..
        })
    ));
    assert_eq!(count(&w, "SELECT COUNT(*) FROM steps"), before + 1);
}
