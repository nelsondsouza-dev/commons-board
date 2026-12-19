//! The resolution of a conversation thread: the one writer of `threads.resolved_by` and
//! `threads.resolved_at`. `apply` runs the pure `conversation::next`, writes the columns and the
//! timeline `Event` message in one transaction, and refuses a task thread (a task has its own
//! state, `store::tasks`). Both columns NULL is an open thread; both set is resolved — the CHECK in
//! the schema (new stores) and the trigger here (every store) refuse anything between.

use super::{agents, messages, tasks};
use crate::conversation::{self, ConversationEvent, ConversationState, TransitionError};
use crate::ids::{Millis, ThreadId};
use crate::refusal::Refusal;
use rusqlite::params;
use serde_json::{json, Value};

/// The resolution guards are created on every open: the schema's CHECK holds for a store made by
/// `SCHEMA`, the triggers hold for an altered store too (SQLite cannot add a CHECK to a table), and
/// both refuse a row that is half resolved or a task thread that carries a resolution.
const TRIGGERS: &str = "
CREATE TRIGGER IF NOT EXISTS threads_resolved_pair_insert BEFORE INSERT ON threads
WHEN (NEW.resolved_by IS NULL) != (NEW.resolved_at IS NULL)
   OR (NEW.kind = 'task' AND NEW.resolved_by IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'resolved_by and resolved_at are both NULL or both set, and only on a conversation'); END;
CREATE TRIGGER IF NOT EXISTS threads_resolved_pair_update BEFORE UPDATE ON threads
WHEN (NEW.resolved_by IS NULL) != (NEW.resolved_at IS NULL)
   OR (NEW.kind = 'task' AND NEW.resolved_by IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'resolved_by and resolved_at are both NULL or both set, and only on a conversation'); END;";

/// Add the resolution columns and their guards when the store does not have them yet. Each column
/// is added only when missing, so a store made by `SCHEMA` (both columns) and an old one (neither)
/// both end with the same shape and the same triggers.
///
/// # Errors
/// [`rusqlite::Error`] when the store cannot be altered.
pub fn migrate(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    let has = |column: &str| -> rusqlite::Result<bool> {
        conn.query_row(
            "SELECT COUNT(*) > 0 FROM pragma_table_info('threads') WHERE name = ?1",
            [column],
            |r| r.get(0),
        )
    };
    if !has("resolved_by")? {
        conn.execute_batch(
            "ALTER TABLE threads ADD COLUMN resolved_by TEXT REFERENCES agents(id);",
        )?;
    }
    if !has("resolved_at")? {
        conn.execute_batch("ALTER TABLE threads ADD COLUMN resolved_at INTEGER;")?;
    }
    conn.execute_batch(TRIGGERS)
}

const SET: &str =
    "UPDATE threads SET resolved_by = ?2, resolved_at = ?3 WHERE id = ?1 AND kind = 'conversation'";

/// The one writer of a conversation's resolution. Returns the state before and after.
///
/// # Errors
/// [`Refusal::NotFound`] for an unknown thread, [`Refusal::NotAConversation`] for a task thread,
/// [`Refusal::AlreadyResolved`] or [`Refusal::ThreadNotResolved`] when the machine refuses the
/// event; the store is unchanged.
pub fn apply(
    tx: &rusqlite::Transaction<'_>,
    id: ThreadId,
    event: &ConversationEvent,
    now: Millis,
) -> Result<(ConversationState, ConversationState), Refusal> {
    let row = tasks::require(tx, id)?;
    if row.task.is_some() {
        return Err(Refusal::NotAConversation { thread: id });
    }
    let from = row.conversation;
    let to = conversation::next(&from, event, now).map_err(|e| refusal(e, &from, id, tx))?;
    let (by, at) = match &to {
        ConversationState::Open => (None, None),
        ConversationState::Resolved { by, at } => (Some(by.to_string()), Some(at.0)),
    };
    tx.execute(SET, params![id.0, by, at])?;
    let who = agents::name_of(tx, event.actor());
    let body = match event {
        ConversationEvent::Resolve { .. } => format!("{who} resolved this conversation"),
        ConversationEvent::Reopen { .. } => format!("{who} reopened this conversation"),
    };
    let ev: Value = json!({"event": event.name(), "from": from.name(), "to": to});
    messages::append(tx, id, event.actor(), &body, Some(&ev), &[], now)?;
    Ok((from, to))
}

/// A refusal that names the thread, who resolved it and when, and the exact next action.
fn refusal(
    error: TransitionError,
    from: &ConversationState,
    id: ThreadId,
    tx: &rusqlite::Transaction<'_>,
) -> Refusal {
    match (error, from.resolved()) {
        (_, Some((by, at))) => Refusal::AlreadyResolved {
            thread: id,
            by: agents::name_of(tx, by),
            at,
        },
        (_, None) => Refusal::ThreadNotResolved { thread: id },
    }
}
