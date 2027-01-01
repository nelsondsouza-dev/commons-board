//! Shared project memory handlers (`ADR-0070`): `memory-put`, `memory-retract`, `memory-get`,
//! and `memory-search`. Reuse Commons channels, grants, receipts, and credential detection.

use super::ctx::Ctx;
use super::inputs::{MemoryExportIn, MemoryGetIn, MemoryPutIn, MemoryRetractIn, MemorySearchIn};
use crate::ids::{Grant, Slug};
use crate::limits::{
    MEMORY_BODY_BYTES, MEMORY_EVIDENCE_BYTES, MEMORY_PER_CHANNEL_MAX,
    MEMORY_REVISIONS_PER_CHANNEL_MAX, MEMORY_TAGS_MAX, MEMORY_TAG_BYTES, REASON_CHARS, TITLE_BYTES,
};
use crate::refusal::Refusal;
use crate::store::grants;
use crate::store::memory::{self, MemoryHead, MemoryStatus, WriteRow};
#[path = "memory_guard.rs"]
mod memory_guard;
#[path = "memory_hydrate.rs"]
mod memory_hydrate;
#[path = "memory_import.rs"]
mod memory_import;
#[path = "memory_read.rs"]
mod memory_read;
use memory_guard::reject_secret;
pub(crate) use memory_guard::{check_channel_caps, contains_secret};
pub use memory_hydrate::memory_hydrate;
pub use memory_import::memory_import;
use serde_json::{json, Value};

fn bad(cause: String, fix: &str) -> Refusal {
    Refusal::BadRequest {
        cause,
        fix: fix.to_owned(),
    }
}

fn check_len(what: &'static str, value: &str, limit: usize) -> Result<(), Refusal> {
    if value.len() > limit {
        return Err(Refusal::TooLarge {
            what,
            bytes: value.len(),
            limit,
        });
    }
    Ok(())
}

fn normalize_tags(raw: &[String]) -> Result<Vec<String>, Refusal> {
    if raw.len() > MEMORY_TAGS_MAX {
        return Err(bad(
            format!("{} tags exceeds maximum {MEMORY_TAGS_MAX}", raw.len()),
            "keep at most 8 short tags",
        ));
    }
    let mut tags = Vec::with_capacity(raw.len());
    for t in raw {
        let trimmed = t.trim();
        if trimmed.is_empty() {
            return Err(bad("a memory tag is empty".into(), "remove empty tags"));
        }
        check_len("memory tag", trimmed, MEMORY_TAG_BYTES)?;
        reject_secret("tag", trimmed)?;
        if !tags.iter().any(|existing: &String| existing == trimmed) {
            tags.push(trimmed.to_owned());
        }
    }
    Ok(tags)
}

pub(super) fn validate_entry_fields(
    key: &Slug,
    title: &str,
    body: &str,
    evidence: Option<&str>,
    tags: &[String],
) -> Result<Vec<String>, Refusal> {
    if title.trim().is_empty() {
        return Err(bad(
            "memory title cannot be empty".into(),
            "provide a concise one-line --title",
        ));
    }
    if body.trim().is_empty() {
        return Err(bad(
            "memory body cannot be empty".into(),
            "provide the learning, decision, or fact in --body",
        ));
    }
    check_len("memory title", title, TITLE_BYTES)?;
    check_len("memory body", body, MEMORY_BODY_BYTES)?;
    reject_secret("key", key.as_str())?;
    reject_secret("title", title)?;
    reject_secret("body", body)?;
    if let Some(ev) = evidence {
        check_len("memory evidence", ev, MEMORY_EVIDENCE_BYTES)?;
        reject_secret("evidence", ev)?;
    }
    normalize_tags(tags)
}

fn validate_put(input: &MemoryPutIn) -> Result<Vec<String>, Refusal> {
    validate_entry_fields(
        &input.key,
        &input.title,
        &input.body,
        input.evidence.as_deref(),
        &input.tags,
    )
}

fn check_cas(
    ctx: &Ctx<'_>,
    channel: &str,
    key: &str,
    expect_rev: Option<u32>,
    existing: Option<&MemoryHead>,
) -> Result<(), Refusal> {
    let Some(expected) = expect_rev else {
        return Ok(());
    };
    let actual = existing.map_or(0, |h| h.rev);
    if actual != expected {
        let (by, at) = existing.map_or_else(
            || ("none".to_owned(), ctx.now),
            |h| (ctx.name(&h.author), h.updated_at),
        );
        return Err(Refusal::MemoryConflict {
            channel: channel.to_owned(),
            key: key.to_owned(),
            expected,
            actual,
            by,
            at,
        });
    }
    Ok(())
}

pub(super) fn require_manage_if_needed(
    ctx: &Ctx<'_>,
    channel: &Slug,
    needs_manage: bool,
) -> Result<(), Refusal> {
    if needs_manage && !grants::holds(ctx.tx, ctx.who, channel, Grant::Manage)? {
        return Err(Refusal::NotGranted {
            handle: ctx.handle(),
            grant: Grant::Manage,
            channel: channel.to_string(),
        });
    }
    Ok(())
}

fn head_json(ctx: &Ctx<'_>, h: &MemoryHead) -> Value {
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
        "author": ctx.name(&h.author),
        "created_at": h.created_at.0,
        "updated_at": h.updated_at.0,
        "head_seq": h.head_seq,
    })
}

fn load_superseded_target(
    ctx: &Ctx<'_>,
    channel: &Slug,
    new_key: &Slug,
    old_key: Option<&Slug>,
) -> Result<Option<MemoryHead>, Refusal> {
    let Some(old_slug) = old_key else {
        return Ok(None);
    };
    reject_secret("supersedes", old_slug.as_str())?;
    if old_slug == new_key {
        return Err(bad(
            format!("memory `{new_key}` cannot supersede itself"),
            "pass a different key to --supersedes",
        ));
    }
    let old = memory::get_head(ctx.tx, channel.as_str(), old_slug.as_str())?.ok_or_else(|| {
        Refusal::NotFound {
            what: format!("memory `{channel}/{old_slug}`"),
            fix: format!("commons memory-search --channel {channel}"),
        }
    })?;
    if old.status != MemoryStatus::Active {
        return Err(bad(
            format!(
                "memory `{channel}/{old_slug}` is already {} and cannot be superseded",
                old.status.as_str()
            ),
            "supersede only an active entry",
        ));
    }
    Ok(Some(old))
}

fn mark_superseded(ctx: &Ctx<'_>, old: &MemoryHead, new_key: &str) -> Result<Value, Refusal> {
    let old_head = memory::append_and_upsert(
        ctx.tx,
        &WriteRow {
            channel: old.channel.as_str(),
            key: old.key.as_str(),
            rev: old.rev + 1,
            op: "supersede",
            kind: old.kind,
            status: MemoryStatus::Superseded,
            pinned: old.pinned,
            title: &old.title,
            body: &old.body,
            tags: &old.tags,
            evidence: old.evidence.as_deref(),
            superseded_by: Some(new_key),
            retract_reason: None,
            author: &ctx.who.id,
            at: ctx.now,
        },
    )?;
    Ok(json!({"key": old_head.key, "rev": old_head.rev}))
}

/// Create or update a shared project memory entry (`ADR-0070`).
///
/// # Errors
/// [`Refusal`] on auth, pinned-entry authority, secret detection, bounds, CAS conflict, or store failure.
pub(super) fn ensure_enabled(ctx: &Ctx<'_>) -> Result<(), Refusal> {
    if !ctx.memory_enabled {
        return Err(super::memory_disabled_refusal());
    }
    Ok(())
}

pub fn memory_put(ctx: &mut Ctx<'_>, input: &MemoryPutIn) -> Result<Value, Refusal> {
    ensure_enabled(ctx)?;
    ctx.channel(&input.channel, Grant::Post, true)?;
    let tags = validate_put(input)?;
    let existing = memory::get_head(ctx.tx, input.channel.as_str(), input.key.as_str())?;
    check_cas(
        ctx,
        input.channel.as_str(),
        input.key.as_str(),
        input.expect_rev,
        existing.as_ref(),
    )?;
    let target =
        load_superseded_target(ctx, &input.channel, &input.key, input.supersedes.as_ref())?;
    let touches_pinned = input.pinned
        || existing.as_ref().is_some_and(|h| h.pinned)
        || target.as_ref().is_some_and(|h| h.pinned);
    require_manage_if_needed(ctx, &input.channel, touches_pinned)?;
    let is_unpin = existing.as_ref().is_some_and(|h| h.pinned) && !input.pinned && target.is_none();
    if !is_unpin {
        let revs_to_add = if target.is_some() { 2 } else { 1 };
        check_channel_caps(
            ctx.tx,
            input.channel.as_str(),
            existing.is_none(),
            MEMORY_PER_CHANNEL_MAX,
            MEMORY_REVISIONS_PER_CHANNEL_MAX,
            revs_to_add,
        )?;
    }
    let next_rev = existing.as_ref().map_or(1, |h| h.rev + 1);
    let head = memory::append_and_upsert(
        ctx.tx,
        &WriteRow {
            channel: input.channel.as_str(),
            key: input.key.as_str(),
            rev: next_rev,
            op: "put",
            kind: input.kind,
            status: MemoryStatus::Active,
            pinned: input.pinned,
            title: &input.title,
            body: &input.body,
            tags: &tags,
            evidence: input.evidence.as_deref(),
            superseded_by: None,
            retract_reason: None,
            author: &ctx.who.id,
            at: ctx.now,
        },
    )?;
    let mut out = head_json(ctx, &head);
    if let Some(old) = target {
        out["superseded"] = mark_superseded(ctx, &old, input.key.as_str())?;
    }
    Ok(out)
}

/// Retract an active or superseded memory entry while preserving full revision history.
///
/// # Errors
/// [`Refusal`] on auth, pinned-entry authority, secret detection, missing entry, CAS conflict, or store failure.
pub fn memory_retract(ctx: &mut Ctx<'_>, input: &MemoryRetractIn) -> Result<Value, Refusal> {
    ensure_enabled(ctx)?;
    ctx.channel(&input.channel, Grant::Post, true)?;
    reject_secret("key", input.key.as_str())?;
    if input.reason.trim().is_empty() {
        return Err(bad(
            "retract reason cannot be empty".into(),
            "explain why this memory is retracted with --reason",
        ));
    }
    if input.reason.chars().count() > REASON_CHARS {
        return Err(Refusal::TooLarge {
            what: "retract reason",
            bytes: input.reason.len(),
            limit: REASON_CHARS,
        });
    }
    reject_secret("reason", &input.reason)?;
    let existing = memory::get_head(ctx.tx, input.channel.as_str(), input.key.as_str())?
        .ok_or_else(|| Refusal::NotFound {
            what: format!("memory `{}/{}`", input.channel, input.key),
            fix: format!("commons memory-search --channel {}", input.channel),
        })?;
    check_cas(
        ctx,
        input.channel.as_str(),
        input.key.as_str(),
        input.expect_rev,
        Some(&existing),
    )?;
    require_manage_if_needed(ctx, &input.channel, existing.pinned)?;
    if existing.status == MemoryStatus::Retracted {
        return Err(bad(
            format!(
                "memory `{}/{}` is already retracted",
                input.channel, input.key
            ),
            "no further retraction is needed",
        ));
    }
    let head = memory::append_and_upsert(
        ctx.tx,
        &WriteRow {
            channel: existing.channel.as_str(),
            key: existing.key.as_str(),
            rev: existing.rev + 1,
            op: "retract",
            kind: existing.kind,
            status: MemoryStatus::Retracted,
            pinned: existing.pinned,
            title: &existing.title,
            body: &existing.body,
            tags: &existing.tags,
            evidence: existing.evidence.as_deref(),
            superseded_by: existing.superseded_by.as_deref(),
            retract_reason: Some(&input.reason),
            author: &ctx.who.id,
            at: ctx.now,
        },
    )?;
    Ok(head_json(ctx, &head))
}

/// Fetch one memory entry by `(channel, key)`, optionally including immutable revision history.
///
/// # Errors
/// [`Refusal`] on auth, missing entry, or store failure.
pub fn memory_get(ctx: &mut Ctx<'_>, input: &MemoryGetIn) -> Result<Value, Refusal> {
    ensure_enabled(ctx)?;
    memory_read::memory_get_tx(ctx.tx, ctx.who, input)
}

/// Search memory heads in one channel or across all channels the caller may read.
///
/// # Errors
/// [`Refusal`] on auth, invalid paging options, or store failure.
pub fn memory_search(ctx: &mut Ctx<'_>, input: &MemorySearchIn) -> Result<Value, Refusal> {
    ensure_enabled(ctx)?;
    memory_read::memory_search_tx(ctx.tx, ctx.who, input)
}

/// Export channel memory heads page by page in deterministic `key ASC` order.
///
/// # Errors
/// [`Refusal`] on auth, invalid paging options, or store failure.
pub fn memory_export(ctx: &mut Ctx<'_>, input: &MemoryExportIn) -> Result<Value, Refusal> {
    ensure_enabled(ctx)?;
    memory_read::memory_export_tx(ctx.tx, ctx.who, input)
}
