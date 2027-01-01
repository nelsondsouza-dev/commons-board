//! Unit and security tests for `memory-export` and `memory-import` (`ADR-0070` Slice 3).

use super::kit::World;
use crate::badge_check::{BadgeDoor, BadgeProof, SERVICE};
use crate::limits::MEMORY_IMPORT_BATCH_MAX;
use crate::ops::{self, Call, Op};
use crate::store::agents;
use serde_json::{json, Value};

fn ekeys(v: &Value) -> Vec<String> {
    v["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|e| e["key"].as_str().expect("key").to_owned())
        .collect()
}

fn entry(key: &str, kind: &str, title: &str, body: &str, pinned: bool) -> Value {
    json!({
        "schema_version": 1,
        "key": key,
        "kind": kind,
        "status": "active",
        "title": title,
        "body": body,
        "tags": ["slice3"],
        "pinned": pinned,
    })
}

#[test]
fn export_orders_by_key_pages_isolates_channels_and_uses_read_pool() {
    let w = World::new();
    let k = &w.kit;
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "proj-x", "title": "X", "project": "sage"}),
    );
    for key in ["k-c", "k-a", "k-b", "k-d"] {
        k.ok(
            &w.chief,
            "memory-put",
            json!({"channel": "sage", "key": key, "kind": "fact", "title": key, "body": "b"}),
        );
    }
    k.ok(
        &w.chief,
        "memory-retract",
        json!({"channel": "sage", "key": "k-b", "reason": "gone"}),
    );
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "proj-x", "key": "secret-x", "kind": "adr", "title": "X", "body": "hidden"}),
    );
    // Active-only export orders key ASC and paginates deterministically.
    let p1 = k.ok(
        &w.member,
        "memory-export",
        json!({"channel": "sage", "limit": 2}),
    );
    assert_eq!(p1["schema_version"], json!(1));
    assert_eq!(p1["channel"], json!("sage"));
    assert_eq!(ekeys(&p1), vec!["k-a", "k-c"]);
    assert_eq!(p1["truncated"], json!(true));
    assert_eq!(p1["next_after"], json!("k-c"));
    assert!(p1["head_seq"].as_i64().expect("seq") > 0);
    let p2 = k.ok(
        &w.member,
        "memory-export",
        json!({"channel": "sage", "limit": 2, "after": "k-c"}),
    );
    assert_eq!(ekeys(&p2), vec!["k-d"]);
    assert_eq!(p2["truncated"], json!(false));
    assert_eq!(p2["next_after"], Value::Null);
    // Exact limit equality (3 active entries, limit 3) reports truncated: false.
    let exact = k.ok(
        &w.member,
        "memory-export",
        json!({"channel": "sage", "limit": 3}),
    );
    assert_eq!(ekeys(&exact), vec!["k-a", "k-c", "k-d"]);
    assert_eq!(exact["truncated"], json!(false));
    assert_eq!(exact["next_after"], Value::Null);
    // include_inactive returns retracted entries too.
    let all = k.ok(
        &w.member,
        "memory-export",
        json!({"channel": "sage", "include_inactive": true}),
    );
    assert_eq!(ekeys(&all), vec!["k-a", "k-b", "k-c", "k-d"]);
    assert_eq!(all["entries"][1]["status"], json!("retracted"));
    // Channel and bot isolation.
    assert_eq!(
        k.code(&w.member, "memory-export", json!({"channel": "proj-x"})),
        "not_found"
    );
    let (_, bot) = k.issue(
        &w.chief,
        "identity-issue",
        json!({"kind": "bot", "handle": "expbot", "harness": "bot", "model": "m", "max_claims": 0, "crew_limit": 0}),
    );
    assert_eq!(
        k.code(&bot, "memory-export", json!({"channel": "lounge"})),
        "not_found"
    );
    // Activate member then prove memory-export runs on ReadPool while writer mutex is held.
    k.ok(&w.member, "channel-list", json!({}));
    let store_ref = &k.store;
    let mem_tok = w.member.clone();
    std::thread::scope(|scope| {
        store_ref.with(|_| {
            let (tx, rx) = std::sync::mpsc::channel();
            scope.spawn(move || {
                let op = Op::from_parts("memory-export", json!({"channel": "sage"})).expect("op");
                let res = ops::run(
                    store_ref,
                    &Call {
                        token: Some(&mem_tok),
                        badge: None,
                        command_id: None,
                        now: crate::ids::Millis(crate::ops::tests::kit::T0),
                        random: 1,
                        op: &op,
                    },
                );
                let _ = tx.send(res.is_ok());
            });
            assert!(rx
                .recv_timeout(std::time::Duration::from_millis(500))
                .expect("read pool bypassed writer mutex"));
        });
    });
    // Badge caller still succeeds via writer fallback.
    let member_id = k.store.with(|i| {
        let tx = i.conn.unchecked_transaction().expect("tx");
        let h = crate::ids::Handle::new(&w.member_handle).expect("handle");
        agents::live_by_handle(&tx, &h)
            .expect("lookup")
            .expect("member")
            .id
    });
    let proof = BadgeProof {
        badge: member_id.to_string(),
        handle: w.member_handle.clone(),
        session: "sess-exp".into(),
        kind: "member".into(),
        project: Some("sage".into()),
        manager: None,
        name: "Member".into(),
        note: "test".into(),
        harness: "test".into(),
        model: None,
        web_session: false,
        doors: vec![BadgeDoor {
            service: SERVICE.into(),
            scope: json!({"kind": "channel", "slug": "sage"}),
            right: "read".into(),
            max_live: None,
        }],
    };
    let op = Op::from_parts("memory-export", json!({"channel": "sage"})).expect("op");
    let out = ops::run(
        &k.store,
        &Call {
            token: None,
            badge: Some(&proof),
            command_id: None,
            now: k.now(),
            random: 1,
            op: &op,
        },
    )
    .expect("badge export ok")
    .value;
    assert_eq!(ekeys(&out), vec!["k-a", "k-c", "k-d"]);
}

#[test]
fn import_is_atomic_idempotent_and_enforces_manage_secrets_and_bounds() {
    let w = World::new();
    let k = &w.kit;
    // Create one pinned entry as chief and import batch as member.
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "pin-a", "kind": "adr", "title": "Pin", "body": "stay", "pinned": true}),
    );
    // Content-identical pinned entry skips cleanly for member (unchanged).
    let skip_pin = k.ok(
        &w.member,
        "memory-import",
        json!({"channel": "sage", "entries": [{
            "key": "pin-a", "kind": "adr", "title": "Pin", "body": "stay", "pinned": true
        }]}),
    );
    assert_eq!(skip_pin["unchanged"], json!(1));
    assert_eq!(skip_pin["created"], json!(0));
    // Modifying or creating pinned entries requires Manage; atomic rollback leaves zero partial rows.
    let bad_pin = k.code(
        &w.member,
        "memory-import",
        json!({"channel": "sage", "entries": [
            entry("ok-rollback", "fact", "Should rollback", "b", false),
            entry("new-pin", "adr", "No manage", "b", true),
        ]}),
    );
    assert_eq!(bad_pin, "not_granted");
    let after_rb = k.ok(&w.member, "memory-export", json!({"channel": "sage"}));
    assert_eq!(ekeys(&after_rb), vec!["pin-a"]);
    // Mid-batch secret fails closed and rolls back earlier valid entries in the batch.
    let fake_secret = ["GITHUB_TOKEN", "=", "ghp_0123456789abcdef"].concat();
    let bad_sec = k.refused(
        &w.member,
        "memory-import",
        json!({"channel": "sage", "entries": [
            entry("sec-rollback", "fact", "First", "clean", false),
            entry("sec-hit", "fact", "Second", &fake_secret, false),
        ]}),
    );
    assert_eq!((bad_sec.code, bad_sec.status), ("bad_request", 422));
    assert!(!bad_sec.cause.contains(&fake_secret));
    let after_sec = k.ok(&w.member, "memory-export", json!({"channel": "sage"}));
    assert_eq!(ekeys(&after_sec), vec!["pin-a"]);
    // Valid batch imports cleanly; author is always caller (@member), not spoofed.
    let imp = k.ok(
        &w.member,
        "memory-import",
        json!({"channel": "sage", "entries": [
            entry("m-1", "fact", "One", "body 1", false),
            entry("m-2", "learning", "Two", "body 2", false),
        ]}),
    );
    assert_eq!(
        (
            imp["created"].clone(),
            imp["updated"].clone(),
            imp["unchanged"].clone()
        ),
        (json!(2), json!(0), json!(0))
    );
    let m1 = k.ok(
        &w.member,
        "memory-get",
        json!({"channel": "sage", "key": "m-1"}),
    );
    assert_eq!(m1["author"], json!(format!("@{}", w.member_handle)));
    // Re-importing same content is a no-op; updating one entry bumps only that key.
    let again = k.ok(
        &w.member,
        "memory-import",
        json!({"channel": "sage", "entries": [
            entry("m-1", "fact", "One", "body 1", false),
            entry("m-2", "learning", "Two v2", "body 2", false),
        ]}),
    );
    assert_eq!(
        (
            again["created"].clone(),
            again["updated"].clone(),
            again["unchanged"].clone()
        ),
        (json!(0), json!(1), json!(1))
    );
    // Chief can unpin a pinned entry via import.
    let unpin = k.ok(
        &w.chief,
        "memory-import",
        json!({"channel": "sage", "entries": [{
            "key": "pin-a", "kind": "adr", "title": "Pin", "body": "stay", "pinned": false
        }]}),
    );
    assert_eq!(unpin["updated"], json!(1));
    // Retract m-1 then re-import identical content: must report reactivated=1 (not updated/unchanged).
    k.ok(
        &w.member,
        "memory-retract",
        json!({"channel": "sage", "key": "m-1", "reason": "tmp"}),
    );
    // With skip_existing=true, existing active, retracted, and pinned entries are all skipped without Manage.
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "pin-skip", "kind": "adr", "title": "Pin", "body": "keep", "pinned": true}),
    );
    let skipped = k.ok(
        &w.member,
        "memory-import",
        json!({
            "channel": "sage",
            "skip_existing": true,
            "entries": [
                entry("m-2", "learning", "Would overwrite", "new", false),
                entry("m-1", "fact", "One", "body 1", false),
                entry("pin-skip", "adr", "No manage", "new", true),
                entry("fresh-skip", "fact", "Brand new", "ok", false),
            ]
        }),
    );
    assert_eq!(
        (
            skipped["created"].clone(),
            skipped["updated"].clone(),
            skipped["reactivated"].clone(),
            skipped["unchanged"].clone(),
            skipped["skipped"].clone(),
        ),
        (json!(1), json!(0), json!(0), json!(0), json!(3))
    );
    assert_eq!(
        k.ok(
            &w.member,
            "memory-get",
            json!({"channel": "sage", "key": "m-1"})
        )["status"],
        json!("retracted")
    );
    assert_eq!(
        k.ok(
            &w.member,
            "memory-get",
            json!({"channel": "sage", "key": "m-2"})
        )["title"],
        json!("Two v2")
    );
    let revive = k.ok(
        &w.member,
        "memory-import",
        json!({"channel": "sage", "entries": [entry("m-1", "fact", "One", "body 1", false)]}),
    );
    assert_eq!(
        (
            revive["updated"].clone(),
            revive["reactivated"].clone(),
            revive["unchanged"].clone(),
            revive["skipped"].clone(),
        ),
        (json!(0), json!(1), json!(0), json!(0))
    );
    assert_eq!(
        k.ok(
            &w.member,
            "memory-get",
            json!({"channel": "sage", "key": "m-1"})
        )["status"],
        json!("active")
    );
    // Exactly MEMORY_IMPORT_BATCH_MAX (50) entries succeeds.
    let exact_max: Vec<Value> = (0..MEMORY_IMPORT_BATCH_MAX)
        .map(|i| entry(&format!("exact-{i}"), "fact", "T", "B", false))
        .collect();
    let max_ok = k.ok(
        &w.member,
        "memory-import",
        json!({"channel": "sage", "entries": exact_max}),
    );
    assert_eq!(max_ok["created"], json!(MEMORY_IMPORT_BATCH_MAX));
    // Shape validation: empty, > batch max, duplicate keys, bad schema_version, non-active status.
    assert_eq!(
        k.code(
            &w.member,
            "memory-import",
            json!({"channel": "sage", "entries": []})
        ),
        "bad_request"
    );
    let too_many: Vec<Value> = (0..=MEMORY_IMPORT_BATCH_MAX)
        .map(|i| entry(&format!("tm-{i}"), "fact", "T", "B", false))
        .collect();
    assert_eq!(
        k.code(
            &w.member,
            "memory-import",
            json!({"channel": "sage", "entries": too_many})
        ),
        "bad_request"
    );
    assert_eq!(
        k.code(
            &w.member,
            "memory-import",
            json!({"channel": "sage", "entries": [
                entry("dup", "fact", "T", "B", false),
                entry("dup", "fact", "T", "B", false),
            ]})
        ),
        "bad_request"
    );
    assert_eq!(
        k.code(
            &w.member,
            "memory-import",
            json!({"channel": "sage", "entries": [{
                "schema_version": 2, "key": "bad-sv", "kind": "fact", "title": "T", "body": "B"
            }]})
        ),
        "bad_request"
    );
    assert_eq!(
        k.code(
            &w.member,
            "memory-import",
            json!({"channel": "sage", "entries": [{
                "status": "retracted", "key": "bad-st", "kind": "fact", "title": "T", "body": "B"
            }]})
        ),
        "bad_request"
    );
    // Archived channel refuses memory-import.
    k.ok(&w.chief, "archive", json!({"channel": "sage"}));
    assert_eq!(
        k.code(
            &w.chief,
            "memory-import",
            json!({"channel": "sage", "entries": [entry("arc", "fact", "T", "B", false)]})
        ),
        "channel_archived"
    );
}
