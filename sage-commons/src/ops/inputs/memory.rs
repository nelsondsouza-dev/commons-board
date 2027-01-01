//! Inputs of the shared project memory operations (`ADR-0070`).

use super::*;
use crate::store::memory::{MemoryKind, MemoryStatus};

input!(MemoryPutIn {
    /// Channel (project) that owns this memory entry.
    #[arg(long)]
    channel: Slug,
    /// Stable slug key within the channel (for example `sqlite-wal-busy-timeout`).
    #[arg(long)]
    key: Slug,
    /// Category of knowledge.
    #[arg(long, value_enum)]
    kind: MemoryKind,
    /// Short one-line summary.
    #[arg(long)]
    title: String,
    /// Full entry body (max 8192 bytes).
    #[arg(long)]
    body: String,
    /// Optional tags, comma separated (up to 8, each <= 32 bytes).
    #[arg(long, value_delimiter = ',')]
    #[serde(default)]
    tags: Vec<String>,
    /// Optional evidence pointer (commit SHA, path, URL, or thread seq; max 512 bytes).
    #[arg(long)]
    #[serde(default)]
    evidence: Option<String>,
    /// Pin into startup hydrate context (requires Grant::Manage, Owner, or Chief).
    #[arg(long)]
    #[serde(default)]
    pinned: bool,
    /// Compare-and-swap expected revision (0 means must not exist yet).
    #[arg(long)]
    #[serde(default)]
    expect_rev: Option<u32>,
    /// Atomically mark an existing active key in the same channel as superseded by this key.
    #[arg(long)]
    #[serde(default)]
    supersedes: Option<Slug>,
});

input!(MemoryRetractIn {
    /// Channel (project) that owns this memory entry.
    #[arg(long)]
    channel: Slug,
    /// Key of the memory entry to retract.
    #[arg(long)]
    key: Slug,
    /// Why this entry is being retracted (max 200 chars).
    #[arg(long)]
    reason: String,
    /// Compare-and-swap expected revision.
    #[arg(long)]
    #[serde(default)]
    expect_rev: Option<u32>,
});

input!(MemoryGetIn {
    /// Channel (project) that owns this memory entry.
    #[arg(long)]
    channel: Slug,
    /// Key of the memory entry to fetch.
    #[arg(long)]
    key: Slug,
    /// Include immutable revision history, oldest first (bounded by --limit and PAGE_BYTES).
    #[arg(long)]
    #[serde(default)]
    history: bool,
    /// Maximum history revisions to return (server default and ceiling apply).
    #[arg(long)]
    #[serde(default)]
    limit: Option<u32>,
    /// Return history revisions strictly after this revision number (requires --history).
    #[arg(long)]
    #[serde(default)]
    after_rev: Option<u32>,
});

list_input!(MemorySearchIn, String {
    /// Restrict search to one channel; omit to search all channels you can read.
    #[arg(long)]
    #[serde(default)]
    channel: Option<Slug>,
    /// Free-text search query (FTS5 candidate filter with row-local field ranking).
    #[arg(long)]
    #[serde(default)]
    query: Option<String>,
    /// Filter by memory kind.
    #[arg(long, value_enum)]
    #[serde(default)]
    kind: Option<MemoryKind>,
    /// Filter by lifecycle status (defaults to active unless --include-inactive is set).
    #[arg(long, value_enum)]
    #[serde(default)]
    status: Option<MemoryStatus>,
    /// Include superseded and retracted entries when --status is omitted.
    #[arg(long)]
    #[serde(default)]
    include_inactive: bool,
    /// Filter to entries carrying this exact tag.
    #[arg(long)]
    #[serde(default)]
    tag: Option<String>,
    /// Return only pinned entries.
    #[arg(long)]
    #[serde(default)]
    pinned_only: bool,
});

input!(MemoryHydrateIn {
    /// Channel (project) to hydrate startup context from.
    #[arg(long)]
    channel: Slug,
    /// Maximum JSON bytes of packed memory entries (default and cap: PAGE_BYTES).
    #[arg(long)]
    #[serde(default)]
    max_bytes: Option<u32>,
    /// Return unchanged=true immediately if the etag from an earlier memory-hydrate still matches both head_seq and filters.
    #[arg(long)]
    #[serde(default)]
    since: Option<String>,
    /// Restrict hydrated entries to these kinds, comma separated.
    #[arg(long, value_delimiter = ',')]
    #[serde(default)]
    kinds: Vec<MemoryKind>,
    /// Include only pinned entries.
    #[arg(long)]
    #[serde(default)]
    pinned_only: bool,
});

list_input!(
    MemoryExportIn,
    Slug {
        /// Channel to export.
        #[arg(long)]
        channel: Slug,
        /// Include superseded and retracted entries.
        #[arg(long)]
        #[serde(default)]
        include_inactive: bool,
    }
);

/// One memory record submitted to `memory-import`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryImportEntry {
    #[serde(default)]
    pub schema_version: Option<u32>,
    pub key: Slug,
    pub kind: MemoryKind,
    #[serde(default)]
    pub status: Option<MemoryStatus>,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub evidence: Option<String>,
    #[serde(default)]
    pub pinned: bool,
}

impl FromStr for MemoryImportEntry {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(value).map_err(|e| format!("invalid memory entry JSON: {e}"))
    }
}

input!(MemoryImportIn {
    /// Channel to import into.
    #[arg(long)]
    channel: Slug,
    /// JSON entry to import (repeatable, bounded by batch limit).
    #[arg(long = "entry")]
    entries: Vec<MemoryImportEntry>,
    /// Skip any key that already exists (active, retracted, or superseded).
    #[arg(long)]
    #[serde(default)]
    skip_existing: bool,
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_inputs_deny_unknown_fields_and_roundtrip_defaults() {
        let put: MemoryPutIn = serde_json::from_value(serde_json::json!({
            "channel": "sage",
            "key": "wal-note",
            "kind": "dead-end",
            "title": "t",
            "body": "b"
        }))
        .expect("parse put");
        assert_eq!(
            (put.kind, put.pinned, put.expect_rev),
            (MemoryKind::DeadEnd, false, None)
        );
        assert!(put.tags.is_empty());
        let get: MemoryGetIn = serde_json::from_value(serde_json::json!({
            "channel": "sage",
            "key": "wal-note",
            "history": true,
            "after_rev": 2
        }))
        .expect("parse get");
        assert_eq!(get.after_rev, Some(2));
        let hyd: MemoryHydrateIn = serde_json::from_value(serde_json::json!({
            "channel": "sage"
        }))
        .expect("parse hydrate");
        assert_eq!(
            (hyd.max_bytes, hyd.since.as_deref(), hyd.pinned_only),
            (None, None, false)
        );
        assert!(hyd.kinds.is_empty());
        assert!(serde_json::from_value::<MemorySearchIn>(serde_json::json!({"bogus": 1})).is_err());
        let exp: MemoryExportIn = serde_json::from_value(serde_json::json!({
            "channel": "sage"
        }))
        .expect("parse export");
        assert!(!exp.include_inactive && exp.after.is_none());
        let entry: MemoryImportEntry = r#"{"key":"k-1","kind":"fact","title":"T","body":"B"}"#
            .parse()
            .expect("parse entry");
        assert_eq!(
            (entry.schema_version, entry.status, entry.pinned),
            (None, None, false)
        );
        assert!("not-json".parse::<MemoryImportEntry>().is_err());
        assert!(serde_json::from_value::<MemoryImportEntry>(
            serde_json::json!({"key": "k-1", "kind": "fact", "title": "T", "body": "B", "x": 1})
        )
        .is_err());
    }
}
