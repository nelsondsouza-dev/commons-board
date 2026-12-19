//! Requests an identity files with the chief (`request`). `apply` is the only writer of a
//! request's state; it runs [`crate::request::next`] and nothing else changes the column.

use crate::ids::{AgentId, Millis, Slug, ThreadId};
use crate::refusal::Refusal;
use crate::request::{self, RequestDetail, RequestEvent, RequestState, RequestStatus};
use rusqlite::{params, OptionalExtension, Transaction};

/// A request as stored: typed fields, no derived view.
#[derive(Debug, Clone)]
pub struct Stored {
    pub id: i64,
    pub requester: AgentId,
    pub channel: Slug,
    pub thread: ThreadId,
    pub detail: RequestDetail,
    pub reason: String,
    pub state: RequestState,
    pub created_at: Millis,
}

pub struct New<'a> {
    pub requester: &'a AgentId,
    pub channel: &'a Slug,
    pub thread: ThreadId,
    pub detail: &'a RequestDetail,
    pub reason: &'a str,
}

const COLS: &str = "id, requester, channel, thread, detail, reason, state, created_at";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Stored> {
    let bad = |i: usize, e: String| {
        rusqlite::Error::FromSqlConversionFailure(i, rusqlite::types::Type::Text, e.into())
    };
    Ok(Stored {
        id: r.get(0)?,
        requester: AgentId::parse(&r.get::<_, String>(1)?).map_err(|e| bad(1, e.to_string()))?,
        channel: Slug::new(&r.get::<_, String>(2)?).map_err(|e| bad(2, e.to_string()))?,
        thread: ThreadId(r.get(3)?),
        detail: serde_json::from_str(&r.get::<_, String>(4)?).map_err(|e| bad(4, e.to_string()))?,
        reason: r.get(5)?,
        state: serde_json::from_str(&r.get::<_, String>(6)?).map_err(|e| bad(6, e.to_string()))?,
        created_at: Millis(r.get(7)?),
    })
}

/// A new request is born pending and not escalated.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn insert(tx: &Transaction<'_>, new: &New<'_>, now: Millis) -> Result<i64, Refusal> {
    let state = RequestState::Pending { escalated: false };
    tx.execute(
        "INSERT INTO requests (requester, channel, thread, detail, reason, state, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            new.requester.to_string(),
            new.channel.as_str(),
            new.thread.0,
            serde_json::to_string(new.detail)?,
            new.reason,
            serde_json::to_string(&state)?,
            now.0
        ],
    )?;
    Ok(tx.last_insert_rowid())
}

/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn get(tx: &Transaction<'_>, id: i64) -> Result<Option<Stored>, Refusal> {
    Ok(tx
        .query_row(
            &format!("SELECT {COLS} FROM requests WHERE id = ?1"),
            [id],
            row,
        )
        .optional()?)
}

/// Requests in one state, oldest first, after the id `after`, at most `limit`.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn list(
    tx: &Transaction<'_>,
    status: RequestStatus,
    after: i64,
    limit: i64,
) -> Result<Vec<Stored>, Refusal> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {COLS} FROM requests WHERE status = ?1 AND id > ?2 ORDER BY id LIMIT ?3"
    ))?;
    let rows = stmt.query_map(params![status.as_str(), after, limit], row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// How many requests `requester` has waiting.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn pending_of(tx: &Transaction<'_>, requester: &AgentId) -> Result<i64, Refusal> {
    Ok(tx.query_row(
        "SELECT COUNT(*) FROM requests WHERE requester = ?1 AND status = 'pending'",
        [requester.to_string()],
        |r| r.get(0),
    )?)
}

/// The one writer of a request's state: run the machine and store its answer.
///
/// # Errors
/// [`Refusal::NotFound`] for an unknown request; the machine's refusal as a `Result` of its own
/// so the operation can word it.
pub fn apply(
    tx: &Transaction<'_>,
    id: i64,
    event: &RequestEvent,
) -> Result<Result<RequestState, request::RequestError>, Refusal> {
    let stored = get(tx, id)?.ok_or_else(|| Refusal::NotFound {
        what: format!("request {id}"),
        fix: "commons request-list".into(),
    })?;
    match request::next(&stored.state, event) {
        Ok(to) => {
            tx.execute(
                "UPDATE requests SET state = ?2 WHERE id = ?1",
                params![id, serde_json::to_string(&to)?],
            )?;
            Ok(Ok(to))
        }
        Err(e) => Ok(Err(e)),
    }
}
