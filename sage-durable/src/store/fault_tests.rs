//! A write that fails in the middle of a command leaves nothing behind. SQLite triggers make one
//! table refuse inserts or updates, so every statement of a lifecycle is made to fail in turn.

use super::sim::Sim;
use super::testkit::{key, project, sleep_on, who, World, LEASE, NO_LIMIT, T0};
use super::{Claim, Finish, Owner, StepResult, Store};
use crate::error::StoreError;
use crate::ids::{ManagerId, Millis, TaskId};
use crate::manager::ManagerEvent;
use crate::project::ProjectEvent;
use serde_json::json;

const TABLES: [&str; 7] = [
    "projects", "managers", "tasks", "effects", "signals", "steps", "receipts",
];

struct Ctx {
    sim: Sim,
    claim: Option<Claim>,
}

impl Ctx {
    fn w(&mut self) -> &mut World {
        &mut self.sim.w
    }
}

type Step = fn(&mut Ctx) -> Result<(), StoreError>;

fn done<T>(r: Result<T, StoreError>) -> Result<(), StoreError> {
    r.map(|_| ())
}

fn finish(c: &mut Ctx, finish: &Finish) -> Result<(), StoreError> {
    let claim = c
        .claim
        .clone()
        .expect("the previous step claimed an effect");
    let id = c.w().fresh();
    done(c.w().store.finish_effect(&id, &claim, finish, T0))
}

fn claim(c: &mut Ctx) -> Result<(), StoreError> {
    c.claim = c.w().store.claim_effect(&who("w1"), T0, LEASE)?;
    Ok(())
}

fn create(c: &mut Ctx, owner: Owner, manager: i64) -> Result<(), StoreError> {
    let id = c.w().fresh();
    done(
        c.w()
            .store
            .create_task(&id, ManagerId(manager), owner, "t", &json!({}), T0),
    )
}

fn start(c: &mut Ctx, manager: i64, task: i64) -> Result<(), StoreError> {
    let id = c.w().fresh();
    let manager = ManagerId(manager);
    done(
        c.w()
            .store
            .start_task(&id, manager, TaskId(task), NO_LIMIT, T0),
    )
}

fn abort(c: &mut Ctx, task: i64) -> Result<(), StoreError> {
    let id = c.w().fresh();
    done(c.w().store.abort_task(&id, TaskId(task), T0))
}

fn project_event(c: &mut Ctx, event: ProjectEvent) -> Result<(), StoreError> {
    let id = c.w().fresh();
    done(c.w().store.project_event(&id, &project("alpha"), event, T0))
}

fn ensure(c: &mut Ctx) -> Result<(), StoreError> {
    let id = c.w().fresh();
    done(c.w().store.ensure_manager(&id, &project("alpha"), T0))
}

fn signal(c: &mut Ctx) -> Result<(), StoreError> {
    let id = c.w().fresh();
    done(
        c.w()
            .store
            .signal(&id, TaskId(1), &key("go"), &json!(1), T0),
    )
}

const LIFECYCLE: &[Step] = &[
    ensure,
    |c| create(c, Owner::Project, 1),
    |c| create(c, Owner::Task { task: TaskId(1) }, 1),
    |c| start(c, 1, 1),
    claim,
    |c| {
        finish(
            c,
            &Finish::Step {
                result: sleep_on("go", None),
            },
        )
    },
    signal,
    |c| start(c, 1, 1),
    claim,
    |c| {
        finish(
            c,
            &Finish::Step {
                result: StepResult::Wait,
            },
        )
    },
    |c| start(c, 1, 2),
    claim,
    |c| {
        finish(
            c,
            &Finish::Step {
                result: StepResult::Complete,
            },
        )
    },
    |c| start(c, 1, 1),
    claim,
    |c| {
        finish(
            c,
            &Finish::Step {
                result: StepResult::Complete,
            },
        )
    },
    |c| create(c, Owner::Project, 1),
    |c| start(c, 1, 3),
    |c| create(c, Owner::Task { task: TaskId(3) }, 1),
    |c| abort(c, 3),
    |c| {
        let id = c.w().fresh();
        done(
            c.w()
                .store
                .manager_event(&id, ManagerId(1), ManagerEvent::Release, T0),
        )
    },
    |c| project_event(c, ProjectEvent::Pause),
    |c| project_event(c, ProjectEvent::Resume),
    ensure,
    |c| create(c, Owner::Project, 2),
    |c| start(c, 2, 5),
    |c| project_event(c, ProjectEvent::Archive),
];

fn run_all(c: &mut Ctx, from: usize) {
    for (i, step) in LIFECYCLE.iter().enumerate().skip(from) {
        step(c).unwrap_or_else(|e| panic!("step {i} without a fault: {e:?}"));
    }
}

/// `INSERT` and `UPDATE` make writes fail; `GONE` renames the table away, so statements that
/// only read it, or fail to prepare, fail too.
const FAULTS: [&str; 3] = ["INSERT", "UPDATE", "GONE"];

fn arm(conn: &rusqlite::Connection, table: &str, fault: &str) {
    conn.flush_prepared_statement_cache();
    let sql = if fault == "GONE" {
        format!("ALTER TABLE {table} RENAME TO {table}_gone;")
    } else {
        format!(
            "CREATE TRIGGER fault BEFORE {fault} ON {table} BEGIN SELECT RAISE(ABORT, 'fault'); END;"
        )
    };
    conn.execute_batch(&sql).expect("arm fault");
}

fn disarm(conn: &rusqlite::Connection, table: &str, fault: &str) {
    let sql = if fault == "GONE" {
        format!("ALTER TABLE {table}_gone RENAME TO {table};")
    } else {
        "DROP TRIGGER fault;".to_owned()
    };
    conn.execute_batch(&sql).expect("disarm fault");
}

#[test]
fn a_failing_write_rolls_the_whole_command_back_and_the_store_recovers() {
    let mut failed = 0;
    for table in TABLES {
        for verb in FAULTS {
            for at in 0..LIFECYCLE.len() {
                let mut c = Ctx {
                    sim: Sim::new(World::new()),
                    claim: None,
                };
                for (i, step) in LIFECYCLE[..at].iter().enumerate() {
                    step(&mut c).unwrap_or_else(|e| panic!("step {i} before the fault: {e:?}"));
                }
                let before = c.sim.dump();
                arm(c.sim.w.store.conn(), table, verb);
                let outcome = LIFECYCLE[at](&mut c);
                disarm(c.sim.w.store.conn(), table, verb);
                if let Err(err) = outcome {
                    failed += 1;
                    assert!(
                        matches!(err, StoreError::Sqlite(_)),
                        "{verb} {table} step {at}: {err:?}"
                    );
                    assert_eq!(c.sim.dump(), before, "{verb} {table} step {at} left rows");
                    LIFECYCLE[at](&mut c).expect("the same step succeeds once the fault is gone");
                }
                run_all(&mut c, at + 1);
            }
        }
    }
    assert!(failed > 0, "no fault ever fired");
}

#[test]
fn a_failing_seed_registers_nothing_and_the_next_seed_succeeds() {
    for table in TABLES {
        for fault in FAULTS {
            let dir = crate::scratch();
            let registry = super::testkit::registry(dir.path());
            let mut store = Store::open_in_memory(T0).expect("open");
            arm(store.conn(), table, fault);
            let outcome = store.seed_projects(&registry, T0);
            disarm(store.conn(), table, fault);
            let Err(_) = outcome else {
                assert_eq!(outcome.expect("seeded"), 2, "{fault} {table} never fired");
                continue;
            };
            let rows: i64 = store
                .conn()
                .query_row("SELECT COUNT(*) FROM projects", [], |r| r.get(0))
                .expect("count");
            assert_eq!(rows, 0, "{fault} {table} left a project behind");
            assert_eq!(store.seed_projects(&registry, T0).expect("reseed"), 2);
        }
    }
}

#[test]
fn a_store_written_by_another_schema_version_is_refused() {
    let w = World::on_disk();
    let path = super::testkit::db_path(w.dir.path());
    drop(w.store);
    let conn = rusqlite::Connection::open(&path).expect("open");
    conn.pragma_update(None, "user_version", 99)
        .expect("set version");
    drop(conn);
    match Store::open(&path, Millis(5)) {
        Err(StoreError::SchemaVersion { found: 99, .. }) => {}
        other => panic!("expected a schema version refusal, got {:?}", other.err()),
    }
}
