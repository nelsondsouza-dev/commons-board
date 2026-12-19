//! The read side of a thread UI: the per-viewer read position (`thread_seen`, the highest message
//! `seq` the viewer has read) and the reply summary a feed card shows with every thread. The
//! position has one writer, [`advance`]; the summary is computed for a whole page of threads in
//! three bounded queries (a page is at most [`crate::limits::LIST_MAX`] threads, each lookup driven
//! by the `messages(thread, seq)` index), so no feed pays a scan per row it shows.

use crate::ids::{AgentId, Millis, ThreadId};
use crate::refusal::Refusal;
use rusqlite::{params, params_from_iter, OptionalExtension, Transaction};
use serde_json::{json, Value};
use std::collections::HashMap;

/// Participants a summary shows before `more` counts the rest.
const PARTICIPANTS: usize = 5;

/// The reply summary of one thread, as a feed card shows it. `replies` counts the messages people
/// wrote after the thread's opening post (an event message is never one, and the opening post is
/// the thread's first such message); `new_replies` counts the replies past the viewer's read
/// position, the viewer's own never among them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub replies: i64,
    /// When the newest reply was written; `None` when there are none.
    pub last_reply_at: Option<Millis>,
    /// Up to [`PARTICIPANTS`] distinct author handles of non-event messages, most recent first.
    pub participants: Vec<String>,
    /// How many more participants there are past the five shown.
    pub more: i64,
    pub new_replies: i64,
}

impl Summary {
    /// The JSON of a feed card's `summary` field.
    #[must_use]
    pub fn shown(&self) -> Value {
        json!({
            "replies": self.replies,
            "last_reply_at": self.last_reply_at.map(|m| m.0),
            "participants": self.participants,
            "more": self.more,
            "new_replies": self.new_replies,
        })
    }
}

/// The viewer's stored read position on a thread, 0 when it has read none of it.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn position(tx: &Transaction<'_>, who: &AgentId, thread: ThreadId) -> Result<i64, Refusal> {
    let seq: Option<i64> = tx
        .query_row(
            "SELECT seq FROM thread_seen WHERE identity = ?1 AND thread = ?2",
            params![who.to_string(), thread.0],
            |r| r.get(0),
        )
        .optional()?;
    Ok(seq.unwrap_or(0))
}

/// Record `seq` as the viewer's position when it is past the stored one, and otherwise change
/// nothing: the position only moves forward. Returns the position now stored.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn advance(
    tx: &Transaction<'_>,
    who: &AgentId,
    thread: ThreadId,
    seq: i64,
) -> Result<i64, Refusal> {
    let current = position(tx, who, thread)?;
    if seq <= current {
        return Ok(current);
    }
    let moved = tx.execute(
        "UPDATE thread_seen SET seq = ?3 WHERE identity = ?1 AND thread = ?2",
        params![who.to_string(), thread.0, seq],
    )?;
    if moved == 0 {
        tx.execute(
            "INSERT INTO thread_seen (identity, thread, seq) VALUES (?1, ?2, ?3)",
            params![who.to_string(), thread.0, seq],
        )?;
    }
    Ok(seq)
}

use rusqlite::types::Value as SqlValue;

fn query_stats(
    tx: &Transaction<'_>,
    marks: &str,
    ids: &[SqlValue],
) -> Result<HashMap<i64, (i64, Option<Millis>)>, Refusal> {
    // Replies and their newest time in one grouped pass over the page's messages.
    // The opening post is the thread's first non-event message; the rest are replies.
    let sql = format!(
        "WITH first_post AS (\
           SELECT thread, MIN(seq) AS seq FROM messages WHERE thread IN ({marks}) AND event IS NULL GROUP BY thread) \
         SELECT m.thread, \
           SUM(CASE WHEN m.seq > f.seq THEN 1 ELSE 0 END), \
           MAX(CASE WHEN m.seq > f.seq THEN m.at END) \
         FROM messages m LEFT JOIN first_post f ON f.thread = m.thread \
         WHERE m.thread IN ({marks}) AND m.event IS NULL GROUP BY m.thread"
    );
    let mut args = ids.to_vec();
    args.extend(ids.iter().cloned());
    let mut stmt = tx.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(args), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, Option<i64>>(2)?,
        ))
    })?;
    let mut stats = HashMap::new();
    for row in rows {
        let (thread, replies, last_reply_at) = row?;
        stats.insert(thread, (replies, last_reply_at.map(Millis)));
    }
    Ok(stats)
}

fn query_posters(
    tx: &Transaction<'_>,
    marks: &str,
    ids: &[SqlValue],
) -> Result<HashMap<i64, Vec<String>>, Refusal> {
    // Every author of a non-event message, newest first.
    let sql = format!(
        "SELECT m.thread, a.handle, MAX(m.seq) \
         FROM messages m JOIN agents a ON a.id = m.author \
         WHERE m.thread IN ({marks}) AND m.event IS NULL \
         GROUP BY m.thread, m.author ORDER BY m.thread, MAX(m.seq) DESC"
    );
    let mut stmt = tx.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(ids.iter().cloned()), |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut posters: HashMap<i64, Vec<String>> = HashMap::new();
    for row in rows {
        let (thread, handle) = row?;
        posters
            .entry(thread)
            .or_default()
            .push(format!("@{handle}"));
    }
    Ok(posters)
}

fn query_fresh(
    tx: &Transaction<'_>,
    who: &AgentId,
    marks: &str,
    ids: &[SqlValue],
) -> Result<HashMap<i64, i64>, Refusal> {
    // Replies (never the opening post) past the viewer's position, not its own.
    let sql = format!(
        "WITH first_post AS (\
           SELECT thread, MIN(seq) AS seq FROM messages WHERE thread IN ({marks}) AND event IS NULL GROUP BY thread) \
         SELECT m.thread, COUNT(*) FROM messages m \
         JOIN first_post f ON f.thread = m.thread \
         LEFT JOIN thread_seen s ON s.identity = ? AND s.thread = m.thread \
         WHERE m.thread IN ({marks}) AND m.event IS NULL AND m.seq > f.seq \
           AND m.seq > COALESCE(s.seq, 0) AND m.author != ? \
         GROUP BY m.thread"
    );
    let mut args = ids.to_vec();
    args.push(who.to_string().into());
    args.extend(ids.iter().cloned());
    args.push(who.to_string().into());
    let mut stmt = tx.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(args), |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
    })?;
    let mut fresh = HashMap::new();
    for row in rows {
        let (thread, n) = row?;
        fresh.insert(thread, n);
    }
    Ok(fresh)
}

/// The summary of each thread, in the order given, as `who` (the caller of the feed) reads it.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn summaries(
    tx: &Transaction<'_>,
    who: &AgentId,
    threads: &[ThreadId],
) -> Result<Vec<Summary>, Refusal> {
    let mut out = vec![
        Summary {
            replies: 0,
            last_reply_at: None,
            participants: Vec::new(),
            more: 0,
            new_replies: 0,
        };
        threads.len()
    ];
    if threads.is_empty() {
        return Ok(out);
    }
    let marks = vec!["?"; threads.len()].join(",");
    let ids: Vec<SqlValue> = threads.iter().map(|t| t.0.into()).collect();
    let stats = query_stats(tx, &marks, &ids)?;
    let posters = query_posters(tx, &marks, &ids)?;
    let fresh = query_fresh(tx, who, &marks, &ids)?;

    for (i, thread) in threads.iter().enumerate() {
        let (replies, last_reply_at) = stats.get(&thread.0).copied().unwrap_or_default();
        let no_posters: Vec<String> = Vec::new();
        let handles = posters.get(&thread.0).unwrap_or(&no_posters);
        let shown = handles.len().min(PARTICIPANTS);
        out[i] = Summary {
            replies,
            last_reply_at,
            participants: handles[..shown].to_vec(),
            more: i64::try_from(handles.len() - shown).unwrap_or(0),
            new_replies: fresh.get(&thread.0).copied().unwrap_or(0),
        };
    }
    Ok(out)
}
