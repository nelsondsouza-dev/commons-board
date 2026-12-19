//! Identity operations (ADR-0047): issue, request, retire, reissue, limits, show, list, the pool.

use super::ctx::{Ctx, Effect};
use super::inputs::{
    GrantSpec, IdentityIssueIn, IdentityListIn, IdentityReissueIn, IdentityRequestIn,
    IdentityRetireIn, IdentitySetLimitsIn, IdentityShowIn, Who,
};
use super::list::{page, Query};
use super::mint::{mint, Spec};
use crate::identity::{kinds, Identity, LifeEvent, Limits, Runtime};
use crate::ids::{AgentId, Grant, Handle, Kind, Slug};
use crate::refusal::Refusal;
use crate::store::{agents, channels, grants};
use crate::token;
use rusqlite::Transaction;
use serde_json::{json, Value};

/// A reason is at most this many characters (ADR-0047 bounds, provisional until the UI card
/// exists to say what fits).
const REASON_MAX: usize = crate::limits::REASON_CHARS;

fn view(tx: &Transaction<'_>, who: &Identity) -> Result<Value, Refusal> {
    let mut doc = who.clone();
    doc.grants = grants::of(tx, who)?;
    Ok(serde_json::to_value(doc)?)
}

fn not_allowed(ctx: &Ctx<'_>, what: &str, fix: &str) -> Refusal {
    Refusal::NotAllowed {
        handle: ctx.handle(),
        what: what.into(),
        fix: fix.into(),
    }
}

fn bad(cause: impl Into<String>, fix: impl Into<String>) -> Refusal {
    Refusal::BadRequest {
        cause: cause.into(),
        fix: fix.into(),
    }
}

fn runtime(kind: Kind, harness: &Slug, model: Option<&String>) -> Result<Runtime, Refusal> {
    if let Some(m) = model.filter(|m| m.chars().count() > crate::limits::MODEL_CHARS) {
        return Err(Refusal::TooLarge {
            what: "the model name",
            bytes: m.chars().count(),
            limit: crate::limits::MODEL_CHARS,
        });
    }
    match (kind.has_model(), model) {
        (true, None) => Err(bad(
            format!("a {kind} runs on a named model"),
            "add --model <model>",
        )),
        (false, Some(_)) => Err(bad(
            format!("a {kind} chooses its model per turn, so none is recorded"),
            "leave --model out",
        )),
        _ => Ok(Runtime {
            harness: harness.clone(),
            model: model.cloned(),
        }),
    }
}

fn reply(ctx: &mut Ctx<'_>, who: &Identity, secret: String) -> Result<Value, Refusal> {
    let doc = view(ctx.tx, who)?;
    ctx.effects.push(Effect::WriteToken {
        handle: who.handle.clone(),
        token: secret,
    });
    Ok(json!({"identity": doc}))
}

fn project_channel(ctx: &Ctx<'_>, project: &Slug) -> Result<(), Refusal> {
    channels::get(ctx.tx, project)?
        .map(|_| ())
        .ok_or_else(|| Refusal::NotFound {
            what: format!("channel `{project}`, the project's channel"),
            fix: format!(
                "commons channel-create --id {project} --title <title> --project {project}"
            ),
        })
}

/// What an identity is born with, per kind: its project, its manager and its grant rows.
type BornWith = (Option<Slug>, Option<AgentId>, Vec<(Slug, Grant)>);

/// A manager or member: of a project with a channel, under the chief, with the kind's defaults.
fn project_identity(
    ctx: &Ctx<'_>,
    kind: Kind,
    project: Option<&Slug>,
) -> Result<BornWith, Refusal> {
    let project = project.ok_or_else(|| {
        bad(
            format!("a {kind} belongs to a project"),
            "add --project <slug>",
        )
    })?;
    project_channel(ctx, project)?;
    if kind == Kind::Manager {
        if let Some(m) = agents::live_manager_of(ctx.tx, project)? {
            return Err(bad(
                format!(
                    "project `{project}` already has a live manager, @{}",
                    m.handle.as_str()
                ),
                format!(
                    "retire it first: commons identity-retire --handle {}",
                    m.handle.as_str()
                ),
            ));
        }
    }
    let chief = agents::live_of_kind(ctx.tx, Kind::Chief)?.ok_or_else(|| Refusal::NotFound {
        what: "a live chief".into(),
        fix: "the owner issues one: commons identity-issue --kind chief".into(),
    })?;
    let grants = kinds::default_grants(kind)
        .iter()
        .map(|g| (project.clone(), *g))
        .collect();
    Ok((Some(project.clone()), Some(chief.id), grants))
}

/// A session: only the owner issues it, with the grants it names, each within the kind's ceiling.
fn session_identity(ctx: &Ctx<'_>, grants_in: &[GrantSpec]) -> Result<BornWith, Refusal> {
    let mut grants = Vec::new();
    for spec in grants_in {
        project_channel(ctx, &spec.channel)?;
        if !kinds::ceiling(Kind::Session).contains(&spec.grant) {
            return Err(bad(
                format!(
                    "a session may hold only read, post and claim, not `{}`",
                    spec.grant
                ),
                "grant one of those",
            ));
        }
        grants.push((spec.channel.clone(), spec.grant));
    }
    Ok((None, Some(ctx.who.id), grants))
}

pub fn issue(ctx: &mut Ctx<'_>, i: &IdentityIssueIn) -> Result<Value, Refusal> {
    let caller = ctx.who.kind;
    if !matches!(caller, Kind::Chief | Kind::Owner) {
        return Err(not_allowed(
            ctx,
            "issue identities",
            "ask @sage, or request a worker: commons identity-request",
        ));
    }
    let (project, manager, grants_in) = match i.kind {
        Kind::Owner => {
            return Err(bad(
                "the owner is created once, by `commons init`",
                "run commons init on the box",
            ))
        }
        Kind::Worker | Kind::Reviewer => {
            return Err(bad(
                format!("a {} is requested by its manager, not issued", i.kind),
                "commons identity-request --kind worker --harness <h> --model <m>",
            ))
        }
        Kind::Chief => {
            if caller != Kind::Owner {
                return Err(not_allowed(
                    ctx,
                    "issue the chief",
                    "only the owner issues the chief",
                ));
            }
            (None, None, Vec::new())
        }
        Kind::Manager | Kind::Member => project_identity(ctx, i.kind, i.project.as_ref())?,
        Kind::Session => {
            if caller != Kind::Owner {
                return Err(not_allowed(
                    ctx,
                    "issue a session",
                    "only the owner issues sessions, through his launcher",
                ));
            }
            session_identity(ctx, &i.grants)?
        }
        Kind::Bot => {
            super::bot::born_with(i)?;
            (None, Some(ctx.who.id), Vec::new())
        }
    };
    let named = super::bot::named(i)?;
    let spec = Spec {
        kind: i.kind,
        chosen: i.handle.clone(),
        project,
        manager,
        runtime: runtime(i.kind, &i.harness, i.model.as_ref())?,
        limits: Limits {
            max_claims: i.max_claims,
            crew_limit: i.crew_limit,
        },
        grants: grants_in,
        created_by: Some(ctx.who.id),
        named,
    };
    let (who, secret) = mint(ctx.tx, ctx.pool, ctx.random, ctx.now, spec)?;
    reply(ctx, &who, secret)
}

pub fn request(ctx: &mut Ctx<'_>, i: &IdentityRequestIn) -> Result<Value, Refusal> {
    if !matches!(ctx.who.kind, Kind::Manager | Kind::Session | Kind::Owner) {
        return Err(not_allowed(
            ctx,
            "request crew",
            "ask your manager, or @sage",
        ));
    }
    if !matches!(i.kind, Kind::Worker | Kind::Reviewer) {
        return Err(bad(
            "only a worker or a reviewer is requested",
            "use --kind worker or --kind reviewer",
        ));
    }
    let project = match (&ctx.who.project, &i.project) {
        (Some(own), Some(asked)) if own != asked => {
            return Err(not_allowed(
                ctx,
                "request crew for another project",
                "request for your own project",
            ))
        }
        (Some(own), _) => own.clone(),
        (None, Some(asked)) => asked.clone(),
        (None, None) => {
            return Err(bad(
                "a session or the owner names the project of its crew",
                "add --project <slug>",
            ))
        }
    };
    project_channel(ctx, &project)?;
    let live = agents::live_crew(ctx.tx, &ctx.who.id)?.len();
    if live >= ctx.who.limits.crew_limit as usize {
        return Err(Refusal::OverCrewLimit {
            handle: ctx.handle(),
            limit: ctx.who.limits.crew_limit,
        });
    }
    let spec = Spec {
        kind: i.kind,
        chosen: None,
        manager: Some(ctx.who.id),
        runtime: runtime(i.kind, &i.harness, Some(&i.model))?,
        // A worker, reviewer or bot never claims and has no crew: the contract fixes both at zero.
        limits: Limits {
            max_claims: 0,
            crew_limit: 0,
        },
        grants: kinds::default_grants(i.kind)
            .iter()
            .map(|g| (project.clone(), *g))
            .collect(),
        project: Some(project),
        created_by: Some(ctx.who.id),
        named: None,
    };
    let (who, secret) = mint(ctx.tx, ctx.pool, ctx.random, ctx.now, spec)?;
    reply(ctx, &who, secret)
}

fn live(ctx: &Ctx<'_>, handle: &Handle) -> Result<Identity, Refusal> {
    agents::live_by_handle(ctx.tx, handle)?.ok_or_else(|| Refusal::NotFound {
        what: format!("a live identity {handle}"),
        fix: "commons identity-list --state active".into(),
    })
}

/// Who may retire or re-token an identity: the chief or owner for any but the owner and the
/// chief; the owner for the chief; a manager or session for its own worker and reviewer crew.
fn may_retire(ctx: &Ctx<'_>, target: &Identity) -> bool {
    match target.kind {
        Kind::Owner => false,
        Kind::Chief => ctx.who.kind == Kind::Owner,
        Kind::Worker | Kind::Reviewer => {
            matches!(ctx.who.kind, Kind::Chief | Kind::Owner) || target.manager == Some(ctx.who.id)
        }
        _ => matches!(ctx.who.kind, Kind::Chief | Kind::Owner),
    }
}

/// The owner is never retired or re-tokened by a command: nothing is private from the owner, so
/// no command may end the identity that reads everything.
fn owner_is_permanent(target: &Identity, handle: &Handle) -> Result<(), Refusal> {
    if target.kind == Kind::Owner {
        return Err(Refusal::NotAllowed {
            handle: format!("@{}", handle.as_str()),
            what: "be retired or re-tokened: it is the owner".into(),
            fix: "no command ends the owner; to replace the owner's token, run `commons init` on a new data dir".into(),
        });
    }
    Ok(())
}

pub fn retire(ctx: &mut Ctx<'_>, i: &IdentityRetireIn) -> Result<Value, Refusal> {
    let target = live(ctx, &i.handle)?;
    owner_is_permanent(&target, &i.handle)?;
    if !may_retire(ctx, &target) {
        return Err(not_allowed(
            ctx,
            &format!("retire {}", i.handle),
            "ask @sage, or the manager that requested it",
        ));
    }
    if i.reason.is_empty() || i.reason.chars().count() > REASON_MAX {
        return Err(bad(
            format!("the reason must be 1 to {REASON_MAX} characters"),
            "state in a sentence why it ends",
        ));
    }
    let crew = agents::live_crew(ctx.tx, &target.id)?.len();
    let event = LifeEvent::Retire {
        at: ctx.now,
        by: ctx.who.id,
        reason: i.reason.clone(),
        live_crew: crew,
    };
    agents::apply(ctx.tx, &target.id, &event, None)?;
    ctx.effects.push(Effect::RemoveToken {
        handle: target.handle.clone(),
    });
    Ok(json!({"retired": i.handle, "id": target.id}))
}

pub fn reissue(ctx: &mut Ctx<'_>, i: &IdentityReissueIn) -> Result<Value, Refusal> {
    let target = live(ctx, &i.handle)?;
    owner_is_permanent(&target, &i.handle)?;
    if !may_retire(ctx, &target) {
        return Err(not_allowed(
            ctx,
            &format!("reissue the token of {}", i.handle),
            "ask @sage, or the manager that requested it",
        ));
    }
    let secret = token::mint();
    agents::apply(
        ctx.tx,
        &target.id,
        &LifeEvent::ReissueToken,
        Some(&token::hash(&secret)),
    )?;
    ctx.effects.push(Effect::WriteToken {
        handle: target.handle.clone(),
        token: secret,
    });
    Ok(json!({"reissued": i.handle}))
}

pub fn set_limits(ctx: &mut Ctx<'_>, i: &IdentitySetLimitsIn) -> Result<Value, Refusal> {
    let target = live(ctx, &i.handle)?;
    let allowed = match (ctx.who.kind, target.kind) {
        (Kind::Chief, Kind::Manager | Kind::Member)
        | (Kind::Owner, Kind::Chief | Kind::Session) => true,
        (_, Kind::Worker | Kind::Reviewer | Kind::Bot) => {
            return Err(bad(
                format!(
                    "{} is a {}, whose limits the contract fixes at zero",
                    i.handle, target.kind
                ),
                "request another identity instead",
            ))
        }
        _ => false,
    };
    if !allowed {
        return Err(not_allowed(
            ctx,
            &format!("change the limits of {}", i.handle),
            "the chief sets a manager's or member's, the owner the chief's and a session's",
        ));
    }
    let limits = Limits {
        max_claims: i.max_claims,
        crew_limit: i.crew_limit,
    };
    agents::set_limits(ctx.tx, &target.id, limits)?;
    let fresh = live(ctx, &i.handle)?;
    Ok(json!({"identity": view(ctx.tx, &fresh)?}))
}

pub fn show(ctx: &mut Ctx<'_>, i: &IdentityShowIn) -> Result<Value, Refusal> {
    let found =
        match Who::parse(&i.who).map_err(|e| bad(e, "give a handle such as noether, or an id"))? {
            Who::Id(id) => agents::get(ctx.tx, &id)?,
            Who::Handle(h) => match agents::live_by_handle(ctx.tx, &h)? {
                Some(w) => Some(w),
                None => agents::retired_holders(ctx.tx, &h)?.into_iter().next(),
            },
        };
    let who = found.ok_or_else(|| Refusal::NotFound {
        what: format!("identity `{}`", i.who),
        fix: "commons identity-list".into(),
    })?;
    let wiki = ctx
        .pool
        .get(&who.handle)
        .and_then(crate::identity::wiki::alfred_path);
    Ok(json!({
        "identity": view(ctx.tx, &who)?,
        "history": agents::history(ctx.tx, &who.id)?,
        "wiki": wiki,
    }))
}

pub fn list(ctx: &mut Ctx<'_>, i: &IdentityListIn) -> Result<Value, Refusal> {
    let manager = match &i.manager {
        Some(h) => Some(live(ctx, h)?.id),
        None => None,
    };
    let state = i.state.map(super::inputs::LifeFilter::as_str);
    let found = agents::list(ctx.tx, i.kind, i.project.as_ref(), manager.as_ref(), state)?;
    let mut rows = Vec::new();
    for who in &found {
        rows.push((who.id.to_string(), view(ctx.tx, who)?));
    }
    page(
        &Query {
            limit: i.limit,
            fields: &i.fields,
            after: i.after.as_ref().map(ToString::to_string),
        },
        "identities",
        &rows,
    )
}
