//! The SQLite store. Every command runs in one immediate transaction that writes the new
//! state, its step log row and any effect intent together (ADR-0038).

mod effects;
mod fence;
mod projects;
mod schema;
mod signals;
mod tasks;

pub use effects::{Claim, Finish, StepResult};
pub use projects::{ManagerSeed, ProjectView};
pub use signals::SignalOutcome;
pub use tasks::{Owner, TaskView};

use crate::error::{Machine, StoreError};
use crate::ids::{CommandId, Millis, StepSeq};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

/// What a command returned, and the last step sequence when it committed. A retry of the same
/// command returns the same receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt<T> {
    pub seq: StepSeq,
    pub value: T,
}

/// The durable store. One `Store` per process writes a file; transactions keep a second one safe.
pub struct Store {
    conn: Connection,
}

/// The clock and command a transaction's steps are recorded with.
pub(crate) struct Ctx<'a> {
    pub(crate) now: Millis,
    pub(crate) command: Option<&'a CommandId>,
}

pub(crate) fn json<T: Serialize>(value: &T) -> Result<String, StoreError> {
    Ok(serde_json::to_string(value)?)
}

pub(crate) fn parse<T: DeserializeOwned>(text: &str) -> Result<T, StoreError> {
    Ok(serde_json::from_str(text)?)
}

/// The event recorded for the step that creates an entity: `{"event":"created"}`.
#[derive(Serialize)]
struct Created {
    event: &'static str,
}

/// Appends one step to the log. `from` is `None` when the step creates the entity.
pub(crate) fn log_step<E: Serialize, S: Serialize>(
    c: &Connection,
    ctx: &Ctx<'_>,
    machine: Machine,
    entity: &str,
    event: &E,
    from: Option<&S>,
    to: &S,
) -> Result<StepSeq, StoreError> {
    let from = from.map(json).transpose()?;
    c.prepare_cached(
        "INSERT INTO steps (at_ms, machine, entity, event, from_state, to_state, command_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?
    .execute(rusqlite::params![
        ctx.now.0,
        machine.to_string(),
        entity,
        json(event)?,
        from,
        json(to)?,
        ctx.command.map(CommandId::as_str),
    ])?;
    Ok(StepSeq(c.last_insert_rowid()))
}

/// Logs the step that creates an entity in `state`.
pub(crate) fn log_created<S: Serialize>(
    c: &Connection,
    ctx: &Ctx<'_>,
    machine: Machine,
    entity: &str,
    state: &S,
) -> Result<StepSeq, StoreError> {
    log_step(
        c,
        ctx,
        machine,
        entity,
        &Created { event: "created" },
        None,
        state,
    )
}

impl Store {
    /// Opens or creates the store, then runs boot recovery: every claimed effect is released.
    ///
    /// # Errors
    /// Returns [`StoreError::SchemaVersion`] for a file written by another schema version, or
    /// the SQLite error that stopped the open.
    pub fn open(path: &Path, now: Millis) -> Result<Self, StoreError> {
        Self::init(Connection::open(path)?, now)
    }

    fn init(conn: Connection, now: Millis) -> Result<Self, StoreError> {
        schema::apply(&conn)?;
        let mut store = Store { conn };
        store.recover(now)?;
        Ok(store)
    }

    #[cfg(test)]
    pub(crate) fn open_in_memory(now: Millis) -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?, now)
    }

    #[cfg(test)]
    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Runs `body` in a transaction without a receipt, for commands that converge on their own.
    fn converge<T>(
        &mut self,
        now: Millis,
        body: impl FnOnce(&Connection, &Ctx<'_>) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = body(&tx, &Ctx { now, command: None })?;
        tx.commit()?;
        Ok(value)
    }

    /// Runs `body` once per command id. A retry with the same request returns the stored
    /// receipt without running `body`; the same id with another request is refused. A failed
    /// `body` rolls back and stores nothing.
    fn command<R: Serialize, T: Serialize + DeserializeOwned>(
        &mut self,
        id: &CommandId,
        now: Millis,
        request: &R,
        body: impl FnOnce(&Connection, &Ctx<'_>) -> Result<T, StoreError>,
    ) -> Result<Receipt<T>, StoreError> {
        let digest = format!("{:x}", Sha256::digest(json(request)?.as_bytes()));
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let stored: Option<(String, String, i64)> = tx
            .prepare_cached("SELECT digest, outcome, seq FROM receipts WHERE command_id = ?1")?
            .query_row([id.as_str()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        if let Some((stored_digest, outcome, seq)) = stored {
            if stored_digest != digest {
                return Err(StoreError::ReceiptConflict(id.clone()));
            }
            return Ok(Receipt {
                seq: StepSeq(seq),
                value: parse(&outcome)?,
            });
        }
        let value = body(
            &tx,
            &Ctx {
                now,
                command: Some(id),
            },
        )?;
        let seq: i64 = tx.query_row("SELECT COALESCE(MAX(seq), 0) FROM steps", [], |r| r.get(0))?;
        tx.prepare_cached(
            "INSERT INTO receipts (command_id, digest, outcome, seq) VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(rusqlite::params![id.as_str(), digest, json(&value)?, seq])?;
        tx.commit()?;
        Ok(Receipt {
            seq: StepSeq(seq),
            value,
        })
    }
}

#[cfg(test)]
mod testkit;

#[cfg(test)]
#[path = "admission_tests.rs"]
mod admission_tests;

#[cfg(test)]
#[path = "store_tests.rs"]
mod store_tests;

#[cfg(test)]
#[path = "outbox_tests.rs"]
mod outbox_tests;

#[cfg(test)]
mod sim;

#[cfg(test)]
#[path = "parking_tests.rs"]
mod parking_tests;

#[cfg(test)]
#[path = "prop_tests.rs"]
mod prop_tests;

#[cfg(test)]
#[path = "crash_tests.rs"]
mod crash_tests;

#[cfg(test)]
#[path = "decisions_tests.rs"]
mod decisions_tests;

#[cfg(test)]
#[path = "fault_tests.rs"]
mod fault_tests;

#[cfg(test)]
#[path = "continue_tests.rs"]
mod continue_tests;
