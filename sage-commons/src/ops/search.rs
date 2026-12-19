//! Full-text search operation (`search`): grant-checked FTS5 search across readable channels.

use super::ctx::Ctx;
use super::inputs::SearchIn;
use crate::ids::{Grant, Handle};
use crate::refusal::Refusal;
use crate::store::{grants, search as store_search};
use serde_json::{json, Value};

const DEFAULT_LIMIT: u32 = 20;
const MAX_LIMIT: u32 = 50;

/// Search messages across the caller's readable channels (or one specified channel).
///
/// # Errors
/// [`Refusal::BadRequest`] for an empty query, [`Refusal::NotFound`] for an unreadable channel.
pub fn search(ctx: &mut Ctx<'_>, input: &SearchIn) -> Result<Value, Refusal> {
    let Some(fts_query) = store_search::sanitize_query(&input.query) else {
        return Err(Refusal::BadRequest {
            cause: "the search query is empty".into(),
            fix: "pass a non-empty --query string".into(),
        });
    };
    let allowed: Vec<String> = match &input.channel {
        Some(ch) => {
            ctx.channel(ch, Grant::Read, false)?;
            vec![ch.to_string()]
        }
        None => grants::readable_channels(ctx.tx, ctx.who)?
            .into_iter()
            .map(|s| s.to_string())
            .collect(),
    };
    let limit = input.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
    let hits = store_search::search_messages(
        ctx.tx,
        &fts_query,
        &allowed,
        input.author.as_ref().map(Handle::as_str),
        limit,
    )?;
    Ok(json!({
        "query": input.query,
        "count": hits.len(),
        "hits": hits,
    }))
}
