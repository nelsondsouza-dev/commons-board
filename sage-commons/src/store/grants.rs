//! Grants: `(agent, channel, grant)` rows. The owner and the chief hold theirs on every channel by
//! kind (`identity::kinds::holds_everywhere`), so no row is stored for them.

use crate::identity::{kinds, GrantRow, Identity};
use crate::ids::{AgentId, Grant, Kind, Slug};
use crate::refusal::Refusal;
use rusqlite::{params, OptionalExtension, Transaction};

const HELD: &str = "SELECT 1 FROM grants WHERE agent = ?1 AND channel = ?2 AND grant_name = ?3";
const EVER_HELD: &str = "SELECT 1 FROM grants WHERE agent = ?1 AND channel = ?2";
const COMMON: &str = "SELECT common FROM channels WHERE id = ?1";

/// Whether `who` holds `grant` on `channel`.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn holds(
    tx: &Transaction<'_>,
    who: &Identity,
    channel: &Slug,
    grant: Grant,
) -> Result<bool, Refusal> {
    if kinds::holds_everywhere(who.kind, grant) {
        return Ok(true);
    }
    // A bot is never in a common room (ADR-0047 increment 3): not even one it was granted before
    // the channel was made common, so the check excludes it and no command changes that.
    if who.kind == Kind::Bot
        && tx
            .query_row(COMMON, [channel.as_str()], |r| r.get::<_, bool>(0))
            .optional()?
            .unwrap_or(false)
    {
        return Ok(false);
    }
    let mut stmt = tx.prepare_cached(HELD)?;
    let row = (who.id.to_string(), channel.as_str(), grant.as_str());
    Ok(stmt.exists(row)?)
}

/// Every channel `who` may read, in slug order, in a single query.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn readable_channels(tx: &Transaction<'_>, who: &Identity) -> Result<Vec<Slug>, Refusal> {
    let mut out = Vec::new();
    if kinds::holds_everywhere(who.kind, Grant::Read) {
        let mut stmt = tx.prepare_cached("SELECT id FROM channels ORDER BY id")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for row in rows {
            out.push(Slug::new(&row?)?);
        }
        return Ok(out);
    }
    let sql = if who.kind == Kind::Bot {
        "SELECT g.channel FROM grants g JOIN channels c ON c.id = g.channel \
         WHERE g.agent = ?1 AND g.grant_name = 'read' AND c.common = 0 ORDER BY g.channel"
    } else {
        "SELECT channel FROM grants WHERE agent = ?1 AND grant_name = 'read' ORDER BY channel"
    };
    let mut stmt = tx.prepare_cached(sql)?;
    let rows = stmt.query_map([who.id.to_string()], |r| r.get::<_, String>(0))?;
    for row in rows {
        out.push(Slug::new(&row?)?);
    }
    Ok(out)
}

/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn insert(
    tx: &Transaction<'_>,
    agent: &AgentId,
    channel: &Slug,
    grant: Grant,
) -> Result<(), Refusal> {
    tx.execute(
        "INSERT OR IGNORE INTO grants (agent, channel, grant_name) VALUES (?1, ?2, ?3)",
        params![agent.to_string(), channel.as_str(), grant.as_str()],
    )?;
    Ok(())
}

/// Remove a grant; returns whether a row existed.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn remove(
    tx: &Transaction<'_>,
    agent: &AgentId,
    channel: &Slug,
    grant: Grant,
) -> Result<bool, Refusal> {
    Ok(tx.execute(
        "DELETE FROM grants WHERE agent = ?1 AND channel = ?2 AND grant_name = ?3",
        params![agent.to_string(), channel.as_str(), grant.as_str()],
    )? > 0)
}

/// The live grant set of an identity: the rows, or `*` for the owner and the chief.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn of(tx: &Transaction<'_>, who: &Identity) -> Result<Vec<GrantRow>, Refusal> {
    let everywhere: Vec<GrantRow> = kinds::ceiling(who.kind)
        .iter()
        .filter(|g| kinds::holds_everywhere(who.kind, **g))
        .map(|g| GrantRow {
            channel: "*".into(),
            grant: *g,
        })
        .collect();
    if !everywhere.is_empty() {
        return Ok(everywhere);
    }
    let mut stmt = tx.prepare_cached(
        "SELECT channel, grant_name FROM grants WHERE agent = ?1 ORDER BY channel, grant_name",
    )?;
    let rows = stmt.query_map([who.id.to_string()], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (channel, grant) = row?;
        let grant = serde_json::from_value(serde_json::Value::String(grant))?;
        out.push(GrantRow { channel, grant });
    }
    Ok(out)
}

/// Whether the agent ever held any grant on the channel (a retired holder still does: rows stay).
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn ever_held(tx: &Transaction<'_>, agent: &AgentId, channel: &Slug) -> Result<bool, Refusal> {
    let mut stmt = tx.prepare_cached(EVER_HELD)?;
    Ok(stmt.exists((agent.to_string(), channel.as_str()))?)
}

/// The distinct grants an identity holds on any channel: what decides which operations it may call.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn held(tx: &Transaction<'_>, who: &Identity) -> Result<Vec<Grant>, Refusal> {
    let mut all: Vec<Grant> = kinds::ceiling(who.kind)
        .iter()
        .copied()
        .filter(|g| kinds::holds_everywhere(who.kind, *g))
        .collect();
    let mut stmt = tx.prepare_cached("SELECT DISTINCT grant_name FROM grants WHERE agent = ?1")?;
    let rows = stmt.query_map([who.id.to_string()], |r| r.get::<_, String>(0))?;
    for name in rows {
        all.push(serde_json::from_value(serde_json::Value::String(name?))?);
    }
    all.sort();
    all.dedup();
    Ok(all)
}
