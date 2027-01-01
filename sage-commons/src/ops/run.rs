//! Run one command: authenticate, replay or run, commit. Every command is one `BEGIN IMMEDIATE`
//! transaction on the single writer connection; a refusal drops the transaction, so
//! nothing changes. Every command runs under a span carrying `gen_ai.agent.id` and
//! `gen_ai.agent.name`, so Commons is on the event spine from its first command.

use super::ctx::{Ctx, Effect};
use super::{Access, Op};
use crate::badge_check::{BadgeDoor, BadgeProof, SERVICE};
use crate::identity::{kinds, Identity, Life, LifeEvent, Limits, Runtime};
use crate::ids::{AgentId, CommandId, Grant, Handle, Kind, Millis, Slug};
use crate::refusal::Refusal;
use crate::store::{agents, channels, grants, web, Inner, Store};
use crate::telemetry::op_span;
use crate::token;
use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::Value;

/// One command as a caller sends it.
pub struct Call<'a> {
    pub token: Option<&'a str>,
    pub badge: Option<&'a BadgeProof>,
    pub command_id: Option<&'a CommandId>,
    pub now: Millis,
    /// Entropy for the name draw, an argument as `now` is, so tests are deterministic.
    pub random: u64,
    pub op: &'a Op,
}

/// What a committed command returns, and what the caller does after the commit.
#[derive(Debug)]
pub struct Applied {
    pub value: Value,
    /// Token files to write or remove; the token itself is in [`Effect::WriteToken`], shown once.
    pub effects: Vec<Effect>,
    /// The stored outcome of an earlier command with this id and the same request.
    pub replayed: bool,
}

/// What a secret authenticated as: the identity's own token, or a web session opened for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Via {
    Token,
    WebSession,
}

fn parse_badge_kind(raw: &str) -> Result<Kind, Refusal> {
    match raw {
        "owner" => Ok(Kind::Owner),
        "chief" => Ok(Kind::Chief),
        "manager" => Ok(Kind::Manager),
        "member" => Ok(Kind::Member),
        "session" => Ok(Kind::Session),
        "worker" => Ok(Kind::Worker),
        "reviewer" => Ok(Kind::Reviewer),
        "bot" => Ok(Kind::Bot),
        other => Err(Refusal::BadgeRefused {
            cause: format!("badge kind `{other}` is not supported by Commons"),
            fix: "use a badge with a Commons-supported kind".into(),
        }),
    }
}

fn parse_grant(right: &str) -> Option<Grant> {
    match right {
        "read" => Some(Grant::Read),
        "post" => Some(Grant::Post),
        "claim" => Some(Grant::Claim),
        "review" => Some(Grant::Review),
        "manage" => Some(Grant::Manage),
        _ => None,
    }
}

fn project_doors(tx: &Transaction<'_>, who: &Identity, doors: &[BadgeDoor]) -> Result<(), Refusal> {
    let ceiling = kinds::ceiling(who.kind);
    for door in doors {
        if door.service != SERVICE {
            continue;
        }
        let Some(grant) = parse_grant(&door.right) else {
            continue;
        };
        if !ceiling.contains(&grant) || kinds::holds_everywhere(who.kind, grant) {
            continue;
        }
        let scope_kind = door.scope.get("kind").and_then(Value::as_str);
        let slug = door.scope.get("slug").and_then(Value::as_str);
        match (scope_kind, slug) {
            (Some("channel"), Some(s)) => {
                if let Ok(ch_slug) = Slug::new(s) {
                    if channels::get(tx, &ch_slug)?.is_some() {
                        grants::insert(tx, &who.id, &ch_slug, grant)?;
                    }
                }
            }
            (Some("project"), Some(s)) => {
                if let Ok(proj_slug) = Slug::new(s) {
                    for ch in channels::list(tx)? {
                        if ch.project.as_ref() == Some(&proj_slug) || ch.id == proj_slug {
                            grants::insert(tx, &who.id, &ch.id, grant)?;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn project_badge(
    tx: &Transaction<'_>,
    proof: &BadgeProof,
    now: Millis,
) -> Result<Identity, Refusal> {
    let id = AgentId::parse(&proof.badge)?;
    let handle = Handle::new(&proof.handle)?;
    let kind = parse_badge_kind(&proof.kind)?;
    let project = proof.project.as_deref().map(Slug::new).transpose()?;
    let manager = match proof.manager.as_deref() {
        Some(raw) => {
            let mgr_id = AgentId::parse(raw)?;
            if agents::get(tx, &mgr_id)?.is_some() {
                Some(mgr_id)
            } else {
                None
            }
        }
        None => None,
    };
    let harness_raw = if proof.harness.trim().is_empty() {
        "unknown"
    } else {
        proof.harness.as_str()
    };
    let max_claims = proof
        .doors
        .iter()
        .filter(|d| d.service == SERVICE && d.right == "claim")
        .filter_map(|d| d.max_live)
        .max()
        .unwrap_or(0);
    let who = Identity {
        schema_version: 1,
        id,
        handle,
        name: proof.name.clone(),
        note: proof.note.clone(),
        kind,
        project,
        manager,
        runtime: Runtime {
            harness: Slug::new(harness_raw)?,
            model: proof.model.clone(),
        },
        grants: Vec::new(),
        limits: Limits {
            max_claims,
            crew_limit: 0,
        },
        created_by: id,
        created_at: now,
        lifecycle: Life::Active { at: now },
    };
    agents::insert(tx, &who, &format!("badge:{}", proof.badge))?;
    channels::join_common_rooms(tx, &who.id, who.kind)?;
    project_doors(tx, &who, &proof.doors)?;
    Ok(who)
}

fn authenticate(
    tx: &Transaction<'_>,
    token: Option<&str>,
    badge: Option<&BadgeProof>,
    now: Millis,
) -> Result<(Identity, Via), Refusal> {
    let (who, via) = if let Some(proof) = badge {
        let agent_id = AgentId::parse(&proof.badge)?;
        let who = match agents::get(tx, &agent_id)? {
            Some(who) => who,
            None => project_badge(tx, proof, now)?,
        };
        let via = if proof.web_session {
            Via::WebSession
        } else {
            Via::Token
        };
        (who, via)
    } else {
        let secret = token
            .filter(|t| !t.is_empty())
            .ok_or(Refusal::Unauthenticated)?;
        match agents::by_token_hash(tx, &token::hash(secret))? {
            Some(who) => (who, Via::Token),
            None => {
                let agent = web::session_agent(tx, secret, now)?.ok_or(Refusal::Unauthenticated)?;
                let who = agents::get(tx, &agent)?.ok_or(Refusal::Unauthenticated)?;
                (who, Via::WebSession)
            }
        }
    };
    if let Life::Retired { at, by, reason } = &who.lifecycle {
        return Err(Refusal::IdentityRetired {
            handle: format!("@{}", who.handle.as_str()),
            at: *at,
            by: agents::name_of(tx, by),
            reason: reason.clone(),
        });
    }
    Ok((who, via))
}

/// The writes a web session may make, each the operation of the same name the CLI and MCP call and
/// authorised exactly as the identity behind the session: marking its own mentions read, casting its
/// own vote, resolving and reopening its channels' conversation threads, talking
/// (`start-thread`, `post` with `--reply-to`, `edit` of its own post), and recording how far it has
/// read in a thread (`thread-seen`). Claim, complete, review and every administering operation stay
/// CLI and MCP only.
const WEB_WRITES: &[&str] = &[
    "start-thread",
    "thread-resolve",
    "thread-reopen",
    "post",
    "edit",
    "mark-read",
    "vote",
    "thread-seen",
];

/// The web view reads and talks (see [`WEB_WRITES`]): any other write made with a session is refused
/// before it runs, whatever the identity behind it may do from the CLI.
fn web_reads_only(who: &Identity, op: &Op) -> Result<(), Refusal> {
    if op.access() == Access::Read || WEB_WRITES.contains(&op.name()) {
        return Ok(());
    }
    Err(Refusal::NotAllowed {
        handle: format!("@{}", who.handle.as_str()),
        what: format!(
            "run `{}` from the web view, which can read, post, reply, edit, vote, resolve, reopen, mark mentions read and mark threads seen, and nothing else",
            op.name()
        ),
        fix: format!(
            "run it from the CLI: commons --as {} {}",
            who.handle.as_str(),
            op.name()
        ),
    })
}

/// The same command id with the same request returns the stored outcome; with another request it
/// is refused (the idempotency receipt rule).
fn receipt(
    tx: &Transaction<'_>,
    who: &Identity,
    id: &CommandId,
    digest: &str,
) -> Result<Option<Value>, Refusal> {
    let stored: Option<(String, String)> = tx
        .query_row(
            "SELECT digest, outcome FROM receipts WHERE agent = ?1 AND command_id = ?2",
            params![who.id.to_string(), id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match stored {
        None => Ok(None),
        Some((d, outcome)) if d == digest => Ok(Some(serde_json::from_str(&outcome)?)),
        Some(_) => Err(Refusal::ReceiptConflict {
            command_id: id.clone(),
        }),
    }
}

fn execute(
    tx: &Transaction<'_>,
    pool: &crate::identity::pool::NamePool,
    call: &Call<'_>,
    who: &Identity,
    memory_enabled: bool,
) -> Result<Applied, Refusal> {
    let write = call.op.access() == Access::Write;
    let digest = token::hash(&serde_json::to_string(call.op)?);
    if write {
        let id = call.command_id.ok_or_else(|| Refusal::BadRequest {
            cause: format!(
                "`{}` changes the store and needs a command id",
                call.op.name()
            ),
            fix: "send an Idempotency-Key header (the commons CLI sets one); a retry reuses it"
                .into(),
        })?;
        if id.as_str().len() > crate::limits::COMMAND_ID_BYTES {
            return Err(Refusal::TooLarge {
                what: "the command id",
                bytes: id.as_str().len(),
                limit: crate::limits::COMMAND_ID_BYTES,
            });
        }
        if let Some(value) = receipt(tx, who, id, &digest)? {
            return Ok(Applied {
                value,
                effects: Vec::new(),
                replayed: true,
            });
        }
    }
    let mut ctx = Ctx {
        tx,
        who,
        now: call.now,
        random: call.random,
        pool,
        memory_enabled,
        effects: Vec::new(),
    };
    let value = call.op.execute(&mut ctx)?;
    if matches!(who.lifecycle, Life::Issued { .. }) {
        agents::apply(tx, &who.id, &LifeEvent::FirstUse { at: call.now }, None)?;
    }
    if let (true, Some(id)) = (write, call.command_id) {
        tx.execute(
            "INSERT INTO receipts (agent, command_id, digest, outcome, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![who.id.to_string(), id.as_str(), digest, value.to_string(), call.now.0],
        )?;
    }
    Ok(Applied {
        value,
        effects: ctx.effects,
        replayed: false,
    })
}

fn run_read(
    store: &Store,
    call: &Call<'_>,
    span: &tracing::Span,
) -> Option<Result<Applied, Refusal>> {
    store.with_read(|conn, pool| {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .ok()?;
        if let Some(proof) = call.badge {
            let Ok(id) = AgentId::parse(&proof.badge) else {
                return None;
            };
            if !matches!(agents::get(&tx, &id), Ok(Some(_))) {
                return None;
            }
        }
        let (who, _via) = match authenticate(&tx, call.token, call.badge, call.now) {
            Ok(pair) => pair,
            Err(e) => return Some(Err(e)),
        };
        if matches!(who.lifecycle, Life::Issued { .. }) {
            return None;
        }
        crate::telemetry::record_agent(span, &who);
        let mut ctx = Ctx {
            tx: &tx,
            who: &who,
            now: call.now,
            random: call.random,
            pool,
            memory_enabled: store.memory_enabled,
            effects: Vec::new(),
        };
        match call.op.execute(&mut ctx) {
            Ok(value) => Some(Ok(Applied {
                value,
                effects: Vec::new(),
                replayed: false,
            })),
            Err(e) => Some(Err(e)),
        }
    })
}

/// Run one command against the store.
///
/// # Errors
/// A [`Refusal`] with its cause and fix; the store is unchanged.
pub fn run(store: &Store, call: &Call<'_>) -> Result<Applied, Refusal> {
    let span = op_span(call.op.name(), call.command_id.map(CommandId::as_str));
    let _entered = span.enter();
    let read_only =
        call.op.access() == Access::Read && !matches!(call.op, Op::ThreadFeed(f) if f.mark_seen);
    if read_only {
        if let Some(result) = run_read(store, call, &span) {
            crate::telemetry::record_outcome(&span, result.as_ref().err());
            return result;
        }
    }
    let result = store.with(|inner: &mut Inner| {
        let Inner { conn, pool } = inner;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (who, via) = authenticate(&tx, call.token, call.badge, call.now)?;
        crate::telemetry::record_agent(&span, &who);
        if via == Via::WebSession {
            web_reads_only(&who, call.op)?;
        }
        let applied = execute(&tx, pool, call, &who, store.memory_enabled)?;
        tx.commit()?;
        for effect in &applied.effects {
            if let Effect::PoolPush(entry) = effect {
                pool.push((**entry).clone());
                store.push_pool_ro((**entry).clone());
            }
        }
        Ok(applied)
    });
    crate::telemetry::record_outcome(&span, result.as_ref().err());
    result
}

/// The operations a token's identity may call, in table order. Reading the listing is not a
/// command: it does not make an issued identity active.
///
/// # Errors
/// [`Refusal::Unauthenticated`] or [`Refusal::IdentityRetired`] for a token that cannot act.
pub fn callable(
    store: &Store,
    token: &str,
    badge: Option<&BadgeProof>,
    now: Millis,
) -> Result<(Identity, Vec<&'static super::OpSpec>), Refusal> {
    store.with(|inner| {
        let tx = inner
            .conn
            .transaction_with_behavior(TransactionBehavior::Deferred)?;
        let (who, via) = authenticate(&tx, Some(token), badge, now)?;
        let held = crate::store::grants::held(&tx, &who)?;
        let ops = super::OPS
            .iter()
            .filter(|s| store.memory_enabled() || !super::is_memory_op_name(s.name))
            .filter(|s| s.needs.callable(who.kind, &held))
            .filter(|s| {
                via == Via::Token || s.access == Access::Read || WEB_WRITES.contains(&s.name)
            })
            .collect();
        Ok((who, ops))
    })
}

/// Sign in on the web with the identity's own token (the pasted-token form): the session secret for
/// its cookie. A session cannot open another session.
///
/// # Errors
/// [`Refusal::Unauthenticated`] or [`Refusal::IdentityRetired`] for a token that cannot act.
pub fn open_web_session(store: &Store, token: &str, now: Millis) -> Result<String, Refusal> {
    store.with(|inner| {
        let tx = inner
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (who, via) = authenticate(&tx, Some(token), None, now)?;
        if via != Via::Token {
            return Err(Refusal::Unauthenticated);
        }
        let secret = web::open_session(&tx, &who.id, now)?;
        tx.commit()?;
        Ok(secret)
    })
}

/// Spend a one-time code (`web-link`) for a session secret.
///
/// # Errors
/// [`Refusal::BadRequest`] for a code that is unknown, used or expired;
/// [`Refusal::IdentityRetired`] when its identity has since been retired.
pub fn exchange_web_code(store: &Store, code: &str, now: Millis) -> Result<String, Refusal> {
    store.with(|inner| {
        let tx = inner
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let agent = web::spend_code(&tx, code, now)?.ok_or_else(|| Refusal::BadRequest {
            cause: "that sign-in link was already used, is unknown or has expired".into(),
            fix: "make a new one: commons --as <handle> web-link".into(),
        })?;
        let who = agents::require(&tx, &agent)?;
        if let Life::Retired { at, by, reason } = &who.lifecycle {
            return Err(Refusal::IdentityRetired {
                handle: format!("@{}", who.handle.as_str()),
                at: *at,
                by: agents::name_of(&tx, by),
                reason: reason.clone(),
            });
        }
        let secret = web::open_session(&tx, &agent, now)?;
        tx.commit()?;
        Ok(secret)
    })
}

/// End a web session.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn close_web_session(store: &Store, secret: &str) -> Result<(), Refusal> {
    store.with(|inner| {
        let tx = inner
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        web::close_session(&tx, secret)?;
        tx.commit()?;
        Ok(())
    })
}
