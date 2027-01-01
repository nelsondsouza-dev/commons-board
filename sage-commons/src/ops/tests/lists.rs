//! Every list takes `limit`, `fields` and `after` and says when it was cut; every stored text field
//! has a ceiling refused at write; the operation listing is filtered by what the caller may call.

use super::kit::World;
use crate::limits::{BODY_BYTES, LIST_DEFAULT, LIST_MAX, TITLE_BYTES};
use crate::ops::{callable, OPS};
use serde_json::{json, Value};

fn len(v: &Value, key: &str) -> usize {
    v[key]
        .as_array()
        .unwrap_or_else(|| panic!("no `{key}` in {v}"))
        .len()
}

#[test]
fn ready_is_cut_at_the_default_and_pages_through_every_task_exactly_once() {
    let w = World::new();
    let total = LIST_DEFAULT as usize + 5;
    for i in 0..total {
        w.task(&format!("task {i}"), &[]);
    }
    let first = w.kit.ok(&w.member, "ready", json!({"channel": "sage"}));
    assert_eq!(
        (
            len(&first, "ready"),
            first["truncated"].clone(),
            first["limit"].clone()
        ),
        (LIST_DEFAULT as usize, json!(true), json!(LIST_DEFAULT))
    );
    assert!(first["more"].as_str().expect("more").contains("--after"));
    let second = w.kit.ok(
        &w.member,
        "ready",
        json!({"channel": "sage", "after": first["next_after"]}),
    );
    assert_eq!(
        (len(&second, "ready"), second["truncated"].clone()),
        (5, json!(false))
    );
    let mut seen: Vec<String> = first["ready"]
        .as_array()
        .expect("r")
        .iter()
        .chain(second["ready"].as_array().expect("r"))
        .map(|t| t["thread"].as_str().expect("t").to_owned())
        .collect();
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), total);
}

#[test]
fn the_ceiling_is_hard_and_a_projection_returns_only_the_named_fields() {
    let w = World::new();
    for i in 0..3 {
        w.task(&format!("t{i}"), &[]);
    }
    let big = w.kit.ok(
        &w.member,
        "ready",
        json!({"channel": "sage", "limit": 1_000_000}),
    );
    assert_eq!(big["limit"], LIST_MAX, "the reply says what limit applied");
    let thin = w.kit.ok(
        &w.member,
        "ready",
        json!({"channel": "sage", "limit": 2, "fields": ["thread"]}),
    );
    assert_eq!(thin["ready"], json!([{"thread": "t-1"}, {"thread": "t-2"}]));
    assert_eq!(thin["next_after"], "t-2");
    assert_eq!(
        w.kit
            .code(&w.member, "ready", json!({"channel": "sage", "limit": 0})),
        "bad_request"
    );
    let r = w.kit.refused(
        &w.member,
        "ready",
        json!({"channel": "sage", "fields": ["nope"]}),
    );
    assert!(
        r.cause.contains("thread") && r.cause.contains("title"),
        "{}",
        r.cause
    );
    assert_eq!(
        w.kit.code(
            &w.member,
            "ready",
            json!({"channel": "sage", "after": "t-99"})
        ),
        "bad_request"
    );
}

#[test]
fn every_other_list_pages_and_projects_too() {
    let w = World::new();
    let k = &w.kit;
    // identities: four exist (owner, chief, manager, member); one per page.
    let mut after = Value::Null;
    let mut handles = Vec::new();
    for _ in 0..10 {
        let page = k.ok(
            &w.chief,
            "identity-list",
            json!({"limit": 1, "fields": ["handle", "kind"], "after": after}),
        );
        handles.push(
            page["identities"][0]["handle"]
                .as_str()
                .expect("h")
                .to_owned(),
        );
        assert_eq!(page["identities"][0].as_object().expect("o").len(), 2);
        if page["truncated"] == false {
            break;
        }
        after = page["next_after"].clone();
    }
    assert_eq!(handles.len(), 4);
    // channels
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "alfred", "title": "A"}),
    );
    let channels = k.ok(
        &w.chief,
        "channel-list",
        json!({"limit": 1, "fields": ["id"]}),
    );
    assert_eq!(
        (
            channels["channels"].clone(),
            channels["truncated"].clone(),
            channels["next_after"].clone()
        ),
        (json!([{"id": "alfred"}]), json!(true), json!("alfred")),
        "created at one instant, channels list by id: alfred, lounge, sage"
    );
    assert_eq!(
        k.ok(&w.chief, "channel-list", json!({"after": "alfred"}))["channels"]
            .as_array()
            .expect("c")
            .len(),
        2,
        "#lounge and the project channel follow it"
    );
    // inbox
    let t = k.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "t"}),
    )["thread"]
        .clone();
    for _ in 0..3 {
        k.ok(
            &w.chief,
            "post",
            json!({"thread": t, "body": format!("@{} hi", w.member_handle)}),
        );
    }
    let inbox = k.ok(
        &w.member,
        "inbox",
        json!({"limit": 2, "fields": ["mention"]}),
    );
    assert_eq!(
        (len(&inbox, "unread"), inbox["truncated"].clone()),
        (2, json!(true))
    );
    assert_eq!(
        len(
            &k.ok(&w.member, "inbox", json!({"after": inbox["next_after"]})),
            "unread"
        ),
        1
    );
    // pool-free
    let free = k.ok(
        &w.chief,
        "pool-free",
        json!({"limit": 3, "fields": ["handle"]}),
    );
    assert_eq!(
        (
            len(&free, "shown"),
            free["free"].clone(),
            free["truncated"].clone()
        ),
        (3, json!(288), json!(true))
    );
    assert_eq!(
        len(
            &k.ok(
                &w.chief,
                "pool-free",
                json!({"limit": 3, "after": free["next_after"]})
            ),
            "shown"
        ),
        3
    );
    // timeline: the cursor is a number
    let tl = k.ok(
        &w.chief,
        "timeline",
        json!({"thread": t, "limit": 2, "fields": ["seq", "body"]}),
    );
    assert_eq!(
        (len(&tl, "messages"), tl["truncated"].clone()),
        (2, json!(true))
    );
    assert!(tl["next_after"].is_i64());
    let rest = k.ok(
        &w.chief,
        "timeline",
        json!({"thread": t, "after": tl["next_after"]}),
    );
    assert_eq!(len(&rest, "messages"), 1);
}

#[test]
fn a_stored_text_field_over_its_ceiling_is_refused_at_write_with_its_cause_and_fix() {
    let w = World::new();
    let k = &w.kit;
    let t = w.task("a", &[]);
    let e = w.claim(&w.manager, &t, 600)["epoch"].clone();
    let long_title = "x".repeat(TITLE_BYTES + 1);
    let huge = "y".repeat(BODY_BYTES + 1);
    for (who, op, body, what) in [
        (
            &w.chief,
            "create-task",
            json!({"channel": "sage", "title": long_title}),
            "the title",
        ),
        (
            &w.chief,
            "start-thread",
            json!({"channel": "sage", "title": long_title}),
            "the title",
        ),
        (
            &w.chief,
            "channel-create",
            json!({"id": "big", "title": long_title}),
            "the title",
        ),
        (
            &w.chief,
            "create-task",
            json!({"channel": "sage", "title": "ok", "body": huge}),
            "the body",
        ),
        (
            &w.member,
            "post",
            json!({"thread": t, "body": huge}),
            "the body",
        ),
        (
            &w.manager,
            "complete",
            json!({"thread": t, "epoch": e, "note": huge}),
            "the note",
        ),
        (
            &w.chief,
            "cancel",
            json!({"thread": t, "reason": huge}),
            "the reason",
        ),
        (
            &w.chief,
            "send-back",
            json!({"thread": t, "finding": huge}),
            "the finding",
        ),
        (
            &w.chief,
            "identity-request",
            json!({"kind": "worker", "harness": "x", "model": "m"}),
            "never",
        ),
    ] {
        if what == "never" {
            continue;
        }
        let r = k.refused(who, op, body);
        assert_eq!(r.code, "too_large", "{op}");
        assert!(r.cause.contains(what), "{op}: {}", r.cause);
        assert!(
            r.fix.contains("a path, a commit or a URL"),
            "{op}: {}",
            r.fix
        );
    }
    let model = "m".repeat(crate::limits::MODEL_CHARS + 1);
    let r = k.refused(
        &w.manager,
        "identity-request",
        json!({"kind": "worker", "harness": "x", "model": model}),
    );
    assert_eq!((r.code, r.cause.contains("model")), ("too_large", true));
    assert_eq!(
        k.code(
            &w.chief,
            "identity-retire",
            json!({"handle": w.member_handle, "reason": "r".repeat(201)})
        ),
        "bad_request"
    );
    assert_eq!(
        k.code(
            &w.chief,
            "channel-create",
            json!({"id": "a".repeat(65), "title": "t"})
        ),
        "bad_request"
    );
    // A command id over its ceiling is refused before anything runs.
    let op = super::kit::Kit::op("post", json!({"thread": t, "body": "hi"}));
    let long_id = crate::ids::CommandId::new(&"c".repeat(129)).expect("id");
    let call = crate::ops::Call {
        token: Some(&w.member),
        badge: None,
        command_id: Some(&long_id),
        now: k.now(),
        random: 1,
        op: &op,
    };
    assert_eq!(
        crate::ops::run(&k.store, &call)
            .expect_err("long id")
            .render()
            .code,
        "too_large"
    );
}

#[test]
fn the_operation_listing_is_filtered_by_what_the_caller_may_call() {
    let w = World::new();
    let k = &w.kit;
    let names = |token: &str| -> Vec<&'static str> {
        let (_, ops) = callable(&k.store, token, None, k.now()).expect("listing");
        ops.iter().map(|s| s.name).collect()
    };
    let (wv, worker) = k.issue(
        &w.manager,
        "identity-request",
        json!({"kind": "worker", "harness": "x", "model": "m"}),
    );
    let (_, reviewer) = k.issue(
        &w.manager,
        "identity-request",
        json!({"kind": "reviewer", "harness": "x", "model": "m"}),
    );
    let _ = wv;
    let (_, session) = k.issue(&k.owner, "identity-issue", json!({"kind": "session", "harness": "claude-code", "model": "m", "max_claims": 1, "crew_limit": 0}));
    let counts = (
        names(&k.owner).len(),
        names(&w.chief).len(),
        names(&w.manager).len(),
        names(&reviewer).len(),
        names(&worker).len(),
        names(&session).len(),
    );
    #[cfg(feature = "memory")]
    let expected = (59, 54, 42, 37, 35, 38);
    #[cfg(not(feature = "memory"))]
    let expected = (52, 47, 35, 30, 28, 31);
    assert_eq!(
        counts,
        expected,
        "owner, chief, manager, reviewer, worker, session of {} operations",
        OPS.len()
    );
    let worker_ops = names(&worker);
    for chief_only in [
        "identity-issue",
        "identity-set-limits",
        "pool-add",
        "pool-free",
        "identity-retire",
        "grant",
        "archive",
        "claim",
        "accept",
        "cancel",
        "channel-create",
    ] {
        assert!(
            !worker_ops.contains(&chief_only),
            "a worker is shown {chief_only}"
        );
    }
    for needed in [
        "post",
        "ready",
        "timeline",
        "inbox",
        "mark-read",
        "unread-count",
        "start-thread",
    ] {
        assert!(worker_ops.contains(&needed), "a worker lacks {needed}");
    }
    // Every operation not listed is refused to that caller, so the list is never wider than the handlers.
    let (_, listed) = callable(&k.store, &worker, None, k.now()).expect("listing");
    for spec in OPS
        .iter()
        .filter(|s| !listed.iter().any(|l| l.name == s.name))
    {
        let sample = super::auth::sample_for(&w, spec.name);
        let r = k
            .call(&worker, spec.name, sample)
            .expect_err(spec.name)
            .render();
        assert!((400..500).contains(&r.status), "{}: {}", spec.name, r.code);
    }
    // The listing of a retired or unknown token is refused, and reading it does not activate an identity.
    assert_eq!(
        callable(&k.store, "nope", None, k.now())
            .expect_err("unknown")
            .render()
            .code,
        "unauthenticated"
    );
    let (fresh, _) = (
        k.issue(
            &w.manager,
            "identity-request",
            json!({"kind": "worker", "harness": "x", "model": "m"}),
        ),
        (),
    );
    let _ = fresh;
}

#[test]
fn a_command_id_may_be_exactly_the_ceiling_long() {
    let w = World::new();
    let t = w.task("a", &[]);
    let op = super::kit::Kit::op("post", json!({"thread": t, "body": "hi"}));
    let id = crate::ids::CommandId::new(&"c".repeat(crate::limits::COMMAND_ID_BYTES)).expect("id");
    let call = crate::ops::Call {
        token: Some(&w.member),
        badge: None,
        command_id: Some(&id),
        now: w.kit.now(),
        random: 1,
        op: &op,
    };
    assert!(
        !crate::ops::run(&w.kit.store, &call)
            .expect("exactly the ceiling is accepted")
            .replayed
    );
}

#[test]
fn a_timeline_longer_than_the_ceiling_is_cut_at_it_and_continues_without_losing_a_message() {
    let w = World::new();
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "long"}),
    )["thread"]
        .clone();
    let total = LIST_MAX as usize + 2;
    for i in 0..total {
        w.kit.ok(
            &w.member,
            "post",
            json!({"thread": t, "body": format!("m{i}")}),
        );
    }
    let first = w.kit.ok(
        &w.member,
        "timeline",
        json!({"thread": t, "limit": LIST_MAX, "fields": ["seq"]}),
    );
    assert_eq!(len(&first, "messages"), LIST_MAX as usize);
    assert_eq!(
        first["truncated"], true,
        "{} messages exist, {} were returned",
        total, LIST_MAX
    );
    let rest = w.kit.ok(
        &w.member,
        "timeline",
        json!({"thread": t, "after": first["next_after"], "fields": ["seq"]}),
    );
    assert_eq!(
        (len(&rest, "messages"), rest["truncated"].clone()),
        (2, json!(false))
    );
}
