//! Wakes: one row per mention that was answered, or that is being, and the wake target of each
//! identity. `apply` is the only writer of a wake's state (`Wake.tla`).

use crate::ids::{AgentId, Millis, ThreadId};
use crate::refusal::Refusal;
use crate::wake::{self, Counts, WakeError, WakeEvent, WakeState, WakeTarget};
use rusqlite::{params, OptionalExtension, Transaction};
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct Row {
    pub mention: i64,
    pub target: AgentId,
    pub thread: ThreadId,
    pub message: i64,
    pub state: WakeState,
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let bad = |i: usize, e: String| {
        rusqlite::Error::FromSqlConversionFailure(i, rusqlite::types::Type::Text, e.into())
    };
    Ok(Row {
        mention: r.get(0)?,
        target: AgentId::parse(&r.get::<_, String>(1)?).map_err(|e| bad(1, e.to_string()))?,
        thread: ThreadId(r.get(2)?),
        message: r.get(3)?,
        state: serde_json::from_str(&r.get::<_, String>(4)?).map_err(|e| bad(4, e.to_string()))?,
    })
}

/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn get(tx: &Transaction<'_>, mention: i64) -> Result<Option<Row>, Refusal> {
    Ok(tx
        .query_row(
            "SELECT mention, target, thread, message, state FROM wakes WHERE mention = ?1",
            [mention],
            row,
        )
        .optional()?)
}

/// A wake is born claimed by the first attempt, or already skipped (not admitted).
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn insert(
    tx: &Transaction<'_>,
    mention: i64,
    target: &AgentId,
    thread: ThreadId,
    message: i64,
    state: &WakeState,
    now: Millis,
) -> Result<(), Refusal> {
    tx.execute(
        "INSERT INTO wakes (mention, target, thread, message, state, born_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![mention, target.to_string(), thread.0, message, serde_json::to_string(state)?, now.0],
    )?;
    Ok(())
}

/// The one writer of a wake's state: run the machine and store its answer.
///
/// # Errors
/// [`Refusal::NotFound`] for a mention with no wake; the machine's refusal is the inner `Err`.
pub fn apply(
    tx: &Transaction<'_>,
    mention: i64,
    event: &WakeEvent,
) -> Result<Result<WakeState, WakeError>, Refusal> {
    let stored = get(tx, mention)?.ok_or_else(|| Refusal::NotFound {
        what: format!("a wake for mention {mention}"),
        fix: "commons wake-next".into(),
    })?;
    match wake::next(&stored.state, event) {
        Ok(to) => {
            tx.execute(
                "UPDATE wakes SET state = ?2 WHERE mention = ?1",
                params![mention, serde_json::to_string(&to)?],
            )?;
            Ok(Ok(to))
        }
        Err(e) => Ok(Err(e)),
    }
}

/// Wakes started (claimed, retrying, replied or failed, not skipped) that count against a new one.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn counts(
    tx: &Transaction<'_>,
    target: &AgentId,
    thread: ThreadId,
    now: Millis,
) -> Result<Counts, Refusal> {
    let started = "status IN ('claimed','retrying','replied','failed') AND born_at >= ?";
    let n = |sql: String, args: &[&dyn rusqlite::ToSql]| -> Result<i64, Refusal> {
        Ok(tx.query_row(&sql, args, |r| r.get(0))?)
    };
    let (hour, day) = (now.0 - 3_600_000, now.0 - 86_400_000);
    Ok(Counts {
        thread_last_hour: n(
            format!("SELECT COUNT(*) FROM wakes WHERE thread = ?1 AND {started}2"),
            &[&thread.0, &hour],
        )?,
        agent_last_hour: n(
            format!("SELECT COUNT(*) FROM wakes WHERE target = ?1 AND {started}2"),
            &[&target.to_string(), &hour],
        )?,
        agent_last_day: n(
            format!("SELECT COUNT(*) FROM wakes WHERE target = ?1 AND {started}2"),
            &[&target.to_string(), &day],
        )?,
    })
}

/// The seq of the first post `agent` made in `thread` after message `after` that is its own words
/// and not a wake reply: the identity answered through its own session. Notes the board appends
/// (events) and replies a wake recorded are not it.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn own_post_since(
    tx: &Transaction<'_>,
    agent: &AgentId,
    thread: ThreadId,
    after: i64,
) -> Result<Option<i64>, Refusal> {
    Ok(tx
        .query_row(
            "SELECT m.seq FROM messages m WHERE m.thread = ?1 AND m.author = ?2 AND m.seq > ?3 AND m.event IS NULL \
             AND NOT EXISTS (SELECT 1 FROM wakes w WHERE w.target = m.author AND w.status = 'replied' AND json_extract(w.state, '$.seq') = m.seq) \
             ORDER BY m.seq LIMIT 1",
            params![thread.0, agent.to_string(), after],
            |r| r.get(0),
        )
        .optional()?)
}

/// An unread mention waiting for its identity, with the message that made it.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub mention: i64,
    pub message: i64,
    pub thread: ThreadId,
    pub author: AgentId,
    pub body: String,
    pub at: Millis,
}

/// Mentions of `agent` still to be answered, oldest first, at most `limit`: written since its wake
/// was turned on, with no wake record or a claim that is not closed, and not in the thread of a
/// pending request (the chief's rules answer those, not a prose reply). Only mentions are owed a
/// wake: a reaction entry is inbox only and never wakes anyone. Whether the mention was read does
/// not enter into it: read state is the reader's, the wake record is the waker's.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn candidates(
    tx: &Transaction<'_>,
    agent: &AgentId,
    limit: usize,
) -> Result<Vec<Candidate>, Refusal> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT x.id, m.seq, m.thread, m.author, m.body, m.at {OWED} ORDER BY x.id LIMIT ?2"
    ))?;
    let row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Candidate> {
        let author: String = r.get(3)?;
        Ok(Candidate {
            mention: r.get(0)?,
            message: r.get(1)?,
            thread: ThreadId(r.get(2)?),
            author: AgentId::parse(&author).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    e.to_string().into(),
                )
            })?,
            body: r.get(4)?,
            at: Millis(r.get(5)?),
        })
    };
    let cap = i64::try_from(limit).unwrap_or(i64::MAX);
    let rows = stmt.query_map(params![agent.to_string(), cap], row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

const OWED: &str = "FROM mentions x JOIN messages m ON m.seq = x.message \
    JOIN wake_targets t ON t.agent = x.target AND t.enabled = 1 \
    LEFT JOIN wakes w ON w.mention = x.id \
    WHERE x.target = ?1 AND x.kind = 'mention' AND m.at >= t.since AND (w.mention IS NULL OR w.status IN ('claimed','retrying')) \
    AND NOT EXISTS (SELECT 1 FROM requests r WHERE r.thread = m.thread AND r.status = 'pending')";

/// How many mentions wait for `agent` to be answered (the same set as [`candidates`]).
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn waiting(tx: &Transaction<'_>, agent: &AgentId) -> Result<i64, Refusal> {
    Ok(tx.query_row(
        &format!("SELECT COUNT(*) {OWED}").replace("?2", "0"),
        [agent.to_string()],
        |r| r.get(0),
    )?)
}

/// The last `n` messages of a thread, oldest first, as (seq, author, body, at).
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn tail(
    tx: &Transaction<'_>,
    thread: ThreadId,
    n: usize,
) -> Result<Vec<(i64, AgentId, String, Millis)>, Refusal> {
    let mut stmt = tx.prepare_cached(
        "SELECT seq, author, body, at FROM messages WHERE thread = ?1 AND event IS NULL ORDER BY seq DESC LIMIT ?2",
    )?;
    let row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(i64, AgentId, String, Millis)> {
        let author: String = r.get(1)?;
        Ok((
            r.get(0)?,
            AgentId::parse(&author).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    1,
                    rusqlite::types::Type::Text,
                    e.to_string().into(),
                )
            })?,
            r.get(2)?,
            Millis(r.get(3)?),
        ))
    };
    let rows = stmt.query_map(params![thread.0, i64::try_from(n).unwrap_or(i64::MAX)], row)?;
    let mut out: Vec<_> = rows.collect::<Result<_, _>>()?;
    out.reverse();
    Ok(out)
}

/// An identity's wake target and whether it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registered {
    pub agent: AgentId,
    pub enabled: bool,
    pub target: WakeTarget,
    /// Mentions written before this are not woken for: turning wake on does not answer old mail.
    pub since: Millis,
}

/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn target_of(tx: &Transaction<'_>, agent: &AgentId) -> Result<Option<Registered>, Refusal> {
    let found: Option<(i64, String, i64)> = tx
        .query_row(
            "SELECT enabled, target, since FROM wake_targets WHERE agent = ?1",
            [agent.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    found
        .map(|(enabled, target, since): (i64, String, i64)| {
            Ok(Registered {
                agent: *agent,
                enabled: enabled == 1,
                target: serde_json::from_str(&target)?,
                since: Millis(since),
            })
        })
        .transpose()
}

/// Every registered target, in agent order.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn targets(tx: &Transaction<'_>) -> Result<Vec<Registered>, Refusal> {
    let mut stmt =
        tx.prepare_cached("SELECT agent, enabled, target, since FROM wake_targets ORDER BY agent")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for found in rows {
        let (agent, enabled, target, since) = found?;
        out.push(Registered {
            agent: AgentId::parse(&agent)?,
            enabled: enabled == 1,
            target: serde_json::from_str::<WakeTarget>(&target)?,
            since: Millis(since),
        });
    }
    Ok(out)
}

/// Register or change an identity's wake target (the one writer of the table).
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn set_target(
    tx: &Transaction<'_>,
    agent: &AgentId,
    enabled: bool,
    target: &WakeTarget,
    by: &AgentId,
    now: Millis,
) -> Result<(), Refusal> {
    // `since` moves only when the wake goes from off (or never set) to on.
    let was_on = target_of(tx, agent)?.is_some_and(|r| r.enabled);
    let since = match (was_on, target_of(tx, agent)?) {
        (true, Some(r)) => r.since,
        _ => now,
    };
    tx.execute(
        "INSERT INTO wake_targets (agent, enabled, target, set_by, set_at, since) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT(agent) DO UPDATE SET enabled = excluded.enabled, target = excluded.target, set_by = excluded.set_by, set_at = excluded.set_at, since = excluded.since",
        params![agent.to_string(), i64::from(enabled), serde_json::to_string(target)?, by.to_string(), now.0, since.0],
    )?;
    Ok(())
}

/// The target as JSON, for a listing.
#[must_use]
pub fn shown(r: &Registered) -> Value {
    serde_json::to_value(&r.target).unwrap_or(Value::Null)
}
