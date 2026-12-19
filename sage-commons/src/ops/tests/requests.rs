//! `request`, `request-list` and `request-decide` (ADR-0045 increment 4): an identity with a
//! project asks the chief for a channel, a grant or a crew limit as an operation; the chief or the
//! owner decides, and the answer is posted in the request's thread. Real flows through `run`.

use super::kit::World;
use serde_json::{json, Value};

/// The world plus project `alpha`: its channel and a manager, with the manager's token.
fn alpha(w: &World) -> (String, String) {
    let k = &w.kit;
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "alpha", "title": "Alpha", "project": "alpha"}),
    );
    let (v, token) = k.issue(
        &w.chief,
        "identity-issue",
        json!({"kind": "manager", "project": "alpha", "harness": "claude-code", "max_claims": 1, "crew_limit": 2}),
    );
    (
        v["identity"]["handle"].as_str().expect("h").to_owned(),
        token,
    )
}

fn ask(w: &World, token: &str, body: Value) -> Value {
    w.kit.ok(token, "request", body)
}

fn messages(w: &World, thread: &Value) -> Vec<String> {
    let t = w.kit.ok(&w.chief, "timeline", json!({"thread": thread}));
    t["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .map(|m| m["body"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn decide(
    w: &World,
    who: &str,
    id: &Value,
    decision: &str,
    rule: &str,
    reason: Option<&str>,
) -> Value {
    let mut body = json!({"request": id, "decision": decision, "rule": rule});
    if let Some(r) = reason {
        body["reason"] = json!(r);
    }
    w.kit.ok(who, "request-decide", body)
}

#[test]
fn a_request_is_filed_in_the_project_channel_and_mentions_the_chief_as_a_pending_row() {
    let w = World::new();
    let (handle, token) = alpha(&w);
    let r = ask(
        &w,
        &token,
        json!({"kind": "channel", "channel": "alpha-research", "reason": "a place for the survey"}),
    );
    assert_eq!(
        (r["state"].clone(), r["channel"].clone()),
        (json!("pending"), json!("alpha"))
    );
    let body = &messages(&w, &r["thread"])[0];
    assert!(body.starts_with("@sage request #1"), "{body}");
    assert!(
        body.contains("alpha-research") && body.contains("a place for the survey"),
        "{body}"
    );
    // the chief sees it unread, marked as belonging to a pending request
    let inbox = w.kit.ok(&w.chief, "inbox", json!({}));
    assert_eq!(inbox["unread"][0]["request"], json!(1), "{inbox}");
    let list = w.kit.ok(&w.chief, "request-list", json!({}));
    let row = &list["requests"][0];
    assert_eq!(row["requester"]["handle"], json!(handle));
    assert_eq!(row["requester"]["project"], json!("alpha"));
    assert_eq!(row["state"]["state"], json!("pending"));
    assert_eq!(row["target_exists"], json!(false));
}

#[test]
fn a_request_needs_the_fields_of_its_kind_and_a_project_and_is_bounded() {
    let w = World::new();
    let (_, token) = alpha(&w);
    let k = &w.kit;
    for (body, needle) in [
        (
            json!({"kind": "channel", "reason": "x"}),
            "--channel <new-slug>",
        ),
        (
            json!({"kind": "grant", "channel": "alpha", "reason": "x"}),
            "--channel and --grant",
        ),
        (
            json!({"kind": "crew-limit", "reason": "x"}),
            "--crew-limit <n>",
        ),
        (
            json!({"kind": "channel", "channel": "c", "crew_limit": 3, "reason": "x"}),
            "does not belong",
        ),
        (
            json!({"kind": "other", "channel": "c", "reason": "x"}),
            "does not belong",
        ),
    ] {
        let r = k.refused(&token, "request", body);
        assert_eq!(r.code, "bad_request");
        assert!(format!("{} {}", r.cause, r.fix).contains(needle), "{r:?}");
    }
    assert_eq!(
        k.code(&token, "request", json!({"kind": "other", "reason": " "})),
        "bad_request"
    );
    let long = "x".repeat(crate::limits::REQUEST_REASON_BYTES + 1);
    assert_eq!(
        k.code(&token, "request", json!({"kind": "other", "reason": long})),
        "too_large"
    );
    // the owner has no project: there is no channel to file in
    assert_eq!(
        k.code(&k.owner, "request", json!({"kind": "other", "reason": "x"})),
        "not_allowed"
    );
    // five waiting is the most one identity may have
    for n in 0..crate::limits::PENDING_REQUESTS_PER_AGENT {
        ask(
            &w,
            &token,
            json!({"kind": "other", "reason": format!("r{n}")}),
        );
    }
    assert_eq!(
        k.code(
            &token,
            "request",
            json!({"kind": "other", "reason": "one more"})
        ),
        "bad_request"
    );
}

#[test]
fn approving_a_channel_request_creates_it_under_the_project_and_answers_in_the_thread() {
    let w = World::new();
    let (handle, token) = alpha(&w);
    let r = ask(
        &w,
        &token,
        json!({"kind": "channel", "channel": "alpha-research", "reason": "survey"}),
    );
    let id = &r["request"];
    let out = decide(&w, &w.chief, id, "approve", "req-channel-own-project", None);
    assert_eq!(out["state"]["state"], json!("approved"));
    assert_eq!(out["state"]["rule"], json!("req-channel-own-project"));
    let channels = w.kit.ok(&token, "channel-list", json!({}));
    let ids: Vec<&str> = channels["channels"]
        .as_array()
        .expect("c")
        .iter()
        .filter_map(|c| c["id"].as_str())
        .collect();
    assert!(ids.contains(&"alpha-research"), "{ids:?}");
    let created = channels["channels"]
        .as_array()
        .expect("c")
        .iter()
        .find(|c| c["id"] == "alpha-research")
        .expect("row");
    assert_eq!(created["project"], json!("alpha"));
    // the requester can use it
    w.kit.ok(
        &token,
        "start-thread",
        json!({"channel": "alpha-research", "title": "hello"}),
    );
    let said = messages(&w, &r["thread"]);
    let reply = said.last().expect("a reply");
    assert!(
        reply.starts_with(&format!(
            "@{handle} approved by chief under rule `req-channel-own-project`"
        )),
        "{reply}"
    );
    // the chief's mention of the request is read: nothing waits in its inbox
    assert_eq!(
        w.kit.ok(&w.chief, "inbox", json!({}))["unread"]
            .as_array()
            .expect("u")
            .len(),
        0
    );
    // a decided request does not change
    let again = w.kit.refused(
        &w.chief,
        "request-decide",
        json!({"request": id, "decision": "reject", "rule": "x", "reason": "no"}),
    );
    assert_eq!(again.code, "bad_request");
    assert!(again.cause.contains("already approved"), "{again:?}");
}

#[test]
fn approving_a_grant_gives_it_and_a_cross_project_grant_is_refused_and_stays_pending() {
    let w = World::new();
    let (handle, token) = alpha(&w);
    w.kit.ok(
        &w.chief,
        "channel-create",
        json!({"id": "alpha-docs", "title": "Docs", "project": "alpha"}),
    );
    let r = ask(
        &w,
        &token,
        json!({"kind": "grant", "channel": "alpha-docs", "grant": "read", "reason": "docs"}),
    );
    assert_eq!(
        w.kit.ok(&w.chief, "request-list", json!({}))["requests"][0]["already_held"],
        json!(false)
    );
    decide(
        &w,
        &w.chief,
        &r["request"],
        "approve",
        "req-grant-own-project",
        None,
    );
    assert_eq!(
        w.kit.code(
            &token,
            "start-thread",
            json!({"channel": "alpha-docs", "title": "t"})
        ),
        "not_granted",
        "read, not post"
    );
    let who = w.kit.ok(&w.chief, "identity-show", json!({"who": handle}));
    assert!(who["identity"]["grants"]
        .as_array()
        .expect("g")
        .iter()
        .any(|g| g["channel"] == "alpha-docs" && g["grant"] == "read"));
    // another project's channel: the grant rule refuses, the request is untouched
    let cross = ask(
        &w,
        &token,
        json!({"kind": "grant", "channel": "sage", "grant": "read", "reason": "peek"}),
    );
    let refused = w.kit.refused(
        &w.kit.owner,
        "request-decide",
        json!({"request": cross["request"], "decision": "approve", "rule": "owner"}),
    );
    assert_eq!(refused.code, "not_allowed", "{refused:?}");
    let list = w.kit.ok(&w.chief, "request-list", json!({}));
    assert_eq!(
        list["requests"][0]["state"]["state"],
        json!("pending"),
        "rolled back: {list}"
    );
    assert_eq!(list["requests"][0]["target_project"], json!("sage"));
}

#[test]
fn approving_a_crew_limit_raises_it_only_upward() {
    let w = World::new();
    let (handle, token) = alpha(&w);
    let up = ask(
        &w,
        &token,
        json!({"kind": "crew-limit", "crew_limit": 5, "reason": "a bigger crew"}),
    );
    decide(&w, &w.chief, &up["request"], "approve", "owner", None);
    let shown = |w: &World| {
        w.kit.ok(&w.chief, "identity-show", json!({"who": handle}))["identity"]["limits"]
            ["crew_limit"]
            .clone()
    };
    assert_eq!(shown(&w), json!(5));
    let down = ask(
        &w,
        &token,
        json!({"kind": "crew-limit", "crew_limit": 1, "reason": "no change"}),
    );
    decide(
        &w,
        &w.chief,
        &down["request"],
        "approve",
        "req-crew-within-limit",
        None,
    );
    assert_eq!(
        shown(&w),
        json!(5),
        "approving a lower limit does not lower it"
    );
}

#[test]
fn a_rejection_needs_a_reason_and_is_final() {
    let w = World::new();
    let (_, token) = alpha(&w);
    let r = ask(&w, &token, json!({"kind": "other", "reason": "x"}));
    let no_reason = w.kit.refused(
        &w.chief,
        "request-decide",
        json!({"request": r["request"], "decision": "reject", "rule": "r"}),
    );
    assert_eq!(no_reason.code, "bad_request");
    decide(
        &w,
        &w.chief,
        &r["request"],
        "reject",
        "req-channel-exists",
        Some("it exists"),
    );
    assert!(messages(&w, &r["thread"])
        .last()
        .expect("m")
        .contains("rejected by chief under rule `req-channel-exists`: it exists"));
    let approve = w.kit.refused(
        &w.kit.owner,
        "request-decide",
        json!({"request": r["request"], "decision": "approve", "rule": "owner"}),
    );
    assert!(approve.cause.contains("already rejected"), "{approve:?}");
}

#[test]
fn escalating_asks_nelson_in_the_chief_channel_and_only_the_owner_decides_after() {
    let w = World::new();
    let (handle, token) = alpha(&w);
    let r = ask(&w, &token, json!({"kind": "other", "reason": "a new tool"}));
    // the owner cannot escalate; only the chief does
    assert_eq!(
        w.kit.code(
            &w.kit.owner,
            "request-decide",
            json!({"request": r["request"], "decision": "escalate", "rule": "x"})
        ),
        "not_allowed"
    );
    decide(&w, &w.chief, &r["request"], "escalate", "req-other", None);
    let threads = w
        .kit
        .ok(&w.chief, "thread-list", json!({"channel": "sage"}));
    let t = &threads["threads"][0];
    assert_eq!(
        t["title"],
        json!(format!("needs Nelson: request #1 from @{handle}"))
    );
    let body = &messages(&w, &t["id"])[0];
    assert!(body.starts_with("@nelson "), "{body}");
    assert!(
        body.contains("request-decide --request 1 --decision approve --rule owner"),
        "{body}"
    );
    assert!(messages(&w, &r["thread"])
        .last()
        .expect("m")
        .contains("I asked Nelson in #sage"));
    // the escalation is a mention of the owner
    assert_eq!(
        w.kit.ok(&w.kit.owner, "inbox", json!({}))["unread"]
            .as_array()
            .expect("u")
            .len(),
        1
    );
    // twice is refused; the chief may no longer decide; the owner does
    assert!(w
        .kit
        .refused(
            &w.chief,
            "request-decide",
            json!({"request": r["request"], "decision": "escalate", "rule": "x"})
        )
        .cause
        .contains("already with Nelson"));
    assert_eq!(
        w.kit.code(
            &w.chief,
            "request-decide",
            json!({"request": r["request"], "decision": "approve", "rule": "x"})
        ),
        "not_allowed"
    );
    let out = decide(&w, &w.kit.owner, &r["request"], "approve", "owner", None);
    assert_eq!(out["state"]["by"], json!("owner"));
}

#[test]
fn only_the_chief_and_the_owner_list_and_decide() {
    let w = World::new();
    let (_, token) = alpha(&w);
    ask(&w, &token, json!({"kind": "other", "reason": "x"}));
    assert_eq!(w.kit.code(&token, "request-list", json!({})), "not_allowed");
    assert_eq!(
        w.kit.code(
            &token,
            "request-decide",
            json!({"request": 1, "decision": "approve", "rule": "x"})
        ),
        "not_allowed"
    );
    let decided = w
        .kit
        .ok(&w.chief, "request-list", json!({"state": "approved"}));
    assert_eq!(decided["requests"].as_array().expect("r").len(), 0);
    assert_eq!(
        w.kit.code(
            &w.chief,
            "request-decide",
            json!({"request": 99, "decision": "approve", "rule": "x"})
        ),
        "not_found"
    );
}
