//! A driver that applies random operations to a real store and checks ADR-0038's invariants
//! after every one. The property tests and the crash tests share it.

use super::testkit::{cmd, project, who, World};
use super::{Claim, Finish, Owner, StepResult, Store};
use crate::effect::{self, EffectEvent, EffectState};
use crate::error::StoreError;
use crate::ids::{CommandId, ManagerId, Millis, ProjectId, SignalKey, TaskId};
use crate::manager::{self, ManagerEvent, ManagerState};
use crate::project::{self, ProjectEvent, ProjectState};
use crate::task::{self, Park, TaskEvent, TaskState};
use proptest::prelude::*;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::num::NonZeroU32;

pub(crate) const LEASE_MS: i64 = 100;

#[derive(Debug, Clone)]
pub(crate) enum Op {
    Do(Do),
    Tick(i64),
    Wake,
    Claim(u8),
    Retry(u8),
}

/// A command with its targets still to be picked from what exists.
#[derive(Debug, Clone)]
pub(crate) enum Do {
    Project(u8, ProjectEvent),
    Ensure(u8),
    Manager(u8, ManagerEvent),
    Create(u8, Option<u8>),
    /// Task, manager and limit picks.
    Start(u8, u8, u8),
    Abort(u8),
    Signal(u8, u8),
    Finish(u8, u8),
}

pub(crate) fn ops() -> impl Strategy<Value = Vec<Op>> {
    let project_event = prop_oneof![
        Just(ProjectEvent::Pause),
        Just(ProjectEvent::Resume),
        Just(ProjectEvent::Archive),
    ];
    let op = prop_oneof![
        1 => (0u8..2, project_event).prop_map(|(p, e)| Op::Do(Do::Project(p, e))),
        3 => (0u8..2).prop_map(|p| Op::Do(Do::Ensure(p))),
        1 => (any::<u8>(), prop_oneof![Just(ManagerEvent::Release), Just(ManagerEvent::Stop)])
            .prop_map(|(m, e)| Op::Do(Do::Manager(m, e))),
        4 => (any::<u8>(), proptest::option::of(any::<u8>())).prop_map(|(m, p)| Op::Do(Do::Create(m, p))),
        5 => (any::<u8>(), any::<u8>(), any::<u8>()).prop_map(|(t, m, l)| Op::Do(Do::Start(t, m, l))),
        1 => any::<u8>().prop_map(|t| Op::Do(Do::Abort(t))),
        2 => (any::<u8>(), 0u8..3).prop_map(|(t, k)| Op::Do(Do::Signal(t, k))),
        2 => (0i64..250).prop_map(Op::Tick),
        2 => Just(Op::Wake),
        5 => any::<u8>().prop_map(Op::Claim),
        6 => (any::<u8>(), any::<u8>()).prop_map(|(c, h)| Op::Do(Do::Finish(c, h))),
        2 => any::<u8>().prop_map(Op::Retry),
    ];
    proptest::collection::vec(op, 1..60)
}

/// An operation with its targets resolved to ids, so it can be replayed as a retry.
#[derive(Debug, Clone)]
enum Act {
    Project(ProjectId, ProjectEvent),
    Ensure(ProjectId),
    Manager(ManagerId, ManagerEvent),
    Create(ManagerId, Owner),
    Start(ManagerId, TaskId, NonZeroU32),
    Abort(TaskId),
    Signal(TaskId, SignalKey),
    Finish(Claim, Finish),
}

pub(crate) struct Sim {
    pub w: World,
    pub now: i64,
    managers: Vec<ManagerId>,
    tasks: Vec<TaskId>,
    claims: Vec<Claim>,
    done: Vec<(CommandId, Act, Value)>,
    terminal: HashMap<(String, String), String>,
    n: usize,
}

fn pick<T: Copy>(items: &[T], i: u8) -> Option<T> {
    (!items.is_empty()).then(|| items[usize::from(i) % items.len()])
}

impl Sim {
    pub(crate) fn new(w: World) -> Self {
        Sim {
            w,
            now: 1_000,
            managers: vec![],
            tasks: vec![],
            claims: vec![],
            done: vec![],
            terminal: HashMap::new(),
            n: 0,
        }
    }

    fn exec(
        store: &mut Store,
        act: &Act,
        id: &CommandId,
        now: Millis,
    ) -> Result<Value, StoreError> {
        match act {
            Act::Project(p, e) => store.project_event(id, p, *e, now).map(receipt_json),
            Act::Ensure(p) => store.ensure_manager(id, p, now).map(receipt_json),
            Act::Manager(m, e) => store.manager_event(id, *m, *e, now).map(receipt_json),
            Act::Create(m, o) => store
                .create_task(id, *m, *o, "t", &json!({}), now)
                .map(receipt_json),
            Act::Start(m, t, limit) => store.start_task(id, *m, *t, *limit, now).map(receipt_json),
            Act::Abort(t) => store.abort_task(id, *t, now).map(receipt_json),
            Act::Signal(t, k) => store.signal(id, *t, k, &json!(1), now).map(receipt_json),
            Act::Finish(c, f) => store.finish_effect(id, c, f, now).map(receipt_json),
        }
    }

    fn act(&self, op: &Do) -> Option<Act> {
        let key = |k: u8| SignalKey::new(&format!("k{k}")).expect("key");
        Some(match op {
            Do::Project(p, e) => Act::Project(project(["alpha", "beta"][usize::from(*p)]), *e),
            Do::Ensure(p) => Act::Ensure(project(["alpha", "beta"][usize::from(*p)])),
            Do::Manager(m, e) => Act::Manager(pick(&self.managers, *m)?, *e),
            Do::Create(m, p) => {
                let owner = match p {
                    Some(p) => Owner::Task {
                        task: pick(&self.tasks, *p)?,
                    },
                    None => Owner::Project,
                };
                Act::Create(pick(&self.managers, *m)?, owner)
            }
            Do::Start(t, m, l) => {
                let limit = NonZeroU32::new(u32::from(*l % 3) + 1).expect("one to three");
                Act::Start(pick(&self.managers, *m)?, pick(&self.tasks, *t)?, limit)
            }
            Do::Abort(t) => Act::Abort(pick(&self.tasks, *t)?),
            Do::Signal(t, k) => Act::Signal(pick(&self.tasks, *t)?, key(*k)),
            Do::Finish(c, how) => {
                let claim = self
                    .claims
                    .get(usize::from(*c) % self.claims.len().max(1))?
                    .clone();
                let finish = match (how % 6, claim.kind) {
                    (_, effect::EffectKind::Interrupt) => Finish::Interrupted,
                    (0, _) => Finish::Step {
                        result: StepResult::Complete,
                    },
                    (1, _) => Finish::Step {
                        result: StepResult::Wait,
                    },
                    (2, _) => Finish::Step {
                        result: StepResult::Fail {
                            message: "x".into(),
                        },
                    },
                    (3, _) => Finish::Step {
                        result: StepResult::Sleep {
                            park: Park::Until {
                                until: Millis(self.now + 50),
                            },
                        },
                    },
                    (4, _) => Finish::Step {
                        result: StepResult::Sleep {
                            park: Park::Signal { key: key(*how % 3) },
                        },
                    },
                    _ => Finish::Step {
                        result: StepResult::Continue {
                            checkpoint: json!(self.n),
                        },
                    },
                };
                Act::Finish(claim, finish)
            }
        })
    }

    /// Applies one operation and checks every invariant. Panics with the broken one.
    pub(crate) fn apply(&mut self, op: &Op) {
        self.n += 1;
        let now = Millis(self.now);
        match op {
            Op::Tick(ms) => self.now += ms,
            Op::Wake => {
                self.w.store.wake_due(now).expect("wake_due");
            }
            Op::Claim(o) => {
                let owner = who(&format!("w{}", o % 3));
                if let Some(claim) = self
                    .w
                    .store
                    .claim_effect(&owner, now, Millis(LEASE_MS))
                    .expect("claim")
                {
                    if claim.kind == effect::EffectKind::RunStep {
                        self.assert_project_active(claim.task, "claimed a run_step of");
                    }
                    self.claims.push(claim);
                }
            }
            Op::Retry(k) => {
                if let Some((id, act, receipt)) = pick_ref(&self.done, *k).cloned() {
                    let again = Self::exec(&mut self.w.store, &act, &id, Millis(self.now + 7));
                    assert_eq!(
                        again.as_ref().ok(),
                        Some(&receipt),
                        "retried command {id:?} {act:?}"
                    );
                }
            }
            Op::Do(op) => {
                if let Some(act) = self.act(op) {
                    let id = cmd(&format!("op-{}", self.n));
                    match Self::exec(&mut self.w.store, &act, &id, now) {
                        Ok(receipt) => {
                            if let Act::Start(_, task, limit) = &act {
                                self.assert_project_active(*task, "started a task of");
                                self.assert_admitted_within(*task, *limit);
                            }
                            self.created(&act, &receipt);
                            let retry = Self::exec(&mut self.w.store, &act, &id, now);
                            assert_eq!(
                                retry.as_ref().ok(),
                                Some(&receipt),
                                "immediate retry of {act:?}"
                            );
                            self.done.push((id, act, receipt));
                        }
                        Err(e) => assert!(
                            !matches!(e, StoreError::Sqlite(_) | StoreError::Corrupt(_)),
                            "storage failure on {act:?}: {e}"
                        ),
                    }
                }
            }
        }
        self.check();
    }

    /// Drops the store and reopens its file, as a crash and restart would, then checks.
    pub(crate) fn restart(&mut self) {
        self.w.restart(Millis(self.now));
        self.check();
    }

    pub(crate) fn has_claims(&self) -> bool {
        let sql = "SELECT COUNT(*) FROM effects WHERE status = 'claimed'";
        self.w
            .store
            .conn()
            .query_row(sql, [], |r| r.get::<_, i64>(0))
            .expect("count")
            > 0
    }

    /// Every durable table, in row order, as text, with the fixture directory masked.
    pub(crate) fn dump(&self) -> String {
        let c = self.w.store.conn();
        let mut out = String::new();
        for table in [
            "projects", "managers", "tasks", "effects", "signals", "steps", "receipts",
        ] {
            let mut stmt = c
                .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
                .expect("prepare");
            let width = stmt.column_count();
            let fence_col = if table == "effects" {
                stmt.column_index("fence").ok()
            } else {
                None
            };
            let rows = stmt
                .query_map([], |r| {
                    (0..width)
                        .map(|i| {
                            r.get::<_, rusqlite::types::Value>(i).map(|v| {
                                if fence_col == Some(i) {
                                    if let rusqlite::types::Value::Text(ref s) = v {
                                        if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
                                        {
                                            return "Text(\"<fence>\")".to_string();
                                        }
                                    }
                                }
                                format!("{v:?}")
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()
                })
                .expect("query");
            for row in rows {
                out.push_str(&format!("{table} {}\n", row.expect("row").join(" | ")));
            }
        }
        out.replace(&self.w.dir.path().display().to_string(), "<root>")
    }

    /// Archives every project, then claims and finishes effects until none is left.
    pub(crate) fn drain(&mut self) {
        for (i, p) in ["alpha", "beta"].iter().enumerate() {
            let id = cmd(&format!("drain-{i}"));
            let _ = Self::exec(
                &mut self.w.store,
                &Act::Project(project(p), ProjectEvent::Archive),
                &id,
                Millis(self.now),
            );
        }
        self.now += 10_000;
        while let Some(claim) = self
            .w
            .store
            .claim_effect(&who("drain"), Millis(self.now), Millis(LEASE_MS))
            .expect("claim")
        {
            let id = cmd(&format!("drain-fin-{}", claim.effect.0));
            self.w
                .store
                .finish_effect(&id, &claim, &Finish::Interrupted, Millis(self.now))
                .expect("archiving cancelled every run step, so only interrupts are left");
        }
        self.check();
    }

    /// Starting a task never leaves more of its project's tasks admitted than the limit.
    fn assert_admitted_within(&self, task: TaskId, limit: NonZeroU32) {
        let project = self.w.store.task(task).expect("task").project;
        let admitted = self
            .w
            .store
            .live_tasks(&project)
            .expect("live tasks")
            .iter()
            .filter(|(_, state)| *state != TaskState::Pending)
            .count();
        assert!(
            admitted <= limit.get() as usize,
            "{admitted} tasks admitted under a limit of {limit}"
        );
    }

    fn assert_project_active(&self, task: TaskId, what: &str) {
        let status: String = self
            .w
            .store
            .conn()
            .query_row(
                "SELECT p.status FROM tasks t JOIN projects p ON p.id = t.project_id WHERE t.id = ?1",
                [task.0],
                |r| r.get(0),
            )
            .expect("project status");
        assert_eq!(status, "active", "{what} a project that is {status}");
    }

    fn created(&mut self, act: &Act, receipt: &Value) {
        let id = receipt["value"].as_i64();
        match (act, id) {
            (Act::Ensure(_), Some(m)) if !self.managers.contains(&ManagerId(m)) => {
                self.managers.push(ManagerId(m));
            }
            (Act::Create(..), Some(t)) => self.tasks.push(TaskId(t)),
            _ => {}
        }
    }
}

fn receipt_json<T: serde::Serialize>(receipt: super::Receipt<T>) -> Value {
    serde_json::to_value(receipt).expect("receipt json")
}

fn pick_ref<T>(items: &[T], i: u8) -> Option<&T> {
    (!items.is_empty()).then(|| &items[usize::from(i) % items.len()])
}

#[path = "sim_invariants.rs"]
mod invariants;
