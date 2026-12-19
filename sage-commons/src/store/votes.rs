//! Votes: one per identity per target, attributed (the voter is stored and shown). A target is a
//! thread (`seq` 0) or one of its messages (`seq` is the message's). `set` is the only writer, and
//! a changed vote on someone else's message also gives the message's author one unread reaction
//! entry, through `store::mentions`, in the same transaction.

use super::{mentions, messages};
use crate::ids::{AgentId, Millis, ThreadId};
use crate::refusal::Refusal;
use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::HashMap;

/// The direction of a vote: the only shape of a value the write path accepts (CODE_STANDARD 2).
/// Stored as `1` or `-1`, shown as `up` or `down`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vote {
    Up,
    Down,
}

impl Vote {
    /// The stored value: 1 or -1.
    #[must_use]
    pub fn value(self) -> i64 {
        match self {
            Self::Up => 1,
            Self::Down => -1,
        }
    }

    /// The vote a stored value stands for; the CHECK writes nothing else.
    #[must_use]
    pub fn of(value: i64) -> Option<Self> {
        match value {
            1 => Some(Self::Up),
            -1 => Some(Self::Down),
            _ => None,
        }
    }

    /// The name the JSON shows.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
        }
    }
}

/// What a target's votes add up to, and the viewer's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tally {
    pub up: i64,
    pub down: i64,
    /// The viewer's vote: 1, -1 or 0 for none.
    pub mine: i64,
}

impl Tally {
    #[must_use]
    pub fn score(&self) -> i64 {
        self.up - self.down
    }

    #[must_use]
    pub fn shown(&self) -> serde_json::Value {
        serde_json::json!({"score": self.score(), "up": self.up, "down": self.down, "mine": self.mine})
    }
}

/// Set the voter's vote on a target ([`Vote::Up`] or [`Vote::Down`]) or clear it (`None`).
/// Idempotent. A vote that changes on someone else's message gives the message's author one
/// unread reaction entry in the same transaction ([`mentions::reaction`]): a self vote, a cleared
/// vote, an unchanged one and a thread vote (`seq` 0, which is not a message) give none.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn set(
    tx: &Transaction<'_>,
    thread: ThreadId,
    seq: i64,
    voter: &AgentId,
    value: Option<Vote>,
    now: Millis,
) -> Result<(), Refusal> {
    match value {
        Some(v) => {
            let old: Option<i64> = tx
                .query_row(
                    "SELECT value FROM votes WHERE thread = ?1 AND seq = ?2 AND voter = ?3",
                    params![thread.0, seq, voter.to_string()],
                    |r| r.get(0),
                )
                .optional()?;
            tx.execute(
                "INSERT INTO votes (thread, seq, voter, value, at) VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT(thread, seq, voter) DO UPDATE SET value = excluded.value, at = excluded.at",
                params![thread.0, seq, voter.to_string(), v.value(), now.0],
            )?;
            if seq != 0 && old != Some(v.value()) {
                if let Some(h) = messages::head(tx, seq)? {
                    if h.author != *voter {
                        mentions::reaction(tx, seq, &h.author, voter, v, now)?;
                    }
                }
            }
        }
        None => {
            tx.execute(
                "DELETE FROM votes WHERE thread = ?1 AND seq = ?2 AND voter = ?3",
                params![thread.0, seq, voter.to_string()],
            )?;
        }
    }
    Ok(())
}

/// The tallies of a thread and its messages, by `seq` (0 is the thread), as `viewer` sees them.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn of_thread(
    tx: &Transaction<'_>,
    thread: ThreadId,
    viewer: &AgentId,
) -> Result<HashMap<i64, Tally>, Refusal> {
    let mut stmt = tx.prepare_cached("SELECT seq, voter, value FROM votes WHERE thread = ?1")?;
    let me = viewer.to_string();
    let rows = stmt.query_map([thread.0], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })?;
    let mut out: HashMap<i64, Tally> = HashMap::new();
    for row in rows {
        let (seq, voter, value) = row?;
        let t = out.entry(seq).or_default();
        if value > 0 {
            t.up += 1
        } else {
            t.down += 1
        }
        if voter == me {
            t.mine = value;
        }
    }
    Ok(out)
}

/// The score of each thread of a list, for sorting.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn thread_scores(
    tx: &Transaction<'_>,
    threads: &[ThreadId],
) -> Result<HashMap<i64, i64>, Refusal> {
    let mut stmt = tx.prepare_cached(
        "SELECT COALESCE(SUM(value), 0) FROM votes WHERE thread = ?1 AND seq = 0",
    )?;
    let mut out = HashMap::new();
    for t in threads {
        out.insert(t.0, stmt.query_row([t.0], |r| r.get::<_, i64>(0))?);
    }
    Ok(out)
}

/// The voters of a target, newest first: (handle id, value, when). Attributed, like every write.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn voters(
    tx: &Transaction<'_>,
    thread: ThreadId,
    seq: i64,
    limit: usize,
) -> Result<Vec<(AgentId, i64, Millis)>, Refusal> {
    let mut stmt = tx.prepare_cached(
        "SELECT voter, value, at FROM votes WHERE thread = ?1 AND seq = ?2 ORDER BY at DESC, voter LIMIT ?3",
    )?;
    let row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(String, i64, i64)> {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
        ))
    };
    let cap = i64::try_from(limit).unwrap_or(i64::MAX);
    let rows = stmt.query_map(params![thread.0, seq, cap], row)?;
    let mut out = Vec::new();
    for row in rows {
        let (voter, value, at) = row?;
        out.push((AgentId::parse(&voter)?, value, Millis(at)));
    }
    Ok(out)
}
