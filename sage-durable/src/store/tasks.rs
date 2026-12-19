//! Task commands, and the one function that applies a task event with all its consequences.

use super::schema::live_task;
use super::{effects, json, log_created, log_step, parse, signals, Ctx, Receipt, Store};
use crate::effect::EffectEvent;
use crate::error::{Machine, StoreError};
use crate::ids::{CommandId, ManagerId, Millis, ProjectId, TaskId};
use crate::manager::ManagerState;
use crate::project::ProjectState;
use crate::signal::{SlotEvent, SlotState};
use crate::task::{self, FailReason, TaskEvent, TaskState, Wake};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::num::NonZeroU32;

/// Steps one task may take before it fails with `step_limit`.
///
/// Provisional: a judgement, not a measurement (ADR-0038, Bounds). Remove when managers run real
/// workers (ADR-0035 step 3): replace it with a measured multiple of the longest real task.
pub const MAX_TASK_STEPS: i64 = 1_000;

/// Who owns a new task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "owner", rename_all = "snake_case")]
pub enum Owner {
    /// The manager's project: a top-level task.
    Project,
    /// Another live task of the same project.
    Task { task: TaskId },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskView {
    pub project: ProjectId,
    pub parent: Option<TaskId>,
    pub state: TaskState,
    /// What the task was created with.
    pub input: Value,
    /// The checkpoint of its last `continue` step, if it took one.
    pub checkpoint: Option<Value>,
}

#[derive(Serialize)]
#[serde(tag = "command", rename_all = "snake_case")]
enum Request<'a> {
    Create {
        manager: ManagerId,
        owner: Owner,
        title: &'a str,
        input: &'a Value,
    },
    Start {
        manager: ManagerId,
        task: TaskId,
        limit: NonZeroU32,
    },
    Abort {
        task: TaskId,
    },
}

pub(crate) fn load(c: &Connection, id: TaskId) -> Result<TaskView, StoreError> {
    type Row = (String, Option<i64>, String, String, Option<String>);
    let row: Option<Row> = c
        .prepare_cached(
            "SELECT project_id, parent_id, state, input, checkpoint FROM tasks WHERE id = ?1",
        )?
        .query_row([id.0], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .optional()?;
    let (project, parent, state, input, checkpoint) = row.ok_or(StoreError::UnknownTask(id))?;
    Ok(TaskView {
        project: ProjectId::new(&project)?,
        parent: parent.map(TaskId),
        state: parse(&state)?,
        input: parse(&input)?,
        checkpoint: checkpoint.as_deref().map(parse).transpose()?,
    })
}

fn ids(c: &Connection, sql: &str, arg: impl rusqlite::ToSql) -> Result<Vec<TaskId>, StoreError> {
    let mut stmt = c.prepare_cached(sql)?;
    let rows = stmt.query_map([arg], |r| r.get(0).map(TaskId))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn has_live_children(c: &Connection, id: TaskId) -> Result<bool, StoreError> {
    let sql = concat!(
        "SELECT id FROM tasks WHERE parent_id = ?1 AND ",
        live_task!(),
        " LIMIT 1"
    );
    Ok(!ids(c, sql, id.0)?.is_empty())
}

/// Live tasks a task owns, directly or not, deepest first.
fn live_descendants(c: &Connection, id: TaskId) -> Result<Vec<TaskId>, StoreError> {
    let sql = concat!(
        "WITH RECURSIVE sub(id, depth) AS (
            SELECT id, 1 FROM tasks WHERE parent_id = ?1
            UNION ALL SELECT t.id, sub.depth + 1 FROM tasks t JOIN sub ON t.parent_id = sub.id)
         SELECT sub.id FROM sub JOIN tasks USING (id) WHERE ",
        live_task!(),
        " ORDER BY sub.depth DESC, sub.id DESC"
    );
    ids(c, sql, id.0)
}

/// Tasks of a project that run, sleep or wait: admitted, and not ended.
fn admitted(c: &Connection, project: &ProjectId) -> Result<i64, StoreError> {
    let sql = concat!(
        "SELECT COUNT(*) FROM tasks WHERE project_id = ?1 AND status <> 'pending' AND ",
        live_task!()
    );
    Ok(c.prepare_cached(sql)?
        .query_row([project.as_str()], |r| r.get(0))?)
}

/// Live top-level tasks of a project.
pub(crate) fn live_roots(c: &Connection, project: &ProjectId) -> Result<Vec<TaskId>, StoreError> {
    let sql = concat!(
        "SELECT id FROM tasks WHERE project_id = ?1 AND parent_id IS NULL AND ",
        live_task!(),
        " ORDER BY id"
    );
    ids(c, sql, project.as_str())
}

fn resolve_event(
    c: &Connection,
    id: TaskId,
    from: &TaskState,
    mut event: TaskEvent,
) -> Result<(TaskEvent, TaskState), StoreError> {
    let mut to = task::next(from, &event)?;
    let steps: i64 = c
        .prepare_cached("SELECT COUNT(*) FROM steps WHERE machine = 'task' AND entity = ?1")?
        .query_row([id.0.to_string()], |r| r.get(0))?;
    if !to.is_terminal() && steps + 1 >= MAX_TASK_STEPS {
        event = TaskEvent::Fail {
            reason: FailReason::StepLimit,
        };
        to = task::next(from, &event)?;
    }
    if event == TaskEvent::Complete && has_live_children(c, id)? {
        return Err(StoreError::ChildrenLive(id));
    }
    if let TaskEvent::Sleep { park } = &event {
        if let Some(key) = park.key() {
            if signals::load(c, id, key)?.is_used() {
                return Err(StoreError::KeyUsed {
                    task: id,
                    key: key.as_str().to_owned(),
                });
            }
        }
    }
    Ok((event, to))
}

fn abort_live_descendants(c: &Connection, ctx: &Ctx<'_>, id: TaskId) -> Result<(), StoreError> {
    for owned in live_descendants(c, id)? {
        let state = load(c, owned)?.state;
        let aborted = task::next(&state, &TaskEvent::Abort)?;
        commit(c, ctx, owned, &state, &TaskEvent::Abort, &aborted)?;
    }
    Ok(())
}

fn apply_wake_slot(
    c: &Connection,
    id: TaskId,
    from: &TaskState,
    event: &TaskEvent,
) -> Result<(), StoreError> {
    match (event, from) {
        (
            TaskEvent::Wake {
                wake: Wake::Signal { key },
            },
            _,
        ) => {
            signals::apply(c, id, key, &SlotEvent::Consume)?;
        }
        (
            TaskEvent::Wake {
                wake: Wake::Due { .. },
            },
            TaskState::Sleeping { park },
        ) => {
            if let Some(key) = park.key() {
                signals::apply(c, id, key, &SlotEvent::Expire)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn settle_after_commit(
    c: &Connection,
    ctx: &Ctx<'_>,
    id: TaskId,
    parent: Option<TaskId>,
    to: TaskState,
) -> Result<TaskState, StoreError> {
    if to.is_terminal() {
        if let Some(parent) = parent {
            if load(c, parent)?.state == TaskState::Waiting && !has_live_children(c, parent)? {
                apply(c, ctx, parent, TaskEvent::ChildrenSettled)?;
            }
        }
    }
    match &to {
        TaskState::Waiting if !has_live_children(c, id)? => {
            apply(c, ctx, id, TaskEvent::ChildrenSettled)
        }
        TaskState::Sleeping { park } => match park.key() {
            Some(key) if matches!(signals::load(c, id, key)?, SlotState::Held { .. }) => {
                let wake = Wake::Signal { key: key.clone() };
                apply(c, ctx, id, TaskEvent::Wake { wake })
            }
            _ => Ok(to),
        },
        _ => Ok(to),
    }
}

/// Applies `event` to a task with every consequence ADR-0038 names, and returns where the task
/// settled: owned work aborted first, the step limit, effect intents, slots, and wakes.
///
/// Every refusal (see [`crate::error::Refusal`]) is raised before the first write, because
/// `finish_effect` fails the task after one.
pub(crate) fn apply(
    c: &Connection,
    ctx: &Ctx<'_>,
    id: TaskId,
    event: TaskEvent,
) -> Result<TaskState, StoreError> {
    let row = load(c, id)?;
    let (event, to) = resolve_event(c, id, &row.state, event)?;
    if to.is_terminal() {
        abort_live_descendants(c, ctx, id)?;
    }
    commit(c, ctx, id, &row.state, &event, &to)?;
    apply_wake_slot(c, id, &row.state, &event)?;
    settle_after_commit(c, ctx, id, row.parent, to)
}

/// Writes one transition: the state, its step, the cancellation of a finished task's open
/// effects, and the effect intent the transition authorises.
fn commit(
    c: &Connection,
    ctx: &Ctx<'_>,
    id: TaskId,
    from: &TaskState,
    event: &TaskEvent,
    to: &TaskState,
) -> Result<(), StoreError> {
    c.prepare_cached("UPDATE tasks SET state = ?2 WHERE id = ?1")?
        .execute(params![id.0, json(to)?])?;
    if let TaskEvent::Continue { checkpoint } = event {
        c.prepare_cached("UPDATE tasks SET checkpoint = ?2 WHERE id = ?1")?
            .execute(params![id.0, json(checkpoint)?])?;
    }
    let seq = log_step(
        c,
        ctx,
        Machine::Task,
        &id.0.to_string(),
        event,
        Some(from),
        to,
    )?;
    if to.is_terminal() {
        for effect in effects::open_for_task(c, id)? {
            effects::apply(c, ctx, effect, &EffectEvent::Cancel)?;
        }
    }
    if let Some(kind) = task::effect_of(from, event) {
        effects::insert(c, ctx, id, kind, seq)?;
    }
    Ok(())
}

impl Store {
    /// Creates a pending task. Only the project's active manager creates its work.
    ///
    /// # Errors
    /// [`StoreError::ManagerNotActive`] for a manager that is not active, and for a task owner
    /// [`StoreError::ForeignTask`] (another project) or [`StoreError::OwnerEnded`].
    pub fn create_task(
        &mut self,
        cmd: &CommandId,
        manager: ManagerId,
        owner: Owner,
        title: &str,
        input: &Value,
        now: Millis,
    ) -> Result<Receipt<TaskId>, StoreError> {
        let request = Request::Create {
            manager,
            owner,
            title,
            input,
        };
        self.command(cmd, now, &request, |c, ctx| {
            let (project, state) = super::projects::load_manager(c, manager)?;
            if state != ManagerState::Active {
                return Err(StoreError::ManagerNotActive(manager));
            }
            let parent = match owner {
                Owner::Project => None,
                Owner::Task { task } => {
                    let parent = load(c, task)?;
                    if parent.project != project {
                        return Err(StoreError::ForeignTask(task));
                    }
                    if parent.state.is_terminal() {
                        return Err(StoreError::OwnerEnded(task));
                    }
                    Some(task.0)
                }
            };
            c.prepare_cached(
                "INSERT INTO tasks (project_id, parent_id, manager_id, title, input, state)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?
            .execute(params![
                project.as_str(),
                parent,
                manager.0,
                title,
                json(input)?,
                json(&TaskState::Pending)?
            ])?;
            let id = TaskId(c.last_insert_rowid());
            log_created(
                c,
                ctx,
                Machine::Task,
                &id.0.to_string(),
                &TaskState::Pending,
            )?;
            Ok(id)
        })
    }

    /// Admits a pending task to run for `manager`: it becomes running and its `run_step` intent
    /// commits. The count of admitted tasks (running, sleeping or waiting) and the start are one
    /// transaction, so `limit` holds however many admitters act at once.
    ///
    /// # Errors
    /// [`StoreError::ProjectNotActive`] while the project is paused or archived,
    /// [`StoreError::ManagerNotActive`] unless `manager` is active,
    /// [`StoreError::ForeignTask`] for a task of another project than the manager's,
    /// [`StoreError::AtCapacity`] when `limit` tasks are admitted already, and
    /// [`StoreError::Transition`] unless the task is pending.
    pub fn start_task(
        &mut self,
        cmd: &CommandId,
        manager: ManagerId,
        task: TaskId,
        limit: NonZeroU32,
        now: Millis,
    ) -> Result<Receipt<TaskState>, StoreError> {
        let request = Request::Start {
            manager,
            task,
            limit,
        };
        self.command(cmd, now, &request, |c, ctx| {
            let project = load(c, task)?.project;
            if super::projects::load_project(c, &project)?.state != ProjectState::Active {
                return Err(StoreError::ProjectNotActive(project));
            }
            let (owner, state) = super::projects::load_manager(c, manager)?;
            if state != ManagerState::Active {
                return Err(StoreError::ManagerNotActive(manager));
            }
            if owner != project {
                return Err(StoreError::ForeignTask(task));
            }
            if admitted(c, &project)? >= i64::from(limit.get()) {
                return Err(StoreError::AtCapacity(project));
            }
            apply(c, ctx, task, TaskEvent::Start)
        })
    }

    /// Aborts a task and, first, every live task it owns.
    ///
    /// # Errors
    /// [`StoreError::Transition`] when the task has already ended.
    pub fn abort_task(
        &mut self,
        cmd: &CommandId,
        task: TaskId,
        now: Millis,
    ) -> Result<Receipt<TaskState>, StoreError> {
        self.command(cmd, now, &Request::Abort { task }, |c, ctx| {
            apply(c, ctx, task, TaskEvent::Abort)
        })
    }

    /// Wakes every sleeping task whose deadline is at or before `now`, and returns how many.
    ///
    /// # Errors
    /// Only storage errors.
    pub fn wake_due(&mut self, now: Millis) -> Result<usize, StoreError> {
        self.converge(now, |c, ctx| {
            let sql = "SELECT id FROM tasks WHERE wake_at <= ?1 ORDER BY id";
            let due = ids(c, sql, now.0)?;
            for task in &due {
                let wake = Wake::Due { now };
                apply(c, ctx, *task, TaskEvent::Wake { wake })?;
            }
            Ok(due.len())
        })
    }

    /// # Errors
    /// [`StoreError::UnknownTask`] for an id the store never issued.
    pub fn task(&self, id: TaskId) -> Result<TaskView, StoreError> {
        load(&self.conn, id)
    }

    /// Every task of a project that has not ended, in creation order, with its state. The list
    /// is as long as the project's live work, which its manager admits (ADR-0040).
    ///
    /// # Errors
    /// Only storage errors.
    pub fn live_tasks(&self, project: &ProjectId) -> Result<Vec<(TaskId, TaskState)>, StoreError> {
        let sql = concat!(
            "SELECT id FROM tasks WHERE project_id = ?1 AND ",
            live_task!(),
            " ORDER BY id"
        );
        ids(&self.conn, sql, project.as_str())?
            .into_iter()
            .map(|id| Ok((id, load(&self.conn, id)?.state)))
            .collect()
    }
}
