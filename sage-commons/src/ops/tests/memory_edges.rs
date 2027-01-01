//! Edge and send-back regression tests for shared project memory (`ADR-0070` Slice 2,
//! `#sage-dev t-415 seq 15450`).

use super::kit::World;
use crate::badge_check::{BadgeDoor, BadgeProof, SERVICE};
use crate::ids::{AgentId, Handle};
use crate::ops::{self, Call, Op};
use crate::store::agents;
use serde_json::{json, Value};

fn hkeys(v: &Value) -> Vec<String> {
    v["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|m| m["key"].as_str().expect("key").to_owned())
        .collect()
}

fn badge_proof(badge: &str, handle: &str, name: &str, doors: Vec<BadgeDoor>) -> BadgeProof {
    BadgeProof {
        badge: badge.to_owned(),
        handle: handle.to_owned(),
        session: "sess-mem-edge".to_owned(),
        kind: "member".to_owned(),
        project: Some("sage".to_owned()),
        manager: None,
        name: name.to_owned(),
        note: "test badge".to_owned(),
        harness: "test".to_owned(),
        model: None,
        web_session: false,
        doors,
    }
}

fn run_badge_op(w: &World, proof: &BadgeProof, name: &str, body: Value) -> Value {
    let op = Op::from_parts(name, body).expect("op");
    ops::run(
        &w.kit.store,
        &Call {
            token: None,
            badge: Some(proof),
            command_id: None,
            now: w.kit.now(),
            random: 1,
            op: &op,
        },
    )
    .expect("badge op ok")
    .value
}

#[test]
fn badge_memory_reads_succeed_with_doors_and_projection() {
    let w = World::new();
    let k = &w.kit;
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "badge-seed", "kind": "fact", "title": "Badge", "body": "ok"}),
    );
    let doors = vec![
        BadgeDoor {
            service: SERVICE.to_owned(),
            scope: json!({"kind": "channel", "slug": "sage"}),
            right: "read".to_owned(),
            max_live: None,
        },
        BadgeDoor {
            service: SERVICE.to_owned(),
            scope: json!({"kind": "channel", "slug": "sage"}),
            right: "claim".to_owned(),
            max_live: Some(3),
        },
    ];
    let member_id = k.store.with(|i| {
        let tx = i.conn.unchecked_transaction().expect("tx");
        let h = Handle::new(&w.member_handle).expect("handle");
        agents::live_by_handle(&tx, &h)
            .expect("lookup")
            .expect("member")
            .id
    });
    let existing = badge_proof(
        &member_id.to_string(),
        &w.member_handle,
        "Member",
        doors.clone(),
    );
    for (name, body) in [
        ("memory-hydrate", json!({"channel": "sage"})),
        (
            "memory-get",
            json!({"channel": "sage", "key": "badge-seed"}),
        ),
        ("memory-search", json!({"channel": "sage"})),
    ] {
        let out = run_badge_op(&w, &existing, name, body);
        assert!(out.is_object(), "{name}");
    }
    let fresh_id = AgentId::parse("01960000-0000-7000-8000-00000000babe").expect("id");
    let fresh = badge_proof(&fresh_id.to_string(), "badgefresh", "Fresh", doors);
    let hyd = run_badge_op(&w, &fresh, "memory-hydrate", json!({"channel": "sage"}));
    assert_eq!(hkeys(&hyd), vec!["badge-seed"]);
    let got = run_badge_op(
        &w,
        &fresh,
        "memory-get",
        json!({"channel": "sage", "key": "badge-seed"}),
    );
    assert_eq!(got["key"], json!("badge-seed"));
    let srch = run_badge_op(&w, &fresh, "memory-search", json!({"channel": "sage"}));
    assert_eq!(srch["memories"].as_array().expect("mems").len(), 1);
    k.store.with(|i| {
        let tx = i.conn.unchecked_transaction().expect("tx");
        let existing_who = agents::get(&tx, &member_id).expect("get").expect("member");
        assert_eq!(existing_who.limits.max_claims, 1);
        let fresh_who = agents::get(&tx, &fresh_id).expect("get").expect("fresh");
        assert_eq!(fresh_who.limits.max_claims, 3);
    });
}

#[test]
fn search_cursor_rejects_i64_min_and_negative_values_without_panic() {
    let w = World::new();
    let k = &w.kit;
    for i in 0..2 {
        k.ok(
            &w.chief,
            "memory-put",
            json!({
                "channel": "sage",
                "key": format!("rng-{i}"),
                "kind": "fact",
                "title": "plain",
                "body": "needleword"
            }),
        );
    }
    for query in [Some("needleword"), None] {
        let mut req = json!({"channel": "sage", "limit": 1});
        if let Some(q) = query {
            req["query"] = json!(q);
        }
        let p1 = k.ok(&w.member, "memory-search", req);
        let fp = p1["next_after"]
            .as_str()
            .expect("next_after")
            .split(':')
            .nth(1)
            .expect("fp")
            .to_owned();
        for bad_cursor in [
            format!("v1:{fp}:{}:0:1:sage:rng-0", i64::MIN),
            format!("v1:{fp}:-1:0:1:sage:rng-0"),
            format!("v1:{fp}:0:0:{}:sage:rng-0", i64::MIN),
            format!("v1:{fp}:0:0:-1:sage:rng-0"),
        ] {
            let mut r = json!({"channel": "sage", "after": bad_cursor});
            if let Some(q) = query {
                r["query"] = json!(q);
            }
            assert_eq!(
                k.code(&w.member, "memory-search", r),
                "bad_request",
                "{bad_cursor}"
            );
        }
        let mut zero_req = json!({"channel": "sage", "after": format!("v1:{fp}:0:0:0:sage:rng-0")});
        if let Some(q) = query {
            zero_req["query"] = json!(q);
        }
        let zero_ok = k.ok(&w.member, "memory-search", zero_req);
        assert!(zero_ok["memories"].is_array());
    }
}

#[test]
fn secret_guard_masks_only_value_position_and_drops_git_object_labels() {
    let w = World::new();
    let k = &w.kit;
    let hex64 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let hex40 = &hex64[..40];
    let bad_access = ["$", "access_token", "=", "secretvalue12345"].concat();
    let bad_token = ["$", "token", "=", "secretvalue12345"].concat();
    let bad_sk = ["$", "sk", "-", "0123456789abcdef123456"].concat();
    let bad_key_sk = ["KEY=", "$", "sk", "-", "0123456789abcdef123456"].concat();
    let bad_bearer = ["$", "Bearer", " ", "abcdEFGH1234ijkl5678mnop"].concat();
    let bad_key_bearer = ["KEY=", "$", "Bearer", " ", "abcdEFGH1234ijkl5678mnop"].concat();
    let bad_pw_lower_hash = ["PASSWORD", "=", "$", "ecret#9x"].concat();
    let bad_pw_upper_hash = ["PASSWORD", "=", "$", "ECRET#9x"].concat();
    let bad_pw_dot = ["PASSWORD", "=", "$", "ECRET.9x"].concat();
    let bad_pw_star = ["PASSWORD", "=", "$", "ECRET*9x"].concat();
    let bad_commit = format!("commit {hex64}");
    let bad_tree = format!("tree {hex64}");
    let bad_blob = format!("blob {hex64}");
    for bad in [
        &bad_access,
        &bad_token,
        &bad_sk,
        &bad_key_sk,
        &bad_bearer,
        &bad_key_bearer,
        &bad_pw_lower_hash,
        &bad_pw_upper_hash,
        &bad_pw_dot,
        &bad_pw_star,
        &bad_commit,
        &bad_tree,
        &bad_blob,
    ] {
        let r = k.refused(
            &w.member,
            "memory-put",
            json!({"channel": "sage", "key": "sec-pos", "kind": "fact", "title": "T", "body": bad}),
        );
        assert_eq!((r.code, r.status), ("bad_request", 422), "{bad}");
        assert!(!r.cause.contains(bad) && !r.fix.contains(bad));
    }
    for (idx, ok_body) in [
        "TOKEN=$MY_VAR".to_owned(),
        "TOKEN=\"$MY_VAR\"".to_owned(),
        "TOKEN='$MY_VAR'".to_owned(),
        "TOKEN=`$MY_VAR`".to_owned(),
        "Bearer $API_TOKEN".to_owned(),
        "Authorization: Bearer \"${API_TOKEN}\"".to_owned(),
        "TOKEN=$MY_TOKEN.".to_owned(),
        "TOKEN=$MY_TOKEN|cat".to_owned(),
        "TOKEN=$MY_TOKEN\\n".to_owned(),
        "TOKEN=$MY_TOKEN # note".to_owned(),
        "**TOKEN=$MY_TOKEN**".to_owned(),
        format!("commit {hex40}"),
        format!("sha256:{hex64}"),
        format!("blake3:{hex64}"),
    ]
    .into_iter()
    .enumerate()
    {
        k.ok(
            &w.member,
            "memory-put",
            json!({"channel": "sage", "key": format!("ok-pos-{idx}"), "kind": "fact", "title": "OK", "body": ok_body}),
        );
    }
}

#[test]
fn hydrate_skips_oversized_newest_entry_and_packs_smaller_entries() {
    let w = World::new();
    let k = &w.kit;
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "small-old", "kind": "fact", "title": "Small", "body": "tiny"}),
    );
    k.advance_secs(10);
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "huge-pin", "kind": "adr", "title": "Huge", "body": "x".repeat(2000), "pinned": true}),
    );
    let out = k.ok(
        &w.member,
        "memory-hydrate",
        json!({"channel": "sage", "max_bytes": 500}),
    );
    assert_eq!(out["included_count"], json!(1));
    assert_eq!(out["omitted_count"], json!(1));
    assert!(out["used_bytes"].as_u64().expect("used") <= 500);
    assert_eq!(hkeys(&out), vec!["small-old"]);
}

#[test]
fn hydrate_etag_binds_filters_and_rejects_malformed_since() {
    let w = World::new();
    let k = &w.kit;
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "proj-e", "title": "E", "project": "sage"}),
    );
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "unpin-e", "kind": "fact", "title": "U", "body": "u"}),
    );
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "pin-e", "kind": "adr", "title": "P", "body": "p", "pinned": true}),
    );
    let pin = k.ok(
        &w.member,
        "memory-hydrate",
        json!({"channel": "sage", "pinned_only": true}),
    );
    let pin_etag = pin["etag"].as_str().expect("pin etag");
    // pinned_only etag passed to full hydrate must return unchanged=false with all entries.
    let full = k.ok(
        &w.member,
        "memory-hydrate",
        json!({"channel": "sage", "since": pin_etag}),
    );
    assert_eq!(full["unchanged"], json!(false));
    assert_eq!(hkeys(&full), vec!["pin-e", "unpin-e"]);
    let full_etag = full["etag"].as_str().expect("full etag");
    let seq_before = full["head_seq"].as_i64().expect("head_seq");
    assert!(seq_before > 0);
    // Changing max_bytes, kinds, or channel must miss the etag.
    let diff_budget = k.ok(
        &w.member,
        "memory-hydrate",
        json!({"channel": "sage", "max_bytes": 1000, "since": full_etag}),
    );
    assert_eq!(diff_budget["unchanged"], json!(false));
    let diff_kinds = k.ok(
        &w.member,
        "memory-hydrate",
        json!({"channel": "sage", "kinds": ["adr"], "since": full_etag}),
    );
    assert_eq!(diff_kinds["unchanged"], json!(false));
    let diff_channel = k.ok(
        &w.chief,
        "memory-hydrate",
        json!({"channel": "proj-e", "since": full_etag}),
    );
    assert_eq!(diff_channel["unchanged"], json!(false));
    // Reordered and duplicated kinds produce the identical etag and unchanged=true.
    let k1 = k.ok(
        &w.member,
        "memory-hydrate",
        json!({"channel": "sage", "kinds": ["fact", "adr"]}),
    );
    let k2 = k.ok(
        &w.member,
        "memory-hydrate",
        json!({"channel": "sage", "kinds": ["adr", "fact", "adr"], "since": k1["etag"]}),
    );
    assert_eq!(k2["unchanged"], json!(true));
    assert_eq!(k2["etag"], k1["etag"]);
    // A new revision bumps head_seq and invalidates full_etag.
    k.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "bump-seq", "kind": "fact", "title": "B", "body": "b"}),
    );
    let bumped = k.ok(
        &w.member,
        "memory-hydrate",
        json!({"channel": "sage", "since": full_etag}),
    );
    assert_eq!(bumped["unchanged"], json!(false));
    assert!(bumped["head_seq"].as_i64().expect("seq_after") > seq_before);
    for malformed in [
        "bad",
        "v2:0123456789abcdef:0",
        "v1:0123456789abcde:0",
        "v1:0123456789abcdef0:0",
        "v1:0123456789abcdeF:0",
        "v1:0123456789abcdeg:0",
        "v1:0123456789abcdef:-1",
        "v1:0123456789abcdef:abc",
    ] {
        assert_eq!(
            k.code(
                &w.member,
                "memory-hydrate",
                json!({"channel": "sage", "since": malformed})
            ),
            "bad_request",
            "{malformed}"
        );
    }
}
