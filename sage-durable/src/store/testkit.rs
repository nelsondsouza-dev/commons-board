//! Shared fixtures for the store's tests: a real SQLite store seeded from a real registry on disk.

use super::{Claim, Finish, Owner, StepResult, Store};
use crate::effect::{EffectKind, EffectState};
use crate::ids::{CommandId, LeaseOwner, ManagerId, Millis, ProjectId, SignalKey, TaskId};
use crate::registry::Registry;
use crate::task::{Park, TaskState};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

pub(crate) const T0: Millis = Millis(1_000);
pub(crate) const LEASE: Millis = Millis(500);

/// A limit no test reaches.
pub(crate) const NO_LIMIT: NonZeroU32 = NonZeroU32::MAX;

pub(crate) fn project(name: &str) -> ProjectId {
    ProjectId::new(name).expect("test project slug")
}

pub(crate) fn cmd(name: &str) -> CommandId {
    CommandId::new(name).expect("test command id")
}

pub(crate) fn who(name: &str) -> LeaseOwner {
    LeaseOwner::new(name).expect("test lease owner")
}

/// Two projects, `alpha` and `beta`, each with a `TODO.md` under `root`.
pub(crate) fn registry(root: &Path) -> Registry {
    let mut text = String::new();
    for name in ["alpha", "beta"] {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).expect("create project dir");
        std::fs::write(dir.join("TODO.md"), "- [ ] work\n").expect("write memory file");
        text.push_str(&format!(
            "[[project]]\nid = \"{name}\"\npath = \"{}\"\nremote = \"https://example.com/{name}.git\"\n\
             gate = [\"true\"]\nmemory = [{{ kind = \"todo\", path = \"TODO.md\" }}]\n",
            dir.display()
        ));
    }
    Registry::parse(&text).expect("test registry is valid")
}

pub(crate) struct World {
    pub store: Store,
    pub dir: tempfile::TempDir,
    next: u32,
}

impl World {
    pub(crate) fn new() -> Self {
        let dir = crate::scratch();
        let mut store = Store::open_in_memory(T0).expect("open in-memory store");
        store
            .seed_projects(&registry(dir.path()), T0)
            .expect("seed");
        World {
            store,
            dir,
            next: 0,
        }
    }

    /// A store in a file under the scratch dir, so tests can drop it and reopen.
    pub(crate) fn on_disk() -> Self {
        let dir = crate::scratch();
        let mut store = Store::open(&db_path(dir.path()), T0).expect("open store");
        store
            .seed_projects(&registry(dir.path()), T0)
            .expect("seed");
        World {
            store,
            dir,
            next: 0,
        }
    }

    /// Drops the store without any shutdown step and reopens the same file.
    pub(crate) fn restart(&mut self, now: Millis) {
        let path = db_path(self.dir.path());
        let placeholder = Store::open_in_memory(now).expect("placeholder store");
        drop(std::mem::replace(&mut self.store, placeholder));
        self.store = Store::open(&path, now).expect("reopen store");
    }

    pub(crate) fn fresh(&mut self) -> CommandId {
        self.next += 1;
        cmd(&format!("auto-{}", self.next))
    }

    pub(crate) fn manager(&mut self, name: &str) -> ManagerId {
        let id = self.fresh();
        self.store
            .ensure_manager(&id, &project(name), T0)
            .expect("ensure manager")
            .value
    }

    pub(crate) fn task(&mut self, manager: ManagerId, owner: Owner) -> TaskId {
        let id = self.fresh();
        let input: Value = json!({});
        self.store
            .create_task(&id, manager, owner, "work", &input, T0)
            .expect("create task")
            .value
    }

    pub(crate) fn start(&mut self, task: TaskId) {
        let id = self.fresh();
        let manager = self.live_manager_of(task);
        self.store
            .start_task(&id, manager, task, NO_LIMIT, T0)
            .expect("start task");
    }

    /// The active manager of the task's project.
    pub(crate) fn live_manager_of(&self, task: TaskId) -> ManagerId {
        let project = self.store.task(task).expect("task").project;
        self.store
            .live_manager(&project)
            .expect("query")
            .expect("the project has an active manager")
    }

    pub(crate) fn claim(&mut self, owner: &str) -> Claim {
        self.store
            .claim_effect(&who(owner), T0, LEASE)
            .expect("claim")
            .expect("an effect is claimable")
    }

    pub(crate) fn finish(&mut self, claim: &Claim, finish: &Finish) -> Option<TaskState> {
        let id = self.fresh();
        self.store
            .finish_effect(&id, claim, finish, T0)
            .expect("finish effect")
            .value
    }

    /// Starts `task`, claims its step and finishes it with `result`.
    pub(crate) fn run_step(&mut self, task: TaskId, result: StepResult) -> TaskState {
        self.start(task);
        let claim = self.claim("w1");
        assert_eq!((claim.task, claim.kind), (task, EffectKind::RunStep));
        self.finish(&claim, &Finish::Step { result })
            .expect("a step result")
    }

    pub(crate) fn state(&self, task: TaskId) -> TaskState {
        self.store.task(task).expect("task").state
    }

    pub(crate) fn effects(&self) -> Vec<(i64, TaskId, EffectKind, EffectState)> {
        effect_rows(self.store.conn())
    }
}

pub(crate) fn db_path(root: &Path) -> PathBuf {
    root.join("durable.db")
}

pub(crate) fn effect_rows(c: &Connection) -> Vec<(i64, TaskId, EffectKind, EffectState)> {
    let mut stmt = c
        .prepare("SELECT id, task_id, kind, state FROM effects ORDER BY id")
        .expect("prepare");
    stmt.query_map([], |r| {
        let kind: String = r.get(2)?;
        let state: String = r.get(3)?;
        Ok((r.get(0)?, TaskId(r.get(1)?), kind, state))
    })
    .expect("query")
    .map(|row| {
        let (id, task, kind, state) = row.expect("row");
        (
            id,
            task,
            serde_json::from_str(&kind).expect("kind"),
            serde_json::from_str(&state).expect("state"),
        )
    })
    .collect()
}

pub(crate) fn key(k: &str) -> SignalKey {
    SignalKey::new(k).expect("key")
}

pub(crate) fn sleep_on(k: &str, until: Option<i64>) -> StepResult {
    let key = key(k);
    let park = match until {
        Some(until) => Park::SignalOrUntil {
            key,
            until: Millis(until),
        },
        None => Park::Signal { key },
    };
    StepResult::Sleep { park }
}

pub(crate) fn step_events(w: &World, task: TaskId) -> Vec<String> {
    let mut stmt = w
        .store
        .conn()
        .prepare("SELECT event FROM steps WHERE machine = 'task' AND entity = ?1 ORDER BY seq")
        .expect("prepare");
    let rows = stmt
        .query_map([task.0.to_string()], |r| r.get::<_, String>(0))
        .expect("query");
    rows.map(|r| r.expect("row")).collect()
}
