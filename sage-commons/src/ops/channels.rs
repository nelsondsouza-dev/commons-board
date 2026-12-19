//! Channels and grants.

use super::ctx::Ctx;
use super::inputs::{ArchiveIn, ChannelCreateIn, ChannelListIn, ChannelSetCommonIn, GrantIn};
use super::list::{page, Query};
use crate::channel::ChannelEvent;
use crate::identity::kinds;
use crate::ids::{Grant, Kind};
use crate::refusal::Refusal;
use crate::store::channels;
use crate::store::{agents, grants, tasks};
use serde_json::{json, Value};

fn not_allowed(ctx: &Ctx<'_>, what: &str, fix: &str) -> Refusal {
    Refusal::NotAllowed {
        handle: ctx.handle(),
        what: what.into(),
        fix: fix.into(),
    }
}

/// The refusal of an administering command by a caller that may not administer. A manager is told
/// what it may do instead: ask `@sage` in its project channel, or request per-run crew.
fn admin_only(ctx: &Ctx<'_>, what: &str) -> Refusal {
    let fix = match (&ctx.who.kind, &ctx.who.project) {
        (Kind::Manager, Some(project)) => format!(
            "ask @sage in `{project}`: commons post --thread <thread> --body \"@sage please {what}\"; you may request per-run crew: commons identity-request --kind worker --harness <h> --model <m>"
        ),
        _ => "ask @sage, or the owner".to_owned(),
    };
    Refusal::NotAllowed {
        handle: ctx.handle(),
        what: what.into(),
        fix,
    }
}

/// Refuse unless the caller administers (`access::administers`).
pub(super) fn require_admin(ctx: &Ctx<'_>, what: &str) -> Result<(), Refusal> {
    if crate::access::administers(ctx.who.kind) {
        Ok(())
    } else {
        Err(admin_only(ctx, what))
    }
}

pub fn channel_create(ctx: &mut Ctx<'_>, i: &ChannelCreateIn) -> Result<Value, Refusal> {
    require_admin(ctx, "create a channel")?;
    super::talk::bounded("the title", &i.title, crate::limits::TITLE_BYTES)?;
    let ch = channels::create(
        ctx.tx,
        &i.id,
        i.project.as_ref(),
        &i.title,
        &ctx.who.id,
        ctx.now,
    )?;
    if i.common {
        channels::set_common(ctx.tx, &i.id)?;
    }
    let ch = channels::get(ctx.tx, &i.id)?.unwrap_or(ch);
    Ok(json!({"channel": ch}))
}

pub fn channel_set_common(ctx: &mut Ctx<'_>, i: &ChannelSetCommonIn) -> Result<Value, Refusal> {
    require_admin(ctx, &format!("make `{}` a common room", i.channel))?;
    ctx.channel(&i.channel, Grant::Read, true)?;
    channels::set_common(ctx.tx, &i.channel)?;
    let ch = channels::get(ctx.tx, &i.channel)?;
    Ok(json!({"channel": ch}))
}

pub fn channel_list(ctx: &mut Ctx<'_>, i: &ChannelListIn) -> Result<Value, Refusal> {
    let mut rows = Vec::new();
    for ch in channels::list(ctx.tx)? {
        if grants::holds(ctx.tx, ctx.who, &ch.id, Grant::Read)? {
            rows.push((ch.id.to_string(), serde_json::to_value(&ch)?));
        }
    }
    page(
        &Query {
            limit: i.limit,
            fields: &i.fields,
            after: i.after.as_ref().map(ToString::to_string),
        },
        "channels",
        &rows,
    )
}

pub fn archive(ctx: &mut Ctx<'_>, i: &ArchiveIn) -> Result<Value, Refusal> {
    require_admin(ctx, &format!("archive `{}`", i.channel))?;
    ctx.channel(&i.channel, Grant::Read, false)?;
    let busy = tasks::in_flight(ctx.tx, &i.channel)?;
    if !busy.is_empty() {
        return Err(Refusal::ChannelBusy {
            channel: i.channel.to_string(),
            threads: busy,
        });
    }
    let state = channels::apply(ctx.tx, &i.channel, &ChannelEvent::Archive { at: ctx.now })?;
    Ok(json!({"channel": i.channel, "state": state}))
}

fn target(ctx: &Ctx<'_>, i: &GrantIn) -> Result<crate::identity::Identity, Refusal> {
    agents::live_by_handle(ctx.tx, &i.handle)?.ok_or_else(|| Refusal::NotFound {
        what: format!("a live identity {}", i.handle),
        fix: "commons identity-list --state active".into(),
    })
}

pub fn grant(ctx: &mut Ctx<'_>, i: &GrantIn) -> Result<Value, Refusal> {
    require_admin(
        ctx,
        &format!("grant `{}` on `{}` to {}", i.grant, i.channel, i.handle),
    )?;
    let ch = ctx.channel(&i.channel, Grant::Read, true)?;
    let to = target(ctx, i)?;
    if kinds::holds_everywhere(to.kind, i.grant) || matches!(to.kind, Kind::Owner | Kind::Chief) {
        return Err(Refusal::BadRequest {
            cause: format!(
                "{} holds `{}` on every channel already, or never holds it",
                i.handle, i.grant
            ),
            fix: "grant to a manager, member, session, worker or reviewer".into(),
        });
    }
    if !kinds::ceiling(to.kind).contains(&i.grant) {
        return Err(Refusal::BadRequest {
            cause: format!(
                "{} is a {}, which may hold only {}",
                i.handle,
                to.kind,
                kinds::ceiling(to.kind)
                    .iter()
                    .map(|g| g.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            fix: "grant one of those, or issue another kind of identity".into(),
        });
    }
    if to.kind.has_project() && to.project != ch.project {
        return Err(not_allowed(
            ctx,
            &format!("give {} a grant on another project's channel", i.handle),
            "grant only on the channel of the identity's own project",
        ));
    }
    // A bot is never in a common room (ADR-0047 increment 3), so no grant there is ever written:
    // the access check would refuse it whatever the row said.
    if to.kind == Kind::Bot && ch.common {
        return Err(Refusal::BadRequest {
            cause: format!(
                "a bot is never in the common room `{}`; a grant there would never let it in",
                i.channel
            ),
            fix: "grant the bot on a channel of its own: a bot reaches only the channels it is granted".into(),
        });
    }
    grants::insert(ctx.tx, &to.id, &i.channel, i.grant)?;
    Ok(json!({"handle": i.handle, "channel": i.channel, "grant": i.grant}))
}

pub fn revoke_grant(ctx: &mut Ctx<'_>, i: &GrantIn) -> Result<Value, Refusal> {
    require_admin(
        ctx,
        &format!("take `{}` on `{}` from {}", i.grant, i.channel, i.handle),
    )?;
    ctx.channel(&i.channel, Grant::Read, true)?;
    let to = target(ctx, i)?;
    if crate::access::reads_everywhere(to.kind) {
        return Err(Refusal::BadRequest {
            cause: format!(
                "{} is the {} and holds `{}` on every channel by being it; no command takes that away",
                i.handle, to.kind, i.grant
            ),
            fix: "revoke grants only from a manager, member, session, worker or reviewer".into(),
        });
    }
    if channels::get(ctx.tx, &i.channel)?.is_some_and(|c| c.common) {
        return Err(Refusal::BadRequest {
            cause: format!(
                "every identity belongs to the common room `{}`; a grant there is not taken back",
                i.channel
            ),
            fix: format!(
                "to remove {} from the board: commons identity-retire --handle {} --reason <why>",
                i.handle,
                i.handle.as_str()
            ),
        });
    }
    if !grants::remove(ctx.tx, &to.id, &i.channel, i.grant)? {
        return Err(Refusal::NotFound {
            what: format!("a `{}` grant of {} on `{}`", i.grant, i.handle, i.channel),
            fix: format!("commons identity-show --who {}", i.handle.as_str()),
        });
    }
    if i.grant == Grant::Claim {
        tasks::revoke_in_channel(ctx.tx, &to.id, &i.channel, ctx.who.id, ctx.now)?;
    }
    Ok(json!({"handle": i.handle, "channel": i.channel, "revoked": i.grant}))
}
