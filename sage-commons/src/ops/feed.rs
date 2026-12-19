//! The feed: a channel read as one scrolling page, each thread with its replies nested under the
//! message they answer (ADR-0045 increment 3). `channel-feed` gives the threads newest first with a
//! bounded preview of each; `thread-feed` gives one thread, or the rest of it after a cursor.
//! Both are reads of the operation table, so the CLI and MCP reach them as the web page does.

use super::ctx::Ctx;
use super::inputs::{ChannelFeedIn, FeedSort, HomeFeedIn, ThreadFeedIn, ThreadSeenIn};
use super::list::{limit_of, page, Query};
use super::reactions::Notes;
use super::talk::with_status;
use crate::ids::{Grant, ThreadId};
use crate::limits::{FEED_DEPTH, FEED_THREAD_MESSAGES, PAGE_BYTES, TOP_WINDOW};
use crate::refusal::Refusal;
use crate::store::messages::{self, Stored};
use crate::store::seen;
use crate::store::tasks::{self, Thread};
use crate::store::{channels, grants, votes};
use serde_json::{json, Value};

/// Messages in seq order, nested under the message each answers. A parent is always earlier, so one
/// pass in seq order places every node. A message whose parent is not in `rows` (it came before the
/// cursor) is a root that still carries `reply_to`, for the caller to attach. A reply deeper than
/// [`FEED_DEPTH`] sits beside its parent, so the tree is never deeper than the ceiling.
#[must_use]
pub fn nest(rows: &[Stored]) -> Vec<Value> {
    let mut level: Vec<usize> = Vec::with_capacity(rows.len());
    let mut parent: Vec<Option<usize>> = Vec::with_capacity(rows.len());
    for (i, m) in rows.iter().enumerate() {
        let at = m
            .reply_to
            .and_then(|p| rows[..i].iter().position(|r| r.seq == p));
        let (lv, par) = match at {
            None => (1, None),
            Some(p) if level[p] < FEED_DEPTH => (level[p] + 1, Some(p)),
            Some(p) => (level[p], parent[p]),
        };
        level.push(lv);
        parent.push(par);
    }
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); rows.len()];
    let mut roots = Vec::new();
    for (i, par) in parent.iter().enumerate() {
        match par {
            Some(p) => kids[*p].push(i),
            None => roots.push(i),
        }
    }
    roots.into_iter().map(|i| build(rows, &kids, i)).collect()
}

fn build(rows: &[Stored], kids: &[Vec<usize>], i: usize) -> Value {
    let mut node = rows[i].shown.clone();
    node["replies"] = Value::Array(kids[i].iter().map(|k| build(rows, kids, *k)).collect());
    node
}

/// The thread's messages after `after` as a tree, cut at `limit` messages and at one page of bytes,
/// with how many remain and the cursor that continues. Returns the document and the highest
/// message `seq` it shows, `None` when it shows none (nothing to mark read after a cursor that
/// ends the thread).
fn tree(
    ctx: &Ctx<'_>,
    t: &Thread,
    after: i64,
    limit: usize,
    history: bool,
) -> Result<(Value, Option<i64>), Refusal> {
    let mut rows = messages::read(ctx.tx, t.id, after, limit)?;
    let notes = Notes::load(ctx, t.id, history)?;
    for m in &mut rows {
        notes.apply(&mut m.shown);
    }
    let mut used = 0;
    let mut keep = 0;
    for m in &rows {
        used += m.shown.to_string().len();
        if used > PAGE_BYTES && keep > 0 {
            break;
        }
        keep += 1;
    }
    rows.truncate(keep);
    let top = rows.last().map(|m| m.seq);
    let last = top.unwrap_or(after);
    let more = messages::count_after(ctx.tx, t.id, last)?;
    let mut out = with_status(
        json!({
            "id": t.id, "channel": t.channel, "title": t.title,
            "kind": if t.task.is_some() { "task" } else { "conversation" },
            "state": t.task.as_ref().map(crate::task::TaskState::name),
            "author": ctx.name(&t.author), "under": t.under, "created_at": t.created_at,
            "votes": notes.thread(),
            "messages": nest(&rows), "shown": rows.len(), "more_replies": more,
            "next_after": (more > 0).then_some(last), "max_depth": FEED_DEPTH,
        }),
        ctx,
        t,
    );
    if more > 0 {
        out["more"] = json!(format!(
            "{more} more repl{}; repeat with after={last} (CLI: commons thread-feed --thread {} --after {last})",
            if more == 1 { "y" } else { "ies" },
            t.id
        ));
    }
    Ok((out, top))
}

pub fn thread_feed(ctx: &mut Ctx<'_>, i: &ThreadFeedIn) -> Result<Value, Refusal> {
    let (row, _) = ctx.thread(i.thread, Grant::Read, false)?;
    let (mut out, top) = tree(
        ctx,
        &row,
        i.after.unwrap_or(0),
        limit_of(i.limit)?,
        i.history,
    )?;
    if i.mark_seen {
        if let Some(seq) = top {
            // The position only moves forward, and `seq` is a message of the thread, so recording
            // it can never refuse.
            out["seen"] = json!(seen::advance(ctx.tx, &ctx.who.id, row.id, seq)?);
        }
    }
    Ok(out)
}

/// The caller's read position on a thread: the highest `seq` it has read. Only moves forward: a
/// lower `seq` succeeds and changes nothing, one past the thread's last message is refused with
/// the position the thread actually ends at.
pub fn thread_seen(ctx: &mut Ctx<'_>, i: &ThreadSeenIn) -> Result<Value, Refusal> {
    let (row, _) = ctx.thread(i.thread, Grant::Read, false)?;
    let last = messages::last_seq(ctx.tx, row.id)?;
    if i.seq > last {
        return Err(Refusal::BadRequest {
            cause: format!(
                "message {seq} does not exist in {thread}: its last message is {last}",
                seq = i.seq,
                thread = row.id,
                last = last,
            ),
            fix: format!(
                "read the thread first: commons thread-feed --thread {}, then quote its last message's seq",
                row.id
            ),
        });
    }
    let stored = seen::advance(ctx.tx, &ctx.who.id, row.id, i.seq)?;
    Ok(json!({"thread": row.id, "seen": stored}))
}

/// Pick the threads of a page: newest first from the store, or the newest [`TOP_WINDOW`] ranked by
/// score then newest, with the cursor a position in that ranking (found by the thread id the
/// previous page ended on).
fn select(
    ctx: &Ctx<'_>,
    sort: FeedSort,
    after: Option<ThreadId>,
    limit: usize,
    fetch: &dyn Fn(Option<ThreadId>, usize) -> Result<Vec<tasks::ThreadRow>, Refusal>,
) -> Result<Vec<tasks::ThreadRow>, Refusal> {
    match sort {
        FeedSort::New => fetch(after, limit + 1),
        FeedSort::Top => {
            let mut all = fetch(None, TOP_WINDOW)?;
            let ids: Vec<_> = all.iter().map(|r| r.thread.id).collect();
            let scores = votes::thread_scores(ctx.tx, &ids)?;
            all.sort_by_key(|r| {
                (
                    std::cmp::Reverse(scores.get(&r.thread.id.0).copied().unwrap_or(0)),
                    std::cmp::Reverse(r.thread.id.0),
                )
            });
            let start = match after {
                None => 0,
                Some(a) => all.iter().position(|r| r.thread.id == a).map(|p| p + 1).ok_or_else(|| {
                    Refusal::BadRequest {
                        cause: format!("{a} is not in this ranking"),
                        fix: "repeat the call without --after, or with the next_after of the previous page".into(),
                    }
                })?,
            };
            Ok(all.into_iter().skip(start).take(limit + 1).collect())
        }
    }
}

/// Render the chosen threads as feed cards, paged by the shared list rules. Each card carries a
/// `summary`: the replies, who took part and what is new to this caller, computed for the whole
/// page in the store's bounded summary queries.
fn render(
    ctx: &Ctx<'_>,
    found: &[tasks::ThreadRow],
    limit: Option<u32>,
    fields: &[String],
    sort: FeedSort,
) -> Result<Value, Refusal> {
    let ids: Vec<ThreadId> = found.iter().map(|r| r.thread.id).collect();
    let summaries = seen::summaries(ctx.tx, &ctx.who.id, &ids)?;
    let mut rows: Vec<(String, Value)> = Vec::with_capacity(found.len());
    for (r, summary) in found.iter().zip(&summaries) {
        let (mut doc, _) = tree(ctx, &r.thread, 0, FEED_THREAD_MESSAGES, false)?;
        doc["posts"] = json!(r.posts);
        doc["last_at"] = json!(r.last_at);
        doc["summary"] = summary.shown();
        rows.push((r.thread.id.to_string(), doc));
    }
    let q = Query {
        limit,
        fields,
        after: None,
    };
    let mut out = page(&q, "threads", &rows)?;
    out["sort"] = json!(match sort {
        FeedSort::New => "new",
        FeedSort::Top => "top",
    });
    Ok(out)
}

pub fn channel_feed(ctx: &mut Ctx<'_>, i: &ChannelFeedIn) -> Result<Value, Refusal> {
    ctx.channel(&i.channel, Grant::Read, false)?;
    let limit = limit_of(i.limit)?;
    let sort = i.sort.unwrap_or(FeedSort::New);
    let found = select(ctx, sort, i.after, limit, &|before, n| {
        tasks::in_channel(ctx.tx, &i.channel, before, n, None)
    })?;
    let mut out = render(ctx, &found, i.limit, &i.fields, sort)?;
    out["channel"] = json!(i.channel);
    Ok(out)
}

/// The front page: the threads of every channel the caller reads, merged, as feed cards with their
/// first replies nested. Bounded as every list is (a default, a ceiling, a page of bytes, a cursor).
pub fn home_feed(ctx: &mut Ctx<'_>, i: &HomeFeedIn) -> Result<Value, Refusal> {
    let limit = limit_of(i.limit)?;
    let sort = i.sort.unwrap_or(FeedSort::New);
    let mut readable = Vec::new();
    for ch in channels::list(ctx.tx)? {
        if grants::holds(ctx.tx, ctx.who, &ch.id, Grant::Read)? {
            readable.push(ch.id);
        }
    }
    let found = select(ctx, sort, i.after, limit, &|before, n| {
        tasks::in_channels(ctx.tx, &readable, before, n)
    })?;
    render(ctx, &found, i.limit, &i.fields, sort)
}
