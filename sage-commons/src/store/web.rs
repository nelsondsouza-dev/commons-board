//! Web sign-in: one-time codes and sessions (ADR-0045 increment 2, mirroring ADR-0046's
//! `studio-link`). Only hashes are stored. A code is spent by its first exchange; a session is a
//! random secret held in an `HttpOnly` cookie and stands for the identity that opened it, with
//! read access only.

use crate::ids::{AgentId, Millis};
use crate::limits::{
    PHONE_WEB_SESSION_SECS, WEB_CODES_PER_AGENT, WEB_CODE_SECS, WEB_SESSIONS_PER_AGENT,
    WEB_SESSION_SECS,
};
use crate::refusal::Refusal;
use crate::store::agents;
use crate::token;
use rusqlite::{params, Connection, OptionalExtension, Transaction};

/// Whether a presented web session cookie belongs to Commons, is still live, and slides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    Absent,
    Expired,
    Live {
        sliding: bool,
        badge_session: Option<(String, String)>,
    },
}

/// Add `sliding`, `badge_session_id`, and `badge_id` columns to `web_sessions` for older stores.
///
/// # Errors
/// [`rusqlite::Error`] on a schema inspection or migration failure.
pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(web_sessions)")?;
    let mut rows = stmt.query([])?;
    let (mut has_sliding, mut has_sid, mut has_bid) = (false, false, false);
    while let Some(row) = rows.next()? {
        match row.get::<_, String>(1)?.as_str() {
            "sliding" => has_sliding = true,
            "badge_session_id" => has_sid = true,
            "badge_id" => has_bid = true,
            _ => {}
        }
    }
    if !has_sliding {
        conn.execute_batch(
            "ALTER TABLE web_sessions ADD COLUMN sliding INTEGER NOT NULL DEFAULT 0 CHECK (sliding IN (0, 1));",
        )?;
    }
    if !has_sid {
        conn.execute_batch("ALTER TABLE web_sessions ADD COLUMN badge_session_id TEXT;")?;
    }
    if !has_bid {
        conn.execute_batch("ALTER TABLE web_sessions ADD COLUMN badge_id TEXT;")?;
    }
    Ok(())
}

/// The two tables of web credentials, each with its key column and per-identity bound.
#[derive(Clone, Copy)]
enum Table {
    Codes,
    Sessions,
}

impl Table {
    fn name(self) -> &'static str {
        match self {
            Self::Codes => "web_codes",
            Self::Sessions => "web_sessions",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Codes => "code_hash",
            Self::Sessions => "secret_hash",
        }
    }

    fn bound(self) -> usize {
        match self {
            Self::Codes => WEB_CODES_PER_AGENT,
            Self::Sessions => WEB_SESSIONS_PER_AGENT,
        }
    }
}

/// Drop expired rows and keep the newest bound-minus-one of `agent`'s, so the row about to be
/// added makes the bound.
fn prune(tx: &Transaction<'_>, table: Table, agent: &AgentId, now: Millis) -> Result<(), Refusal> {
    let (name, key) = (table.name(), table.key());
    tx.execute(
        &format!("DELETE FROM {name} WHERE expires_at <= ?1"),
        [now.0],
    )?;
    let keep = i64::try_from(table.bound().saturating_sub(1)).unwrap_or(i64::MAX);
    let sql = format!(
        "DELETE FROM {name} WHERE agent = ?1 AND {key} NOT IN \
         (SELECT {key} FROM {name} WHERE agent = ?1 ORDER BY expires_at DESC LIMIT ?2)"
    );
    tx.execute(&sql, params![agent.to_string(), keep])?;
    Ok(())
}

/// A new one-time code for `agent`, valid for [`WEB_CODE_SECS`]. Returns the code, shown once.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn issue_code(tx: &Transaction<'_>, agent: &AgentId, now: Millis) -> Result<String, Refusal> {
    prune(tx, Table::Codes, agent, now)?;
    let code = token::mint();
    tx.execute(
        "INSERT INTO web_codes (code_hash, agent, expires_at) VALUES (?1, ?2, ?3)",
        params![
            token::hash(&code),
            agent.to_string(),
            now.0 + WEB_CODE_SECS * 1000
        ],
    )?;
    Ok(code)
}

/// Spend a code: the identity it was issued to, or `None` when it is unknown, used or expired.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn spend_code(
    tx: &Transaction<'_>,
    code: &str,
    now: Millis,
) -> Result<Option<AgentId>, Refusal> {
    let found: Option<(String, i64)> = tx
        .query_row(
            "DELETE FROM web_codes WHERE code_hash = ?1 RETURNING agent, expires_at",
            [token::hash(code)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match found {
        Some((agent, expires)) if expires > now.0 => Some(AgentId::parse(&agent)?),
        _ => None,
    })
}

fn open_session_with(
    tx: &Transaction<'_>,
    agent: &AgentId,
    now: Millis,
    ttl_secs: i64,
    sliding: bool,
    badge_session: Option<(&str, &str)>,
) -> Result<String, Refusal> {
    prune(tx, Table::Sessions, agent, now)?;
    let secret = token::mint();
    let expires_at = now.0.saturating_add(ttl_secs.saturating_mul(1000));
    let (badge_session_id, badge_id) = match badge_session {
        Some((sid, bid)) => (Some(sid), Some(bid)),
        None => (None, None),
    };
    tx.execute(
        "INSERT INTO web_sessions (secret_hash, agent, expires_at, sliding, badge_session_id, badge_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            token::hash(&secret),
            agent.to_string(),
            expires_at,
            i64::from(sliding),
            badge_session_id,
            badge_id,
        ],
    )?;
    Ok(secret)
}

/// Open a 12-hour fixed session for `agent`; returns the secret for its cookie, shown once.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn open_session(tx: &Transaction<'_>, agent: &AgentId, now: Millis) -> Result<String, Refusal> {
    open_session_with(tx, agent, now, WEB_SESSION_SECS, false, None)
}

/// Open a 30-day sliding session for `agent` bound to a badge passkey session; returns the
/// secret for its cookie, shown once.
///
/// # Errors
/// [`Refusal::BadgeRefused`] when `badge_session_id` or `badge_id` is empty, or
/// [`Refusal::Internal`] on a store failure.
pub fn open_sliding_session(
    tx: &Transaction<'_>,
    agent: &AgentId,
    badge_session_id: &str,
    badge_id: &str,
    now: Millis,
) -> Result<String, Refusal> {
    let sid = badge_session_id.trim();
    let bid = badge_id.trim();
    if sid.is_empty() || bid.is_empty() {
        return Err(Refusal::BadgeRefused {
            cause: "the badge office did not return a session and badge id".into(),
            fix: "start passkey sign-in again".into(),
        });
    }
    open_session_with(
        tx,
        agent,
        now,
        PHONE_WEB_SESSION_SECS,
        true,
        Some((sid, bid)),
    )
}

/// Inspect whether `secret` is absent, expired, or live in `web_sessions`.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn session_state(
    tx: &Transaction<'_>,
    secret: &str,
    now: Millis,
) -> Result<SessionState, Refusal> {
    let found: Option<(i64, i64, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT expires_at, sliding, badge_session_id, badge_id FROM web_sessions WHERE secret_hash = ?1",
            [token::hash(secret)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    Ok(match found {
        None => SessionState::Absent,
        Some((expires_at, _, _, _)) if expires_at <= now.0 => SessionState::Expired,
        Some((_, sliding, sid, bid)) => {
            let badge_session = match (sid, bid) {
                (Some(s), Some(b)) if !s.trim().is_empty() && !b.trim().is_empty() => Some((s, b)),
                _ => None,
            };
            SessionState::Live {
                sliding: sliding != 0,
                badge_session,
            }
        }
    })
}

/// Extend an active, live sliding session to `now + PHONE_WEB_SESSION_SECS`. Never extends a
/// closed, expired, fixed-lifetime, or retired-identity session.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn touch_sliding_session(
    tx: &Transaction<'_>,
    secret: &str,
    now: Millis,
) -> Result<bool, Refusal> {
    const FIND: &str = "SELECT agent, expires_at, sliding FROM web_sessions WHERE secret_hash = ?1";
    let row = tx.query_row(FIND, [token::hash(secret)], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
        ))
    });
    let Some((agent_raw, expires_at, sliding)) = row.optional()? else {
        return Ok(false);
    };
    if sliding == 0 || expires_at <= now.0 {
        return Ok(false);
    }
    let agent = AgentId::parse(&agent_raw)?;
    if !agents::get(tx, &agent)?.is_some_and(|who| who.lifecycle.is_live()) {
        return Ok(false);
    }
    let new_expires = now
        .0
        .saturating_add(PHONE_WEB_SESSION_SECS.saturating_mul(1000));
    let updated = tx.execute(
        "UPDATE web_sessions SET expires_at = ?2 WHERE secret_hash = ?1 AND sliding = 1 AND expires_at > ?3",
        params![token::hash(secret), new_expires, now.0],
    )?;
    Ok(updated == 1)
}

/// The identity a live session stands for.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn session_agent(
    tx: &Transaction<'_>,
    secret: &str,
    now: Millis,
) -> Result<Option<AgentId>, Refusal> {
    let found: Option<String> = tx
        .query_row(
            "SELECT agent FROM web_sessions WHERE secret_hash = ?1 AND expires_at > ?2",
            params![token::hash(secret), now.0],
            |r| r.get(0),
        )
        .optional()?;
    found
        .map(|a| AgentId::parse(&a).map_err(Refusal::from))
        .transpose()
}

/// End a session (sign out). Ending an unknown one is not an error.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn close_session(tx: &Transaction<'_>, secret: &str) -> Result<(), Refusal> {
    tx.execute(
        "DELETE FROM web_sessions WHERE secret_hash = ?1",
        [token::hash(secret)],
    )?;
    Ok(())
}

/// Revoke every web session and pending one-time sign-in link belonging to the holder of `secret`.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn close_all_sessions(
    tx: &Transaction<'_>,
    secret: &str,
    now: Millis,
) -> Result<usize, Refusal> {
    let Some(agent) = session_agent(tx, secret, now)? else {
        close_session(tx, secret)?;
        return Ok(0);
    };
    let revoked = tx.execute(
        "DELETE FROM web_sessions WHERE agent = ?1",
        [agent.to_string()],
    )?;
    tx.execute(
        "DELETE FROM web_codes WHERE agent = ?1",
        [agent.to_string()],
    )?;
    Ok(revoked)
}
