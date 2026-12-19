//! Conversation: threads, posts, mentions, the timeline and the inbox.

use super::ctx::Ctx;
use super::inputs::{
    InboxIn, MarkReadIn, PostIn, StartThreadIn, ThreadReopenIn, ThreadResolveIn, TimelineIn,
    UnreadCountIn,
};
use super::list::{page, Query};
use crate::conversation::{ConversationEvent, ConversationState};
use crate::ids::{AgentId, Grant, Kind, Slug, ThreadId};
use crate::limits::{BODY_BYTES, LIST_MAX, TITLE_BYTES};
use crate::mention::{self, Token};
use crate::refusal::Refusal;
use crate::store::channels::Channel;
use crate::store::conversations;
use crate::store::mentions::Mark;
use crate::store::messages;
use crate::store::tasks::{self, NewThread, Thread};
use crate::store::{agents, grants, mentions};
use serde_json::{json, Value};

/// Refuse an empty text and one over `limit` bytes, with its cause and fix.
pub(super) fn bounded(what: &'static str, text: &str, limit: usize) -> Result<(), Refusal> {
    if text.trim().is_empty() {
        return Err(Refusal::BadRequest {
            cause: format!("{what} is empty"),
            fix: format!("give {what} some text"),
        });
    }
    if text.len() > limit {
        return Err(Refusal::TooLarge {
            what,
            bytes: text.len(),
            limit,
        });
    }
    Ok(())
}

/// Resolve each `@token` of a body to an identity, once, when the message is written (ADR-0047
/// "Mentions"). The body keeps the typed text; the mention row keeps the id.
pub(super) fn resolve(
    ctx: &Ctx<'_>,
    channel: &Channel,
    thread: ThreadId,
    body: &str,
) -> Result<Vec<AgentId>, Refusal> {
    let mut targets: Vec<AgentId> = Vec::new();
    for token in mention::tokens(body) {
        let target = resolve_token(ctx, channel, thread, &token)?;
        if target.kind == Kind::Owner && !matches!(ctx.who.kind, Kind::Chief | Kind::Owner) {
            return Err(Refusal::OnlyChiefMessagesNelson);
        }
        if !targets.contains(&target.id) {
            targets.push(target.id);
        }
    }
    Ok(targets)
}

fn resolve_token(
    ctx: &Ctx<'_>,
    channel: &Channel,
    thread: ThreadId,
    token: &Token,
) -> Result<crate::identity::Identity, Refusal> {
    let handle = match token {
        Token::Manager(project) => {
            return agents::live_manager_of(ctx.tx, project)?.ok_or_else(|| {
                Refusal::NoLiveManager {
                    project: project.to_string(),
                }
            })
        }
        Token::Handle(h) => h,
    };
    // 2. someone posted under this handle in this thread: that identity, or its first live manager.
    if let Some(id) = messages::posters_under(ctx.tx, thread, handle.as_str())?.first() {
        return agents::first_live_above(ctx.tx, id);
    }
    // 3. the live identity with that handle, if it may read the channel.
    if let Some(who) = agents::live_by_handle(ctx.tx, handle)? {
        if grants::holds(ctx.tx, &who, &channel.id, Grant::Read)? {
            return Ok(who);
        }
    }
    // 4. the most recent retired identity with that handle that held a grant on the channel.
    for old in agents::retired_holders(ctx.tx, handle)? {
        if grants::ever_held(ctx.tx, &old.id, &channel.id)? {
            return agents::first_live_above(ctx.tx, &old.id);
        }
    }
    Err(Refusal::UnknownHandle {
        token: handle.as_str().to_owned(),
        channel: channel.id.to_string(),
    })
}

/// Append a post to a thread with its mentions.
pub(super) fn append_post(
    ctx: &Ctx<'_>,
    channel: &Channel,
    thread: ThreadId,
    body: &str,
    reply_to: Option<i64>,
) -> Result<i64, Refusal> {
    let targets = resolve(ctx, channel, thread, body)?;
    messages::append_post(
        ctx.tx,
        thread,
        &ctx.who.id,
        body,
        reply_to,
        &targets,
        ctx.now,
    )
}

fn under_in(ctx: &Ctx<'_>, channel: &Slug, under: Option<ThreadId>) -> Result<(), Refusal> {
    let Some(parent) = under else { return Ok(()) };
    let row = tasks::get(ctx.tx, parent)?;
    match row {
        Some(p) if &p.channel == channel && p.task.is_none() => Ok(()),
        _ => Err(Refusal::BadRequest {
            cause: format!("{parent} is not a conversation in channel `{channel}`"),
            fix: format!("file it under a plan, goal or milestone conversation of `{channel}`: commons start-thread --channel {channel} --title <t>"),
        }),
    }
}

/// What every read of a thread shows about its resolution: `status` is `"open"` or `"resolved"`,
/// and when it is resolved `resolved_by` (a handle) and `resolved_at` (ms) name who and when. No
/// read ever hides a resolved thread on its own.
pub(super) fn status(ctx: &Ctx<'_>, t: &Thread) -> Value {
    match t.conversation.resolved() {
        None => json!({"status": "open", "resolved_by": Value::Null, "resolved_at": Value::Null}),
        Some((by, at)) => json!({
            "status": "resolved",
            "resolved_by": ctx.name(by),
            "resolved_at": at.0,
        }),
    }
}

/// A read's document with the thread's resolution fields folded in.
pub(super) fn with_status(mut doc: Value, ctx: &Ctx<'_>, t: &Thread) -> Value {
    for (k, v) in status(ctx, t).as_object().expect("status is an object") {
        doc[k.as_str()] = v.clone();
    }
    doc
}

pub fn start_thread(ctx: &mut Ctx<'_>, i: &StartThreadIn) -> Result<Value, Refusal> {
    let channel = ctx.channel(&i.channel, Grant::Post, true)?;
    bounded("the title", &i.title, TITLE_BYTES)?;
    under_in(ctx, &i.channel, i.under)?;
    let new = NewThread {
        channel: &i.channel,
        title: &i.title,
        author: &ctx.who.id,
        under: i.under,
    };
    let row = tasks::insert_conversation(ctx.tx, &new, ctx.now)?;
    if let Some(body) = i.body.as_deref().filter(|b| !b.is_empty()) {
        bounded("the body", body, BODY_BYTES)?;
        append_post(ctx, &channel, row.id, body, None)?;
    }
    Ok(json!({"thread": row.id, "channel": row.channel, "title": row.title}))
}

pub fn thread_resolve(ctx: &mut Ctx<'_>, i: &ThreadResolveIn) -> Result<Value, Refusal> {
    let (row, _) = ctx.thread(i.thread, Grant::Post, true)?;
    let (_, to) = conversations::apply(
        ctx.tx,
        row.id,
        &ConversationEvent::Resolve { by: ctx.who.id },
        ctx.now,
    )?;
    Ok(with_status(
        json!({"thread": row.id}),
        ctx,
        &with_conversation(row, to),
    ))
}

pub fn thread_reopen(ctx: &mut Ctx<'_>, i: &ThreadReopenIn) -> Result<Value, Refusal> {
    let (row, _) = ctx.thread(i.thread, Grant::Post, true)?;
    let (_, to) = conversations::apply(
        ctx.tx,
        row.id,
        &ConversationEvent::Reopen { by: ctx.who.id },
        ctx.now,
    )?;
    Ok(with_status(
        json!({"thread": row.id}),
        ctx,
        &with_conversation(row, to),
    ))
}

/// The row as it now reads, so the reply carries the state that was committed.
fn with_conversation(mut row: Thread, to: ConversationState) -> Thread {
    row.conversation = to;
    row
}

pub fn post(ctx: &mut Ctx<'_>, i: &PostIn) -> Result<Value, Refusal> {
    let (row, channel) = ctx.thread(i.thread, Grant::Post, true)?;
    bounded("the body", &i.body, BODY_BYTES)?;
    // A reply to a resolved conversation reopens it in this transaction: the `reopened` event
    // message is appended just before the reply, or the whole post rolls back.
    if let ConversationState::Resolved { .. } = row.conversation {
        conversations::apply(
            ctx.tx,
            row.id,
            &ConversationEvent::Reopen { by: ctx.who.id },
            ctx.now,
        )?;
    }
    let seq = append_post(ctx, &channel, row.id, &i.body, i.reply_to)?;
    Ok(json!({"thread": row.id, "seq": seq}))
}

pub fn timeline(ctx: &mut Ctx<'_>, i: &TimelineIn) -> Result<Value, Refusal> {
    if i.seq.is_some() && (i.tail.is_some() || i.after.is_some()) {
        return Err(Refusal::BadRequest {
            cause: "--seq cannot be combined with --tail or --after".into(),
            fix: "pass only one of --seq, --tail, or --after".into(),
        });
    }
    if i.tail.is_some() && i.after.is_some() {
        return Err(Refusal::BadRequest {
            cause: "--tail and --after ask for opposite windows".into(),
            fix: "pass --tail <n> for the last messages, or --after <seq> to page forward".into(),
        });
    }
    let (row, _) = ctx.thread(i.thread, Grant::Read, false)?;
    let (mut rows, limit, clear_next) = if let Some(seq) = i.seq {
        if seq <= 0 {
            return Err(Refusal::BadRequest {
                cause: format!("seq {seq} is not a positive message seq"),
                fix: format!("pick a seq from: commons timeline --thread {}", row.id),
            });
        }
        (messages::read_seq(ctx.tx, row.id, seq)?, i.limit, false)
    } else if let Some(tail) = i.tail {
        let cap = super::list::limit_of(Some(u32::try_from(tail).unwrap_or(u32::MAX)))?;
        let cap_u32 = u32::try_from(cap).unwrap_or(LIST_MAX);
        (
            messages::read_tail(ctx.tx, row.id, cap)?,
            Some(i.limit.map_or(cap_u32, |l| l.min(cap_u32))),
            true,
        )
    } else {
        (
            messages::timeline(ctx.tx, row.id, i.after.unwrap_or(0))?,
            i.limit,
            false,
        )
    };
    let notes = super::reactions::Notes::load(ctx, row.id, i.history)?;
    for (_, m) in &mut rows {
        notes.apply(m);
    }
    let q = Query {
        limit,
        fields: &i.fields,
        after: None,
    };
    let mut out = page(&q, "messages", &rows)?;
    out["votes"] = notes.thread();
    out["next_after"] = if clear_next {
        out.as_object_mut().and_then(|obj| obj.remove("more"));
        Value::Null
    } else {
        numeric(&out["next_after"])
    };
    out["thread"] = json!(row.id);
    out["channel"] = json!(row.channel);
    out["title"] = json!(row.title);
    out["kind"] = json!(if row.task.is_some() {
        "task"
    } else {
        "conversation"
    });
    out = with_status(out, ctx, &row);
    out["state"] = json!(row.task);
    Ok(out)
}

pub fn inbox(ctx: &mut Ctx<'_>, i: &InboxIn) -> Result<Value, Refusal> {
    if i.all && i.unread_only {
        return Err(Refusal::BadRequest {
            cause: "--all and --unread-only ask for opposite things".into(),
            fix: "pass one: commons inbox --all, or commons inbox (unread only)".into(),
        });
    }
    let rows = mentions::list(ctx.tx, &ctx.who.id, i.all, i.after, LIST_MAX as usize + 1)?;
    let q = Query {
        limit: i.limit,
        fields: &i.fields,
        after: None,
    };
    let mut out = page(&q, if i.all { "mentions" } else { "unread" }, &rows)?;
    out["next_after"] = numeric(&out["next_after"]);
    Ok(out)
}

pub fn unread_count(ctx: &mut Ctx<'_>, _i: &UnreadCountIn) -> Result<Value, Refusal> {
    let (mention, reaction) = mentions::unread_by_kind(ctx.tx, &ctx.who.id)?;
    Ok(json!({"unread": mention + reaction, "mention": mention, "reaction": reaction}))
}

pub fn mark_read(ctx: &mut Ctx<'_>, i: &MarkReadIn) -> Result<Value, Refusal> {
    let which = match (i.mention, i.upto, i.all) {
        (Some(id), None, false) => Mark::One(id),
        (None, Some(seq), false) => Mark::Upto(seq),
        (None, None, true) => Mark::All,
        _ => {
            return Err(Refusal::BadRequest {
                cause: "mark-read needs exactly one of --mention, --upto and --all".into(),
                fix: "commons mark-read --all, or --mention <id>, or --upto <seq>".into(),
            })
        }
    };
    let marked = mentions::mark(ctx.tx, &ctx.who.id, which)?;
    Ok(json!({"marked": marked, "unread": mentions::unread_count(ctx.tx, &ctx.who.id)?}))
}

/// The cursor of a list keyed by a number (a message `seq`, a mention id) is a number.
fn numeric(cursor: &Value) -> Value {
    cursor
        .as_str()
        .and_then(|s| s.parse::<i64>().ok())
        .map_or(Value::Null, Value::from)
}
