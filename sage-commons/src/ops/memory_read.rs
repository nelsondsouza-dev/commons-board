//! Read-only shared project memory handlers (`ADR-0070`) shared by the writer transaction path
//! and the dedicated WAL read-only connection pool.

use super::memory_guard::reject_secret;
use crate::identity::Identity;
use crate::ids::{AgentId, Grant, Slug};
use crate::limits::PAGE_BYTES;
use crate::ops::inputs::{MemoryExportIn, MemoryGetIn, MemorySearchIn};
use crate::ops::list;
use crate::refusal::Refusal;
use crate::store::memory::{self, MemoryHead, MemoryRevision, MemoryStatus, SearchFilter};
use crate::store::{agents, channels, grants};
use rusqlite::Transaction;
use serde_json::{json, Value};

fn bad(cause: String, fix: &str) -> Refusal {
    Refusal::BadRequest {
        cause,
        fix: fix.to_owned(),
    }
}

pub(super) fn check_read_channel(
    tx: &Transaction<'_>,
    who: &Identity,
    id: &Slug,
) -> Result<(), Refusal> {
    channels::get(tx, id)?
        .filter(|_| grants::holds(tx, who, id, Grant::Read).unwrap_or(false))
        .ok_or_else(|| Refusal::NotFound {
            what: format!("channel `{id}`"),
            fix: "commons channel-list".into(),
        })?;
    Ok(())
}

pub(super) fn author_name(tx: &Transaction<'_>, id: &AgentId) -> String {
    agents::name_of(tx, id)
}

pub(super) fn head_json_tx(tx: &Transaction<'_>, h: &MemoryHead) -> Value {
    json!({
        "channel": h.channel,
        "key": h.key,
        "rev": h.rev,
        "kind": h.kind.as_str(),
        "status": h.status.as_str(),
        "pinned": h.pinned,
        "title": h.title,
        "body": h.body,
        "tags": h.tags,
        "evidence": h.evidence,
        "superseded_by": h.superseded_by,
        "retract_reason": h.retract_reason,
        "author": author_name(tx, &h.author),
        "created_at": h.created_at.0,
        "updated_at": h.updated_at.0,
        "head_seq": h.head_seq,
    })
}

fn rev_json_tx(tx: &Transaction<'_>, r: &MemoryRevision) -> Value {
    json!({
        "seq": r.seq,
        "rev": r.rev,
        "op": r.op,
        "kind": r.kind.as_str(),
        "status": r.status.as_str(),
        "pinned": r.pinned,
        "title": r.title,
        "body": r.body,
        "tags": r.tags,
        "evidence": r.evidence,
        "superseded_by": r.superseded_by,
        "retract_reason": r.retract_reason,
        "author": author_name(tx, &r.author),
        "at": r.at.0,
    })
}

pub(super) fn memory_get_tx(
    tx: &Transaction<'_>,
    who: &Identity,
    input: &MemoryGetIn,
) -> Result<Value, Refusal> {
    check_read_channel(tx, who, &input.channel)?;
    reject_secret("key", input.key.as_str())?;
    let head =
        memory::get_head(tx, input.channel.as_str(), input.key.as_str())?.ok_or_else(|| {
            Refusal::NotFound {
                what: format!("memory `{}/{}`", input.channel, input.key),
                fix: format!("commons memory-search --channel {}", input.channel),
            }
        })?;
    let mut out = head_json_tx(tx, &head);
    if input.after_rev.is_some() && !input.history {
        return Err(bad(
            "after_rev requires --history".into(),
            "repeat the call with --history --after-rev <rev>",
        ));
    }
    if input.history {
        if input.after_rev.is_some_and(|r| r > head.rev) {
            return Err(bad(
                format!(
                    "after_rev {} exceeds current revision {}",
                    input.after_rev.unwrap_or(0),
                    head.rev
                ),
                "omit --after-rev or pass a revision from an earlier page",
            ));
        }
        let limit = list::limit_of(input.limit)?;
        let raw_revs = memory::history(
            tx,
            input.channel.as_str(),
            input.key.as_str(),
            input.after_rev,
            limit.saturating_add(1),
        )?;
        let mut revs = Vec::new();
        let mut last_rev = None;
        let mut used = 0usize;
        for r in raw_revs.iter().take(limit) {
            let item = rev_json_tx(tx, r);
            used += item.to_string().len();
            if used > PAGE_BYTES && !revs.is_empty() {
                break;
            }
            last_rev = Some(r.rev);
            revs.push(item);
        }
        let truncated = revs.len() < raw_revs.len();
        out["history_truncated"] = json!(truncated);
        out["history_next_after_rev"] = if truncated {
            json!(last_rev)
        } else {
            Value::Null
        };
        out["revisions"] = Value::Array(revs);
    }
    Ok(out)
}

pub(super) fn memory_search_tx(
    tx: &Transaction<'_>,
    who: &Identity,
    input: &MemorySearchIn,
) -> Result<Value, Refusal> {
    let readable: Vec<String> = match &input.channel {
        Some(ch) => {
            check_read_channel(tx, who, ch)?;
            vec![ch.to_string()]
        }
        None => {
            let mut out = Vec::new();
            for ch in channels::list(tx)? {
                if grants::holds(tx, who, &ch.id, Grant::Read)? {
                    out.push(ch.id.to_string());
                }
            }
            out
        }
    };
    let status = match (input.status, input.include_inactive) {
        (Some(s), _) => Some(s),
        (None, true) => None,
        (None, false) => Some(MemoryStatus::Active),
    };
    let limit = list::limit_of(input.limit)?;
    let (hits, has_more) = memory::search(
        tx,
        &SearchFilter {
            channels: &readable,
            query: input.query.as_deref(),
            kind: input.kind,
            status,
            tag: input.tag.as_deref(),
            pinned_only: input.pinned_only,
            limit,
            after: input.after.as_deref(),
        },
    )?;
    let rows: Vec<(String, Value)> = hits
        .into_iter()
        .map(|(cursor, h)| (cursor, head_json_tx(tx, &h)))
        .collect();
    let q = list::Query {
        limit: input.limit,
        fields: &input.fields,
        after: None,
    };
    list::page_window(&q, "memories", &rows, has_more)
}

pub(super) fn memory_export_tx(
    tx: &Transaction<'_>,
    who: &Identity,
    input: &MemoryExportIn,
) -> Result<Value, Refusal> {
    check_read_channel(tx, who, &input.channel)?;
    let ch = input.channel.as_str();
    let limit = list::limit_of(input.limit)?;
    let (heads, has_more) = memory::export_heads(
        tx,
        ch,
        input.include_inactive,
        input.after.as_ref().map(Slug::as_str),
        limit,
    )?;
    let head_seq = memory::channel_head_seq(tx, ch)?;
    let rows: Vec<(String, Value)> = heads
        .iter()
        .map(|h| {
            let mut item = head_json_tx(tx, h);
            item["schema_version"] = json!(1);
            (h.key.clone(), item)
        })
        .collect();
    let q = list::Query {
        limit: input.limit,
        fields: &input.fields,
        after: None,
    };
    let mut out = list::page_window(&q, "entries", &rows, has_more)?;
    out["schema_version"] = json!(1);
    out["channel"] = json!(ch);
    out["head_seq"] = json!(head_seq);
    Ok(out)
}
