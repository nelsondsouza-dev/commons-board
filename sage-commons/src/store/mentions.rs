//! Inbox entries of an identity: `@`-mentions of it in a message, and reactions to one of its
//! messages. Two kinds share this table, its read state and `mark-read`; only mentions wake.
//! `apply` is the only writer of an entry's state, `reaction` the one writer of a reaction entry.

use super::{agents, messages, votes};
use crate::identity::Identity;
use crate::ids::{AgentId, Millis, ThreadId};
use crate::mention::{self, MentionState};
use crate::refusal::{at, Refusal};
use rusqlite::{params, OptionalExtension, Transaction};
use serde_json::{json, Value};

/// What an inbox entry is: a mention of the identity, or a reaction to one of its messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// `@handle` in a message.
    Mention,
    /// A vote on the identity's message: its direction, who voted, and when.
    Reaction {
        value: votes::Vote,
        voter: AgentId,
        at: Millis,
    },
}

impl Entry {
    /// The `kind` column and the JSON field.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Mention => "mention",
            Self::Reaction { .. } => "reaction",
        }
    }

    /// Parse an entry from its stored columns. A shape the store never writes is refused, not
    /// guessed (CODE_STANDARD 3): the CHECKs and the triggers make one impossible, so a row that
    /// breaks them means the mentions table was changed outside its writers.
    ///
    /// # Errors
    /// [`Refusal::Internal`] for columns that do not match what the store writes.
    pub fn from_columns(
        kind: &str,
        reaction: Option<i64>,
        voter: Option<String>,
        at: Option<i64>,
    ) -> Result<Self, Refusal> {
        let shape = format!("reaction {reaction:?}, voter {voter:?}, at {at:?}");
        let corrupt = || {
            Refusal::Internal {
            cause: format!(
                "an inbox entry of kind `{kind}` carries {shape}; the store writes a mention with none of them or a reaction with all of them"
            ),
        }
        };
        match (kind, reaction, voter, at) {
            ("mention", None, None, None) => Ok(Self::Mention),
            ("reaction", Some(v), Some(voter), Some(at)) => Ok(Self::Reaction {
                value: votes::Vote::of(v).ok_or_else(corrupt)?,
                voter: AgentId::parse(&voter).map_err(|e| Refusal::Internal {
                    cause: format!("the voter of a reaction entry does not parse: {e}"),
                })?,
                at: Millis(at),
            }),
            _ => Err(corrupt()),
        }
    }
}

/// A new unread mention (a birth: written with its message).
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn insert(tx: &Transaction<'_>, message: i64, target: &AgentId) -> Result<(), Refusal> {
    tx.execute(INSERT, (message, target.to_string()))?;
    Ok(())
}

/// The author's one unread reaction entry for a vote on their message, written only by
/// [`crate::store::votes::set`] in the vote's transaction. A changed vote refreshes the unread
/// entry's value and time instead of adding a second; once read, a later change makes a new one
/// (the entry has left the partial unique index, which caps the unread ones at one per target,
/// message and voter).
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn reaction(
    tx: &Transaction<'_>,
    message: i64,
    target: &AgentId,
    voter: &AgentId,
    value: votes::Vote,
    at: Millis,
) -> Result<(), Refusal> {
    let unread: Option<i64> = tx
        .query_row(
            "SELECT id FROM mentions WHERE target = ?1 AND message = ?2 AND voter = ?3 AND kind = 'reaction' AND state = 'unread'",
            params![target.to_string(), message, voter.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    match unread {
        Some(id) => {
            tx.execute(
                "UPDATE mentions SET reaction = ?2, at = ?3 WHERE id = ?1",
                params![id, value.value(), at.0],
            )?;
        }
        None => {
            tx.execute(
                "INSERT INTO mentions (message, target, state, kind, reaction, voter, at) \
                 VALUES (?1, ?2, 'unread', 'reaction', ?3, ?4, ?5)",
                params![
                    message,
                    target.to_string(),
                    value.value(),
                    voter.to_string(),
                    at.0
                ],
            )?;
        }
    }
    Ok(())
}

struct RawRow {
    mention: i64,
    thread: i64,
    seq: i64,
    author: String,
    snippet: String,
    msg_at: i64,
    request: Option<i64>,
    state: String,
    channel: String,
    kind: String,
    reaction: Option<i64>,
    voter: Option<String>,
    at: Option<i64>,
}

fn read_inbox_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawRow> {
    Ok(RawRow {
        mention: r.get(0)?,
        thread: r.get(1)?,
        seq: r.get(2)?,
        author: r.get(3)?,
        snippet: r.get(4)?,
        msg_at: r.get(5)?,
        request: r.get(6)?,
        state: r.get(7)?,
        channel: r.get(8)?,
        kind: r.get(9)?,
        reaction: r.get(10)?,
        voter: r.get(11)?,
        at: r.get(12)?,
    })
}

fn build_inbox_item(tx: &Transaction<'_>, row: RawRow) -> Result<(String, Value), Refusal> {
    let entry = Entry::from_columns(&row.kind, row.reaction, row.voter, row.at)?;
    let mut item = json!({
        "mention": row.mention, "thread": ThreadId(row.thread), "channel": row.channel,
        "seq": row.seq, "snippet": row.snippet, "state": row.state,
        "request": row.request, "kind": entry.name()
    });
    match entry {
        Entry::Mention => {
            let from =
                AgentId::parse(&row.author).map_or(row.author, |id| agents::name_of(tx, &id));
            item["from"] = json!(from);
            item["at"] = json!(row.msg_at);
        }
        Entry::Reaction { value, voter, at } => {
            item["from"] = json!(agents::name_of(tx, &voter));
            item["at"] = json!(at.0);
            item["reaction"] = json!(value.name());
        }
    }
    Ok((row.mention.to_string(), item))
}

/// Inbox entries of an agent as items: the unread ones oldest first after the mention id `cursor`,
/// or with `all` every one, newest first, before it. At most `limit` rows, as (entry id, item).
/// Every item carries `kind`; a reaction's `from` is the voter's handle, its `at` the vote's time
/// and its `reaction` the direction, so a client renders "@nelson reacted with thumbs up to your
/// message". `request` is the id of the still-pending request whose thread the entry is in, else
/// null: such a mention belongs to the chief's rules (`chief-tick`), not to a prose reply. Read
/// state belongs to the reader alone (`Wake.tla` keeps it apart from the wake record).
///
/// # Errors
/// [`Refusal::Internal`] on a store failure, or for a row of a shape the store never writes.
pub fn list(
    tx: &Transaction<'_>,
    agent: &AgentId,
    all: bool,
    cursor: Option<i64>,
    limit: usize,
) -> Result<Vec<(String, Value)>, Refusal> {
    const SELECT: &str = "SELECT x.id, m.thread, m.seq, m.author, substr(m.body, 1, 200), m.at, \
        (SELECT r.id FROM requests r WHERE r.thread = m.thread AND r.status = 'pending'), x.state, t.channel, \
        x.kind, x.reaction, x.voter, x.at \
        FROM mentions x JOIN messages m ON m.seq = x.message JOIN threads t ON t.id = m.thread WHERE x.target = ?1";
    let sql = if all {
        format!("{SELECT} AND x.id < ?2 ORDER BY x.id DESC LIMIT ?3")
    } else {
        format!("{SELECT} AND x.state = 'unread' AND x.id > ?2 ORDER BY x.id LIMIT ?3")
    };
    let start = cursor.unwrap_or(if all { i64::MAX } else { 0 });
    let mut stmt = tx.prepare_cached(&sql)?;
    let rows = stmt.query_map(
        (
            agent.to_string(),
            start,
            i64::try_from(limit).unwrap_or(i64::MAX),
        ),
        read_inbox_row,
    )?;
    let mut out = Vec::new();
    for row in rows {
        out.push(build_inbox_item(tx, row?)?);
    }
    Ok(out)
}

/// How many unread entries (mentions and reactions) an agent has: an index lookup, cheap enough
/// for a prompt hook.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn unread_count(tx: &Transaction<'_>, agent: &AgentId) -> Result<i64, Refusal> {
    Ok(tx
        .prepare_cached("SELECT COUNT(*) FROM mentions WHERE target = ?1 AND state = 'unread'")?
        .query_row([agent.to_string()], |r| r.get(0))?)
}

/// How many unread entries of each kind an agent has: the mentions and the reactions separately,
/// so a hook can say what is unread by kind. An index lookup over the same inbox rows.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure, or for a kind the store never writes.
pub fn unread_by_kind(tx: &Transaction<'_>, agent: &AgentId) -> Result<(i64, i64), Refusal> {
    let mut stmt = tx.prepare_cached(
        "SELECT kind, COUNT(*) FROM mentions WHERE target = ?1 AND state = 'unread' GROUP BY kind",
    )?;
    let rows = stmt.query_map([agent.to_string()], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    })?;
    let mut mention = 0;
    let mut reaction = 0;
    for row in rows {
        let (kind, n) = row?;
        match kind.as_str() {
            "mention" => mention = n,
            "reaction" => reaction = n,
            other => {
                return Err(Refusal::Internal {
                    cause: format!(
                        "an inbox entry of kind `{other}`, which the store never writes"
                    ),
                })
            }
        }
    }
    Ok((mention, reaction))
}

/// Which mentions `mark-read` closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    One(i64),
    /// Every unread mention of messages up to this `seq`.
    Upto(i64),
    All,
}

/// Mark the reader's own unread entries read; those already read stay as they are, so the call is
/// idempotent. Returns how many it changed. An entry that is not the reader's is not found.
///
/// # Errors
/// [`Refusal::NotFound`] for `One` of an entry that is not the reader's.
pub fn mark(tx: &Transaction<'_>, agent: &AgentId, which: Mark) -> Result<usize, Refusal> {
    let ids: Vec<i64> = match which {
        Mark::One(id) => {
            let own: bool = tx
                .prepare_cached("SELECT 1 FROM mentions WHERE id = ?1 AND target = ?2")?
                .exists((id, agent.to_string()))?;
            if !own {
                return Err(Refusal::NotFound {
                    what: format!("an inbox entry {id} of yours"),
                    fix: "commons inbox --all".into(),
                });
            }
            vec![id]
        }
        Mark::Upto(seq) => tx
            .prepare_cached("SELECT x.id FROM mentions x JOIN messages m ON m.seq = x.message WHERE x.target = ?1 AND x.state = 'unread' AND m.seq <= ?2 ORDER BY x.id")?
            .query_map((agent.to_string(), seq), |r| r.get(0))?
            .collect::<Result<_, _>>()?,
        Mark::All => tx
            .prepare_cached("SELECT id FROM mentions WHERE target = ?1 AND state = 'unread' ORDER BY id")?
            .query_map([agent.to_string()], |r| r.get(0))?
            .collect::<Result<_, _>>()?,
    };
    let mut changed = 0;
    for id in ids {
        if apply(tx, id, agent).is_ok() {
            changed += 1;
        }
    }
    Ok(changed)
}

/// The ids of an agent's unread entries in one thread, oldest first.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn unread_in_thread(
    tx: &Transaction<'_>,
    agent: &AgentId,
    thread: ThreadId,
) -> Result<Vec<i64>, Refusal> {
    let mut stmt = tx.prepare_cached(
        "SELECT x.id FROM mentions x JOIN messages m ON m.seq = x.message WHERE x.target = ?1 AND x.state = 'unread' AND m.thread = ?2 ORDER BY x.id",
    )?;
    let ids = stmt.query_map((agent.to_string(), thread.0), |r| r.get(0))?;
    Ok(ids.collect::<Result<_, _>>()?)
}

/// The one writer of an entry's state: the target marks it read.
///
/// # Errors
/// [`Refusal::NotFound`] for an entry that is not the caller's or is already read.
pub fn apply(tx: &Transaction<'_>, id: i64, by: &AgentId) -> Result<(), Refusal> {
    let not_found = || Refusal::NotFound {
        what: format!("unread inbox entry {id} of yours"),
        fix: "commons inbox".into(),
    };
    let mut stmt = tx.prepare_cached(OWN_STATE)?;
    let state: Option<String> = stmt
        .query_row((id, by.to_string()), |r| r.get(0))
        .optional()?;
    let current: MentionState = state
        .and_then(|s| serde_json::from_value(Value::String(s)).ok())
        .ok_or_else(not_found)?;
    let to = mention::next(current).map_err(|_| not_found())?;
    let to = serde_json::to_value(to)?;
    tx.execute(SET_STATE, (id, to.as_str()))?;
    Ok(())
}

const INSERT: &str = "INSERT INTO mentions (message, target, state) VALUES (?1, ?2, 'unread')";
const OWN_STATE: &str = "SELECT state FROM mentions WHERE id = ?1 AND target = ?2";
const SET_STATE: &str = "UPDATE mentions SET state = ?2 WHERE id = ?1";
const MOVE_UNREAD: &str = "UPDATE mentions SET target = ?2 WHERE target = ?1 AND state = 'unread'";

/// The reaction guards are created on every open: the schema's CHECKs hold for a store made by
/// `SCHEMA`, the triggers hold for an altered store too (SQLite cannot add a CHECK to a table),
/// and both refuse a row that carries the reaction columns without being a reaction, or a reaction
/// without all of them (`store/conversations.rs` is the pattern). The partial unique index makes
/// "at most one unread reaction entry per target, message and voter" a store rule.
const GUARDS: &str = "
CREATE UNIQUE INDEX IF NOT EXISTS mentions_one_unread_reaction
  ON mentions(target, message, voter) WHERE kind = 'reaction' AND state = 'unread';
CREATE TRIGGER IF NOT EXISTS mentions_reaction_shape_insert BEFORE INSERT ON mentions
WHEN (NEW.kind = 'reaction') != (NEW.reaction IS NOT NULL)
  OR (NEW.kind = 'reaction') != (NEW.voter IS NOT NULL)
  OR (NEW.kind = 'reaction') != (NEW.at IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'a reaction entry carries exactly its voter, value and time; a mention carries none of them'); END;
CREATE TRIGGER IF NOT EXISTS mentions_reaction_shape_update BEFORE UPDATE ON mentions
WHEN (NEW.kind = 'reaction') != (NEW.reaction IS NOT NULL)
  OR (NEW.kind = 'reaction') != (NEW.voter IS NOT NULL)
  OR (NEW.kind = 'reaction') != (NEW.at IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'a reaction entry carries exactly its voter, value and time; a mention carries none of them'); END;";

/// Add the reaction columns and their guards when the store does not have them yet. Each column is
/// added only when missing, so a store made by `SCHEMA` (all columns) and an old one (none) both
/// end with the same shape and the same guards; existing rows read as mentions.
///
/// # Errors
/// [`rusqlite::Error`] when the store cannot be altered.
pub fn migrate(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    let has = |column: &str| -> rusqlite::Result<bool> {
        conn.query_row(
            "SELECT COUNT(*) > 0 FROM pragma_table_info('mentions') WHERE name = ?1",
            [column],
            |r| r.get(0),
        )
    };
    if !has("kind")? {
        conn.execute_batch(
            "ALTER TABLE mentions ADD COLUMN kind TEXT NOT NULL DEFAULT 'mention';",
        )?;
    }
    if !has("reaction")? {
        conn.execute_batch("ALTER TABLE mentions ADD COLUMN reaction INTEGER;")?;
    }
    if !has("voter")? {
        conn.execute_batch("ALTER TABLE mentions ADD COLUMN voter TEXT REFERENCES agents(id);")?;
    }
    if !has("at")? {
        conn.execute_batch("ALTER TABLE mentions ADD COLUMN at INTEGER;")?;
    }
    conn.execute_batch(GUARDS)
}

/// A retire re-addresses its unread entries (mentions and reactions) to `successor`, and says so
/// in each thread.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn readdress_unread(
    tx: &Transaction<'_>,
    from: &AgentId,
    successor: &Identity,
    by: AgentId,
    now: Millis,
    from_handle: &str,
) -> Result<(), Refusal> {
    let mut stmt = tx.prepare_cached(
        "SELECT DISTINCT m.thread FROM mentions x JOIN messages m ON m.seq = x.message WHERE x.target = ?1 AND x.state = 'unread' ORDER BY m.thread",
    )?;
    let threads: Vec<ThreadId> = stmt
        .query_map([from.to_string()], |r| r.get::<_, i64>(0).map(ThreadId))?
        .collect::<Result<_, _>>()?;
    tx.execute(MOVE_UNREAD, (from.to_string(), successor.id.to_string()))?;
    for thread in threads {
        let body = format!(
            "{from_handle} retired on {}; this goes to @{}",
            at(now),
            successor.handle.as_str()
        );
        let event = json!({"event": "readdressed"});
        messages::append(tx, thread, &by, &body, Some(&event), &[], now)?;
    }
    Ok(())
}
