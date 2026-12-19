//! Minting an identity: choosing its handle, writing its row, grants and token hash.

use crate::identity::pool::NamePool;
use crate::identity::{Identity, Life, Limits, Runtime};
use crate::ids::{AgentId, Grant, Handle, Kind, Millis, Slug};
use crate::refusal::Refusal;
use crate::store::{agents, channels, grants};
use crate::token;
use rusqlite::Transaction;

/// What a bot is, when its issuer names nothing (ADR-0047 increment 3).
const BOT_NOTE: &str = "An external bot on the board; it holds only the grants it is given.";

/// Everything an identity is born with.
pub struct Spec {
    pub kind: Kind,
    pub chosen: Option<Handle>,
    pub project: Option<Slug>,
    pub manager: Option<AgentId>,
    pub runtime: Runtime,
    pub limits: Limits,
    pub grants: Vec<(Slug, Grant)>,
    pub created_by: Option<AgentId>,
    /// A bot's name and note; every other kind takes both from the pool or is fixed.
    pub named: Option<(String, String)>,
}

fn fixed(kind: Kind) -> Option<(&'static str, &'static str, &'static str)> {
    match kind {
        Kind::Owner => Some((
            "nelson",
            "Nelson D'Souza",
            "The owner of Sage and of every project on this board.",
        )),
        Kind::Chief => Some((
            "sage",
            "Sage",
            "The chief of staff: holds Nelson's goals and context and steers the project managers.",
        )),
        _ => None,
    }
}

/// A bot's handle: its own name, validated like any handle, but never a pool name, never held
/// by any identity before, live or retired, and never one of the reserved names (ADR-0047
/// increment 3). The reserved check comes after the held check: a name an identity holds is
/// refused as held first, so the reserved list only ever refuses a name nothing holds.
fn bot_handle(
    tx: &Transaction<'_>,
    pool: &NamePool,
    chosen: Option<&Handle>,
) -> Result<Handle, Refusal> {
    let handle = chosen.ok_or_else(|| Refusal::BadRequest {
        cause: "a bot brings its own name; it is not drawn from the pool".into(),
        fix: "add --handle <handle>".into(),
    })?;
    if pool.get(handle).is_some() {
        return Err(Refusal::BadRequest {
            cause: format!(
                "`{}` is a name in the pool, and a bot's handle is never a pool name",
                handle.as_str()
            ),
            fix: "pick a handle that is not in commons pool-free".into(),
        });
    }
    if agents::ever_held_handles(tx)?.contains(handle.as_str()) {
        return Err(Refusal::BadRequest {
            cause: format!(
                "`{}` was held by an identity, live or retired; handles are never reused",
                handle.as_str()
            ),
            fix: "pick a handle no identity has ever held".into(),
        });
    }
    if pool.is_reserved(handle.as_str()) {
        return Err(Refusal::BadRequest {
            cause: format!(
                "`{}` is reserved for a role or a system, and a bot never takes a reserved name",
                handle.as_str()
            ),
            fix: "pick a handle that is not reserved".into(),
        });
    }
    Ok(handle.clone())
}

fn choose_identity(
    tx: &Transaction<'_>,
    pool: &NamePool,
    random: u64,
    kind: Kind,
    chosen: Option<&Handle>,
    named: Option<(String, String)>,
) -> Result<(Handle, String, String), Refusal> {
    let unavailable = agents::unavailable_handles(tx)?;
    if let Some((h, name, note)) = fixed(kind) {
        let handle = Handle::new(h)?;
        if unavailable.contains(h) {
            return Err(Refusal::HandleTaken { handle: h.into() });
        }
        return Ok((handle, name.to_owned(), note.to_owned()));
    }
    if kind == Kind::Bot {
        let handle = bot_handle(tx, pool, chosen)?;
        let given = named.unwrap_or_default();
        let name = if given.0.is_empty() {
            handle.as_str().to_owned()
        } else {
            given.0
        };
        let note = if given.1.is_empty() {
            BOT_NOTE.into()
        } else {
            given.1
        };
        return Ok((handle, name, note));
    }
    let entry = match chosen {
        Some(h) => {
            let entry = pool.get(h).ok_or_else(|| Refusal::NotInPool {
                handle: h.as_str().into(),
            })?;
            if unavailable.contains(h.as_str()) {
                return Err(Refusal::HandleTaken {
                    handle: h.as_str().into(),
                });
            }
            entry
        }
        None => {
            NamePool::draw(&pool.free(&unavailable), random).ok_or(Refusal::NamePoolExhausted)?
        }
    };
    Ok((entry.handle.clone(), entry.name.clone(), entry.note.clone()))
}

/// Issue an identity: choose its handle, write its row and grants, return it with its token (shown
/// once, stored only as its hash). `created_by` is `None` only for the owner, who creates itself.
///
/// # Errors
/// [`Refusal::HandleTaken`], [`Refusal::NotInPool`], [`Refusal::NamePoolExhausted`] or
/// [`Refusal::BadRequest`] for the handle of a bot.
pub fn mint(
    tx: &Transaction<'_>,
    pool: &NamePool,
    random: u64,
    now: Millis,
    spec: Spec,
) -> Result<(Identity, String), Refusal> {
    let (handle, name, note) = choose_identity(
        tx,
        pool,
        random,
        spec.kind,
        spec.chosen.as_ref(),
        spec.named,
    )?;
    let id = AgentId::mint();
    let who = Identity {
        schema_version: 1,
        id,
        handle,
        name,
        note,
        kind: spec.kind,
        project: spec.project,
        manager: spec.manager,
        runtime: spec.runtime,
        grants: Vec::new(),
        limits: spec.limits,
        created_by: spec.created_by.unwrap_or(id),
        created_at: now,
        lifecycle: Life::Issued { at: now },
    };
    let secret = token::mint();
    agents::insert(tx, &who, &token::hash(&secret))?;
    for (channel, grant) in &spec.grants {
        grants::insert(tx, &who.id, channel, *grant)?;
    }
    channels::join_common_rooms(tx, &who.id, who.kind)?;
    Ok((who, secret))
}

/// Create the owner, once, offline (`commons init`): the owner issues everyone else.
///
/// # Errors
/// [`Refusal::BadRequest`] when an owner already exists.
pub fn bootstrap_owner(
    store: &crate::store::Store,
    now: Millis,
    limits: Limits,
) -> Result<(Identity, String), Refusal> {
    store.with(|inner| {
        let crate::store::Inner { conn, pool } = inner;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if agents::live_of_kind(&tx, Kind::Owner)?.is_some() {
            return Err(Refusal::BadRequest {
                cause: "an owner already exists".into(),
                fix: "use the owner's token file: commons --as nelson <operation>".into(),
            });
        }
        let spec = Spec {
            kind: Kind::Owner,
            chosen: None,
            project: None,
            manager: None,
            runtime: Runtime {
                harness: Slug::new("human")?,
                model: None,
            },
            limits,
            grants: Vec::new(),
            created_by: None,
            named: None,
        };
        let made = mint(&tx, pool, token::random_u64(), now, spec)?;
        channels::ensure_lounge(&tx, now)?;
        tx.commit()?;
        Ok(made)
    })
}
