//! Requests to the chief (ADR-0045 increment 4): an identity with a project asks for a channel, a
//! grant or a higher crew limit as an operation, not free text. `request` files it in the project
//! channel and mentions the chief; `request-list` shows the chief what waits; `request-decide`
//! approves it (doing the work in the same transaction), rejects it or escalates it to Nelson.
//! The rules that choose between those are the chief's, in [`crate::policy`]; the machine they act
//! on is [`crate::request`].

use super::channels::{channel_create, grant};
use super::ctx::Ctx;
use super::identity::set_limits;
use super::inputs::{
    ChannelCreateIn, Decision, GrantIn, IdentitySetLimitsIn, RequestDecideIn, RequestIn,
    RequestListIn,
};
use super::list::{limit_of, page, Query};
use super::talk::{append_post, bounded};
use crate::access::CHIEF_CHANNEL;
use crate::identity::{kinds, Identity};
use crate::ids::{Grant, Kind, Slug};
use crate::limits::{LIST_MAX, PENDING_REQUESTS_PER_AGENT, REQUEST_REASON_BYTES, TITLE_BYTES};
use crate::refusal::Refusal;
use crate::request::{
    RequestDetail, RequestError, RequestEvent, RequestKind, RequestStatus, RequestView, Requester,
};
use crate::store::requests::{self, New, Stored};
use crate::store::tasks::{self, NewThread};
use crate::store::{agents, channels, grants, mentions};
use serde_json::{json, Value};

fn bad(cause: impl Into<String>, fix: impl Into<String>) -> Refusal {
    Refusal::BadRequest {
        cause: cause.into(),
        fix: fix.into(),
    }
}

/// The typed detail of an input: the fields its kind needs, and a refusal naming any other.
fn detail_of(i: &RequestIn) -> Result<RequestDetail, Refusal> {
    let extra = |what: &str| {
        bad(
            format!(
                "`{what}` does not belong to a `{}` request",
                kind_name(i.kind)
            ),
            format!(
                "leave it out: commons request --kind {} --reason <why> ...",
                kind_name(i.kind)
            ),
        )
    };
    let missing = |what: &str, example: &str| {
        bad(
            format!("a `{}` request needs {what}", kind_name(i.kind)),
            format!(
                "commons request --kind {} {example} --reason <why>",
                kind_name(i.kind)
            ),
        )
    };
    match i.kind {
        RequestKind::Channel => {
            if i.grant.is_some() || i.crew_limit.is_some() {
                return Err(extra("--grant or --crew-limit"));
            }
            let name = i
                .channel
                .clone()
                .ok_or_else(|| missing("--channel <new-slug>", "--channel <new-slug>"))?;
            Ok(RequestDetail::Channel { name })
        }
        RequestKind::Grant => {
            if i.crew_limit.is_some() {
                return Err(extra("--crew-limit"));
            }
            match (i.channel.clone(), i.grant) {
                (Some(channel), Some(grant)) => Ok(RequestDetail::Grant { channel, grant }),
                _ => Err(missing(
                    "--channel and --grant",
                    "--channel <c> --grant <g>",
                )),
            }
        }
        RequestKind::CrewLimit => {
            if i.channel.is_some() || i.grant.is_some() {
                return Err(extra("--channel or --grant"));
            }
            let limit = i
                .crew_limit
                .ok_or_else(|| missing("--crew-limit <n>", "--crew-limit <n>"))?;
            Ok(RequestDetail::CrewLimit { limit })
        }
        RequestKind::Other => {
            if i.channel.is_some() || i.grant.is_some() || i.crew_limit.is_some() {
                return Err(extra("--channel, --grant or --crew-limit"));
            }
            Ok(RequestDetail::Other)
        }
    }
}

fn kind_name(kind: RequestKind) -> &'static str {
    match kind {
        RequestKind::Channel => "channel",
        RequestKind::Grant => "grant",
        RequestKind::CrewLimit => "crew-limit",
        RequestKind::Other => "other",
    }
}

pub fn request(ctx: &mut Ctx<'_>, i: &RequestIn) -> Result<Value, Refusal> {
    let Some(project) = ctx.who.project.clone() else {
        return Err(Refusal::NotAllowed {
            handle: ctx.handle(),
            what: "file a request: it has no project, so there is no channel to file it in".into(),
            fix: "ask in a channel you can post in, or ask Nelson".into(),
        });
    };
    bounded("the reason", &i.reason, REQUEST_REASON_BYTES)?;
    let detail = detail_of(i)?;
    let chief = agents::live_of_kind(ctx.tx, Kind::Chief)?.ok_or_else(|| {
        bad(
            "no chief is live to answer a request",
            "ask the owner to issue one: commons identity-issue --kind chief",
        )
    })?;
    let channel = ctx.channel(&project, Grant::Post, true)?;
    if requests::pending_of(ctx.tx, &ctx.who.id)? >= PENDING_REQUESTS_PER_AGENT {
        return Err(bad(
            format!(
                "you already have {PENDING_REQUESTS_PER_AGENT} requests waiting, the most one identity may"
            ),
            "wait for an answer in their threads, or ask Nelson",
        ));
    }
    let title = format!("request: {}", detail.summary());
    bounded("the title", &title, TITLE_BYTES)?;
    let thread = tasks::insert_conversation(
        ctx.tx,
        &NewThread {
            channel: &channel.id,
            title: &title,
            author: &ctx.who.id,
            under: None,
        },
        ctx.now,
    )?;
    let id = requests::insert(
        ctx.tx,
        &New {
            requester: &ctx.who.id,
            channel: &channel.id,
            thread: thread.id,
            detail: &detail,
            reason: &i.reason,
        },
        ctx.now,
    )?;
    let body = format!(
        "@{} request #{id}: {}. Why: {}\nNothing changes until it is decided; the answer comes in this thread.",
        chief.handle.as_str(),
        detail.summary(),
        i.reason
    );
    append_post(ctx, &channel, thread.id, &body, None)?;
    Ok(json!({"request": id, "thread": thread.id, "channel": channel.id, "state": "pending"}))
}

/// The row as the chief reads it: the stored request with what the rules need to see.
fn view(ctx: &Ctx<'_>, s: &Stored) -> Result<RequestView, Refusal> {
    let who = agents::require(ctx.tx, &s.requester)?;
    let target = match s.detail.channel() {
        Some(c) => channels::get(ctx.tx, c)?,
        None => None,
    };
    let already_held = match &s.detail {
        RequestDetail::Grant { channel, grant } => grants::holds(ctx.tx, &who, channel, *grant)?,
        _ => false,
    };
    Ok(RequestView {
        id: s.id,
        thread: s.thread.0,
        channel: s.channel.clone(),
        requester: Requester {
            handle: who.handle.as_str().to_owned(),
            kind: who.kind,
            project: who.project.clone(),
            crew_limit: who.limits.crew_limit,
        },
        detail: s.detail.clone(),
        reason: s.reason.clone(),
        state: s.state.clone(),
        created_at: s.created_at,
        target_exists: target.is_some(),
        target_project: target.and_then(|c| c.project),
        already_held,
    })
}

pub fn request_list(ctx: &mut Ctx<'_>, i: &RequestListIn) -> Result<Value, Refusal> {
    if !crate::access::administers(ctx.who.kind) {
        return Err(Refusal::NotAllowed {
            handle: ctx.handle(),
            what: "list the requests waiting for the chief".into(),
            fix: "ask in your project channel: commons request --kind other --reason <why>".into(),
        });
    }
    let status = i.state.unwrap_or(RequestStatus::Pending);
    limit_of(i.limit)?;
    let found = requests::list(ctx.tx, status, i.after.unwrap_or(0), i64::from(LIST_MAX))?;
    let mut rows = Vec::new();
    for s in &found {
        rows.push((s.id.to_string(), serde_json::to_value(view(ctx, s)?)?));
    }
    let q = Query {
        limit: i.limit,
        fields: &i.fields,
        after: None,
    };
    let mut out = page(&q, "requests", &rows)?;
    out["next_after"] = out["next_after"]
        .as_str()
        .and_then(|s| s.parse::<i64>().ok())
        .map_or(Value::Null, Value::from);
    Ok(out)
}

/// Do what the request asks, as the decider. Each effect is an existing handler, so its refusals
/// (the ceiling of a kind, another project's channel) are the table's own.
fn effect(ctx: &mut Ctx<'_>, s: &Stored, who: &Identity) -> Result<String, Refusal> {
    match &s.detail {
        RequestDetail::Channel { name } => {
            let project = channel_project(who.handle.as_str(), who.project.clone())?;
            channel_create(
                ctx,
                &ChannelCreateIn {
                    id: name.clone(),
                    title: name.to_string(),
                    project: Some(project),
                    common: false,
                },
            )?;
            let mut given = Vec::new();
            for g in kinds::default_grants(who.kind) {
                grants::insert(ctx.tx, &who.id, name, *g)?;
                given.push(g.as_str());
            }
            Ok(format!(
                "created channel `{name}` under your project and gave you {}",
                given.join(", ")
            ))
        }
        RequestDetail::Grant { channel, grant: g } => {
            grant(
                ctx,
                &GrantIn {
                    handle: who.handle.clone(),
                    channel: channel.clone(),
                    grant: *g,
                },
            )?;
            Ok(format!("granted you `{g}` on `{channel}`"))
        }
        RequestDetail::CrewLimit { limit } if *limit > who.limits.crew_limit => {
            set_limits(
                ctx,
                &IdentitySetLimitsIn {
                    handle: who.handle.clone(),
                    max_claims: who.limits.max_claims,
                    crew_limit: *limit,
                },
            )?;
            Ok(format!("raised your crew limit to {limit}"))
        }
        RequestDetail::CrewLimit { limit } => Ok(format!(
            "your crew limit is already {}, which covers {limit}; nothing to change",
            who.limits.crew_limit
        )),
        RequestDetail::Other => Ok("noted; there is nothing for the board to change".to_owned()),
    }
}

/// The project a channel is created under: the requester's own. A requester without one has
/// nothing to create it under, so the refusal tells the decider to reject the request instead.
pub(super) fn channel_project(handle: &str, project: Option<Slug>) -> Result<Slug, Refusal> {
    project.ok_or_else(|| {
        bad(
            format!("{handle} has no project to create a channel under"),
            "reject the request",
        )
    })
}

fn machine_refusal(ctx: &Ctx<'_>, id: i64, e: &RequestError) -> Refusal {
    match e {
        RequestError::NotPending { state } => bad(
            format!("request #{id} is already {state}; a decided request does not change"),
            "to see what waits: commons request-list",
        ),
        RequestError::AlreadyEscalated => bad(
            format!("request #{id} is already with Nelson"),
            "wait for him: commons --as <owner> request-decide --request <n> --decision approve --rule owner",
        ),
        RequestError::EscalatedNeedsOwner => Refusal::NotAllowed {
            handle: ctx.handle(),
            what: format!("decide request #{id}, which was sent to Nelson"),
            fix: "the owner decides it: commons --as <owner> request-decide --request <n> --decision approve --rule owner".into(),
        },
        RequestError::NotADecider { kind } => Refusal::NotAllowed {
            handle: ctx.handle(),
            what: format!("decide a request as a {kind}"),
            fix: "only the owner and the chief decide".into(),
        },
    }
}

fn escalate_note(
    ctx: &mut Ctx<'_>,
    s: &Stored,
    who: &Identity,
    rule: &Slug,
) -> Result<(), Refusal> {
    let sage = Slug::new(CHIEF_CHANNEL).map_err(|e| bad(e.to_string(), "fix the channel name"))?;
    let channel = ctx.channel(&sage, Grant::Post, true).map_err(|_| {
        bad(
            format!("the chief's channel `{CHIEF_CHANNEL}` does not exist, so there is nowhere to ask Nelson"),
            format!("commons --as <owner> channel-create --id {CHIEF_CHANNEL} --title Sage"),
        )
    })?;
    let owner = agents::live_of_kind(ctx.tx, Kind::Owner)?;
    let owner_mention = owner.map_or(String::new(), |o| format!("@{} ", o.handle.as_str()));
    let title = format!(
        "needs Nelson: request #{} from @{}",
        s.id,
        who.handle.as_str()
    );
    bounded("the title", &title, TITLE_BYTES)?;
    let thread = tasks::insert_conversation(
        ctx.tx,
        &NewThread {
            channel: &channel.id,
            title: &title,
            author: &ctx.who.id,
            under: None,
        },
        ctx.now,
    )?;
    let body = format!(
        "{owner_mention}{} ({}) asks for {} (rule `{rule}` sent it to you). Why: {}\n\
Approve: commons --as {} request-decide --request {} --decision approve --rule owner\n\
Reject: commons --as {} request-decide --request {} --decision reject --rule owner --reason \"<why>\"",
        who.handle.as_str(),
        who.kind,
        s.detail.summary(),
        s.reason,
        owner_handle(ctx),
        s.id,
        owner_handle(ctx),
        s.id,
    );
    append_post(ctx, &channel, thread.id, &body, None)?;
    Ok(())
}

fn owner_handle(ctx: &Ctx<'_>) -> String {
    agents::live_of_kind(ctx.tx, Kind::Owner)
        .ok()
        .flatten()
        .map_or_else(|| "<owner>".to_owned(), |o| o.handle.as_str().to_owned())
}

pub fn request_decide(ctx: &mut Ctx<'_>, i: &RequestDecideIn) -> Result<Value, Refusal> {
    let stored = requests::get(ctx.tx, i.request)?.ok_or_else(|| Refusal::NotFound {
        what: format!("request {}", i.request),
        fix: "commons request-list".into(),
    })?;
    let requester = agents::require(ctx.tx, &stored.requester)?;
    if !requester.lifecycle.is_live() && i.decision != Decision::Reject {
        return Err(bad(
            format!("{} has been retired", requester.handle),
            "reject the request",
        ));
    }
    let by = ctx.who.kind;
    let event = match i.decision {
        Decision::Approve => RequestEvent::Approve {
            by,
            rule: i.rule.clone(),
            at: ctx.now,
        },
        Decision::Escalate => RequestEvent::Escalate,
        Decision::Reject => {
            let reason = i.reason.as_deref().unwrap_or_default();
            bounded("the reason", reason, REQUEST_REASON_BYTES)?;
            RequestEvent::Reject {
                by,
                rule: i.rule.clone(),
                reason: reason.to_owned(),
                at: ctx.now,
            }
        }
    };
    if i.decision == Decision::Escalate && by != Kind::Chief {
        return Err(Refusal::NotAllowed {
            handle: ctx.handle(),
            what: "escalate a request to Nelson".into(),
            fix: "only the chief escalates; the owner approves or rejects".into(),
        });
    }
    let state = requests::apply(ctx.tx, stored.id, &event)?
        .map_err(|e| machine_refusal(ctx, stored.id, &e))?;
    let channel = ctx.channel(&stored.channel, Grant::Post, true)?;
    let who = format!("@{}", requester.handle.as_str());
    let said = match i.decision {
        Decision::Approve => {
            let done = effect(ctx, &stored, &requester)?;
            format!("{who} approved by {by} under rule `{}`: {done}.", i.rule)
        }
        Decision::Reject => format!(
            "{who} rejected by {by} under rule `{}`: {}",
            i.rule,
            i.reason.as_deref().unwrap_or_default()
        ),
        Decision::Escalate => {
            escalate_note(ctx, &stored, &requester, &i.rule)?;
            format!(
                "{who} this is not mine to decide (rule `{}`); I asked Nelson in #{CHIEF_CHANNEL}.",
                i.rule
            )
        }
    };
    append_post(ctx, &channel, stored.thread, &said, None)?;
    if ctx.who.kind == Kind::Chief {
        for id in mentions::unread_in_thread(ctx.tx, &ctx.who.id, stored.thread)? {
            mentions::apply(ctx.tx, id, &ctx.who.id)?;
        }
    }
    Ok(json!({"request": stored.id, "state": state, "rule": i.rule, "thread": stored.thread}))
}
