//! Tasks: create, ready, claim, renew, release, complete, accept, send back, cancel.

use super::ctx::Ctx;
use super::inputs::{
    CancelIn, ClaimIn, CompleteIn, CreateTaskIn, ReadyIn, ReleaseIn, RenewIn, ReviewIn, SendBackIn,
    TaskSweepIn,
};
use super::list::{page, Query};
use super::talk::{bounded, resolve};
use crate::ids::{AgentId, Epoch, Grant, Handle, Kind, Millis, ThreadId};
use crate::limits::{BODY_BYTES, TITLE_BYTES};
use crate::refusal::Refusal;
use crate::store::channels::Channel;
use crate::store::messages;
use crate::store::tasks::{self, Annot, NewThread, Thread};
use crate::store::{agents, grants};
use crate::task::{TaskEvent, TaskState};
use serde_json::{json, Value};

/// A lease is 60 s to 24 h, borrowed from the reference design's `LeaseSeconds`. Provisional
/// (ADR-0045 bounds): replace with a measured range of real claim durations after a month of use.
const LEASE_MIN_SECS: u64 = 60;
const LEASE_MAX_SECS: u64 = 24 * 60 * 60;

fn lease(secs: u64) -> Result<Millis, Refusal> {
    if (LEASE_MIN_SECS..=LEASE_MAX_SECS).contains(&secs) {
        let ms = i64::try_from(secs * 1000).unwrap_or(i64::MAX);
        Ok(Millis(ms))
    } else {
        Err(Refusal::LeaseOutOfRange {
            secs,
            min: LEASE_MIN_SECS,
            max: LEASE_MAX_SECS,
        })
    }
}

fn task_of(
    ctx: &Ctx<'_>,
    id: ThreadId,
    grant: Grant,
) -> Result<(Thread, TaskState, Channel), Refusal> {
    let (row, channel) = ctx.thread(id, grant, true)?;
    let state = row.task.ok_or(Refusal::NotATask { thread: id })?;
    Ok((row, state, channel))
}

fn no_note<'a>(ctx: &Ctx<'_>) -> Annot<'a> {
    Annot {
        by: ctx.who.id,
        note: None,
        mentions: &[],
    }
}

/// A timeline `Event` message authored by the caller.
fn event_message(
    ctx: &Ctx<'_>,
    thread: ThreadId,
    body: &str,
    event: &Value,
) -> Result<i64, Refusal> {
    messages::append(ctx.tx, thread, &ctx.who.id, body, Some(event), &[], ctx.now)
}

pub fn create_task(ctx: &mut Ctx<'_>, i: &CreateTaskIn) -> Result<Value, Refusal> {
    let channel = ctx.channel(&i.channel, Grant::Post, true)?;
    bounded("the title", &i.title, TITLE_BYTES)?;
    for dep in &i.depends_on {
        // A dependency in a channel the caller cannot read does not exist for them.
        let readable = tasks::get(ctx.tx, *dep)?.is_some_and(|t| {
            grants::holds(ctx.tx, ctx.who, &t.channel, Grant::Read).unwrap_or(false)
        });
        if !readable {
            return Err(Refusal::UnknownDependency { id: *dep });
        }
    }
    if let Some(parent) = i.under {
        let ok =
            tasks::get(ctx.tx, parent)?.is_some_and(|p| p.channel == i.channel && p.task.is_none());
        if !ok {
            return Err(Refusal::BadRequest {
                cause: format!("{parent} is not a conversation in channel `{}`", i.channel),
                fix: format!(
                    "commons start-thread --channel {} --title <plan>",
                    i.channel
                ),
            });
        }
    }
    let new = NewThread {
        channel: &i.channel,
        title: &i.title,
        author: &ctx.who.id,
        under: i.under,
    };
    let (row, state) = tasks::insert_task(ctx.tx, &new, &i.depends_on, ctx.now)?;
    let birth = match &state {
        TaskState::Blocked { .. } => format!(
            "{} created this task, blocked on {}",
            ctx.handle(),
            tasks::waiting_on(ctx.tx, row.id)?
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => format!("{} created this task; it is ready", ctx.handle()),
    };
    let created = json!({"event": "created", "to": state});
    event_message(ctx, row.id, &birth, &created)?;
    if let Some(body) = i.body.as_deref().filter(|b| !b.is_empty()) {
        bounded("the body", body, BODY_BYTES)?;
        let targets = resolve(ctx, &channel, row.id, body)?;
        messages::append(ctx.tx, row.id, &ctx.who.id, body, None, &targets, ctx.now)?;
    }
    Ok(json!({"thread": row.id, "channel": row.channel, "state": state}))
}

pub fn ready(ctx: &mut Ctx<'_>, i: &ReadyIn) -> Result<Value, Refusal> {
    ctx.channel(&i.channel, Grant::Read, false)?;
    let rows: Vec<(String, Value)> = tasks::ready(ctx.tx, &i.channel, ctx.now)?
        .iter()
        .map(|t| {
            (
                t.id.to_string(),
                json!({"thread": t.id, "title": t.title, "author": ctx.name(&t.author)}),
            )
        })
        .collect();
    let mut out = page(
        &Query {
            limit: i.limit,
            fields: &i.fields,
            after: i.after.as_ref().map(ToString::to_string),
        },
        "ready",
        &rows,
    )?;
    out["channel"] = json!(i.channel);
    Ok(out)
}

pub fn claim(ctx: &mut Ctx<'_>, i: &ClaimIn) -> Result<Value, Refusal> {
    let (row, state, _) = task_of(ctx, i.thread, Grant::Claim)?;
    let length = lease(i.lease_secs)?;
    if matches!(state, TaskState::Blocked { .. }) {
        return Err(Refusal::NotReady {
            thread: row.id,
            waiting_on: tasks::waiting_on(ctx.tx, row.id)?,
        });
    }
    let event = TaskEvent::Claim {
        by: ctx.who.id,
        lease: length,
    };
    let (_, to) = tasks::apply(ctx.tx, row.id, &event, ctx.now, &no_note(ctx))?;
    // Counted in the same transaction as the claim: the limit holds however many claims race.
    let held: Vec<ThreadId> = tasks::live_claims(ctx.tx, &ctx.who.id, ctx.now)?
        .into_iter()
        .filter(|t| *t != row.id)
        .collect();
    if held.len() >= ctx.who.limits.max_claims as usize {
        return Err(Refusal::AtClaimLimit {
            limit: ctx.who.limits.max_claims,
            held,
        });
    }
    Ok(claim_result(row.id, &to))
}

fn claim_result(thread: ThreadId, state: &TaskState) -> Value {
    let claim = state.claim();
    json!({"thread": thread, "epoch": claim.map(|c| c.epoch), "until": claim.map(|c| c.until)})
}

pub fn renew(ctx: &mut Ctx<'_>, i: &RenewIn) -> Result<Value, Refusal> {
    let (row, ..) = task_of(ctx, i.thread, Grant::Claim)?;
    let event = TaskEvent::Renew {
        by: ctx.who.id,
        epoch: Epoch(i.epoch),
        lease: lease(i.lease_secs)?,
    };
    let (_, to) = tasks::apply(ctx.tx, row.id, &event, ctx.now, &no_note(ctx))?;
    Ok(claim_result(row.id, &to))
}

pub fn release(ctx: &mut Ctx<'_>, i: &ReleaseIn) -> Result<Value, Refusal> {
    let (row, ..) = task_of(ctx, i.thread, Grant::Claim)?;
    let event = TaskEvent::Release {
        by: ctx.who.id,
        epoch: Epoch(i.epoch),
    };
    tasks::apply(ctx.tx, row.id, &event, ctx.now, &no_note(ctx))?;
    Ok(json!({"thread": row.id, "state": "ready"}))
}

/// The reviewer a submit mentions: the one named, else the project's manager, else the chief.
fn reviewer(
    ctx: &Ctx<'_>,
    channel: &Channel,
    thread: ThreadId,
    named: Option<&Handle>,
) -> Result<AgentId, Refusal> {
    let submitter = ctx.who.id;
    let chosen = if let Some(h) = named {
        let text = format!("@{}", h.as_str());
        resolve(ctx, channel, thread, &text)?.into_iter().next()
    } else {
        let project = channel.project.as_ref();
        let manager = project
            .map(|p| agents::live_manager_of(ctx.tx, p))
            .transpose()?;
        manager.flatten().map(|m| m.id).filter(|m| *m != submitter)
    };
    match chosen {
        Some(id) if id == submitter => Err(Refusal::SelfReview { thread }),
        Some(id) => Ok(id),
        None => agents::live_of_kind(ctx.tx, Kind::Chief)?
            .map(|c| c.id)
            .ok_or_else(|| Refusal::BadRequest {
                cause: "nobody can review this: the channel's project has no live manager and there is no chief".into(),
                fix: "name a reviewer: commons complete --reviewer <handle>".into(),
            }),
    }
}

pub fn complete(ctx: &mut Ctx<'_>, i: &CompleteIn) -> Result<Value, Refusal> {
    let (row, _, channel) = task_of(ctx, i.thread, Grant::Claim)?;
    bounded("the note", &i.note, BODY_BYTES)?;
    let to_review = reviewer(ctx, &channel, row.id, i.reviewer.as_ref())?;
    let note = format!("{}; review requested of {}", i.note, ctx.name(&to_review));
    let annot = Annot {
        by: ctx.who.id,
        note: Some(&note),
        mentions: &[to_review],
    };
    tasks::apply(
        ctx.tx,
        row.id,
        &TaskEvent::Submit {
            by: ctx.who.id,
            epoch: Epoch(i.epoch),
        },
        ctx.now,
        &annot,
    )?;
    Ok(json!({"thread": row.id, "state": "review", "reviewer": ctx.name(&to_review)}))
}

pub fn accept(ctx: &mut Ctx<'_>, i: &ReviewIn) -> Result<Value, Refusal> {
    let (row, ..) = task_of(ctx, i.thread, Grant::Review)?;
    let event = TaskEvent::Accept {
        by: ctx.who.id,
        owner: ctx.who.kind == Kind::Owner,
    };
    tasks::apply(ctx.tx, row.id, &event, ctx.now, &no_note(ctx))?;
    Ok(json!({"thread": row.id, "state": "done"}))
}

pub fn send_back(ctx: &mut Ctx<'_>, i: &SendBackIn) -> Result<Value, Refusal> {
    let (row, ..) = task_of(ctx, i.thread, Grant::Review)?;
    bounded("the finding", &i.finding, BODY_BYTES)?;
    let event = TaskEvent::SendBack {
        by: ctx.who.id,
        owner: ctx.who.kind == Kind::Owner,
    };
    let annot = Annot {
        by: ctx.who.id,
        note: Some(&i.finding),
        mentions: &[],
    };
    tasks::apply(ctx.tx, row.id, &event, ctx.now, &annot)?;
    Ok(json!({"thread": row.id, "state": "ready"}))
}

pub fn cancel(ctx: &mut Ctx<'_>, i: &CancelIn) -> Result<Value, Refusal> {
    let (row, ..) = task_of(ctx, i.thread, Grant::Manage)?;
    bounded("the reason", &i.reason, BODY_BYTES)?;
    let open = tasks::open_dependents(ctx.tx, row.id)?;
    if !open.is_empty() {
        return Err(Refusal::HasOpenDependents {
            thread: row.id,
            dependents: open,
        });
    }
    let annot = Annot {
        by: ctx.who.id,
        note: Some(&i.reason),
        mentions: &[],
    };
    tasks::apply(
        ctx.tx,
        row.id,
        &TaskEvent::Cancel { by: ctx.who.id },
        ctx.now,
        &annot,
    )?;
    Ok(json!({"thread": row.id, "state": "cancelled"}))
}

pub fn task_sweep(ctx: &mut Ctx<'_>, _i: &TaskSweepIn) -> Result<Value, Refusal> {
    super::channels::require_admin(ctx, "sweep lapsed task leases")?;
    let swept = tasks::sweep_lapsed_leases(ctx.tx, ctx.now)?;
    Ok(json!({
        "count": swept.len(),
        "swept": swept,
    }))
}
