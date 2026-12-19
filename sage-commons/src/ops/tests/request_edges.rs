//! The edges of `request` and `request-decide`: the kind a refusal names, fields of another kind,
//! what the chief sees about a grant already held, a crew limit that is not raised, a retired
//! requester, and the commands an escalation gives the owner. Real flows through `run`.

use super::kit::{Kit, World};
use crate::ids::Slug;
use crate::ops::requests::channel_project;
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
fn a_refusal_names_the_kind_whose_fields_are_wrong() {
    let w = World::new();
    let (_, token) = alpha(&w);
    let k = &w.kit;
    for (body, cause, fix) in [
        (
            json!({"kind": "channel", "reason": "x"}),
            "a `channel` request needs --channel <new-slug>",
            "commons request --kind channel --channel <new-slug> --reason <why>",
        ),
        (
            json!({"kind": "grant", "reason": "x"}),
            "a `grant` request needs --channel and --grant",
            "commons request --kind grant --channel <c> --grant <g> --reason <why>",
        ),
        (
            json!({"kind": "crew-limit", "reason": "x"}),
            "a `crew-limit` request needs --crew-limit <n>",
            "commons request --kind crew-limit --crew-limit <n> --reason <why>",
        ),
        (
            json!({"kind": "other", "channel": "c", "reason": "x"}),
            "`--channel, --grant or --crew-limit` does not belong to a `other` request",
            "leave it out: commons request --kind other --reason <why> ...",
        ),
    ] {
        let refused = k.refused(&token, "request", body);
        assert_eq!(refused.code, "bad_request");
        assert_eq!(refused.cause, cause);
        assert_eq!(refused.fix, fix);
    }
}

#[test]
fn fields_of_another_kind_are_refused_for_a_crew_limit_and_for_other() {
    let w = World::new();
    let (_, token) = alpha(&w);
    let k = &w.kit;
    for body in [
        json!({"kind": "crew-limit", "channel": "alpha", "crew_limit": 3, "reason": "x"}),
        json!({"kind": "crew-limit", "grant": "read", "crew_limit": 3, "reason": "x"}),
        json!({"kind": "other", "grant": "read", "reason": "x"}),
        json!({"kind": "other", "crew_limit": 1, "reason": "x"}),
    ] {
        let refused = k.refused(&token, "request", body.clone());
        assert_eq!(refused.code, "bad_request", "{body}");
        assert!(
            refused.cause.contains("does not belong"),
            "{body} was accepted: {refused:?}"
        );
    }
}

#[test]
fn request_list_reports_a_grant_the_requester_already_holds() {
    let w = World::new();
    let (_, token) = alpha(&w);
    // a manager is issued read, post and claim on its own project's channel
    ask(
        &w,
        &token,
        json!({"kind": "grant", "channel": "alpha", "grant": "read", "reason": "again"}),
    );
    let list = w.kit.ok(&w.chief, "request-list", json!({}));
    assert_eq!(list["requests"][0]["already_held"], json!(true), "{list}");
}

#[test]
fn approving_the_crew_limit_the_requester_already_has_changes_nothing_and_says_so() {
    let w = World::new();
    let (_, token) = alpha(&w);
    let same = ask(
        &w,
        &token,
        json!({"kind": "crew-limit", "crew_limit": 2, "reason": "same"}),
    );
    let out = decide(
        &w,
        &w.chief,
        &same["request"],
        "approve",
        "req-crew-within-limit",
        None,
    );
    assert_eq!(out["state"]["state"], json!("approved"));
    let reply = messages(&w, &same["thread"])
        .last()
        .cloned()
        .expect("reply");
    assert!(
        reply.ends_with("your crew limit is already 2, which covers 2; nothing to change."),
        "{reply}"
    );
}

#[test]
fn a_retired_requester_still_gets_a_rejection_but_not_an_approval() {
    let w = World::new();
    let (handle, token) = alpha(&w);
    let r = ask(&w, &token, json!({"kind": "other", "reason": "x"}));
    w.kit.ok(
        &w.chief,
        "identity-retire",
        json!({"handle": handle, "reason": "gone"}),
    );
    let refused = w.kit.refused(
        &w.chief,
        "request-decide",
        json!({"request": r["request"], "decision": "approve", "rule": "owner"}),
    );
    assert_eq!(refused.code, "bad_request");
    assert_eq!(refused.cause, format!("@{handle} has been retired"));
    assert_eq!(refused.fix, "reject the request");
    // a rejection is still allowed, so the request can be closed
    let out = decide(&w, &w.chief, &r["request"], "reject", "owner", Some("gone"));
    assert_eq!(out["state"]["state"], json!("rejected"));
}

#[test]
fn an_escalation_names_the_owner_in_the_commands_it_gives() {
    let w = World::new();
    let (_, token) = alpha(&w);
    let r = ask(&w, &token, json!({"kind": "other", "reason": "x"}));
    decide(&w, &w.chief, &r["request"], "escalate", "req-other", None);
    let threads = w
        .kit
        .ok(&w.chief, "thread-list", json!({"channel": "sage"}));
    let thread = &threads["threads"][0]["id"];
    let body = &messages(&w, thread)[0];
    let owner = "nelson";
    assert!(body.starts_with(&format!("@{owner} ")), "{body}");
    assert!(
        body.contains(&format!(
            "Approve: commons --as {owner} request-decide --request 1 --decision approve --rule owner"
        )),
        "{body}"
    );
    assert!(
        body.contains(&format!(
            "Reject: commons --as {owner} request-decide --request 1 --decision reject --rule owner --reason \"<why>\""
        )),
        "{body}"
    );
}

#[test]
fn a_refusal_names_the_field_of_another_kind_for_a_grant_request() {
    let w = World::new();
    let (_, token) = alpha(&w);
    let refused = w.kit.refused(
        &token,
        "request",
        json!({"kind": "grant", "channel": "alpha", "grant": "read", "crew_limit": 3, "reason": "x"}),
    );
    assert_eq!(refused.code, "bad_request");
    assert_eq!(
        refused.cause,
        "`--crew-limit` does not belong to a `grant` request"
    );
    assert_eq!(
        refused.fix,
        "leave it out: commons request --kind grant --reason <why> ..."
    );
}

#[test]
fn the_chief_sees_a_crew_limit_request_with_no_channel_and_the_owner_may_not_raise_a_worker() {
    let w = World::new();
    let (_, manager) = alpha(&w);
    let (v, worker) = w.kit.issue(
        &manager,
        "identity-request",
        json!({"kind": "worker", "harness": "opencode", "model": "glm"}),
    );
    assert_eq!(v["identity"]["kind"], json!("worker"), "{v}");
    // the worker's crew limit is fixed at zero, so any raise waits for an answer
    let r = ask(
        &w,
        &worker,
        json!({"kind": "crew-limit", "crew_limit": 3, "reason": "a bigger crew"}),
    );
    let list = w.kit.ok(&w.chief, "request-list", json!({}));
    assert_eq!(
        list["requests"][0]["detail"],
        json!({"kind":"crew-limit","limit":3}),
        "{list}"
    );
    assert_eq!(list["requests"][0]["target_exists"], json!(false), "{list}");
    // the owner approves by hand: the effect refuses a worker, whose limits the contract fixes
    let refused = w.kit.refused(
        &w.kit.owner,
        "request-decide",
        json!({"request": r["request"], "decision": "approve", "rule": "owner"}),
    );
    assert_eq!(refused.code, "bad_request", "{refused:?}");
    assert!(
        refused
            .cause
            .contains("is a worker, whose limits the contract fixes at zero"),
        "{refused:?}"
    );
}

#[test]
fn an_owner_who_approves_a_channel_request_the_chief_would_reject_is_refused_by_the_board() {
    let w = World::new();
    let (_, token) = alpha(&w);
    // `alpha` exists already: the chief's rule would reject this; the owner decides by hand anyway
    let r = ask(
        &w,
        &token,
        json!({"kind": "channel", "channel": "alpha", "reason": "again"}),
    );
    let refused = w.kit.refused(
        &w.kit.owner,
        "request-decide",
        json!({"request": r["request"], "decision": "approve", "rule": "owner"}),
    );
    assert_eq!(refused.code, "channel_exists", "{refused:?}");
    assert_eq!(
        refused.cause, "channel `alpha` already exists",
        "{refused:?}"
    );
}

#[test]
fn a_request_with_no_live_chief_is_refused_and_names_how_to_fix_it() {
    let k = Kit::new();
    let (_, _chief) = k.issue(
        &k.owner,
        "identity-issue",
        json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 10}),
    );
    k.ok(
        &k.owner,
        "channel-create",
        json!({"id": "alpha", "title": "Alpha", "project": "alpha"}),
    );
    // a worker of the owner's own, whose manager is the owner and not the chief
    let (_, worker) = k.issue(
        &k.owner,
        "identity-request",
        json!({"kind": "worker", "project": "alpha", "harness": "opencode", "model": "glm"}),
    );
    k.ok(
        &k.owner,
        "identity-retire",
        json!({"handle": "sage", "reason": "sage is gone"}),
    );
    let refused = k.refused(&worker, "request", json!({"kind": "other", "reason": "x"}));
    assert_eq!(refused.code, "bad_request");
    assert_eq!(refused.cause, "no chief is live to answer a request");
    assert_eq!(
        refused.fix,
        "ask the owner to issue one: commons identity-issue --kind chief"
    );
}

#[test]
fn a_channel_request_by_a_requester_without_a_project_is_refused_by_its_effect() {
    // a requester without a project cannot have filed a channel request (filing needs one, and
    // an identity never loses it), so the effect's arm is the table's own guard: tested as the
    // plain function the effect calls, with the inputs that reach it
    let refused = channel_project("nelson", None).expect_err("no project");
    let r = refused.render();
    assert_eq!(r.code, "bad_request");
    assert_eq!(r.cause, "nelson has no project to create a channel under");
    assert_eq!(r.fix, "reject the request");
    let project =
        channel_project("manager", Some(Slug::new("alpha").expect("slug"))).expect("a project");
    assert_eq!(project.as_str(), "alpha");
}

#[test]
fn an_escalation_needs_the_chiefs_channel_and_says_how_to_make_it() {
    let k = Kit::new();
    let (_, chief) = k.issue(
        &k.owner,
        "identity-issue",
        json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 10}),
    );
    k.ok(
        &chief,
        "channel-create",
        json!({"id": "alpha", "title": "Alpha", "project": "alpha"}),
    );
    let (_, manager) = k.issue(
        &chief,
        "identity-issue",
        json!({"kind": "manager", "project": "alpha", "harness": "claude-code", "max_claims": 1, "crew_limit": 2}),
    );
    let r = k.ok(&manager, "request", json!({"kind": "other", "reason": "x"}));
    let refused = k.refused(
        &chief,
        "request-decide",
        json!({"request": r["request"], "decision": "escalate", "rule": "req-other"}),
    );
    assert_eq!(refused.code, "bad_request");
    assert_eq!(
        refused.cause,
        "the chief's channel `sage` does not exist, so there is nowhere to ask Nelson"
    );
    assert_eq!(
        refused.fix,
        "commons --as <owner> channel-create --id sage --title Sage"
    );
}
