use super::kit::World;
use crate::limits::{LIST_DEFAULT, LIST_MAX};
use crate::ops::{spec, Op};
use serde_json::{json, Value};

fn seqs(v: &Value) -> Vec<i64> {
    v["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .map(|m| m["seq"].as_i64().expect("seq"))
        .collect()
}

fn bodies(v: &Value) -> Vec<String> {
    v["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .map(|m| m["body"].as_str().expect("body").to_owned())
        .collect()
}

#[test]
fn timeline_seq_returns_only_that_message_in_the_thread() {
    let w = World::new();
    let t1 = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "first"}),
    )["thread"]
        .clone();
    let t2 = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "second"}),
    )["thread"]
        .clone();

    let s1 = w
        .kit
        .ok(&w.member, "post", json!({"thread": t1, "body": "m1"}))["seq"]
        .as_i64()
        .expect("s1");
    let s2 = w
        .kit
        .ok(&w.member, "post", json!({"thread": t1, "body": "m2"}))["seq"]
        .as_i64()
        .expect("s2");
    let other_seq = w
        .kit
        .ok(&w.member, "post", json!({"thread": t2, "body": "other"}))["seq"]
        .as_i64()
        .expect("other_seq");

    let one = w
        .kit
        .ok(&w.member, "timeline", json!({"thread": t1, "seq": s2}));
    assert_eq!(seqs(&one), vec![s2]);
    assert_eq!(bodies(&one), vec!["m2"]);
    assert_eq!(one["truncated"], json!(false));
    assert_eq!(one["next_after"], Value::Null);
    assert_ne!(s1, s2);

    // Non-existent positive seq and a seq from another thread return empty.
    let missing = w
        .kit
        .ok(&w.member, "timeline", json!({"thread": t1, "seq": 999_999}));
    assert_eq!(seqs(&missing), Vec::<i64>::new());
    assert_eq!(missing["truncated"], json!(false));
    assert_eq!(missing["next_after"], Value::Null);

    let cross = w.kit.ok(
        &w.member,
        "timeline",
        json!({"thread": t1, "seq": other_seq}),
    );
    assert_eq!(seqs(&cross), Vec::<i64>::new());

    // Non-positive seq is refused.
    assert_eq!(
        w.kit
            .code(&w.member, "timeline", json!({"thread": t1, "seq": 0})),
        "bad_request"
    );
    assert_eq!(
        w.kit
            .code(&w.member, "timeline", json!({"thread": t1, "seq": -1})),
        "bad_request"
    );
}

#[test]
fn timeline_seq_and_tail_enforce_channel_read_grants() {
    let w = World::new();
    w.kit.ok(
        &w.chief,
        "channel-create",
        json!({"id": "secret", "title": "Secret", "project": "secret"}),
    );
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "secret", "title": "hidden"}),
    )["thread"]
        .clone();
    let seq = w
        .kit
        .ok(&w.chief, "post", json!({"thread": t, "body": "private"}))["seq"]
        .as_i64()
        .expect("seq");

    // Member of `sage` has no grant on `secret`.
    assert_eq!(
        w.kit
            .code(&w.member, "timeline", json!({"thread": t, "seq": seq})),
        "not_found"
    );
    assert_eq!(
        w.kit
            .code(&w.member, "timeline", json!({"thread": t, "tail": 1})),
        "not_found"
    );
}

#[test]
fn timeline_tail_returns_last_n_chronological_and_caps_at_list_max() {
    let w = World::new();
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "tail"}),
    )["thread"]
        .clone();

    // Empty thread tail returns empty, non-truncated, null next_after.
    let empty = w
        .kit
        .ok(&w.member, "timeline", json!({"thread": t, "tail": 5}));
    assert_eq!(seqs(&empty), Vec::<i64>::new());
    assert_eq!(empty["truncated"], json!(false));
    assert_eq!(empty["next_after"], Value::Null);

    let total = LIST_MAX as usize + 5;
    let mut all_seqs = Vec::with_capacity(total);
    for i in 0..total {
        let s = w.kit.ok(
            &w.member,
            "post",
            json!({"thread": t, "body": format!("msg-{i}")}),
        )["seq"]
            .as_i64()
            .expect("seq");
        all_seqs.push(s);
    }

    // Small tail returns last 3 oldest-first.
    let tail3 = w
        .kit
        .ok(&w.member, "timeline", json!({"thread": t, "tail": 3}));
    assert_eq!(seqs(&tail3), all_seqs[total - 3..].to_vec());
    assert_eq!(
        bodies(&tail3),
        vec![
            format!("msg-{}", total - 3),
            format!("msg-{}", total - 2),
            format!("msg-{}", total - 1),
        ]
    );
    assert_eq!(tail3["truncated"], json!(false));
    assert_eq!(tail3["next_after"], Value::Null);
    assert!(tail3.get("more").is_none());

    // Tail larger than LIST_DEFAULT (e.g. 60 > 50) is not cut at LIST_DEFAULT.
    let above_default = LIST_DEFAULT as usize + 10;
    let tail60 = w.kit.ok(
        &w.member,
        "timeline",
        json!({"thread": t, "tail": above_default}),
    );
    assert_eq!(seqs(&tail60), all_seqs[total - above_default..].to_vec());
    assert_eq!(tail60["limit"], json!(above_default));
    assert_eq!(tail60["next_after"], Value::Null);

    // Tail above LIST_MAX is capped at LIST_MAX.
    let capped = w.kit.ok(
        &w.member,
        "timeline",
        json!({"thread": t, "tail": LIST_MAX + 50, "fields": ["seq", "body"]}),
    );
    assert_eq!(capped["limit"], json!(LIST_MAX));
    assert_eq!(
        seqs(&capped),
        all_seqs[total - LIST_MAX as usize..].to_vec()
    );
    assert_eq!(capped["truncated"], json!(false));
    assert_eq!(capped["next_after"], Value::Null);

    // Tail 0 is refused.
    assert_eq!(
        w.kit
            .code(&w.member, "timeline", json!({"thread": t, "tail": 0})),
        "bad_request"
    );
}

#[test]
fn timeline_rejects_mutually_exclusive_window_flags_and_unknown_fields() {
    let w = World::new();
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "mutex"}),
    )["thread"]
        .clone();
    let seq = w
        .kit
        .ok(&w.member, "post", json!({"thread": t, "body": "one"}))["seq"]
        .as_i64()
        .expect("seq");

    for bad in [
        json!({"thread": t, "seq": seq, "tail": 1}),
        json!({"thread": t, "seq": seq, "after": 0}),
        json!({"thread": t, "tail": 1, "after": 0}),
        json!({"thread": t, "seq": seq, "tail": 1, "after": 0}),
    ] {
        assert_eq!(
            w.kit.code(&w.member, "timeline", bad.clone()),
            "bad_request",
            "expected refusal for {bad}"
        );
    }

    // MCP / JSON schema exposes `seq` and `tail`, and Op::from_parts rejects unknown fields.
    let schema = (spec("timeline").expect("timeline spec").schema)();
    let props = schema["properties"].as_object().expect("properties");
    assert!(props.contains_key("seq"));
    assert!(props.contains_key("tail"));
    assert!(Op::from_parts("timeline", json!({"thread": t, "seq": seq})).is_ok());
    assert!(Op::from_parts("timeline", json!({"thread": t, "tail": 5})).is_ok());
    assert!(Op::from_parts("timeline", json!({"thread": t, "bogus": 1})).is_err());
}
