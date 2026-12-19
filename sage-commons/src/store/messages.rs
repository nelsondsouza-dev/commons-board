//! Messages: never deleted. The author may edit a body within a window, and every earlier body is
//! kept (`message_edits`), so nothing is lost. Every task transition writes an `Event` message
//! in the same transaction, so a thread's discussion and its history are one timeline.

use super::mentions;
use crate::ids::{AgentId, Millis, ThreadId};
use crate::refusal::Refusal;
use rusqlite::{params, OptionalExtension, Transaction};
use serde_json::{json, Value};

pub use crate::limits::{BODY_BYTES, PAGE_BYTES};

const INSERT: &str = "INSERT INTO messages (thread, author, body, event, at, reply_to) VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
const READ: &str = "SELECT m.seq, m.author, COALESCE('@' || a.handle, m.author), m.body, m.event, m.at, m.reply_to \
                    FROM messages m LEFT JOIN agents a ON a.id = m.author \
                    WHERE m.thread = ?1 AND m.seq > ?2 ORDER BY m.seq LIMIT ?3";
const READ_SEQ: &str = "SELECT m.seq, m.author, COALESCE('@' || a.handle, m.author), m.body, m.event, m.at, m.reply_to \
                        FROM messages m LEFT JOIN agents a ON a.id = m.author \
                        WHERE m.thread = ?1 AND m.seq = ?2";
const READ_TAIL: &str = "SELECT m.seq, m.author, COALESCE('@' || a.handle, m.author), m.body, m.event, m.at, m.reply_to \
                         FROM messages m LEFT JOIN agents a ON a.id = m.author \
                         WHERE m.thread = ?1 ORDER BY m.seq DESC LIMIT ?2";

/// The reply column is added by the migration on every store, new or old, so it has one
/// definition (additive: existing rows read as "not a reply"). The foreign key says the parent
/// exists, so it was written earlier and replies cannot form a cycle (a reply's parent never changes);
/// the trigger says it is in the same thread, so a write that skips [`append_post`] is refused by
/// the store itself.
const MIGRATION: &str = "
ALTER TABLE messages ADD COLUMN reply_to INTEGER REFERENCES messages(seq);
CREATE INDEX IF NOT EXISTS messages_reply_to ON messages(reply_to) WHERE reply_to IS NOT NULL;
CREATE TRIGGER IF NOT EXISTS messages_reply_same_thread BEFORE INSERT ON messages
WHEN NEW.reply_to IS NOT NULL AND (SELECT thread FROM messages WHERE seq = NEW.reply_to) IS NOT NEW.thread
BEGIN SELECT RAISE(ABORT, 'a reply must answer a message of its own thread'); END;";

const FTS_SCHEMA: &str = "
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
  body,
  content='messages',
  content_rowid='seq',
  tokenize='unicode61'
);
CREATE TRIGGER IF NOT EXISTS messages_fts_ai AFTER INSERT ON messages BEGIN
  INSERT INTO messages_fts(rowid, body) VALUES (NEW.seq, NEW.body);
END;
CREATE TRIGGER IF NOT EXISTS messages_fts_au AFTER UPDATE OF body ON messages BEGIN
  INSERT INTO messages_fts(messages_fts, rowid, body) VALUES ('delete', OLD.seq, OLD.body);
  INSERT INTO messages_fts(rowid, body) VALUES (NEW.seq, NEW.body);
END;";

/// Add the reply column, its index and its guard, plus the FTS5 virtual table and sync triggers.
///
/// # Errors
/// [`rusqlite::Error`] when the store cannot be altered.
pub fn migrate(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    let has: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('messages') WHERE name = 'reply_to'",
        [],
        |r| r.get(0),
    )?;
    if has {
        // Index and trigger are idempotent; the ALTER is the only statement that is not.
        let rest = MIGRATION.split_once(';').map_or("", |(_, rest)| rest);
        conn.execute_batch(rest)?;
    } else {
        conn.execute_batch(MIGRATION)?;
    }
    let fts_sql =
        "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'messages_fts'";
    let had_fts: bool = conn.query_row(fts_sql, [], |r| r.get(0))?;
    conn.execute_batch(FTS_SCHEMA)?;
    if !had_fts {
        let has_messages: bool =
            conn.query_row("SELECT EXISTS(SELECT 1 FROM messages LIMIT 1)", [], |r| {
                r.get(0)
            })?;
        if has_messages {
            conn.execute(
                "INSERT INTO messages_fts(messages_fts) VALUES('rebuild')",
                [],
            )?;
        }
    }
    Ok(())
}

/// A message as the store holds it: what the reply tree needs as typed fields, and the JSON shown.
#[derive(Debug, Clone)]
pub struct Stored {
    pub seq: i64,
    /// The message this one answers: one of the same thread, written earlier (so no cycle).
    pub reply_to: Option<i64>,
    pub shown: Value,
}

struct Draft<'a> {
    thread: ThreadId,
    author: &'a AgentId,
    body: &'a str,
    event: Option<&'a Value>,
    reply_to: Option<i64>,
    targets: &'a [AgentId],
    now: Millis,
}

/// Append a message and a mention row for each target, in the caller's transaction.
///
/// # Errors
/// [`Refusal::TooLarge`] for a body over [`BODY_BYTES`].
pub fn append(
    tx: &Transaction<'_>,
    thread: ThreadId,
    author: &AgentId,
    body: &str,
    event: Option<&Value>,
    targets: &[AgentId],
    now: Millis,
) -> Result<i64, Refusal> {
    insert(
        tx,
        &Draft {
            thread,
            author,
            body,
            event,
            reply_to: None,
            targets,
            now,
        },
    )
}

/// Append a post that may answer an earlier message of the same thread.
///
/// # Errors
/// [`Refusal::TooLarge`] for a body over [`BODY_BYTES`]; [`Refusal::BadRequest`] when `reply_to`
/// is not a message of this thread.
pub fn append_post(
    tx: &Transaction<'_>,
    thread: ThreadId,
    author: &AgentId,
    body: &str,
    reply_to: Option<i64>,
    targets: &[AgentId],
    now: Millis,
) -> Result<i64, Refusal> {
    if let Some(parent) = reply_to {
        check_parent(tx, thread, parent)?;
    }
    insert(
        tx,
        &Draft {
            thread,
            author,
            body,
            event: None,
            reply_to,
            targets,
            now,
        },
    )
}

/// The parent must exist and belong to `thread`; being already stored, it is earlier than the
/// message about to be written, so replies cannot form a cycle.
fn check_parent(tx: &Transaction<'_>, thread: ThreadId, parent: i64) -> Result<(), Refusal> {
    let found: Option<i64> = tx
        .query_row(
            "SELECT thread FROM messages WHERE seq = ?1",
            [parent],
            |r| r.get(0),
        )
        .optional()?;
    match found {
        None => Err(Refusal::BadRequest {
            cause: format!("message {parent} does not exist, so there is nothing to reply to"),
            fix: format!("pick a seq from the thread: commons timeline --thread {thread}"),
        }),
        Some(other) if other != thread.0 => Err(Refusal::BadRequest {
            cause: format!(
                "message {parent} belongs to {}, not to {thread}; a reply stays in its thread",
                ThreadId(other)
            ),
            fix: format!(
                "reply to a message of {thread} (commons timeline --thread {thread}), or post in {} with --thread {}",
                ThreadId(other),
                ThreadId(other)
            ),
        }),
        Some(_) => Ok(()),
    }
}

fn insert(tx: &Transaction<'_>, d: &Draft<'_>) -> Result<i64, Refusal> {
    if d.body.len() > BODY_BYTES {
        return Err(Refusal::TooLarge {
            what: "the message body",
            bytes: d.body.len(),
            limit: BODY_BYTES,
        });
    }
    let row = (
        d.thread.0,
        d.author.to_string(),
        d.body,
        d.event.map(Value::to_string),
        d.now.0,
        d.reply_to,
    );
    tx.execute(INSERT, row)?;
    let seq = tx.last_insert_rowid();
    for target in d.targets {
        mentions::insert(tx, seq, target)?;
    }
    Ok(seq)
}

fn map_stored_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Stored> {
    let seq: i64 = r.get(0)?;
    let author: String = r.get(1)?;
    let handle: String = r.get(2)?;
    let body: String = r.get(3)?;
    let event: Option<String> = r.get(4)?;
    let at: i64 = r.get(5)?;
    let reply_to: Option<i64> = r.get(6)?;
    Ok(Stored {
        seq,
        reply_to,
        shown: json!({
            "seq": seq, "author": handle, "author_id": author, "body": body, "at": at,
            "reply_to": reply_to,
            "event": event.and_then(|e| serde_json::from_str::<Value>(&e).ok()),
        }),
    })
}

fn into_timeline_rows(rows: Vec<Stored>) -> Vec<(String, Value)> {
    rows.into_iter()
        .map(|m| (m.seq.to_string(), m.shown))
        .collect()
}

fn query_stored(
    tx: &Transaction<'_>,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<Stored>, Refusal> {
    let mut stmt = tx.prepare_cached(sql)?;
    let out = stmt
        .query_map(params, map_stored_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(out)
}

/// Messages of a thread after `after`, oldest first, at most `limit` of them.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn read(
    tx: &Transaction<'_>,
    thread: ThreadId,
    after: i64,
    limit: usize,
) -> Result<Vec<Stored>, Refusal> {
    let cap = i64::try_from(limit).unwrap_or(i64::MAX);
    query_stored(tx, READ, (thread.0, after, cap))
}

/// How many messages of the thread come after `after`.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn count_after(tx: &Transaction<'_>, thread: ThreadId, after: i64) -> Result<i64, Refusal> {
    Ok(tx.query_row(
        "SELECT COUNT(*) FROM messages WHERE thread = ?1 AND seq > ?2",
        (thread.0, after),
        |r| r.get(0),
    )?)
}

/// The thread's highest message `seq`, 0 when it has none: the furthest a viewer's read position
/// may reach.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn last_seq(tx: &Transaction<'_>, thread: ThreadId) -> Result<i64, Refusal> {
    Ok(tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM messages WHERE thread = ?1",
        [thread.0],
        |r| r.get(0),
    )?)
}

/// Messages of a thread after `after`, oldest first, as rows of (seq, message). At most one more
/// than a page can hold is read, so the caller can tell when the list was cut.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn timeline(
    tx: &Transaction<'_>,
    thread: ThreadId,
    after: i64,
) -> Result<Vec<(String, Value)>, Refusal> {
    let limit = crate::limits::LIST_MAX as usize + 1;
    Ok(into_timeline_rows(read(tx, thread, after, limit)?))
}

/// A single message of a thread by `seq`, if it belongs to `thread`.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn read_seq(
    tx: &Transaction<'_>,
    thread: ThreadId,
    seq: i64,
) -> Result<Vec<(String, Value)>, Refusal> {
    Ok(into_timeline_rows(query_stored(
        tx,
        READ_SEQ,
        (thread.0, seq),
    )?))
}

/// The last `limit` messages of a thread, returned oldest first (`seq ASC`).
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn read_tail(
    tx: &Transaction<'_>,
    thread: ThreadId,
    limit: usize,
) -> Result<Vec<(String, Value)>, Refusal> {
    let cap = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut stored = query_stored(tx, READ_TAIL, (thread.0, cap))?;
    stored.reverse();
    Ok(into_timeline_rows(stored))
}

/// Identities that posted in this thread under a handle, most recent first (mention step 2).
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn posters_under(
    tx: &Transaction<'_>,
    thread: ThreadId,
    handle: &str,
) -> Result<Vec<AgentId>, Refusal> {
    let mut stmt = tx.prepare_cached(
        "SELECT m.author FROM messages m JOIN agents a ON a.id = m.author WHERE m.thread = ?1 AND a.handle = ?2 GROUP BY m.author ORDER BY MAX(m.seq) DESC",
    )?;
    let rows = stmt.query_map(params![thread.0, handle], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for id in rows {
        out.push(AgentId::parse(&id?)?);
    }
    Ok(out)
}

/// One earlier body of an edited message.
#[derive(Debug, Clone)]
pub struct Edit {
    pub n: i64,
    pub body: String,
    pub at: crate::ids::Millis,
}

/// A message as an edit needs it: who wrote it, when, whether it is an event, its current body.
#[derive(Debug, Clone)]
pub struct Head {
    pub thread: ThreadId,
    pub author: AgentId,
    pub at: crate::ids::Millis,
    pub event: bool,
    pub body: String,
}

/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn head(tx: &Transaction<'_>, seq: i64) -> Result<Option<Head>, Refusal> {
    let found: Option<(i64, String, i64, bool, String)> = tx
        .query_row(
            "SELECT thread, author, at, event IS NOT NULL, body FROM messages WHERE seq = ?1",
            [seq],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    found
        .map(|(thread, author, at, event, body)| {
            Ok(Head {
                thread: ThreadId(thread),
                author: AgentId::parse(&author)?,
                at: crate::ids::Millis(at),
                event,
                body,
            })
        })
        .transpose()
}

/// How many times a message was edited.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn edit_count(tx: &Transaction<'_>, seq: i64) -> Result<i64, Refusal> {
    Ok(tx.query_row(
        "SELECT COUNT(*) FROM message_edits WHERE seq = ?1",
        [seq],
        |r| r.get(0),
    )?)
}

/// The one writer of a message body: keep the current body as history entry `n`, then replace it.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn edit(
    tx: &Transaction<'_>,
    seq: i64,
    body: &str,
    now: crate::ids::Millis,
) -> Result<(), Refusal> {
    let n = edit_count(tx, seq)? + 1;
    tx.execute(
        "INSERT INTO message_edits (seq, n, body, at) SELECT seq, ?2, body, ?3 FROM messages WHERE seq = ?1",
        params![seq, n, now.0],
    )?;
    tx.execute(
        "UPDATE messages SET body = ?2 WHERE seq = ?1",
        params![seq, body],
    )?;
    Ok(())
}

/// Every earlier body of every edited message of a thread, by message, oldest first.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn edits_of_thread(
    tx: &Transaction<'_>,
    thread: ThreadId,
) -> Result<std::collections::HashMap<i64, Vec<Edit>>, Refusal> {
    let mut stmt = tx.prepare_cached(
        "SELECT e.seq, e.n, e.body, e.at FROM message_edits e JOIN messages m ON m.seq = e.seq WHERE m.thread = ?1 ORDER BY e.seq, e.n",
    )?;
    let rows = stmt.query_map([thread.0], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            Edit {
                n: r.get(1)?,
                body: r.get(2)?,
                at: crate::ids::Millis(r.get(3)?),
            },
        ))
    })?;
    let mut out: std::collections::HashMap<i64, Vec<Edit>> = std::collections::HashMap::new();
    for row in rows {
        let (seq, edit) = row?;
        out.entry(seq).or_default().push(edit);
    }
    Ok(out)
}
