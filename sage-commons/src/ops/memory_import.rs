//! Bounded atomic idempotent batch import for shared project memory (`ADR-0070` Slice 3).

use super::memory_guard::check_channel_caps;
use super::{require_manage_if_needed, validate_entry_fields};
use crate::ids::Grant;
use crate::limits::{
    MEMORY_IMPORT_BATCH_MAX, MEMORY_PER_CHANNEL_MAX, MEMORY_REVISIONS_PER_CHANNEL_MAX,
};
use crate::ops::ctx::Ctx;
use crate::ops::inputs::{MemoryImportEntry, MemoryImportIn};
use crate::refusal::Refusal;
use crate::store::memory::{self, MemoryHead, MemoryStatus, WriteRow};
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn bad(cause: String, fix: &str) -> Refusal {
    Refusal::BadRequest {
        cause,
        fix: fix.to_owned(),
    }
}

fn check_batch_shape(entries: &[MemoryImportEntry]) -> Result<(), Refusal> {
    if entries.is_empty() {
        return Err(bad(
            "memory-import requires at least one entry".into(),
            "pass one or more --entry items, or use commons memory-import-jsonl --file <path>",
        ));
    }
    if entries.len() > MEMORY_IMPORT_BATCH_MAX {
        return Err(bad(
            format!(
                "batch has {} entries, exceeding maximum {MEMORY_IMPORT_BATCH_MAX}",
                entries.len()
            ),
            "split the import into batches of at most 50 entries",
        ));
    }
    let mut seen = BTreeSet::new();
    for entry in entries {
        if !seen.insert(entry.key.as_str()) {
            return Err(bad(
                format!("duplicate key `{}` in memory-import batch", entry.key),
                "keep each key at most once per batch",
            ));
        }
    }
    Ok(())
}

fn same_content(existing: &MemoryHead, entry: &MemoryImportEntry, tags: &[String]) -> bool {
    existing.status == MemoryStatus::Active
        && existing.kind == entry.kind
        && existing.title == entry.title
        && existing.body == entry.body
        && existing.tags == tags
        && existing.evidence.as_deref() == entry.evidence.as_deref()
}

fn validate_import_entry(entry: &MemoryImportEntry) -> Result<Vec<String>, Refusal> {
    if entry.schema_version.is_some_and(|v| v != 1) {
        return Err(bad(
            format!("unsupported schema_version for `{}`", entry.key),
            "omit schema_version or set it to 1",
        ));
    }
    if entry.status.is_some_and(|s| s != MemoryStatus::Active) {
        return Err(bad(
            format!(
                "memory-import only accepts active entries (key `{}`)",
                entry.key
            ),
            "remove inactive entries before importing, or retract after import",
        ));
    }
    validate_entry_fields(
        &entry.key,
        &entry.title,
        &entry.body,
        entry.evidence.as_deref(),
        &entry.tags,
    )
}

fn import_one(
    ctx: &mut Ctx<'_>,
    channel: &crate::ids::Slug,
    entry: &MemoryImportEntry,
    skip_existing: bool,
) -> Result<&'static str, Refusal> {
    let tags = validate_import_entry(entry)?;
    let ch = channel.as_str();
    let existing = memory::get_head(ctx.tx, ch, entry.key.as_str())?;
    let same = existing
        .as_ref()
        .is_some_and(|h| same_content(h, entry, &tags));
    if same && existing.as_ref().is_some_and(|h| h.pinned == entry.pinned) {
        return Ok("unchanged");
    }
    if skip_existing && existing.is_some() {
        return Ok("skipped");
    }
    let touches_pinned = entry.pinned || existing.as_ref().is_some_and(|h| h.pinned);
    require_manage_if_needed(ctx, channel, touches_pinned)?;
    check_channel_caps(
        ctx.tx,
        ch,
        existing.is_none(),
        MEMORY_PER_CHANNEL_MAX,
        MEMORY_REVISIONS_PER_CHANNEL_MAX,
        1,
    )?;
    let next_rev = existing.as_ref().map_or(1, |h| h.rev + 1);
    memory::append_and_upsert(
        ctx.tx,
        &WriteRow {
            channel: ch,
            key: entry.key.as_str(),
            rev: next_rev,
            op: "put",
            kind: entry.kind,
            status: MemoryStatus::Active,
            pinned: entry.pinned,
            title: &entry.title,
            body: &entry.body,
            tags: &tags,
            evidence: entry.evidence.as_deref(),
            superseded_by: None,
            retract_reason: None,
            author: &ctx.who.id,
            at: ctx.now,
        },
    )?;
    Ok(match existing {
        None => "created",
        Some(h) if h.status != MemoryStatus::Active => "reactivated",
        Some(_) => "updated",
    })
}

/// Atomically import a bounded batch of shared project memory entries (`ADR-0070` Slice 3).
/// Any error rolls back the entire batch via the surrounding `BEGIN IMMEDIATE` transaction.
///
/// # Errors
/// [`Refusal`] on auth, pinned-entry authority, secret detection, bounds, duplicates, or store failure.
pub fn memory_import(ctx: &mut Ctx<'_>, input: &MemoryImportIn) -> Result<Value, Refusal> {
    super::ensure_enabled(ctx)?;
    ctx.channel(&input.channel, Grant::Post, true)?;
    check_batch_shape(&input.entries)?;
    let (mut created, mut updated, mut reactivated, mut unchanged, mut skipped) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    for entry in &input.entries {
        match import_one(ctx, &input.channel, entry, input.skip_existing)? {
            "created" => created += 1,
            "updated" => updated += 1,
            "reactivated" => reactivated += 1,
            "skipped" => skipped += 1,
            _ => unchanged += 1,
        }
    }
    let ch = input.channel.as_str();
    let head_seq = memory::channel_head_seq(ctx.tx, ch)?;
    Ok(json!({
        "channel": ch,
        "created": created,
        "updated": updated,
        "reactivated": reactivated,
        "unchanged": unchanged,
        "skipped": skipped,
        "head_seq": head_seq,
    }))
}
