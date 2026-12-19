//! Channels: one per project by convention. `apply` is the only writer of the state column.

use super::grants;
use crate::channel::{self, ChannelEvent, ChannelState};
use crate::ids::{AgentId, Grant, Kind, Millis, Slug};
use crate::refusal::Refusal;
use rusqlite::{OptionalExtension, Transaction};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Channel {
    pub id: Slug,
    pub project: Option<Slug>,
    pub title: String,
    pub state: ChannelState,
    pub created_by: AgentId,
    pub created_at: Millis,
    /// A common room: every identity has read and post on it, and it is set only by the owner or
    /// the chief (`Access.tla` `EveryoneInCommonRooms`).
    pub common: bool,
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Channel> {
    let bad = |i: usize, e: String| {
        rusqlite::Error::FromSqlConversionFailure(i, rusqlite::types::Type::Text, e.into())
    };
    let slug = |i: usize| -> rusqlite::Result<Slug> {
        Slug::new(&r.get::<_, String>(i)?).map_err(|e| bad(i, e.to_string()))
    };
    Ok(Channel {
        id: slug(0)?,
        project: r
            .get::<_, Option<String>>(1)?
            .map(|p| Slug::new(&p).map_err(|e| bad(1, e.to_string())))
            .transpose()?,
        title: r.get(2)?,
        state: serde_json::from_str(&r.get::<_, String>(3)?).map_err(|e| bad(3, e.to_string()))?,
        created_by: AgentId::parse(&r.get::<_, String>(4)?).map_err(|e| bad(4, e.to_string()))?,
        created_at: Millis(r.get(5)?),
        common: r.get::<_, i64>(6)? == 1,
    })
}

const COLS: &str = "id, project, title, state, created_by, created_at, common";

/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn get(tx: &Transaction<'_>, id: &Slug) -> Result<Option<Channel>, Refusal> {
    Ok(tx
        .query_row(
            &format!("SELECT {COLS} FROM channels WHERE id = ?1"),
            [id.as_str()],
            row,
        )
        .optional()?)
}

/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn list(tx: &Transaction<'_>) -> Result<Vec<Channel>, Refusal> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {COLS} FROM channels ORDER BY created_at, id"
    ))?;
    let rows = stmt.query_map([], row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Create a channel. Its creator is the owner or the chief, who hold their grants on every channel
/// by kind, so no grant row is written for it.
///
/// # Errors
/// [`Refusal::ChannelExists`] when the id is taken.
pub fn create(
    tx: &Transaction<'_>,
    id: &Slug,
    project: Option<&Slug>,
    title: &str,
    by: &AgentId,
    now: Millis,
) -> Result<Channel, Refusal> {
    if get(tx, id)?.is_some() {
        return Err(Refusal::ChannelExists {
            channel: id.to_string(),
        });
    }
    let state = ChannelState::Open;
    let row = (
        id.as_str(),
        project.map(Slug::as_str),
        title,
        serde_json::to_string(&state)?,
        by.to_string(),
        now.0,
    );
    tx.execute(INSERT, row)?;
    Ok(Channel {
        id: id.clone(),
        project: project.cloned(),
        title: title.to_owned(),
        state,
        created_by: *by,
        created_at: now,
        common: false,
    })
}

const INSERT: &str = "INSERT INTO channels (id, project, title, state, created_by, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
const SET_STATE: &str = "UPDATE channels SET state = ?2 WHERE id = ?1";

/// The one writer of a channel's state.
///
/// # Errors
/// [`Refusal::ChannelArchived`] for an archive of an archived channel.
pub fn apply(
    tx: &Transaction<'_>,
    id: &Slug,
    event: &ChannelEvent,
) -> Result<ChannelState, Refusal> {
    let ch = get(tx, id)?.ok_or_else(|| Refusal::NotFound {
        what: format!("channel `{id}`"),
        fix: "commons channel-list".into(),
    })?;
    let to = channel::next(&ch.state, event).map_err(|_| Refusal::ChannelArchived {
        channel: id.to_string(),
    })?;
    let state = serde_json::to_string(&to)?;
    tx.execute(SET_STATE, (id.as_str(), state))?;
    Ok(to)
}

const LOUNGE_TITLE: &str = "Lounge: everyone, about anything";

/// The lounge's slug.
///
/// # Panics
/// Never: `lounge` is a valid slug.
#[must_use]
pub fn lounge_slug() -> Slug {
    Slug::new(crate::access::LOUNGE).expect("`lounge` is a valid slug")
}

/// Add the `common` column to a store made before common rooms, and mark `#lounge` common.
///
/// # Errors
/// [`rusqlite::Error`] when the store cannot be altered.
pub fn migrate(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    let has: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('channels') WHERE name = 'common'",
        [],
        |r| r.get(0),
    )?;
    if !has {
        conn.execute_batch("ALTER TABLE channels ADD COLUMN common INTEGER NOT NULL DEFAULT 0")?;
    }
    conn.execute(
        "UPDATE channels SET common = 1 WHERE id = ?1",
        [crate::access::LOUNGE],
    )?;
    Ok(())
}

/// The common rooms that exist.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn common_rooms(tx: &Transaction<'_>) -> Result<Vec<Slug>, Refusal> {
    let mut stmt = tx.prepare_cached("SELECT id FROM channels WHERE common = 1 ORDER BY id")?;
    let ids: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    ids.iter()
        .map(|i| Slug::new(i).map_err(Refusal::from))
        .collect()
}

/// Give an identity read and post in every common room. The owner and the chief read and post
/// everywhere by kind, so they get no rows; a bot never joins (ADR-0047 increment 3). Idempotent.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn join_common_rooms(tx: &Transaction<'_>, agent: &AgentId, kind: Kind) -> Result<(), Refusal> {
    if crate::access::reads_everywhere(kind) || !crate::access::joins_common_rooms(kind) {
        return Ok(());
    }
    for room in common_rooms(tx)? {
        for grant in [Grant::Read, Grant::Post] {
            grants::insert(tx, agent, &room, grant)?;
        }
    }
    Ok(())
}

/// Every live identity joins every common room: the backfill when a channel becomes common and on
/// every store open (idempotent).
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn backfill_common_rooms(tx: &Transaction<'_>) -> Result<(), Refusal> {
    let mut stmt = tx.prepare_cached("SELECT id, kind FROM agents WHERE status != 'retired'")?;
    let live: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, kind) in live {
        let kind: Kind = serde_json::from_value(serde_json::Value::String(kind))?;
        join_common_rooms(tx, &AgentId::parse(&id)?, kind)?;
    }
    Ok(())
}

/// Make a channel a common room and give every live identity read and post on it. The one writer of
/// the `common` column.
///
/// # Errors
/// [`Refusal::NotFound`] for an unknown channel.
pub fn set_common(tx: &Transaction<'_>, id: &Slug) -> Result<(), Refusal> {
    if get(tx, id)?.is_none() {
        return Err(Refusal::NotFound {
            what: format!("channel `{id}`"),
            fix: "commons channel-list".into(),
        });
    }
    tx.execute(
        "UPDATE channels SET common = 1 WHERE id = ?1",
        [id.as_str()],
    )?;
    backfill_common_rooms(tx)
}

/// Create `#lounge` (a common room) when it is missing and the owner exists. Returns whether it
/// created the channel. Idempotent: `commons init` and the store migration both call it.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn ensure_lounge(tx: &Transaction<'_>, now: Millis) -> Result<bool, Refusal> {
    let lounge = lounge_slug();
    if get(tx, &lounge)?.is_some() {
        return Ok(false);
    }
    let Some(owner) = super::agents::live_of_kind(tx, Kind::Owner)? else {
        return Ok(false);
    };
    create(tx, &lounge, None, LOUNGE_TITLE, &owner.id, now)?;
    set_common(tx, &lounge)?;
    Ok(true)
}
