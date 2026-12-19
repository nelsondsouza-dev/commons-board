//! The signal slots: the one write path of a slot, and the `signal` command.

use super::{json, parse, tasks, Ctx, Receipt, Store};
use crate::error::StoreError;
use crate::ids::{CommandId, Millis, SignalKey, TaskId};
use crate::signal::{self, SlotEvent, SlotState};
use crate::task::{TaskEvent, TaskState, Wake};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a signal did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalOutcome {
    /// Kept; it woke the task if the task was sleeping on the key.
    Delivered,
    /// The key already holds a value.
    Duplicate,
    /// The task ended, or its wait on the key expired.
    Closed,
    NotFound,
}

#[derive(Serialize)]
#[serde(tag = "command", rename_all = "snake_case")]
struct Request<'a> {
    task: TaskId,
    key: &'a SignalKey,
    value: &'a Value,
}

/// A key nothing has touched has no row and is `Absent`.
pub(crate) fn load(c: &Connection, id: TaskId, key: &SignalKey) -> Result<SlotState, StoreError> {
    let text: Option<String> = c
        .prepare_cached("SELECT slot FROM signals WHERE task_id = ?1 AND key = ?2")?
        .query_row(params![id.0, key.as_str()], |r| r.get(0))
        .optional()?;
    Ok(text
        .map(|t| parse(&t))
        .transpose()?
        .unwrap_or(SlotState::Absent))
}

/// The one write path of a slot: the machine decides, then the row is written.
pub(crate) fn apply(
    c: &Connection,
    id: TaskId,
    key: &SignalKey,
    event: &SlotEvent,
) -> Result<SlotState, StoreError> {
    let to = signal::next(&load(c, id, key)?, event)?;
    let slot = json(&to)?;
    c.prepare_cached(
        "INSERT INTO signals (task_id, key, slot) VALUES (?1, ?2, ?3)
         ON CONFLICT (task_id, key) DO UPDATE SET slot = excluded.slot",
    )
    .and_then(|mut insert| insert.execute(params![id.0, key.as_str(), slot]))?;
    Ok(to)
}

impl Store {
    /// Delivers a signal value to a task's key, waking the task if it sleeps on that key.
    ///
    /// # Errors
    /// Only storage errors; every outcome for the sender is a [`SignalOutcome`].
    pub fn signal(
        &mut self,
        cmd: &CommandId,
        task: TaskId,
        key: &SignalKey,
        value: &Value,
        now: Millis,
    ) -> Result<Receipt<SignalOutcome>, StoreError> {
        let request = Request { task, key, value };
        self.command(cmd, now, &request, |c, ctx: &Ctx<'_>| {
            let row = match tasks::load(c, task) {
                Err(StoreError::UnknownTask(_)) => return Ok(SignalOutcome::NotFound),
                found => found?,
            };
            if row.state.is_terminal() {
                return Ok(SignalOutcome::Closed);
            }
            match load(c, task, key)? {
                SlotState::Expired => return Ok(SignalOutcome::Closed),
                SlotState::Held { .. } | SlotState::Consumed { .. } => {
                    return Ok(SignalOutcome::Duplicate)
                }
                SlotState::Absent => {}
            }
            let deliver = SlotEvent::Deliver {
                value: value.clone(),
            };
            apply(c, task, key, &deliver)?;
            if let TaskState::Sleeping { park } = &row.state {
                if park.key() == Some(key) {
                    let wake = Wake::Signal { key: key.clone() };
                    tasks::apply(c, ctx, task, TaskEvent::Wake { wake })?;
                }
            }
            Ok(SignalOutcome::Delivered)
        })
    }

    /// The value a signal key holds for a task, held or consumed.
    ///
    /// # Errors
    /// Only storage errors.
    pub fn signal_value(&self, task: TaskId, key: &SignalKey) -> Result<Option<Value>, StoreError> {
        Ok(load(&self.conn, task, key)?.value().cloned())
    }
}
