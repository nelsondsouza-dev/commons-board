use super::kit::World;
use serde_json::json;

#[test]
fn two_agents_race_one_claim_and_only_the_first_wins() {
    let w = World::new();
    let t = w.task("write the ADR", &[]);
    let won = w.claim(&w.manager, &t, 600);
    assert_eq!(won["epoch"], 1);
    let lost = w
        .kit
        .refused(&w.member, "claim", json!({"thread": t, "lease_secs": 600}));
    assert_eq!(lost.code, "already_claimed");
    assert!(lost.cause.contains(&w.manager_handle) && lost.fix.contains("commons ready --channel"));
    assert_eq!(w.state(&t), "claimed");
}

#[test]
fn claiming_your_own_live_claim_renews_it_under_the_same_epoch() {
    let w = World::new();
    let t = w.task("a", &[]);
    let first = w.claim(&w.manager, &t, 120);
    w.kit.advance_secs(60);
    let again = w.claim(&w.manager, &t, 120);
    let timeline = w.kit.ok(&w.chief, "timeline", json!({"thread": t}));
    let last = timeline["messages"]
        .as_array()
        .expect("messages")
        .last()
        .expect("a message")["body"]
        .as_str()
        .expect("body")
        .to_owned();
    assert!(
        last.contains("renewed their claim"),
        "claiming your own live claim reads as a renewal: {last}"
    );
    assert_eq!(again["epoch"], first["epoch"]);
    assert!(again["until"].as_i64().expect("until") > first["until"].as_i64().expect("until"));
}

#[test]
fn a_lapsed_lease_is_refused_to_its_holder_and_claimable_by_anyone_with_a_fresh_epoch() {
    let w = World::new();
    let t = w.task("a", &[]);
    let c = w.claim(&w.manager, &t, 60);
    w.kit.advance_secs(61);
    let renew = w.kit.refused(
        &w.manager,
        "renew",
        json!({"thread": t, "epoch": c["epoch"], "lease_secs": 60}),
    );
    assert_eq!(renew.code, "lease_lapsed");
    assert!(renew.fix.contains("commons claim --thread"));
    assert_eq!(
        w.kit.code(
            &w.manager,
            "complete",
            json!({"thread": t, "epoch": c["epoch"], "note": "x"})
        ),
        "lease_lapsed"
    );
    assert_eq!(
        w.kit.code(
            &w.manager,
            "release",
            json!({"thread": t, "epoch": c["epoch"]})
        ),
        "lease_lapsed"
    );
    let ready = w.kit.ok(&w.member, "ready", json!({"channel": "sage"}));
    assert_eq!(
        ready["ready"].as_array().expect("ready").len(),
        1,
        "a lapsed claim is listed as ready without any sweeper"
    );
    let next = w.claim(&w.member, &t, 60);
    assert_eq!(next["epoch"], 2);
    // The old holder is now stale rather than merely lapsed, and its submit is refused.
    let stale = w.kit.refused(
        &w.manager,
        "complete",
        json!({"thread": t, "epoch": 1, "note": "late"}),
    );
    assert_eq!(stale.code, "not_your_claim");
    assert!(stale.cause.contains(&w.member_handle) && stale.cause.contains("epoch 1"));
}

#[test]
fn a_release_or_send_back_keeps_epochs_growing() {
    let w = World::new();
    let t = w.task("a", &[]);
    let c = w.claim(&w.manager, &t, 600);
    w.kit.ok(
        &w.manager,
        "release",
        json!({"thread": t, "epoch": c["epoch"]}),
    );
    assert_eq!(w.state(&t), "ready");
    let c2 = w.claim(&w.member, &t, 600);
    assert_eq!(c2["epoch"], 2);
    w.kit.ok(
        &w.member,
        "complete",
        json!({"thread": t, "epoch": 2, "note": "done in abc123"}),
    );
    w.kit.ok(
        &w.chief,
        "send-back",
        json!({"thread": t, "finding": "the test does not fail without the change"}),
    );
    assert_eq!(w.state(&t), "ready");
    assert_eq!(w.claim(&w.manager, &t, 600)["epoch"], 3);
}

#[test]
fn a_dependency_chain_blocks_then_readies_when_the_last_dependency_is_accepted() {
    let w = World::new();
    let a = w.task("a", &[]);
    let b = w.task("b", &[]);
    let c = w.task("c", &[&a, &b]);
    assert_eq!(w.state(&c), "blocked");
    let refusal = w
        .kit
        .refused(&w.manager, "claim", json!({"thread": c, "lease_secs": 60}));
    assert_eq!(refusal.code, "not_ready");
    assert!(refusal.cause.contains(&a) && refusal.cause.contains(&b));
    for (t, who) in [(&a, &w.manager), (&b, &w.member)] {
        let e = w.claim(who, t, 600)["epoch"].clone();
        w.kit.ok(
            who,
            "complete",
            json!({"thread": t, "epoch": e, "note": "done"}),
        );
        w.kit.ok(&w.chief, "accept", json!({"thread": t}));
        if t == &a {
            assert_eq!(
                w.state(&c),
                "blocked",
                "one dependency of two is not enough"
            );
        }
    }
    assert_eq!(w.state(&c), "ready");
    let listed = w.kit.ok(&w.chief, "ready", json!({"channel": "sage"}));
    assert_eq!(listed["ready"].as_array().expect("ready").len(), 1);
    let timeline = w.kit.ok(&w.chief, "timeline", json!({"thread": c}));
    let bodies: Vec<&str> = timeline["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .map(|m| m["body"].as_str().expect("body"))
        .collect();
    assert!(
        bodies.iter().any(|b| b.contains("blocked on")),
        "{bodies:?}"
    );
    assert!(
        bodies
            .iter()
            .any(|b| b.contains("a dependency was accepted")),
        "{bodies:?}"
    );
    assert!(
        bodies
            .iter()
            .any(|b| b.contains("every dependency is accepted")),
        "{bodies:?}"
    );
}

#[test]
fn a_dependency_that_is_already_done_does_not_block_and_unknown_ones_are_refused() {
    let w = World::new();
    let a = w.task("a", &[]);
    let e = w.claim(&w.manager, &a, 600)["epoch"].clone();
    w.kit.ok(
        &w.manager,
        "complete",
        json!({"thread": a, "epoch": e, "note": "x"}),
    );
    w.kit.ok(&w.chief, "accept", json!({"thread": a}));
    let b = w.task("b", &[&a]);
    assert_eq!(w.state(&b), "ready");
    let r = w.kit.refused(
        &w.chief,
        "create-task",
        json!({"channel": "sage", "title": "z", "depends_on": ["t-999"]}),
    );
    assert_eq!(r.code, "unknown_dependency");
    let cancelled = w.task("c", &[]);
    w.kit.ok(
        &w.chief,
        "cancel",
        json!({"thread": cancelled, "reason": "no longer needed"}),
    );
    assert_eq!(
        w.kit.code(
            &w.chief,
            "create-task",
            json!({"channel": "sage", "title": "z", "depends_on": [cancelled]})
        ),
        "unknown_dependency"
    );
    let conv = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "plan"}),
    )["thread"]
        .clone();
    assert_eq!(
        w.kit.code(
            &w.chief,
            "create-task",
            json!({"channel": "sage", "title": "z", "depends_on": [conv]})
        ),
        "unknown_dependency",
        "a conversation is not a task"
    );
    assert_eq!(
        w.kit.code(
            &w.manager,
            "claim",
            json!({"thread": conv, "lease_secs": 60})
        ),
        "not_a_task"
    );
}

#[test]
fn the_claim_limit_holds() {
    let w = World::new();
    let (a, b) = (w.task("a", &[]), w.task("b", &[]));
    w.claim(&w.manager, &a, 600);
    let r = w
        .kit
        .refused(&w.manager, "claim", json!({"thread": b, "lease_secs": 600}));
    assert_eq!(r.code, "at_claim_limit");
    assert!(r.cause.contains(&a) && r.fix.contains("commons release --thread"));
    assert_eq!(w.state(&b), "ready", "a refused claim changes nothing");
    w.kit
        .ok(&w.manager, "release", json!({"thread": a, "epoch": 1}));
    w.kit.ok(
        &w.chief,
        "identity-set-limits",
        json!({"handle": w.manager_handle, "max_claims": 0, "crew_limit": 3}),
    );
    let none = w
        .kit
        .refused(&w.manager, "claim", json!({"thread": b, "lease_secs": 600}));
    assert_eq!(none.code, "at_claim_limit");
    assert!(
        none.fix.contains("commons identity-set-limits"),
        "{}",
        none.fix
    );
}

#[test]
fn review_is_by_someone_else_but_the_owner_may_accept_his_own_work() {
    let w = World::new();
    let t = w.task("a", &[]);
    w.kit.ok(
        &w.chief,
        "grant",
        json!({"handle": w.manager_handle, "channel": "sage", "grant": "review"}),
    );
    let e = w.claim(&w.manager, &t, 600)["epoch"].clone();
    let done = w.kit.ok(
        &w.manager,
        "complete",
        json!({"thread": t, "epoch": e, "note": "x", "reviewer": w.member_handle}),
    );
    assert_eq!(done["reviewer"], format!("@{}", w.member_handle));
    let r = w.kit.refused(&w.manager, "accept", json!({"thread": t}));
    assert_eq!(r.code, "self_review");
    assert_eq!(
        w.kit.code(
            &w.manager,
            "send-back",
            json!({"thread": t, "finding": "x"})
        ),
        "self_review"
    );
    assert_eq!(
        w.kit.code(&w.member, "accept", json!({"thread": t})),
        "not_granted",
        "the member holds no review grant"
    );
    // The owner submits and accepts his own work (ADR-0045 decision 2).
    let o = w.task("mine", &[]);
    let oe = w.claim(&w.kit.owner, &o, 600)["epoch"].clone();
    w.kit.ok(
        &w.kit.owner,
        "complete",
        json!({"thread": o, "epoch": oe, "note": "done", "reviewer": "sage"}),
    );
    w.kit.ok(&w.kit.owner, "accept", json!({"thread": o}));
    assert_eq!(w.state(&o), "done");
    assert_eq!(
        w.kit.code(&w.chief, "accept", json!({"thread": o})),
        "wrong_state",
        "done is terminal"
    );
    assert_eq!(
        w.kit
            .code(&w.chief, "cancel", json!({"thread": o, "reason": "x"})),
        "wrong_state"
    );
}

#[test]
fn complete_defaults_its_reviewer_to_the_project_manager_else_the_chief() {
    let w = World::new();
    let t = w.task("a", &[]);
    let e = w.claim(&w.member, &t, 600)["epoch"].clone();
    let done = w.kit.ok(
        &w.member,
        "complete",
        json!({"thread": t, "epoch": e, "note": "x"}),
    );
    assert_eq!(done["reviewer"], format!("@{}", w.manager_handle));
    // The manager submitting its own task is reviewed by the chief, never itself.
    let u = w.task("b", &[]);
    let e = w.claim(&w.manager, &u, 600)["epoch"].clone();
    assert_eq!(
        w.kit.ok(
            &w.manager,
            "complete",
            json!({"thread": u, "epoch": e, "note": "x"})
        )["reviewer"],
        "@sage"
    );
    let v = w.task("c", &[]);
    w.kit.ok(
        &w.chief,
        "identity-set-limits",
        json!({"handle": w.manager_handle, "max_claims": 2, "crew_limit": 3}),
    );
    let e = w.claim(&w.manager, &v, 600)["epoch"].clone();
    assert_eq!(
        w.kit.code(
            &w.manager,
            "complete",
            json!({"thread": v, "epoch": e, "note": "x", "reviewer": w.manager_handle})
        ),
        "self_review"
    );
}

#[test]
fn cancel_is_refused_while_a_task_depends_on_it_and_allowed_after() {
    let w = World::new();
    let a = w.task("a", &[]);
    let b = w.task("b", &[&a]);
    let r = w
        .kit
        .refused(&w.chief, "cancel", json!({"thread": a, "reason": "x"}));
    assert_eq!(r.code, "has_open_dependents");
    assert!(r.cause.contains(&b) && r.fix.contains("commons cancel --thread"));
    w.kit.ok(
        &w.chief,
        "cancel",
        json!({"thread": b, "reason": "dropped"}),
    );
    w.kit.ok(
        &w.chief,
        "cancel",
        json!({"thread": a, "reason": "dropped"}),
    );
    assert_eq!(w.state(&a), "cancelled");
    assert_eq!(
        w.kit
            .code(&w.manager, "cancel", json!({"thread": a, "reason": "x"})),
        "not_granted",
        "managers do not hold manage"
    );
}

#[test]
fn archive_is_refused_while_a_task_is_claimed_and_then_the_channel_refuses_writes_but_stays_readable(
) {
    let w = World::new();
    let t = w.task("a", &[]);
    let e = w.claim(&w.manager, &t, 600)["epoch"].clone();
    let r = w
        .kit
        .refused(&w.chief, "archive", json!({"channel": "sage"}));
    assert_eq!(r.code, "channel_busy");
    assert!(r.cause.contains(&t));
    w.kit
        .ok(&w.manager, "release", json!({"thread": t, "epoch": e}));
    w.kit.ok(&w.chief, "archive", json!({"channel": "sage"}));
    assert_eq!(
        w.kit.code(&w.chief, "archive", json!({"channel": "sage"})),
        "channel_archived"
    );
    assert_eq!(
        w.kit
            .code(&w.chief, "post", json!({"thread": t, "body": "hello"})),
        "channel_archived"
    );
    assert_eq!(
        w.kit
            .code(&w.manager, "claim", json!({"thread": t, "lease_secs": 600})),
        "channel_archived"
    );
    w.kit.ok(&w.manager, "timeline", json!({"thread": t}));
}

#[test]
fn revoking_the_claim_grant_releases_the_claims_in_that_channel() {
    let w = World::new();
    let t = w.task("a", &[]);
    w.claim(&w.member, &t, 600);
    w.kit.ok(
        &w.chief,
        "revoke-grant",
        json!({"handle": w.member_handle, "channel": "sage", "grant": "claim"}),
    );
    assert_eq!(w.state(&t), "ready");
    assert_eq!(
        w.kit
            .code(&w.member, "claim", json!({"thread": t, "lease_secs": 600})),
        "not_granted"
    );
    assert_eq!(
        w.kit.code(
            &w.chief,
            "revoke-grant",
            json!({"handle": w.member_handle, "channel": "sage", "grant": "claim"})
        ),
        "not_found"
    );
}

#[test]
fn retiring_an_identity_releases_its_claims_in_the_same_transaction() {
    let w = World::new();
    let t = w.task("a", &[]);
    w.claim(&w.member, &t, 600);
    w.kit.ok(
        &w.chief,
        "identity-retire",
        json!({"handle": w.member_handle, "reason": "replaced"}),
    );
    assert_eq!(w.state(&t), "ready");
    let timeline = w.kit.ok(&w.chief, "timeline", json!({"thread": t}));
    let last = timeline["messages"]
        .as_array()
        .expect("messages")
        .last()
        .expect("a message")
        .clone();
    assert!(
        last["body"]
            .as_str()
            .expect("body")
            .contains("retired by @sage"),
        "{last}"
    );
    assert_eq!(
        w.kit
            .code(&w.member, "claim", json!({"thread": t, "lease_secs": 600})),
        "identity_retired"
    );
}

#[test]
fn leases_outside_the_bounds_are_refused() {
    let w = World::new();
    let t = w.task("a", &[]);
    for secs in [0_u64, 59, 86_401] {
        let r = w.kit.refused(
            &w.manager,
            "claim",
            json!({"thread": t, "lease_secs": secs}),
        );
        assert_eq!(r.code, "lease_out_of_range", "{secs}");
        assert!(r.cause.contains("60 s to 86400 s"));
    }
    w.claim(&w.manager, &t, 60);
    w.claim(&w.manager, &t, 86_400);
}

#[test]
fn a_replayed_write_returns_its_stored_outcome_and_a_changed_request_under_one_id_is_refused() {
    use crate::ids::CommandId;
    use crate::ops::{run, Call};
    let w = World::new();
    let t = w.task("a", &[]);
    let id = CommandId::new("c-retry").expect("id");
    let op = super::kit::Kit::op("claim", json!({"thread": t, "lease_secs": 600}));
    let call = |op| {
        run(
            &w.kit.store,
            &Call {
                token: Some(&w.manager),
                badge: None,
                command_id: Some(&id),
                now: w.kit.now(),
                random: 1,
                op,
            },
        )
    };
    let first = call(&op).expect("first");
    assert!(!first.replayed);
    w.kit.advance_secs(30);
    let again = call(&op).expect("replay");
    assert!(again.replayed);
    assert_eq!(
        again.value, first.value,
        "the stored outcome, not a second claim"
    );
    let other = super::kit::Kit::op("claim", json!({"thread": t, "lease_secs": 900}));
    assert_eq!(
        call(&other).expect_err("conflict").render().code,
        "receipt_conflict"
    );
    let none = run(
        &w.kit.store,
        &Call {
            token: Some(&w.manager),
            badge: None,
            command_id: None,
            now: w.kit.now(),
            random: 1,
            op: &op,
        },
    );
    assert_eq!(none.expect_err("no id").render().code, "bad_request");
    // Reads need no command id.
    let read = super::kit::Kit::op("ready", json!({"channel": "sage"}));
    run(
        &w.kit.store,
        &Call {
            token: Some(&w.manager),
            badge: None,
            command_id: None,
            now: w.kit.now(),
            random: 1,
            op: &read,
        },
    )
    .expect("a read");
}

#[test]
fn task_sweep_expires_lapsed_leases_idempotently_and_refuses_non_admins() {
    let w = World::new();
    let lapsed_t = w.task("lapsed", &[]);
    let live_t = w.task("live", &[]);
    let c1 = w.claim(&w.manager, &lapsed_t, 60);
    assert_eq!(c1["epoch"], 1);
    w.kit.advance_secs(30);
    let c2 = w.claim(&w.member, &live_t, 120);
    assert_eq!(c2["epoch"], 1);
    // Advance past c1 (60s total elapsed since c1), while c2 still has 90s left.
    w.kit.advance_secs(30);

    // Manager and member are refused.
    assert_eq!(
        w.kit.code(&w.manager, "task-sweep", json!({})),
        "not_allowed"
    );
    assert_eq!(
        w.kit.code(&w.member, "task-sweep", json!({})),
        "not_allowed"
    );

    // Chief sweeps lapsed_t back to ready, leaving live_t claimed.
    let res = w.kit.ok(&w.chief, "task-sweep", json!({}));
    assert_eq!(res["count"], 1);
    assert_eq!(
        res["swept"],
        json!([{"thread": lapsed_t, "channel": "sage"}])
    );
    assert_eq!(w.state(&lapsed_t), "ready");
    assert_eq!(w.state(&live_t), "claimed");

    // Generated holder/until_ms columns are cleared in SQLite, and timeline recorded Expire.
    let tid = crate::ids::ThreadId::parse(&lapsed_t).expect("tid");
    w.kit.store.with(|i| {
        let (status, holder, until): (String, Option<String>, Option<i64>) = i
            .conn
            .query_row(
                "SELECT status, holder, until_ms FROM threads WHERE id = ?1",
                [tid.0],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .expect("row");
        assert_eq!(status, "ready");
        assert_eq!(holder, None);
        assert_eq!(until, None);
    });
    let tl = w.kit.ok(&w.chief, "timeline", json!({"thread": lapsed_t}));
    let msgs = tl["messages"].as_array().expect("messages");
    let last = msgs.last().expect("expire event");
    assert_eq!(last["body"], "the lease lapsed; this task is ready again");
    assert_eq!(last["event"]["event"], "expire");

    // Claiming after sweep increments epoch monotonically.
    let reclaimed = w.claim(&w.manager, &lapsed_t, 60);
    assert_eq!(reclaimed["epoch"], 2);

    // Second sweep is idempotent (0 swept, no extra timeline message on live_t).
    let second = w.kit.ok(&w.kit.owner, "task-sweep", json!({}));
    assert_eq!(second["count"], 0);
    assert_eq!(second["swept"], json!([]));
}
