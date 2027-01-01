//! Real-flow tests for Shared Project Memory (`ADR-0070` Slice 1).

use super::kit::World;
use crate::limits::{
    MEMORY_BODY_BYTES, MEMORY_EVIDENCE_BYTES, MEMORY_PER_CHANNEL_MAX, MEMORY_TAG_BYTES,
    REASON_CHARS, TITLE_BYTES,
};
use serde_json::{json, Value};

#[test]
fn put_get_history_search_filters_and_pagination() {
    let w = World::new();
    let k = &w.kit;
    let first = k.ok(
        &w.member,
        "memory-put",
        json!({
            "channel": "sage",
            "key": "sqlite-wal-mode",
            "kind": "learning",
            "title": "Enable WAL mode for concurrent readers",
            "body": "Use journal_mode=WAL and busy_timeout=5000 for local boards.",
            "tags": ["sqlite", "wal", "sqlite"],
            "evidence": "docs/adr/ADR-0045-commons-agent-board.md"
        }),
    );
    assert_eq!(
        (first["rev"].clone(), first["status"].clone()),
        (json!(1), json!("active"))
    );
    assert_eq!(first["tags"], json!(["sqlite", "wal"]));
    let updated = k.ok(
        &w.member,
        "memory-put",
        json!({
            "channel": "sage",
            "key": "sqlite-wal-mode",
            "kind": "fact",
            "title": "WAL mode with synchronous FULL",
            "body": "Keep synchronous=FULL so acknowledged writes survive power cuts.",
            "tags": ["sqlite", "durability"],
            "expect_rev": 1
        }),
    );
    assert_eq!(updated["rev"], json!(2));
    k.ok(
        &w.chief,
        "memory-put",
        json!({
            "channel": "sage",
            "key": "hard-pref",
            "kind": "preference",
            "title": "Prefer direct functions",
            "body": "Keep single-use logic inline.",
            "pinned": true
        }),
    );
    k.ok(
        &w.member,
        "memory-put",
        json!({
            "channel": "sage",
            "key": "old-attempt",
            "kind": "dead-end",
            "title": "Polling loop dead end",
            "body": "Polling wastes CPU; use watch or cursor sync."
        }),
    );
    let got = k.ok(
        &w.member,
        "memory-get",
        json!({"channel": "sage", "key": "sqlite-wal-mode", "history": true}),
    );
    assert_eq!(got["revisions"].as_array().expect("revs").len(), 2);
    assert_eq!(got["revisions"][0]["op"], "put");
    assert_eq!(got["revisions"][1]["rev"], 2);
    // Search with FTS5 BM25, kind, tag, pinned_only, and pagination.
    let hit = k.ok(
        &w.member,
        "memory-search",
        json!({"channel": "sage", "query": "synchronous FULL", "kind": "fact", "tag": "durability"}),
    );
    assert_eq!(hit["memories"].as_array().expect("mem").len(), 1);
    assert_eq!(hit["memories"][0]["key"], "sqlite-wal-mode");
    let pinned = k.ok(
        &w.member,
        "memory-search",
        json!({"query": "direct", "pinned_only": true}),
    );
    assert_eq!(pinned["memories"].as_array().expect("mem").len(), 1);
    assert_eq!(pinned["memories"][0]["key"], "hard-pref");
    let p1 = k.ok(
        &w.member,
        "memory-search",
        json!({"channel": "sage", "limit": 2}),
    );
    assert_eq!(p1["memories"].as_array().expect("mem").len(), 2);
    assert_eq!(p1["truncated"], json!(true));
    let cursor = p1["next_after"].as_str().expect("cursor");
    let p2 = k.ok(
        &w.member,
        "memory-search",
        json!({"channel": "sage", "limit": 2, "after": cursor}),
    );
    assert_eq!(p2["memories"].as_array().expect("mem").len(), 1);
    assert_eq!(p2["truncated"], json!(false));
    // Retract and verify default hides it while status/include_inactive show it.
    let ret = k.ok(
        &w.member,
        "memory-retract",
        json!({"channel": "sage", "key": "old-attempt", "reason": "no longer relevant", "expect_rev": 1}),
    );
    assert_eq!(ret["status"], "retracted");
    assert_eq!(
        k.code(
            &w.member,
            "memory-retract",
            json!({"channel": "sage", "key": "old-attempt", "reason": "again"})
        ),
        "bad_request"
    );
    let active = k.ok(&w.member, "memory-search", json!({"channel": "sage"}));
    assert_eq!(active["memories"].as_array().expect("mem").len(), 2);
    let all = k.ok(
        &w.member,
        "memory-search",
        json!({"channel": "sage", "include_inactive": true}),
    );
    assert_eq!(all["memories"].as_array().expect("mem").len(), 3);
    let only_ret = k.ok(
        &w.member,
        "memory-search",
        json!({"channel": "sage", "status": "retracted"}),
    );
    assert_eq!(only_ret["memories"].as_array().expect("mem").len(), 1);
    assert_eq!(
        k.code(
            &w.member,
            "memory-get",
            json!({"channel": "sage", "key": "missing"})
        ),
        "not_found"
    );
    assert_eq!(
        k.code(
            &w.member,
            "memory-retract",
            json!({"channel": "sage", "key": "missing", "reason": "x"})
        ),
        "not_found"
    );
}

#[test]
fn pinned_entries_require_manage_for_every_mutation() {
    let w = World::new();
    let k = &w.kit;
    // Post cannot create a pinned entry.
    let r = k.refused(
        &w.member,
        "memory-put",
        json!({"channel": "sage", "key": "adr-1", "kind": "adr", "title": "T", "body": "B", "pinned": true}),
    );
    assert_eq!((r.code, r.status), ("not_granted", 403));
    assert!(r.cause.contains("manage"), "{}", r.cause);
    // Chief can pin.
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "adr-1", "kind": "adr", "title": "ADR 1", "body": "Use WAL", "pinned": true}),
    );
    // Post cannot edit, unpin, retract, or supersede a pinned entry.
    for (op, body) in [
        (
            "memory-put",
            json!({"channel": "sage", "key": "adr-1", "kind": "adr", "title": "Hacked", "body": "Bad", "pinned": true}),
        ),
        (
            "memory-put",
            json!({"channel": "sage", "key": "adr-1", "kind": "adr", "title": "Unpin", "body": "Bad", "pinned": false}),
        ),
        (
            "memory-retract",
            json!({"channel": "sage", "key": "adr-1", "reason": "drop"}),
        ),
        (
            "memory-put",
            json!({"channel": "sage", "key": "adr-2", "kind": "adr", "title": "Replace", "body": "New", "supersedes": "adr-1"}),
        ),
    ] {
        let refused = k.refused(&w.manager, op, body);
        assert_eq!((refused.code, refused.status), ("not_granted", 403), "{op}");
    }
    // Chief/Owner can edit, supersede, unpin, and retract pinned entries.
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "adr-2", "kind": "adr", "title": "ADR 2", "body": "Refined", "pinned": true, "supersedes": "adr-1"}),
    );
    let old = k.ok(
        &w.chief,
        "memory-get",
        json!({"channel": "sage", "key": "adr-1", "history": true}),
    );
    assert_eq!(old["revisions"][0]["pinned"], json!(true));
    assert_eq!(
        (old["status"].clone(), old["superseded_by"].clone()),
        (json!("superseded"), json!("adr-2"))
    );
    k.ok(
        &k.owner,
        "memory-retract",
        json!({"channel": "sage", "key": "adr-2", "reason": "replaced by ADR 3"}),
    );
}

#[test]
fn cas_and_atomic_supersede() {
    let w = World::new();
    let k = &w.kit;
    assert_eq!(
        k.code(
            &w.member,
            "memory-put",
            json!({"channel": "sage", "key": "k1", "kind": "fact", "title": "T", "body": "B", "expect_rev": 1}),
        ),
        "memory_conflict"
    );
    k.ok(
        &w.member,
        "memory-put",
        json!({"channel": "sage", "key": "k1", "kind": "fact", "title": "T", "body": "B", "expect_rev": 0}),
    );
    let conflict = k.refused(
        &w.member,
        "memory-put",
        json!({"channel": "sage", "key": "k1", "kind": "fact", "title": "T2", "body": "B2", "expect_rev": 0}),
    );
    assert_eq!((conflict.code, conflict.status), ("memory_conflict", 409));
    assert!(conflict.cause.contains("rev 1") && conflict.cause.contains("not rev 0"));
    assert_eq!(
        k.code(
            &w.member,
            "memory-put",
            json!({"channel": "sage", "key": "k1", "kind": "fact", "title": "T2", "body": "B2", "supersedes": "k1"}),
        ),
        "bad_request"
    );
    assert_eq!(
        k.code(
            &w.member,
            "memory-put",
            json!({"channel": "sage", "key": "k2", "kind": "fact", "title": "T2", "body": "B2", "supersedes": "missing"}),
        ),
        "not_found"
    );
    let rep = k.ok(
        &w.member,
        "memory-put",
        json!({"channel": "sage", "key": "k2", "kind": "fact", "title": "T2", "body": "B2", "supersedes": "k1"}),
    );
    assert_eq!(rep["superseded"]["key"], "k1");
    assert_eq!(
        k.code(
            &w.member,
            "memory-put",
            json!({"channel": "sage", "key": "k3", "kind": "fact", "title": "T3", "body": "B3", "supersedes": "k1"}),
        ),
        "bad_request"
    );
}

#[test]
fn secrets_fail_closed_across_every_text_field_and_bounds_hold() {
    let w = World::new();
    let k = &w.kit;
    let fake_key = ["sk-", "ant-", "synthetic12345"].concat();
    let cases: Vec<(&str, Value)> = vec![
        (
            "memory-put",
            json!({"channel": "sage", "key": fake_key, "kind": "fact", "title": "T", "body": "B"}),
        ),
        (
            "memory-put",
            json!({"channel": "sage", "key": "s1", "kind": "fact", "title": fake_key, "body": "B"}),
        ),
        (
            "memory-put",
            json!({"channel": "sage", "key": "s2", "kind": "fact", "title": "T", "body": fake_key}),
        ),
        (
            "memory-put",
            json!({"channel": "sage", "key": "s3", "kind": "fact", "title": "T", "body": "B", "evidence": fake_key}),
        ),
        (
            "memory-put",
            json!({"channel": "sage", "key": "s4", "kind": "fact", "title": "T", "body": "B", "tags": [fake_key]}),
        ),
    ];
    for (op, body) in cases {
        let r = k.refused(&w.member, op, body);
        assert_eq!((r.code, r.status), ("bad_request", 422));
        assert!(!r.cause.contains(&fake_key), "secret leaked into refusal");
    }
    k.ok(
        &w.member,
        "memory-put",
        json!({"channel": "sage", "key": "s5", "kind": "fact", "title": "T", "body": "B"}),
    );
    let rr = k.refused(
        &w.member,
        "memory-retract",
        json!({"channel": "sage", "key": "s5", "reason": fake_key}),
    );
    assert_eq!((rr.code, rr.status), ("bad_request", 422));
    assert!(!rr.cause.contains(&fake_key));
    // Bounds & validation checks.
    for bad in [
        json!({"channel": "sage", "key": "b1", "kind": "fact", "title": "   ", "body": "B"}),
        json!({"channel": "sage", "key": "b2", "kind": "fact", "title": "T", "body": "   "}),
        json!({"channel": "sage", "key": "b3", "kind": "fact", "title": "T", "body": "B", "tags": ["a","b","c","d","e","f","g","h","i"]}),
        json!({"channel": "sage", "key": "b4", "kind": "fact", "title": "T", "body": "B", "tags": ["  "]}),
    ] {
        assert_eq!(k.code(&w.member, "memory-put", bad), "bad_request");
    }
    for large in [
        json!({"channel": "sage", "key": "l1", "kind": "fact", "title": "x".repeat(TITLE_BYTES + 1), "body": "B"}),
        json!({"channel": "sage", "key": "l2", "kind": "fact", "title": "T", "body": "x".repeat(MEMORY_BODY_BYTES + 1)}),
        json!({"channel": "sage", "key": "l3", "kind": "fact", "title": "T", "body": "B", "evidence": "x".repeat(MEMORY_EVIDENCE_BYTES + 1)}),
        json!({"channel": "sage", "key": "l4", "kind": "fact", "title": "T", "body": "B", "tags": ["x".repeat(MEMORY_TAG_BYTES + 1)]}),
    ] {
        assert_eq!(k.code(&w.member, "memory-put", large), "too_large");
    }
    assert_eq!(
        k.code(
            &w.member,
            "memory-retract",
            json!({"channel": "sage", "key": "s5", "reason": "  "})
        ),
        "bad_request"
    );
    assert_eq!(MEMORY_BODY_BYTES, 8_192);
    k.ok(&w.member, "memory-put", json!({"channel": "sage", "key": "exact-max", "kind": "fact", "title": "x".repeat(TITLE_BYTES), "body": "x".repeat(MEMORY_BODY_BYTES), "evidence": "x".repeat(MEMORY_EVIDENCE_BYTES), "tags": ["t1","t2","t3","t4","t5","t6","t7", "t".repeat(MEMORY_TAG_BYTES)]}));
    k.ok(
        &w.member,
        "memory-retract",
        json!({"channel": "sage", "key": "exact-max", "reason": "r".repeat(REASON_CHARS)}),
    );
    assert_eq!(
        k.code(
            &w.member,
            "memory-retract",
            json!({"channel": "sage", "key": "s5", "reason": "x".repeat(REASON_CHARS + 1)})
        ),
        "too_large"
    );
    // Channel cap refuses new active entry when already at MEMORY_PER_CHANNEL_MAX.
    let author = k.store.with(|i| {
        let raw: String = i
            .conn
            .query_row("SELECT id FROM agents LIMIT 1", [], |r| r.get(0))
            .expect("a");
        crate::ids::AgentId::parse(&raw).expect("id")
    });
    k.store.with(|i| {
        let tx = i.conn.unchecked_transaction().expect("tx");
        for idx in 0..MEMORY_PER_CHANNEL_MAX {
            let key = format!("cap-{idx}");
            crate::store::memory::append_and_upsert(
                &tx,
                &crate::store::memory::WriteRow {
                    channel: "sage",
                    key: &key,
                    rev: 1,
                    op: "put",
                    kind: crate::store::memory::MemoryKind::Fact,
                    status: crate::store::memory::MemoryStatus::Active,
                    pinned: false,
                    title: "t",
                    body: "b",
                    tags: &[],
                    evidence: None,
                    superseded_by: None,
                    retract_reason: None,
                    author: &author,
                    at: crate::ids::Millis(1),
                },
            )
            .expect("seed");
        }
        tx.commit().expect("commit");
    });
    k.ok(
        &w.member,
        "memory-put",
        json!({"channel": "sage", "key": "cap-0", "kind": "fact", "title": "u", "body": "u"}),
    );
    // Total heads cap includes superseded/retracted keys, so adding a new key fails even with --supersedes.
    assert_eq!(
        k.code(
            &w.member,
            "memory-put",
            json!({"channel": "sage", "key": "cap-replace", "kind": "fact", "title": "r", "body": "r", "supersedes": "cap-0"})
        ),
        "bad_request"
    );
    assert_eq!(
        k.code(
            &w.member,
            "memory-put",
            json!({"channel": "sage", "key": "over-cap", "kind": "fact", "title": "T", "body": "B"})
        ),
        "bad_request"
    );
}

#[test]
fn isolation_across_channels_bots_and_archived() {
    let w = World::new();
    let k = &w.kit;
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "proj-b", "title": "B", "project": "b"}),
    );
    k.ok(&w.chief, "memory-put", json!({"channel": "proj-b", "key": "secret-b", "kind": "fact", "title": "B only", "body": "hidden"}));
    k.ok(&w.chief, "memory-put", json!({"channel": "lounge", "key": "shared", "kind": "fact", "title": "Lounge", "body": "public"}));
    // Member cannot read or search proj-b.
    assert_eq!(
        k.code(
            &w.member,
            "memory-get",
            json!({"channel": "proj-b", "key": "secret-b"})
        ),
        "not_found"
    );
    let cross = k.ok(&w.member, "memory-search", json!({"query": "hidden"}));
    assert!(cross["memories"].as_array().expect("mem").is_empty());
    // Bot granted read on proj-b cannot see common room lounge.
    let (bv, bot) = k.issue(
        &w.chief,
        "identity-issue",
        json!({"kind": "bot", "handle": "membot", "harness": "bot", "model": "test-model", "max_claims": 0, "crew_limit": 0}),
    );
    let bh = bv["identity"]["handle"].as_str().expect("bot handle");
    k.ok(
        &w.chief,
        "grant",
        json!({"handle": bh, "channel": "proj-b", "grant": "read"}),
    );
    assert_eq!(
        k.code(
            &bot,
            "memory-get",
            json!({"channel": "lounge", "key": "shared"})
        ),
        "not_found"
    );
    let bot_hits = k.ok(&bot, "memory-search", json!({}));
    assert_eq!(bot_hits["memories"].as_array().expect("mem").len(), 1);
    assert_eq!(bot_hits["memories"][0]["channel"], "proj-b");
    // Archived channel refuses writes while staying readable.
    k.ok(&w.chief, "archive", json!({"channel": "proj-b"}));
    assert_eq!(
        k.code(
            &w.chief,
            "memory-put",
            json!({"channel": "proj-b", "key": "after", "kind": "fact", "title": "T", "body": "B"})
        ),
        "channel_archived"
    );
    assert_eq!(
        k.ok(
            &w.chief,
            "memory-get",
            json!({"channel": "proj-b", "key": "secret-b"})
        )["key"],
        "secret-b"
    );
}
