//! The web view's operations: `web-link` (sign-in code) and `thread-list` (what the channel page
//! shows). Both are ordinary table rows, so the CLI and MCP reach them too (CODE_STANDARD 4b).

use super::ctx::{Ctx, Effect};
use super::inputs::{StatusFilter, ThreadListIn, WebLinkIn};
use super::list::{page, Query};
use super::talk::with_status;
use crate::ids::Grant;
use crate::limits::{LIST_MAX, WEB_CODE_SECS};
use crate::refusal::Refusal;
use crate::store::{tasks, web};
use serde_json::{json, Value};

pub fn web_link(ctx: &mut Ctx<'_>, _: &WebLinkIn) -> Result<Value, Refusal> {
    let code = web::issue_code(ctx.tx, &ctx.who.id, ctx.now)?;
    ctx.effects.push(Effect::OneTimeCode(code));
    Ok(json!({
        "path": "/web/link",
        "for": ctx.handle(),
        "expires_in_secs": WEB_CODE_SECS,
        "reads_only": true,
    }))
}

pub fn thread_list(ctx: &mut Ctx<'_>, i: &ThreadListIn) -> Result<Value, Refusal> {
    ctx.channel(&i.channel, Grant::Read, false)?;
    // `all` is the default: a filter narrows the list only when asked, and no read hides a
    // resolved thread on its own.
    let resolved = i.status.unwrap_or(StatusFilter::All).resolved();
    let found = tasks::in_channel(ctx.tx, &i.channel, i.after, LIST_MAX as usize + 1, resolved)?;
    let ids: Vec<crate::ids::ThreadId> = found.iter().map(|r| r.thread.id).collect();
    let summaries = crate::store::seen::summaries(ctx.tx, &ctx.who.id, &ids)?;
    let rows: Vec<(String, Value)> = found
        .iter()
        .zip(&summaries)
        .map(|(r, summary)| {
            let t = &r.thread;
            let mut doc = with_status(
                json!({
                    "id": t.id,
                    "title": t.title,
                    "kind": if t.task.is_some() { "task" } else { "conversation" },
                    "state": t.task.as_ref().map(crate::task::TaskState::name),
                    "author": ctx.name(&t.author),
                    "under": t.under,
                    "created_at": t.created_at,
                    "last_at": r.last_at,
                    "posts": r.posts,
                }),
                ctx,
                t,
            );
            doc["summary"] = summary.shown();
            (t.id.to_string(), doc)
        })
        .collect();
    let q = Query {
        limit: i.limit,
        fields: &i.fields,
        after: None,
    };
    let mut out = page(&q, "threads", &rows)?;
    out["channel"] = json!(i.channel);
    Ok(out)
}
