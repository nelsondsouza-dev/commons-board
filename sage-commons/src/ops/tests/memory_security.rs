//! Security, ranking-invariance, secret-rejection, and bounding tests for Shared Project Memory
//! (`ADR-0070` Slice 1, `#sage-dev t-415 seq 15380`).

use super::kit::World;
use crate::limits::{MEMORY_PER_CHANNEL_MAX, MEMORY_REVISIONS_PER_CHANNEL_MAX, PAGE_BYTES};
use crate::ops::memory::check_channel_caps;
use crate::token;
use serde_json::json;

fn keys(v: &serde_json::Value) -> Vec<String> {
    v["memories"]
        .as_array()
        .expect("memories")
        .iter()
        .map(|m| m["key"].as_str().expect("key").to_owned())
        .collect()
}

#[test]
fn hidden_channel_rows_never_change_search_order() {
    let w = World::new();
    let k = &w.kit;
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "proj-a", "title": "A", "project": "sage"}),
    );
    k.ok(
        &w.chief,
        "grant",
        json!({"handle": w.member_handle, "channel": "proj-a", "grant": "read"}),
    );
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "proj-a", "key": "k-body-only", "kind": "fact", "title": "Misc", "body": "alpha beta details"}),
    );
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "proj-a", "key": "k-beta-title", "kind": "fact", "title": "beta note", "body": "alpha context"}),
    );
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "proj-a", "key": "k-alpha-title", "kind": "fact", "title": "alpha note", "body": "beta context"}),
    );
    let before = keys(&k.ok(
        &w.member,
        "memory-search",
        json!({"channel": "proj-a", "query": "alpha beta"}),
    ));
    assert_eq!(before[2], "k-body-only");
    // Flood hidden channels (#sage and proj-hidden) with `alpha` to prove IDF cannot shift order.
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "proj-hidden", "title": "Hidden", "project": "h"}),
    );
    for idx in 0..50 {
        k.ok(
            &w.chief,
            "memory-put",
            json!({"channel": "proj-hidden", "key": format!("hid-{idx}"), "kind": "fact", "title": "alpha", "body": "alpha alpha alpha"}),
        );
    }
    let after = keys(&k.ok(
        &w.member,
        "memory-search",
        json!({"channel": "proj-a", "query": "alpha beta"}),
    ));
    assert_eq!(before, after, "hidden rows must never shift search order");
    // Title match scores higher than body-only match even across repeated queries.
    let single = keys(&k.ok(
        &w.member,
        "memory-search",
        json!({"channel": "proj-a", "query": "alpha"}),
    ));
    assert_eq!(single[0], "k-alpha-title");
    assert_eq!(single[2], "k-body-only");
}

#[test]
fn secrets_rejected_across_all_three_layers_and_never_echoed() {
    let w = World::new();
    let k = &w.kit;
    let tg = ["123456", ":", "ABCDEFghijklmnopQRSTuvwx123456789"].concat();
    let bearer = ["Bearer ", "abcdEFGH1234ijkl5678mnop"].concat();
    let sk_generic = ["sk-", "0123456789abcdef123456"].concat();
    let api_kv = ["api_key", "=", "secretvalue12345"].concat();
    let tok_kv = ["token", "=", "tokvalue12345678"].concat();
    let hex64 = token::mint();
    for secret in [&tg, &bearer, &sk_generic, &api_kv, &tok_kv, &hex64] {
        let r = k.refused(
            &w.member,
            "memory-put",
            json!({"channel": "sage", "key": "sec-body", "kind": "fact", "title": "T", "body": secret}),
        );
        assert_eq!((r.code, r.status), ("bad_request", 422));
        assert!(!r.cause.contains(secret) && !r.fix.contains(secret));
    }
    // Keys and supersedes must be checked before any NotFound/BadRequest echo, including slug parse errors.
    for slug_secret in [&sk_generic, &hex64, &tg, &bearer] {
        for (op, body) in [
            (
                "memory-put",
                json!({"channel": "sage", "key": slug_secret, "kind": "fact", "title": "T", "body": "B"}),
            ),
            (
                "memory-put",
                json!({"channel": "sage", "key": "ok-key", "kind": "fact", "title": "T", "body": "B", "supersedes": slug_secret}),
            ),
            (
                "memory-retract",
                json!({"channel": "sage", "key": slug_secret, "reason": "r"}),
            ),
            ("memory-get", json!({"channel": "sage", "key": slug_secret})),
        ] {
            let r = k.refused(&w.member, op, body);
            assert_eq!((r.code, r.status), ("bad_request", 422), "{op}");
            assert!(!r.cause.contains(slug_secret) && !r.fix.contains(slug_secret));
        }
    }
    let bad_slug = k.refused(
        &w.member,
        "memory-get",
        json!({"channel": "sage", "key": "Bad Slug"}),
    );
    assert_eq!((bad_slug.code, bad_slug.status), ("bad_request", 422));
    assert!(bad_slug.cause.contains("Bad Slug"));
    // 40-char git commit SHAs and non-64-hex words remain allowed.
    let sha40 = "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2";
    k.ok(
        &w.member,
        "memory-put",
        json!({"channel": "sage", "key": "sha-ok", "kind": "fact", "title": "SHA", "body": "ok", "evidence": sha40}),
    );
    for (idx, word) in ["a".repeat(63), "a".repeat(65), "z".repeat(64)]
        .iter()
        .enumerate()
    {
        k.ok(
            &w.member,
            "memory-put",
            json!({"channel": "sage", "key": format!("hex-ok-{idx}"), "kind": "fact", "title": "NonTok", "body": word}),
        );
    }
}

#[test]
fn history_and_search_paging_and_total_caps_are_bounded() {
    let w = World::new();
    let k = &w.kit;
    for rev in 1..=6 {
        k.ok(
            &w.member,
            "memory-put",
            json!({"channel": "sage", "key": "hist-k", "kind": "learning", "title": format!("rev {rev}"), "body": "x".repeat(7_000)}),
        );
    }
    let lim2 = k.ok(
        &w.member,
        "memory-get",
        json!({"channel": "sage", "key": "hist-k", "history": true, "limit": 2}),
    );
    assert_eq!(lim2["revisions"].as_array().expect("revs").len(), 2);
    assert_eq!(lim2["history_truncated"], json!(true));
    let by_bytes = k.ok(
        &w.member,
        "memory-get",
        json!({"channel": "sage", "key": "hist-k", "history": true, "limit": 10}),
    );
    let revs = by_bytes["revisions"].as_array().expect("revs");
    assert!(revs.len() < 6 && !revs.is_empty());
    assert!(revs.iter().map(|v| v.to_string().len()).sum::<usize>() <= PAGE_BYTES);
    assert_eq!(by_bytes["history_truncated"], json!(true));
    let fit = k.ok(
        &w.member,
        "memory-get",
        json!({"channel": "sage", "key": "hist-k", "history": true, "limit": 1}),
    );
    assert_eq!(fit["revisions"].as_array().expect("revs").len(), 1);
    assert_eq!(fit["history_truncated"], json!(true));
    k.ok(
        &w.member,
        "memory-put",
        json!({"channel": "sage", "key": "one-rev", "kind": "fact", "title": "t", "body": "b"}),
    );
    let one = k.ok(
        &w.member,
        "memory-get",
        json!({"channel": "sage", "key": "one-rev", "history": true}),
    );
    assert_eq!(one["history_truncated"], json!(false));
    // Exact PAGE_BYTES boundary: four revisions summing to exactly PAGE_BYTES must all fit.
    let body_len = 8_000usize;
    for _ in 0..3 {
        k.ok(
            &w.member,
            "memory-put",
            json!({"channel": "sage", "key": "eq-k", "kind": "fact", "title": "eq", "body": "a".repeat(body_len)}),
        );
    }
    let eq3 = k.ok(
        &w.member,
        "memory-get",
        json!({"channel": "sage", "key": "eq-k", "history": true, "limit": 10}),
    );
    let revs3 = eq3["revisions"].as_array().expect("revs3");
    let sum3: usize = revs3.iter().map(|v| v.to_string().len()).sum();
    let r3 = &revs3[2];
    let overhead = r3.to_string().len() - body_len;
    let seq3 = r3["seq"].as_i64().expect("seq3");
    let seq_extra = (seq3 + 1).to_string().len() - seq3.to_string().len();
    let body4_len = PAGE_BYTES - sum3 - overhead - seq_extra;
    k.ok(
        &w.member,
        "memory-put",
        json!({"channel": "sage", "key": "eq-k", "kind": "fact", "title": "eq", "body": "a".repeat(body4_len)}),
    );
    let eq4 = k.ok(
        &w.member,
        "memory-get",
        json!({"channel": "sage", "key": "eq-k", "history": true, "limit": 10}),
    );
    let eq_revs = eq4["revisions"].as_array().expect("eq_revs");
    assert_eq!(
        eq_revs.iter().map(|v| v.to_string().len()).sum::<usize>(),
        PAGE_BYTES
    );
    assert_eq!(eq_revs.len(), 4);
    assert_eq!(eq4["history_truncated"], json!(false));
    // Keyset pagination across 3 pages + invalid cursor refusals (covers title/key/tag scoring).
    for idx in 0..5 {
        k.ok(
            &w.member,
            "memory-put",
            json!({"channel": "sage", "key": format!("pg-item-{idx}"), "kind": "fact", "title": "page item", "body": "item", "tags": ["item"]}),
        );
    }
    let p1 = k.ok(
        &w.member,
        "memory-search",
        json!({"channel": "sage", "query": "item", "limit": 2}),
    );
    assert_eq!(keys(&p1).len(), 2);
    assert_eq!(p1["truncated"], json!(true));
    let c1 = p1["next_after"].as_str().expect("c1");
    let p2 = k.ok(
        &w.member,
        "memory-search",
        json!({"channel": "sage", "query": "item", "limit": 2, "after": c1}),
    );
    assert_eq!(keys(&p2).len(), 2);
    assert_eq!(p2["truncated"], json!(true));
    let c2 = p2["next_after"].as_str().expect("c2");
    let p3 = k.ok(
        &w.member,
        "memory-search",
        json!({"channel": "sage", "query": "item", "limit": 2, "after": c2}),
    );
    assert_eq!(keys(&p3).len(), 1);
    assert_eq!(p3["truncated"], json!(false));
    for bad_cur in ["no-colon", "other:one-rev", "sage:missing-key"] {
        assert_eq!(
            k.code(
                &w.member,
                "memory-search",
                json!({"channel": "sage", "after": bad_cur})
            ),
            "bad_request",
            "{bad_cur}"
        );
    }
    // Total channel caps (heads + revisions) and boundary checks.
    assert_eq!(
        (MEMORY_PER_CHANNEL_MAX, MEMORY_REVISIONS_PER_CHANNEL_MAX),
        (10_000, 100_000)
    );
    k.store.with(|i| {
        let tx = i.conn.unchecked_transaction().expect("tx");
        let heads = crate::store::memory::count_heads(&tx, "sage").expect("h");
        let revs = crate::store::memory::count_revisions(&tx, "sage").expect("r");
        assert!(check_channel_caps(&tx, "sage", true, heads + 1, revs + 1, 1).is_ok());
        assert!(check_channel_caps(&tx, "sage", true, heads, revs + 10, 1).is_err());
        assert!(check_channel_caps(&tx, "sage", false, heads, revs + 1, 1).is_ok());
        assert!(check_channel_caps(&tx, "sage", false, heads, revs, 1).is_err());
        assert!(check_channel_caps(&tx, "sage", false, heads, revs + 1, 2).is_err());
    });
}

#[test]
fn keyset_cursor_orders_by_score_pinned_and_updated_at() {
    let w = World::new();
    let k = &w.kit;
    // Same updated_at tie-breaker tests score (20 vs 0) and pinned (true vs false).
    // Earlier timestamp row tests updated_at descending when score and pinned match.
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "ord-old", "kind": "fact", "title": "plain", "body": "zeta", "tags": []}),
    );
    k.advance_secs(10);
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "ord-new", "kind": "fact", "title": "plain", "body": "zeta", "tags": []}),
    );
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "ord-pin", "kind": "fact", "title": "plain", "body": "zeta", "tags": [], "pinned": true}),
    );
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "ord-zeta", "kind": "fact", "title": "zeta", "body": "zeta", "tags": ["zeta"]}),
    );
    let mut seen = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let mut req = json!({"channel": "sage", "query": "zeta", "limit": 1});
        if let Some(c) = after.as_deref() {
            req["after"] = json!(c);
        }
        let page = k.ok(&w.chief, "memory-search", req);
        seen.extend(keys(&page));
        if page["truncated"] == json!(false) {
            break;
        }
        after = Some(page["next_after"].as_str().expect("next_after").to_owned());
    }
    assert_eq!(seen, vec!["ord-zeta", "ord-pin", "ord-new", "ord-old"]);
}

#[test]
fn non_ascii_search_pagination_terminates_without_repeating_page_one() {
    let w = World::new();
    let k = &w.kit;
    for idx in 0..5 {
        k.ok(
            &w.chief,
            "memory-put",
            json!({"channel": "sage", "key": format!("ecole-{idx}"), "kind": "fact", "title": "École note", "body": "accent"}),
        );
    }
    for query in ["École", "école"] {
        let mut seen = Vec::new();
        let mut after: Option<String> = None;
        let mut pages = 0usize;
        loop {
            pages += 1;
            assert!(pages <= 5, "non-ASCII pagination looped for {query}");
            let mut req = json!({"channel": "sage", "query": query, "limit": 2});
            if let Some(c) = after.as_deref() {
                req["after"] = json!(c);
            }
            let page = k.ok(&w.chief, "memory-search", req);
            seen.extend(keys(&page));
            if page["truncated"] == json!(false) {
                break;
            }
            after = Some(page["next_after"].as_str().expect("next_after").to_owned());
        }
        assert_eq!(pages, 3, "{query}");
        seen.sort();
        assert_eq!(
            seen,
            vec!["ecole-0", "ecole-1", "ecole-2", "ecole-3", "ecole-4"],
            "{query}"
        );
    }
}

#[test]
fn revision_cap_exempts_retract_and_unpin() {
    let w = World::new();
    let k = &w.kit;
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "pin-k", "kind": "adr", "title": "Pin", "body": "p", "pinned": true}),
    );
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "plain-k", "kind": "fact", "title": "Plain", "body": "x"}),
    );
    let author = k.store.with(|i| {
        let raw: String = i
            .conn
            .query_row("SELECT id FROM agents LIMIT 1", [], |r| r.get(0))
            .expect("agent");
        crate::ids::AgentId::parse(&raw).expect("id")
    });
    k.store.with(|i| {
        let tx = i.conn.unchecked_transaction().expect("tx");
        let target = u32::try_from(MEMORY_REVISIONS_PER_CHANNEL_MAX - 2).expect("fit u32");
        for rev in 1..=target {
            crate::store::memory::append_and_upsert(
                &tx,
                &crate::store::memory::WriteRow {
                    channel: "sage",
                    key: "seed-k",
                    rev,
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
    assert_eq!(
        k.code(
            &w.chief,
            "memory-put",
            json!({"channel": "sage", "key": "plain-k", "kind": "fact", "title": "Plain", "body": "edit"})
        ),
        "bad_request"
    );
    assert_eq!(
        k.code(
            &w.chief,
            "memory-put",
            json!({"channel": "sage", "key": "pin-k", "kind": "adr", "title": "Pin", "body": "edit", "pinned": true})
        ),
        "bad_request"
    );
    assert_eq!(
        k.code(
            &w.chief,
            "memory-put",
            json!({"channel": "sage", "key": "pin-k", "kind": "adr", "title": "Pin", "body": "unpin", "pinned": false, "supersedes": "plain-k"})
        ),
        "bad_request"
    );
    let unpinned = k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "pin-k", "kind": "adr", "title": "Pin", "body": "unpin", "pinned": false}),
    );
    assert_eq!(unpinned["pinned"], json!(false));
    let ret_plain = k.ok(
        &w.chief,
        "memory-retract",
        json!({"channel": "sage", "key": "plain-k", "reason": "cleanup"}),
    );
    assert_eq!(ret_plain["status"], json!("retracted"));
    let ret_pin = k.ok(
        &w.chief,
        "memory-retract",
        json!({"channel": "sage", "key": "pin-k", "reason": "cleanup"}),
    );
    assert_eq!(ret_pin["status"], json!("retracted"));
}
