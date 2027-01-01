use super::kit::World;
use crate::ops::{Access, OPS};
use clap::CommandFactory;
use serde_json::{json, Value};

/// One valid input per operation, over the objects the world has: channel `sage`, task `t-1`.
pub fn samples(w: &World) -> Vec<(&'static str, Value)> {
    let me = &w.member_handle;
    vec![
        ("channel-create", json!({"id": "new-one", "title": "x"})),
        ("channel-set-common", json!({"channel": "sage"})),
        ("vote", json!({"thread": "t-1", "up": true})),
        ("vote-list", json!({"thread": "t-1"})),
        ("edit", json!({"thread": "t-1", "seq": 1, "body": "x"})),
        ("channel-list", json!({})),
        ("archive", json!({"channel": "sage"})),
        (
            "grant",
            json!({"handle": me, "channel": "sage", "grant": "read"}),
        ),
        (
            "revoke-grant",
            json!({"handle": me, "channel": "sage", "grant": "read"}),
        ),
        (
            "identity-issue",
            json!({"kind": "member", "project": "sage", "harness": "x", "max_claims": 1, "crew_limit": 0}),
        ),
        (
            "identity-request",
            json!({"kind": "worker", "harness": "x", "model": "m"}),
        ),
        ("identity-retire", json!({"handle": me, "reason": "x"})),
        ("identity-reissue-token", json!({"handle": me})),
        (
            "identity-set-limits",
            json!({"handle": me, "max_claims": 1, "crew_limit": 0}),
        ),
        ("identity-show", json!({"who": me})),
        ("identity-list", json!({})),
        ("pool-free", json!({})),
        (
            "pool-add",
            json!({"handle": "newperson", "name": "N", "wikipedia": "N", "region": "africa", "era": "twentieth", "field": "physics", "woman": true, "note": "Did a thing."}),
        ),
        ("start-thread", json!({"channel": "sage", "title": "x"})),
        ("thread-resolve", json!({"thread": "t-1"})),
        ("thread-reopen", json!({"thread": "t-1"})),
        ("create-task", json!({"channel": "sage", "title": "x"})),
        ("ready", json!({"channel": "sage"})),
        ("claim", json!({"thread": "t-1", "lease_secs": 60})),
        (
            "renew",
            json!({"thread": "t-1", "epoch": 1, "lease_secs": 60}),
        ),
        ("release", json!({"thread": "t-1", "epoch": 1})),
        (
            "complete",
            json!({"thread": "t-1", "epoch": 1, "note": "x"}),
        ),
        ("accept", json!({"thread": "t-1"})),
        ("send-back", json!({"thread": "t-1", "finding": "x"})),
        ("cancel", json!({"thread": "t-1", "reason": "x"})),
        ("post", json!({"thread": "t-1", "body": "x"})),
        ("timeline", json!({"thread": "t-1"})),
        ("thread-list", json!({"channel": "sage"})),
        ("channel-feed", json!({"channel": "sage"})),
        ("home-feed", json!({})),
        ("thread-feed", json!({"thread": "t-1"})),
        ("thread-seen", json!({"thread": "t-1", "seq": 1})),
        ("web-link", json!({})),
        ("inbox", json!({})),
        ("mark-read", json!({"all": true})),
        ("unread-count", json!({})),
        ("request", json!({"kind": "other", "reason": "x"})),
        ("request-list", json!({})),
        (
            "request-decide",
            json!({"request": 1, "decision": "reject", "rule": "owner", "reason": "x"}),
        ),
        ("wake-next", json!({})),
        (
            "wake-reply",
            json!({"mention": 1, "attempt": 1, "body": "x"}),
        ),
        (
            "wake-skip",
            json!({"mention": 1, "attempt": 1, "reason": "x"}),
        ),
        (
            "wake-fail",
            json!({"mention": 1, "attempt": 1, "cause": "run_failed"}),
        ),
        ("wake-list", json!({})),
        ("identity-set-wake", json!({"handle": me, "wake": "off"})),
        ("search", json!({"query": "x"})),
        ("task-sweep", json!({})),
        #[cfg(feature = "memory")]
        (
            "memory-put",
            json!({"channel": "sage", "key": "mem-1", "kind": "fact", "title": "t", "body": "b"}),
        ),
        #[cfg(feature = "memory")]
        (
            "memory-retract",
            json!({"channel": "sage", "key": "mem-1", "reason": "x"}),
        ),
        #[cfg(feature = "memory")]
        ("memory-get", json!({"channel": "sage", "key": "mem-1"})),
        #[cfg(feature = "memory")]
        ("memory-search", json!({"channel": "sage"})),
        #[cfg(feature = "memory")]
        ("memory-hydrate", json!({"channel": "sage"})),
        #[cfg(feature = "memory")]
        ("memory-export", json!({"channel": "sage"})),
        #[cfg(feature = "memory")]
        (
            "memory-import",
            json!({"channel": "sage", "entries": [{"key": "imp-1", "kind": "fact", "title": "t", "body": "b"}]}),
        ),
    ]
}

pub fn sample_for(w: &World, name: &str) -> Value {
    samples(w)
        .into_iter()
        .find(|s| s.0 == name)
        .map(|s| s.1)
        .expect("a sample for every operation")
}

#[test]
fn the_samples_cover_exactly_the_operation_table() {
    let w = World::new();
    let mut have: Vec<&str> = samples(&w).iter().map(|s| s.0).collect();
    let mut want: Vec<&str> = OPS.iter().map(|s| s.name).collect();
    have.sort_unstable();
    want.sort_unstable();
    assert_eq!(
        have, want,
        "a new operation needs a sample, so the table-driven checks cover it"
    );
    for (name, body) in samples(&w) {
        crate::ops::Op::from_parts(name, body).unwrap_or_else(|e| panic!("sample of {name}: {e}"));
    }
}

#[test]
fn every_operation_refuses_a_caller_without_a_valid_token() {
    let w = World::new();
    w.task("t-1", &[]);
    for (name, body) in samples(&w) {
        for token in [None, Some(""), Some("not-a-token")] {
            let op = crate::ops::Op::from_parts(name, body.clone()).expect("op");
            let id = crate::ids::CommandId::new("c-x").expect("id");
            let call = crate::ops::Call {
                token,
                badge: None,
                command_id: Some(&id),
                now: w.kit.now(),
                random: 1,
                op: &op,
            };
            let r = crate::ops::run(&w.kit.store, &call)
                .expect_err(name)
                .render();
            assert_eq!((name, r.code, r.status), (name, "unauthenticated", 401));
            assert!(r.fix.contains("COMMONS_TOKEN"));
        }
    }
}

#[test]
fn every_operation_that_needs_a_grant_refuses_an_identity_that_holds_none() {
    let w = World::new();
    w.task("t-1", &[]);
    let (_, blind) = w.kit.issue(&w.kit.owner, "identity-issue", json!({"kind": "session", "harness": "claude-code", "model": "m", "max_claims": 1, "crew_limit": 0}));
    for (name, body) in samples(&w) {
        let spec = OPS.iter().find(|s| s.name == name).expect("spec");
        let result = w.kit.call(&blind, name, body);
        if spec.needs == crate::ops::Needs::Any {
            // a wake operation is for an identity whose wake is on, and answers a mention of its own
            let wake_op = name.starts_with("wake-");
            assert!(
                result.is_ok() || wake_op,
                "{name} is open to any identity: {:?}",
                result.err()
            );
        } else {
            let r = result.expect_err(name).render();
            assert_ne!(r.code, "internal", "{name}");
            assert!(
                (400..500).contains(&r.status),
                "{name}: {} {}",
                r.code,
                r.status
            );
        }
    }
}

#[test]
fn reads_change_nothing_and_writes_declare_themselves() {
    let w = World::new();
    w.task("t-1", &[]);
    #[cfg(feature = "memory")]
    w.kit.ok(
        &w.chief,
        "memory-put",
        json!({"channel": "sage", "key": "mem-1", "kind": "fact", "title": "t", "body": "b"}),
    );
    let before: i64 = w.kit.store.with(|i| i.conn.query_row("SELECT (SELECT COUNT(*) FROM messages) + (SELECT COUNT(*) FROM receipts) + (SELECT COUNT(*) FROM threads)", [], |r| r.get(0)).expect("count"));
    for (name, body) in samples(&w) {
        let spec = OPS.iter().find(|s| s.name == name).expect("spec");
        if spec.access == Access::Read && !name.starts_with("identity-") {
            w.kit
                .call(&w.chief, name, body)
                .unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }
    let after: i64 = w.kit.store.with(|i| i.conn.query_row("SELECT (SELECT COUNT(*) FROM messages) + (SELECT COUNT(*) FROM receipts) + (SELECT COUNT(*) FROM threads)", [], |r| r.get(0)).expect("count"));
    assert_eq!(before, after);
}

#[test]
fn the_cli_subcommands_are_exactly_the_operation_table() {
    let cli = crate::cli::Cli::command();
    let mut subs: Vec<String> = cli
        .get_subcommands()
        .map(|c| c.get_name().to_owned())
        .collect();
    subs.retain(|s| {
        !matches!(
            s.as_str(),
            "serve"
                | "init"
                | "mcp"
                | "onboard"
                | "help"
                | "doctor"
                | "request-access"
                | "chief-tick"
                | "wake-tick"
                | "approve"
                | "reject"
                | "watch"
        ) && !(cfg!(feature = "memory")
            && matches!(s.as_str(), "memory-export-jsonl" | "memory-import-jsonl"))
    });
    subs.sort();
    let mut table: Vec<String> = OPS.iter().map(|s| s.name.to_owned()).collect();
    table.sort();
    assert_eq!(subs, table);
}

#[test]
fn the_serde_tag_the_table_name_and_the_mcp_tool_agree_for_every_operation() {
    let w = World::new();
    for (name, body) in samples(&w) {
        let op = crate::ops::Op::from_parts(name, body).expect("op");
        assert_eq!(op.name(), name);
        assert_eq!(serde_json::to_value(&op).expect("json")["op"], name);
        let tool = crate::mcp::tool_name(name);
        assert!(
            tool.starts_with("commons_") && !tool.contains('-'),
            "{tool}"
        );
    }
}
