//! Shared project memory store (`ADR-0070`): sole writer of `memory_revisions`, `memory_heads`,
//! and external-content FTS5 `memory_fts`. Updates use `ON CONFLICT(channel, key) DO UPDATE`
//! (never `INSERT OR REPLACE`) so `memory_heads.id` stays stable for FTS5 `content_rowid='id'`.

use crate::ids::{AgentId, Millis};
use crate::refusal::Refusal;
use rusqlite::{params, Connection, Row, Transaction};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[path = "memory_search.rs"]
mod memory_search;
pub use memory_search::{
    channel_head_seq, export_heads, hydrate_candidates, sanitize_fts_query, search, SearchFilter,
};

/// Category of a shared project memory entry (`ADR-0070`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
pub enum MemoryKind {
    Learning,
    Adr,
    Preference,
    Fact,
    DeadEnd,
}

impl MemoryKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Learning => "learning",
            Self::Adr => "adr",
            Self::Preference => "preference",
            Self::Fact => "fact",
            Self::DeadEnd => "dead-end",
        }
    }

    fn from_db(raw: &str) -> Result<Self, Refusal> {
        match raw {
            "learning" => Ok(Self::Learning),
            "adr" => Ok(Self::Adr),
            "preference" => Ok(Self::Preference),
            "fact" => Ok(Self::Fact),
            "dead-end" => Ok(Self::DeadEnd),
            other => Err(Refusal::Internal {
                cause: format!("invalid memory kind `{other}` in store"),
            }),
        }
    }
}

/// Lifecycle state of a shared project memory entry (`ADR-0070`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum MemoryStatus {
    Active,
    Superseded,
    Retracted,
}

impl MemoryStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Superseded => "superseded",
            Self::Retracted => "retracted",
        }
    }

    fn from_db(raw: &str) -> Result<Self, Refusal> {
        match raw {
            "active" => Ok(Self::Active),
            "superseded" => Ok(Self::Superseded),
            "retracted" => Ok(Self::Retracted),
            other => Err(Refusal::Internal {
                cause: format!("invalid memory status `{other}` in store"),
            }),
        }
    }
}

/// Current materialized state of one `(channel, key)` memory entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryHead {
    pub id: i64,
    pub channel: String,
    pub key: String,
    pub rev: u32,
    pub kind: MemoryKind,
    pub status: MemoryStatus,
    pub pinned: bool,
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub evidence: Option<String>,
    pub superseded_by: Option<String>,
    pub retract_reason: Option<String>,
    pub author: AgentId,
    pub created_at: Millis,
    pub updated_at: Millis,
    pub head_seq: i64,
}

/// One immutable revision row from `memory_revisions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRevision {
    pub seq: i64,
    pub channel: String,
    pub key: String,
    pub rev: u32,
    pub op: String,
    pub kind: MemoryKind,
    pub status: MemoryStatus,
    pub pinned: bool,
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub evidence: Option<String>,
    pub superseded_by: Option<String>,
    pub retract_reason: Option<String>,
    pub author: AgentId,
    pub at: Millis,
}

/// New revision and head payload committed by [`append_and_upsert`].
pub struct WriteRow<'a> {
    pub channel: &'a str,
    pub key: &'a str,
    pub rev: u32,
    pub op: &'a str,
    pub kind: MemoryKind,
    pub status: MemoryStatus,
    pub pinned: bool,
    pub title: &'a str,
    pub body: &'a str,
    pub tags: &'a [String],
    pub evidence: Option<&'a str>,
    pub superseded_by: Option<&'a str>,
    pub retract_reason: Option<&'a str>,
    pub author: &'a AgentId,
    pub at: Millis,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS memory_revisions (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  channel TEXT NOT NULL REFERENCES channels(id),
  key TEXT NOT NULL,
  rev INTEGER NOT NULL CHECK (rev >= 1),
  op TEXT NOT NULL CHECK (op IN ('put', 'retract', 'supersede')),
  kind TEXT NOT NULL CHECK (kind IN ('learning', 'adr', 'preference', 'fact', 'dead-end')),
  status TEXT NOT NULL CHECK (status IN ('active', 'superseded', 'retracted')),
  pinned INTEGER NOT NULL CHECK (pinned IN (0, 1)),
  title TEXT NOT NULL,
  body TEXT NOT NULL,
  tags TEXT NOT NULL CHECK (json_valid(tags)),
  evidence TEXT,
  superseded_by TEXT,
  retract_reason TEXT,
  author TEXT NOT NULL REFERENCES agents(id),
  at INTEGER NOT NULL,
  UNIQUE (channel, key, rev)
);
CREATE INDEX IF NOT EXISTS memory_revisions_channel_seq ON memory_revisions(channel, seq);
CREATE TABLE IF NOT EXISTS memory_heads (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  channel TEXT NOT NULL REFERENCES channels(id),
  key TEXT NOT NULL,
  rev INTEGER NOT NULL CHECK (rev >= 1),
  kind TEXT NOT NULL CHECK (kind IN ('learning', 'adr', 'preference', 'fact', 'dead-end')),
  status TEXT NOT NULL CHECK (status IN ('active', 'superseded', 'retracted')),
  pinned INTEGER NOT NULL CHECK (pinned IN (0, 1)),
  title TEXT NOT NULL,
  body TEXT NOT NULL,
  tags TEXT NOT NULL CHECK (json_valid(tags)),
  evidence TEXT,
  superseded_by TEXT,
  retract_reason TEXT,
  author TEXT NOT NULL REFERENCES agents(id),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  head_seq INTEGER NOT NULL REFERENCES memory_revisions(seq),
  UNIQUE (channel, key)
);
CREATE INDEX IF NOT EXISTS memory_heads_channel_status_pin
  ON memory_heads(channel, status, pinned DESC, updated_at DESC);
CREATE INDEX IF NOT EXISTS memory_heads_channel_kind_status
  ON memory_heads(channel, kind, status, updated_at DESC);
CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
  title,
  key,
  tags,
  body,
  content='memory_heads',
  content_rowid='id',
  tokenize='porter unicode61 tokenchars ''_-'''
);
CREATE TRIGGER IF NOT EXISTS memory_fts_ai AFTER INSERT ON memory_heads BEGIN
  INSERT INTO memory_fts(rowid, title, key, tags, body)
  VALUES (NEW.id, NEW.title, NEW.key, NEW.tags, NEW.body);
END;
CREATE TRIGGER IF NOT EXISTS memory_fts_ad AFTER DELETE ON memory_heads BEGIN
  INSERT INTO memory_fts(memory_fts, rowid, title, key, tags, body)
  VALUES ('delete', OLD.id, OLD.title, OLD.key, OLD.tags, OLD.body);
END;
CREATE TRIGGER IF NOT EXISTS memory_fts_au AFTER UPDATE OF title, key, tags, body ON memory_heads BEGIN
  INSERT INTO memory_fts(memory_fts, rowid, title, key, tags, body)
  VALUES ('delete', OLD.id, OLD.title, OLD.key, OLD.tags, OLD.body);
  INSERT INTO memory_fts(rowid, title, key, tags, body)
  VALUES (NEW.id, NEW.title, NEW.key, NEW.tags, NEW.body);
END;
";

const HEAD_COLS_BARE: &str = "id, channel, key, rev, kind, status, pinned, title, body, tags, evidence, superseded_by, retract_reason, author, created_at, updated_at, head_seq";
pub(super) const HEAD_COLS: &str = "h.id, h.channel, h.key, h.rev, h.kind, h.status, h.pinned, h.title, h.body, h.tags, h.evidence, h.superseded_by, h.retract_reason, h.author, h.created_at, h.updated_at, h.head_seq";

/// Create the shared memory tables, indexes, FTS5 index, and triggers idempotently.
///
/// # Errors
/// [`rusqlite::Error`] if SQLite rejects the schema migration.
pub fn migrate(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(SCHEMA)
}

pub(super) fn head_from_row(r: &Row<'_>) -> Result<MemoryHead, Refusal> {
    let tags_raw: String = r.get(9)?;
    let author_raw: String = r.get(13)?;
    Ok(MemoryHead {
        id: r.get(0)?,
        channel: r.get(1)?,
        key: r.get(2)?,
        rev: r.get(3)?,
        kind: MemoryKind::from_db(&r.get::<_, String>(4)?)?,
        status: MemoryStatus::from_db(&r.get::<_, String>(5)?)?,
        pinned: r.get::<_, i64>(6)? != 0,
        title: r.get(7)?,
        body: r.get(8)?,
        tags: serde_json::from_str(&tags_raw)?,
        evidence: r.get(10)?,
        superseded_by: r.get(11)?,
        retract_reason: r.get(12)?,
        author: AgentId::parse(&author_raw)?,
        created_at: Millis(r.get(14)?),
        updated_at: Millis(r.get(15)?),
        head_seq: r.get(16)?,
    })
}

fn rev_from_row(r: &Row<'_>) -> Result<MemoryRevision, Refusal> {
    let tags_raw: String = r.get(10)?;
    let author_raw: String = r.get(14)?;
    Ok(MemoryRevision {
        seq: r.get(0)?,
        channel: r.get(1)?,
        key: r.get(2)?,
        rev: r.get(3)?,
        op: r.get(4)?,
        kind: MemoryKind::from_db(&r.get::<_, String>(5)?)?,
        status: MemoryStatus::from_db(&r.get::<_, String>(6)?)?,
        pinned: r.get::<_, i64>(7)? != 0,
        title: r.get(8)?,
        body: r.get(9)?,
        tags: serde_json::from_str(&tags_raw)?,
        evidence: r.get(11)?,
        superseded_by: r.get(12)?,
        retract_reason: r.get(13)?,
        author: AgentId::parse(&author_raw)?,
        at: Millis(r.get(15)?),
    })
}

/// Fetch the current materialized head for `(channel, key)`.
///
/// # Errors
/// [`Refusal::Internal`] on a store or decode failure.
pub fn get_head(
    tx: &Transaction<'_>,
    channel: &str,
    key: &str,
) -> Result<Option<MemoryHead>, Refusal> {
    let sql = format!("SELECT {HEAD_COLS} FROM memory_heads h WHERE h.channel = ?1 AND h.key = ?2");
    let mut stmt = tx.prepare_cached(&sql)?;
    let mut rows = stmt.query(params![channel, key])?;
    rows.next()?.map(head_from_row).transpose()
}

/// Fetch up to `limit` revision history rows for `(channel, key)` strictly after `after_rev`,
/// oldest first.
///
/// # Errors
/// [`Refusal::Internal`] on a store or decode failure.
pub fn history(
    tx: &Transaction<'_>,
    channel: &str,
    key: &str,
    after_rev: Option<u32>,
    limit: usize,
) -> Result<Vec<MemoryRevision>, Refusal> {
    let mut stmt = tx.prepare_cached(
        "SELECT seq, channel, key, rev, op, kind, status, pinned, title, body, tags, evidence, \
         superseded_by, retract_reason, author, at \
         FROM memory_revisions WHERE channel = ?1 AND key = ?2 AND rev > ?3 \
         ORDER BY rev ASC LIMIT ?4",
    )?;
    let lim = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut rows = stmt.query(params![channel, key, after_rev.unwrap_or(0), lim])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(rev_from_row(r)?);
    }
    Ok(out)
}

/// Count total memory heads stored in `channel` across all statuses.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn count_heads(tx: &Transaction<'_>, channel: &str) -> Result<usize, Refusal> {
    let mut stmt = tx.prepare_cached("SELECT COUNT(*) FROM memory_heads WHERE channel = ?1")?;
    let n: i64 = stmt.query_row([channel], |r| r.get(0))?;
    Ok(usize::try_from(n).unwrap_or(0))
}

/// Count total immutable revision rows stored in `channel`.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn count_revisions(tx: &Transaction<'_>, channel: &str) -> Result<usize, Refusal> {
    let mut stmt = tx.prepare_cached("SELECT COUNT(*) FROM memory_revisions WHERE channel = ?1")?;
    let n: i64 = stmt.query_row([channel], |r| r.get(0))?;
    Ok(usize::try_from(n).unwrap_or(0))
}

/// Append an immutable revision and upsert the materialized head while preserving `memory_heads.id`.
///
/// # Errors
/// [`Refusal::Internal`] on a store or serialization failure.
pub fn append_and_upsert(tx: &Transaction<'_>, row: &WriteRow<'_>) -> Result<MemoryHead, Refusal> {
    let tags_json = serde_json::to_string(row.tags)?;
    let author = row.author.to_string();
    let pinned = i64::from(row.pinned);
    let mut ins = tx.prepare_cached(
        "INSERT INTO memory_revisions \
         (channel, key, rev, op, kind, status, pinned, title, body, tags, evidence, superseded_by, retract_reason, author, at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
    )?;
    ins.execute(params![
        row.channel,
        row.key,
        row.rev,
        row.op,
        row.kind.as_str(),
        row.status.as_str(),
        pinned,
        row.title,
        row.body,
        tags_json,
        row.evidence,
        row.superseded_by,
        row.retract_reason,
        author,
        row.at.0
    ])?;
    let seq = tx.last_insert_rowid();
    let ups_sql = format!(
        "INSERT INTO memory_heads \
         (channel, key, rev, kind, status, pinned, title, body, tags, evidence, superseded_by, retract_reason, author, created_at, updated_at, head_seq) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?14, ?15) \
         ON CONFLICT(channel, key) DO UPDATE SET \
           rev = excluded.rev, kind = excluded.kind, status = excluded.status, pinned = excluded.pinned, \
           title = excluded.title, body = excluded.body, tags = excluded.tags, evidence = excluded.evidence, \
           superseded_by = excluded.superseded_by, retract_reason = excluded.retract_reason, \
           author = excluded.author, updated_at = excluded.updated_at, head_seq = excluded.head_seq \
         RETURNING {HEAD_COLS_BARE}"
    );
    let mut ups = tx.prepare_cached(&ups_sql)?;
    let mut rows = ups.query(params![
        row.channel,
        row.key,
        row.rev,
        row.kind.as_str(),
        row.status.as_str(),
        pinned,
        row.title,
        row.body,
        tags_json,
        row.evidence,
        row.superseded_by,
        row.retract_reason,
        author,
        row.at.0,
        seq
    ])?;
    let head_row = rows
        .next()?
        .expect("INSERT ON CONFLICT DO UPDATE RETURNING yields the upserted row");
    head_from_row(head_row)
}

#[cfg(test)]
#[path = "memory_tests.rs"]
mod memory_tests;
