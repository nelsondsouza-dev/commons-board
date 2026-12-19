//! The identity table. `apply` is the only writer of the lifecycle column (ADR-0045 "one write
//! path per lifecycle"); a retire releases the claims and re-addresses the unread mentions in the
//! same transaction.

use super::{mentions, tasks};
use crate::identity::{self, Identity, Life, LifeEvent, Limits, Runtime};
use crate::ids::{AgentId, Handle, Kind, Millis, Slug};
use crate::refusal::Refusal;
use rusqlite::{OptionalExtension, Row, Transaction};
use serde::de::DeserializeOwned;
use std::collections::HashSet;

const COLS: &str = "id, handle, name, note, kind, project, manager, harness, model, max_claims, crew_limit, created_by, created_at, life";

/// Rebuild the agents table of a store made before the `bot` kind (ADR-0047 increment 3), keeping
/// every row, index and foreign key. SQLite cannot widen a CHECK, so the table is rebuilt in one
/// transaction (sqlite.org/lang_altertable): foreign keys are off while it runs, checked after.
///
/// # Errors
/// [`rusqlite::Error`] when the rebuild fails or a foreign key no longer holds.
pub fn migrate(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    let sql: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'agents'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let Some(sql) = sql else {
        return Ok(());
    };
    if sql.contains("'bot'") {
        return Ok(());
    }
    let new_table = super::AGENTS_TABLE
        .replace("IF NOT EXISTS ", "")
        .replace("TABLE agents", "TABLE agents_new");
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(&format!(
        "{new_table}
         INSERT INTO agents_new (id, handle, name, note, kind, project, manager, harness, model, max_claims, crew_limit, created_by, created_at, life, token_hash)
             SELECT id, handle, name, note, kind, project, manager, harness, model, max_claims, crew_limit, created_by, created_at, life, token_hash FROM agents;
         DROP TABLE agents;
         ALTER TABLE agents_new RENAME TO agents;
         CREATE UNIQUE INDEX agents_one_live_handle ON agents(handle) WHERE status != 'retired';
         CREATE INDEX agents_manager ON agents(manager);"
    ))?;
    tx.commit()?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    let offender: Option<String> = conn
        .query_row("PRAGMA foreign_key_check", [], |r| r.get::<_, String>(0))
        .optional()?;
    if offender.is_some() {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT),
            Some("the agents table rebuild broke a foreign key".into()),
        ));
    }
    Ok(())
}
fn conversion(idx: usize, why: impl std::fmt::Display) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        idx,
        rusqlite::types::Type::Text,
        why.to_string().into(),
    )
}

fn text<T: DeserializeOwned>(row: &Row<'_>, idx: usize) -> rusqlite::Result<T> {
    let s: String = row.get(idx)?;
    serde_json::from_value(serde_json::Value::String(s)).map_err(|e| conversion(idx, e))
}

fn opt_text<T: DeserializeOwned>(row: &Row<'_>, idx: usize) -> rusqlite::Result<Option<T>> {
    row.get::<_, Option<String>>(idx)?
        .map(|s| {
            serde_json::from_value(serde_json::Value::String(s)).map_err(|e| conversion(idx, e))
        })
        .transpose()
}

fn identity(row: &Row<'_>) -> rusqlite::Result<Identity> {
    let life: String = row.get(13)?;
    Ok(Identity {
        schema_version: 1,
        id: text(row, 0)?,
        handle: text(row, 1)?,
        name: row.get(2)?,
        note: row.get(3)?,
        kind: text(row, 4)?,
        project: opt_text(row, 5)?,
        manager: opt_text(row, 6)?,
        runtime: Runtime {
            harness: text(row, 7)?,
            model: row.get(8)?,
        },
        grants: Vec::new(),
        limits: Limits {
            max_claims: row.get(9)?,
            crew_limit: row.get(10)?,
        },
        created_by: text(row, 11)?,
        created_at: Millis(row.get(12)?),
        lifecycle: serde_json::from_str(&life).map_err(|e| conversion(13, e))?,
    })
}

fn one(tx: &Transaction<'_>, clause: &str, arg: &str) -> Result<Option<Identity>, Refusal> {
    Ok(tx
        .query_row(
            &format!("SELECT {COLS} FROM agents WHERE {clause}"),
            [arg],
            identity,
        )
        .optional()?)
}

fn many(
    tx: &Transaction<'_>,
    clause: &str,
    args: &[&dyn rusqlite::ToSql],
) -> Result<Vec<Identity>, Refusal> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {COLS} FROM agents WHERE {clause} ORDER BY created_at, id"
    ))?;
    let rows = stmt.query_map(args, identity)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

const MANAGER_OF: &str = "kind = 'manager' AND project = ?1 AND status != 'retired'";

const SET_LIMITS: &str = "UPDATE agents SET max_claims = ?2, crew_limit = ?3 WHERE id = ?1";

const SET_LIFE: &str = "UPDATE agents SET life = ?2 WHERE id = ?1";
const SET_TOKEN: &str = "UPDATE agents SET token_hash = ?2 WHERE id = ?1";

const INSERT: &str = "INSERT INTO agents (id, handle, name, note, kind, project, manager, harness, model, max_claims, crew_limit, created_by, created_at, life, token_hash)
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)";

/// The birth of an identity: the model's `Issue`. `token_hash` is the SHA-256 of its token.
///
/// # Errors
/// [`Refusal::Internal`] when SQLite refuses (including a second live holder of the handle).
pub fn insert(tx: &Transaction<'_>, who: &Identity, token_hash: &str) -> Result<(), Refusal> {
    let life = serde_json::to_string(&who.lifecycle)?;
    let row = (
        who.id.to_string(),
        who.handle.as_str(),
        &who.name,
        &who.note,
        who.kind.as_str(),
        who.project.as_ref().map(ToString::to_string),
        who.manager.map(|m| m.to_string()),
        who.runtime.harness.as_str(),
        &who.runtime.model,
        who.limits.max_claims,
        who.limits.crew_limit,
        who.created_by.to_string(),
        who.created_at.0,
        life,
        token_hash,
    );
    tx.execute(INSERT, row)?;
    Ok(())
}

/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn get(tx: &Transaction<'_>, id: &AgentId) -> Result<Option<Identity>, Refusal> {
    one(tx, "id = ?1", &id.to_string())
}

/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn by_token_hash(tx: &Transaction<'_>, hash: &str) -> Result<Option<Identity>, Refusal> {
    one(tx, "token_hash = ?1", hash)
}

/// The live identity holding a handle (at most one: the partial unique index).
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn live_by_handle(tx: &Transaction<'_>, handle: &Handle) -> Result<Option<Identity>, Refusal> {
    one(tx, "handle = ?1 AND status != 'retired'", handle.as_str())
}

/// Retired holders of a handle, most recently issued first.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn retired_holders(tx: &Transaction<'_>, handle: &Handle) -> Result<Vec<Identity>, Refusal> {
    let args: [&dyn rusqlite::ToSql; 1] = [&handle.as_str()];
    let mut all = many(tx, "handle = ?1 AND status = 'retired'", &args)?;
    all.reverse();
    Ok(all)
}

/// Live identities that have `manager` as their manager.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn live_crew(tx: &Transaction<'_>, manager: &AgentId) -> Result<Vec<Identity>, Refusal> {
    many(
        tx,
        "manager = ?1 AND status != 'retired'",
        &[&manager.to_string()],
    )
}

/// The single live identity of a kind that has exactly one (owner, chief).
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn live_of_kind(tx: &Transaction<'_>, kind: Kind) -> Result<Option<Identity>, Refusal> {
    one(tx, "kind = ?1 AND status != 'retired'", kind.as_str())
}

/// The live manager of a project, if any.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn live_manager_of(tx: &Transaction<'_>, project: &Slug) -> Result<Option<Identity>, Refusal> {
    let args: [&dyn rusqlite::ToSql; 1] = [&project.as_str()];
    let found = many(tx, MANAGER_OF, &args)?;
    Ok(found.into_iter().next())
}

/// Every identity matching the filters, oldest first.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn list(
    tx: &Transaction<'_>,
    kind: Option<Kind>,
    project: Option<&Slug>,
    manager: Option<&AgentId>,
    state: Option<&str>,
) -> Result<Vec<Identity>, Refusal> {
    let (kind, project, manager) = (
        kind.map(|k| k.as_str().to_owned()),
        project.map(ToString::to_string),
        manager.map(ToString::to_string),
    );
    many(
        tx,
        "(?1 IS NULL OR kind = ?1) AND (?2 IS NULL OR project = ?2) AND (?3 IS NULL OR manager = ?3) AND (?4 IS NULL OR status = ?4)",
        &[&kind, &project, &manager, &state],
    )
}

/// Handles a new identity cannot take: held by a live identity, or ever held by a standing one.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn unavailable_handles(tx: &Transaction<'_>) -> Result<HashSet<String>, Refusal> {
    let standing: Vec<&str> = Kind::ALL
        .iter()
        .filter(|k| k.is_standing())
        .map(|k| k.as_str())
        .collect();
    let marks = vec!["?"; standing.len()].join(", ");
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT DISTINCT handle FROM agents WHERE status != 'retired' OR kind IN ({marks})"
    ))?;
    let rows = stmt.query_map(rusqlite::params_from_iter(standing), |row| {
        row.get::<_, String>(0)
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Every handle any identity ever held, live or retired. A bot's own name is never held twice
/// (ADR-0047 increment 3): handles are never reused, and the pool is refused too.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn ever_held_handles(tx: &Transaction<'_>) -> Result<HashSet<String>, Refusal> {
    let mut stmt = tx.prepare_cached("SELECT DISTINCT handle FROM agents")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// `@handle` for a message or a refusal; an id with no row renders as itself.
#[must_use]
pub fn name_of(tx: &Transaction<'_>, id: &AgentId) -> String {
    tx.query_row(
        "SELECT handle FROM agents WHERE id = ?1",
        [id.to_string()],
        |row| row.get::<_, String>(0),
    )
    .map_or_else(|_| id.to_string(), |h| format!("@{h}"))
}

/// How far up a manager chain to look: chief, manager, worker is three; a deeper chain is a bug.
const CHAIN_MAX: usize = 8;

/// The first live identity at or above `from`: the chief at the root, the owner above it.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure or a chain with no live identity.
pub fn first_live_above(tx: &Transaction<'_>, from: &AgentId) -> Result<Identity, Refusal> {
    let mut at = *from;
    for _ in 0..CHAIN_MAX {
        let who = require(tx, &at)?;
        if who.lifecycle.is_live() {
            return Ok(who);
        }
        at = who.manager.unwrap_or(who.created_by);
    }
    Err(Refusal::Internal {
        cause: format!("no live identity within {CHAIN_MAX} steps above {from}"),
    })
}

/// An identity that must exist: a row a foreign key points at.
///
/// # Errors
/// [`Refusal::Internal`] when the row is missing.
pub fn require(tx: &Transaction<'_>, id: &AgentId) -> Result<Identity, Refusal> {
    get(tx, id)?.ok_or_else(|| Refusal::Internal {
        cause: format!("identity {id} has no row"),
    })
}

/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn set_limits(tx: &Transaction<'_>, id: &AgentId, limits: Limits) -> Result<(), Refusal> {
    let row = (id.to_string(), limits.max_claims, limits.crew_limit);
    tx.execute(SET_LIMITS, row)?;
    Ok(())
}

/// The one writer of an identity's lifecycle. A `ReissueToken` also replaces the token hash.
///
/// # Errors
/// [`Refusal`] when the lifecycle has no such edge, or the crew guard refuses a retire.
pub fn apply(
    tx: &Transaction<'_>,
    id: &AgentId,
    event: &LifeEvent,
    new_token_hash: Option<&str>,
) -> Result<Life, Refusal> {
    let who = require(tx, id)?;
    let handle = format!("@{}", who.handle.as_str());
    let to = identity::next(&who.lifecycle, event).map_err(|e| match e {
        identity::LifeError::NoEdge { state } => Refusal::BadRequest {
            cause: format!(
                "{handle} is {state}; `{}` is not possible in that state",
                event.name()
            ),
            fix: format!(
                "see its state: commons identity-show --who {}",
                who.handle.as_str()
            ),
        },
        identity::LifeError::HasLiveCrew { count } => Refusal::HasLiveCrew {
            handle: handle.clone(),
            count,
        },
    })?;
    if let LifeEvent::Retire { at, by, .. } = event {
        tasks::revoke_all(tx, id, *by, *at)?;
        let successor = first_live_above(tx, &who.manager.unwrap_or(who.created_by))?;
        mentions::readdress_unread(tx, id, &successor, *by, *at, &handle)?;
    }
    let life = serde_json::to_string(&to)?;
    tx.execute(SET_LIFE, (id.to_string(), life))?;
    if let Some(hash) = new_token_hash {
        tx.execute(SET_TOKEN, (id.to_string(), hash))?;
    }
    Ok(to)
}

/// What an agent has done on the board: the history on its card. Counts only, so a card never
/// shows the content of a channel the viewer cannot read.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct History {
    /// Threads the agent opened.
    pub threads_started: i64,
    /// Messages the agent wrote (task events are not counted).
    pub posts: i64,
    /// Tasks the agent has claimed at least once.
    pub tasks_claimed: i64,
    /// Tasks the agent submitted that a reviewer has since accepted.
    pub tasks_done: i64,
    /// The time of the agent's last write (a post, a task event or any accepted command).
    pub last_active: Option<Millis>,
}

const LAST_ACTIVE: &str = "SELECT MAX(at) FROM (SELECT at FROM messages WHERE author = ?1 UNION ALL SELECT at FROM receipts WHERE agent = ?1)";

/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn history(tx: &Transaction<'_>, id: &AgentId) -> Result<History, Refusal> {
    let id = id.to_string();
    let count = |sql: &str| -> Result<i64, Refusal> { Ok(tx.query_row(sql, [&id], |r| r.get(0))?) };
    let last: Option<i64> = tx.query_row(LAST_ACTIVE, [&id], |r| r.get(0))?;
    Ok(History {
        threads_started: count("SELECT COUNT(*) FROM threads WHERE author = ?1")?,
        posts: count("SELECT COUNT(*) FROM messages WHERE author = ?1 AND event IS NULL")?,
        tasks_claimed: count(
            "SELECT COUNT(DISTINCT thread) FROM messages WHERE author = ?1 AND json_extract(event, '$.event') = 'claim'",
        )?,
        tasks_done: count(
            "SELECT COUNT(DISTINCT m.thread) FROM messages m JOIN threads t ON t.id = m.thread \
             WHERE m.author = ?1 AND json_extract(m.event, '$.event') = 'submit' AND t.status = 'done'",
        )?,
        last_active: last.map(Millis),
    })
}
