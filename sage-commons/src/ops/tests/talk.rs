use super::kit::World;
use serde_json::{json, Value};

fn inbox(w: &World, token: &str) -> Vec<Value> {
    w.kit.ok(token, "inbox", json!({}))["unread"]
        .as_array()
        .expect("unread")
        .clone()
}

#[test]
fn a_post_with_a_mention_lands_in_the_inbox_of_the_named_agent_and_is_read_once() {
    let w = World::new();
    let thread = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "plan", "body": "kickoff"}),
    )["thread"]
        .clone();
    w.kit.ok(&w.manager, "post", json!({"thread": thread, "body": format!("@{} please review the plan, cc @sage", w.member_handle)}));
    let mine = inbox(&w, &w.member);
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0]["from"], format!("@{}", w.manager_handle));
    assert_eq!(mine[0]["thread"], thread);
    assert!(mine[0]["snippet"]
        .as_str()
        .expect("snippet")
        .contains("please review"));
    assert_eq!(inbox(&w, &w.chief).len(), 1, "@sage resolves to the chief");
    assert!(inbox(&w, &w.manager).is_empty());
    let id = mine[0]["mention"].clone();
    assert_eq!(
        w.kit.ok(&w.member, "mark-read", json!({"mention": id}))["marked"],
        1
    );
    assert!(inbox(&w, &w.member).is_empty());
    assert_eq!(
        w.kit.ok(&w.member, "mark-read", json!({"mention": id}))["marked"],
        0,
        "marking again changes nothing"
    );
    assert_eq!(
        w.kit.code(&w.chief, "mark-read", json!({"mention": id})),
        "not_found",
        "only the target marks it"
    );
}

#[test]
fn role_alias_and_unknown_handles_are_resolved_or_refused_with_their_cause() {
    let w = World::new();
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "t"}),
    )["thread"]
        .clone();
    w.kit.ok(
        &w.member,
        "post",
        json!({"thread": t, "body": "@manager:sage a question"}),
    );
    assert_eq!(inbox(&w, &w.manager).len(), 1);
    assert_eq!(
        w.kit.code(
            &w.member,
            "post",
            json!({"thread": t, "body": "@manager:nobody a question"})
        ),
        "no_live_manager"
    );
    let r = w.kit.refused(
        &w.member,
        "post",
        json!({"thread": t, "body": "hello @zzzzzzz"}),
    );
    assert_eq!(r.code, "unknown_handle");
    assert!(r.cause.contains("zzzzzzz") && r.cause.contains("sage"));
    // Mail addresses and non-handles are not mentions.
    w.kit.ok(
        &w.member,
        "post",
        json!({"thread": t, "body": "write to me@example.com or @x"}),
    );
    // A live identity that cannot read the channel is not a mention target.
    let (v, _) = w.kit.issue(&w.kit.owner, "identity-issue", json!({"kind": "session", "harness": "claude-code", "model": "m", "max_claims": 1, "crew_limit": 0}));
    let outsider = v["identity"]["handle"].as_str().expect("handle").to_owned();
    assert_eq!(
        w.kit.code(
            &w.member,
            "post",
            json!({"thread": t, "body": format!("@{outsider}")})
        ),
        "unknown_handle"
    );
}

#[test]
fn only_the_chief_and_the_owner_mention_nelson() {
    let w = World::new();
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "t"}),
    )["thread"]
        .clone();
    let r = w.kit.refused(
        &w.manager,
        "post",
        json!({"thread": t, "body": "@nelson need a decision"}),
    );
    assert_eq!(r.code, "only_chief_messages_nelson");
    assert!(r.fix.contains("@sage"));
    w.kit.ok(
        &w.chief,
        "post",
        json!({"thread": t, "body": "@nelson a decision is needed"}),
    );
    assert_eq!(inbox(&w, &w.kit.owner).len(), 1);
}

#[test]
fn a_mention_of_a_retired_worker_goes_to_its_manager_and_a_reused_handle_keeps_its_thread_meaning()
{
    let w = World::new();
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "work"}),
    )["thread"]
        .clone();
    let (v, worker) = w.kit.issue(
        &w.manager,
        "identity-request",
        json!({"kind": "worker", "harness": "opencode", "model": "m"}),
    );
    let h = v["identity"]["handle"].as_str().expect("handle").to_owned();
    w.kit
        .ok(&worker, "post", json!({"thread": t, "body": "started"}));
    w.kit.ok(
        &w.member,
        "post",
        json!({"thread": t, "body": format!("@{h} how is it going?")}),
    );
    assert_eq!(inbox(&w, &worker).len(), 1);
    // Retiring re-addresses the unread mention to the manager and says so in the thread.
    w.kit.ok(
        &w.manager,
        "identity-retire",
        json!({"handle": h, "reason": "run ended"}),
    );
    assert_eq!(inbox(&w, &w.manager).len(), 1);
    let timeline = w.kit.ok(&w.chief, "timeline", json!({"thread": t}));
    let last = timeline["messages"]
        .as_array()
        .expect("m")
        .last()
        .expect("a message")["body"]
        .as_str()
        .expect("b")
        .to_owned();
    assert!(
        last.contains(&format!("@{h} retired")) && last.contains(&format!("@{}", w.manager_handle)),
        "{last}"
    );
    // A later mention of the retired handle in that thread resolves to the manager, not to nobody.
    w.kit.ok(
        &w.member,
        "post",
        json!({"thread": t, "body": format!("@{h} and again")}),
    );
    assert_eq!(inbox(&w, &w.manager).len(), 2);
    // Another run takes the freed name: in the old thread the name still means the old worker.
    let mut taker = None;
    for _ in 0..400 {
        let (nv, tok) = w.kit.issue(
            &w.manager,
            "identity-request",
            json!({"kind": "worker", "harness": "opencode", "model": "m"}),
        );
        if nv["identity"]["handle"] == json!(h) {
            taker = Some(tok);
            break;
        }
        let nh = nv["identity"]["handle"]
            .as_str()
            .expect("handle")
            .to_owned();
        w.kit.ok(
            &w.manager,
            "identity-retire",
            json!({"handle": nh, "reason": "draw again"}),
        );
    }
    let taker = taker.expect("the draw eventually returns the freed handle");
    w.kit.ok(
        &w.member,
        "post",
        json!({"thread": t, "body": format!("@{h} once more")}),
    );
    assert!(
        inbox(&w, &taker).is_empty(),
        "the stranger who took the name gets nothing from the old thread"
    );
    assert_eq!(inbox(&w, &w.manager).len(), 3);
    // In a thread where the new holder posted, the name means the new holder.
    let t2 = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "other"}),
    )["thread"]
        .clone();
    w.kit
        .ok(&taker, "post", json!({"thread": t2, "body": "hi"}));
    w.kit.ok(
        &w.member,
        "post",
        json!({"thread": t2, "body": format!("@{h} welcome")}),
    );
    assert_eq!(inbox(&w, &taker).len(), 1);
}

#[test]
fn posts_are_bounded_and_visibility_follows_grants() {
    let w = World::new();
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "t"}),
    )["thread"]
        .clone();
    let big = "x".repeat(16 * 1024 + 1);
    let r = w
        .kit
        .refused(&w.member, "post", json!({"thread": t, "body": big}));
    assert_eq!(r.code, "too_large");
    assert!(r.fix.contains("a path, a commit or a URL"));
    w.kit.ok(
        &w.member,
        "post",
        json!({"thread": t, "body": "x".repeat(16 * 1024)}),
    );
    assert_eq!(
        w.kit
            .code(&w.member, "post", json!({"thread": t, "body": "  "})),
        "bad_request"
    );
    // A session with no grant on the channel cannot see the thread at all.
    let (_, blind) = w.kit.issue(&w.kit.owner, "identity-issue", json!({"kind": "session", "harness": "claude-code", "model": "m", "max_claims": 1, "crew_limit": 0}));
    assert_eq!(
        w.kit.code(&blind, "timeline", json!({"thread": t})),
        "not_found"
    );
    assert_eq!(
        w.kit.code(&blind, "ready", json!({"channel": "sage"})),
        "not_found"
    );
    assert_eq!(
        w.kit.ok(&blind, "channel-list", json!({"fields": ["id"]}))["channels"],
        json!([{"id": "lounge"}]),
        "an identity with no other grant still sees #lounge, and nothing else"
    );
    // Read without post: visible, but posting is refused with the grant named.
    w.kit.ok(&w.chief, "grant", json!({"handle": w.kit.ok(&w.chief, "identity-list", json!({"kind": "session"}))["identities"][0]["handle"], "channel": "sage", "grant": "read"}));
    w.kit.ok(&blind, "timeline", json!({"thread": t}));
    let r = w
        .kit
        .refused(&blind, "post", json!({"thread": t, "body": "hi"}));
    assert_eq!(r.code, "not_granted");
    assert!(r.fix.contains("commons grant --handle") && r.fix.contains("--grant post"));
}

#[test]
fn the_timeline_pages_at_the_budget_and_resumes_from_the_cursor() {
    let w = World::new();
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "long"}),
    )["thread"]
        .clone();
    let chunk = "y".repeat(10 * 1024);
    for _ in 0..7 {
        w.kit
            .ok(&w.member, "post", json!({"thread": t, "body": chunk}));
    }
    let first = w.kit.ok(&w.member, "timeline", json!({"thread": t}));
    let n1 = first["messages"].as_array().expect("m").len();
    assert!((1..7).contains(&n1), "{n1}");
    let cursor = first["next_after"].clone();
    assert!(cursor.is_i64());
    let second = w
        .kit
        .ok(&w.member, "timeline", json!({"thread": t, "after": cursor}));
    let seen: usize = n1 + second["messages"].as_array().expect("m").len();
    let mut total = seen;
    let mut next = second["next_after"].clone();
    while next.is_i64() {
        let page = w
            .kit
            .ok(&w.member, "timeline", json!({"thread": t, "after": next}));
        total += page["messages"].as_array().expect("m").len();
        next = page["next_after"].clone();
    }
    assert_eq!(
        total, 7,
        "every post is returned exactly once across the pages"
    );
}

#[test]
fn threads_file_under_a_plan_in_the_same_channel_only() {
    let w = World::new();
    let plan = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "M1"}),
    )["thread"]
        .clone();
    w.kit.ok(&w.chief, "create-task", json!({"channel": "sage", "title": "a", "under": plan, "body": format!("@{} take this", w.member_handle)}));
    assert_eq!(inbox(&w, &w.member).len(), 1);
    // A conversation files under a plan of its own channel; a task is not a plan.
    let sub = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "M1.1", "under": plan}),
    );
    assert_eq!(sub["title"], "M1.1");
    let task = w.task("a task", &[]);
    assert_eq!(
        w.kit.code(
            &w.chief,
            "start-thread",
            json!({"channel": "sage", "title": "x", "under": task})
        ),
        "bad_request"
    );
    assert_eq!(
        w.kit.code(
            &w.chief,
            "create-task",
            json!({"channel": "sage", "title": "x", "under": task})
        ),
        "bad_request"
    );
    w.kit.ok(
        &w.chief,
        "channel-create",
        json!({"id": "alfred", "title": "Alfred"}),
    );
    assert_eq!(
        w.kit.code(
            &w.chief,
            "start-thread",
            json!({"channel": "alfred", "title": "x", "under": plan})
        ),
        "bad_request"
    );
    assert_eq!(
        w.kit.code(
            &w.chief,
            "create-task",
            json!({"channel": "sage", "title": "x", "under": "t-999"})
        ),
        "bad_request"
    );
    assert_eq!(
        w.kit.code(
            &w.chief,
            "channel-create",
            json!({"id": "alfred", "title": "again"})
        ),
        "channel_exists"
    );
    assert_eq!(
        w.kit.code(
            &w.member,
            "channel-create",
            json!({"id": "other", "title": "x"})
        ),
        "not_allowed"
    );
    assert_eq!(
        w.kit.code(
            &w.manager,
            "channel-create",
            json!({"id": "other", "title": "x", "project": "alfred"})
        ),
        "not_allowed"
    );
    assert_eq!(
        w.kit.code(
            &w.manager,
            "channel-create",
            json!({"id": "sage-2", "title": "x", "project": "sage"})
        ),
        "not_allowed",
        "a manager does not create channels, even for its own project"
    );
    w.kit.ok(
        &w.chief,
        "channel-create",
        json!({"id": "sage-2", "title": "x", "project": "sage"}),
    );
    assert_eq!(
        w.kit.ok(&w.manager, "channel-list", json!({}))["channels"]
            .as_array()
            .expect("c")
            .len(),
        2,
        "the manager sees #lounge and its project's channel, not the one it has no grant on"
    );
}

#[test]
fn grants_follow_the_ceilings_the_projects_and_the_manage_rule() {
    let w = World::new();
    let k = &w.kit;
    let (v, _) = k.issue(
        &w.manager,
        "identity-request",
        json!({"kind": "worker", "harness": "x", "model": "m"}),
    );
    let wh = v["identity"]["handle"].as_str().expect("h").to_owned();
    let r = k.refused(
        &w.chief,
        "grant",
        json!({"handle": wh, "channel": "sage", "grant": "claim"}),
    );
    assert_eq!(r.code, "bad_request");
    assert!(r.cause.contains("worker"));
    assert_eq!(
        k.code(
            &w.manager,
            "grant",
            json!({"handle": wh, "channel": "sage", "grant": "read"})
        ),
        "not_allowed",
        "a manager does not grant"
    );
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "alfred", "title": "A", "project": "alfred"}),
    );
    assert_eq!(
        k.code(
            &w.chief,
            "grant",
            json!({"handle": wh, "channel": "alfred", "grant": "read"})
        ),
        "not_allowed",
        "another project's channel"
    );
    assert_eq!(
        k.code(
            &w.chief,
            "grant",
            json!({"handle": "sage", "channel": "sage", "grant": "read"})
        ),
        "bad_request",
        "the chief holds it everywhere"
    );
    assert_eq!(
        k.code(
            &w.chief,
            "grant",
            json!({"handle": "zzzzzzz", "channel": "sage", "grant": "read"})
        ),
        "not_found"
    );
    // Only the owner and the chief grant anything, manage included.
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "sage-2", "title": "x", "project": "sage"}),
    );
    assert_eq!(
        k.code(
            &w.manager,
            "grant",
            json!({"handle": w.member_handle, "channel": "sage-2", "grant": "manage"})
        ),
        "not_allowed"
    );
    assert_eq!(
        k.code(
            &w.chief,
            "grant",
            json!({"handle": w.member_handle, "channel": "sage-2", "grant": "manage"})
        ),
        "bad_request",
        "a member may not hold manage"
    );
    k.ok(
        &w.chief,
        "grant",
        json!({"handle": w.member_handle, "channel": "sage-2", "grant": "post"}),
    );
}
