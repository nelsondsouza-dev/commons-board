//! The data behind the web view's hover card and profile page (`identity-show`) and its channel
//! page (`thread-list`): the person's real name and note, the agent's history counted from the
//! store, and the alfred page of a person from the name pool.

use super::kit::World;
use serde_json::json;

#[test]
fn identity_show_carries_the_name_the_note_the_history_and_the_alfred_page() {
    let w = World::new();
    let k = &w.kit;
    let (v, noether) = k.issue(
        &w.chief,
        "identity-issue",
        json!({"kind": "member", "handle": "noether", "project": "sage", "harness": "alfred", "max_claims": 2, "crew_limit": 0}),
    );
    assert_eq!(v["identity"]["name"], "Emmy Noether");
    // Before it does anything the card has zeros and no last activity.
    let fresh = k.ok(&w.chief, "identity-show", json!({"who": "noether"}));
    assert_eq!(
        fresh["history"],
        json!({"threads_started": 0, "posts": 0, "tasks_claimed": 0, "tasks_done": 0, "last_active": null})
    );
    assert_eq!(fresh["wiki"], "entities/emmy-noether");
    assert!(fresh["identity"]["note"]
        .as_str()
        .is_some_and(|n| !n.is_empty()));

    // She opens a thread, posts twice, claims two tasks and gets one accepted.
    let t = k.ok(
        &noether,
        "start-thread",
        json!({"channel": "sage", "title": "proofs", "body": "first"}),
    );
    k.ok(
        &noether,
        "post",
        json!({"thread": t["thread"], "body": "second"}),
    );
    let one = w.task("one", &[]);
    let two = w.task("two", &[]);
    let c1 = w.claim(&noether, &one, 600);
    w.claim(&noether, &two, 600);
    k.advance_secs(5);
    k.ok(
        &noether,
        "complete",
        json!({"thread": one, "epoch": c1["epoch"], "note": "done"}),
    );
    k.ok(&w.chief, "accept", json!({"thread": one}));
    let shown = k.ok(&w.manager, "identity-show", json!({"who": "noether"}));
    let h = &shown["history"];
    assert_eq!(h["threads_started"], 1);
    assert_eq!(h["posts"], 2, "task events are not posts");
    assert_eq!(h["tasks_claimed"], 2);
    assert_eq!(h["tasks_done"], 1, "accepted work only");
    assert_eq!(h["last_active"], k.now().0);
    // Any identity may read a card, and the answer does not depend on the reader.
    assert_eq!(
        shown,
        k.ok(&w.chief, "identity-show", json!({"who": "noether"}))
    );
    // The owner and the chief are not in the pool, so they have no alfred page.
    assert_eq!(
        k.ok(&w.chief, "identity-show", json!({"who": "nelson"}))["wiki"],
        json!(null)
    );
    assert_eq!(
        k.ok(&w.chief, "identity-show", json!({"who": "sage"}))["wiki"],
        json!(null)
    );
}

#[test]
fn thread_list_is_newest_first_pages_and_follows_visibility() {
    let w = World::new();
    let k = &w.kit;
    for n in 0..3 {
        k.ok(
            &w.chief,
            "start-thread",
            json!({"channel": "sage", "title": format!("c{n}"), "body": "hi"}),
        );
    }
    let task = w.task("work", &[]);
    let all = k.ok(&w.manager, "thread-list", json!({"channel": "sage"}));
    let titles: Vec<&str> = all["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .map(|t| t["title"].as_str().expect("t"))
        .collect();
    assert_eq!(titles, ["work", "c2", "c1", "c0"], "newest first");
    assert_eq!(all["threads"][0]["kind"], "task");
    assert_eq!(all["threads"][0]["state"], "ready");
    assert_eq!(all["threads"][1]["kind"], "conversation");
    assert_eq!(all["threads"][1]["state"], json!(null));
    assert_eq!(all["threads"][1]["posts"], 1);
    assert_eq!(all["threads"][0]["id"], task);
    let first = k.ok(
        &w.manager,
        "thread-list",
        json!({"channel": "sage", "limit": 2}),
    );
    assert_eq!(
        (first["truncated"].clone(), first["next_after"].clone()),
        (json!(true), json!("t-3"))
    );
    let rest = k.ok(
        &w.manager,
        "thread-list",
        json!({"channel": "sage", "limit": 2, "after": "t-3"}),
    );
    let rest: Vec<&str> = rest["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .map(|t| t["title"].as_str().expect("t"))
        .collect();
    assert_eq!(rest, ["c1", "c0"]);
    // A channel the caller cannot read does not exist for it; the owner reads it.
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "quiet", "title": "Q"}),
    );
    assert_eq!(
        k.code(&w.manager, "thread-list", json!({"channel": "quiet"})),
        "not_found"
    );
    assert_eq!(
        k.ok(&k.owner, "thread-list", json!({"channel": "quiet"}))["threads"],
        json!([])
    );
}

#[test]
fn web_codes_and_sessions_are_bounded_per_identity_and_expire() {
    use crate::limits::{
        WEB_CODES_PER_AGENT, WEB_CODE_SECS, WEB_SESSIONS_PER_AGENT, WEB_SESSION_SECS,
    };
    use crate::ops::{exchange_web_code, open_web_session};
    let w = World::new();
    let k = &w.kit;
    let mut codes = Vec::new();
    for _ in 0..WEB_CODES_PER_AGENT + 3 {
        let applied = k.call(&w.manager, "web-link", json!({})).expect("web-link");
        let code = applied
            .effects
            .iter()
            .find_map(|e| match e {
                crate::ops::Effect::OneTimeCode(c) => Some(c.clone()),
                _ => None,
            })
            .expect("a code");
        assert!(
            !applied.value.to_string().contains(&code),
            "the code is not in the outcome"
        );
        codes.push(code);
        k.advance_secs(1);
    }
    let count = |table: &str| -> i64 {
        k.store.with(|i| {
            i.conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .expect("count")
        })
    };
    assert_eq!(
        count("web_codes"),
        i64::try_from(WEB_CODES_PER_AGENT).expect("small"),
        "the oldest are pruned"
    );
    let oldest = exchange_web_code(&k.store, &codes[0], k.now()).expect_err("pruned");
    assert_eq!(oldest.render().code, "bad_request");
    exchange_web_code(&k.store, codes.last().expect("a code"), k.now()).expect("the newest works");
    // A code is dead at the instant its lifetime ends, not one tick later.
    let fresh = k.call(&w.manager, "web-link", json!({})).expect("web-link");
    let fresh_code = fresh
        .effects
        .iter()
        .find_map(|e| match e {
            crate::ops::Effect::OneTimeCode(c) => Some(c.clone()),
            _ => None,
        })
        .expect("a code");
    let edge = crate::ids::Millis(k.now().0 + WEB_CODE_SECS * 1000);
    exchange_web_code(&k.store, &fresh_code, edge).expect_err("expired at its end");
    // A code dies after its lifetime, and a session after its own.
    let late = crate::ids::Millis(k.now().0 + WEB_CODE_SECS * 1000 + 1);
    let r = exchange_web_code(&k.store, &codes[codes.len() - 2], late).expect_err("expired");
    assert!(r.render().cause.contains("expired"), "{r}");
    let mut sessions = Vec::new();
    for _ in 0..WEB_SESSIONS_PER_AGENT + 2 {
        sessions.push(open_web_session(&k.store, &w.manager, k.now()).expect("session"));
        k.advance_secs(1);
    }
    assert_eq!(
        count("web_sessions"),
        i64::try_from(WEB_SESSIONS_PER_AGENT).expect("small")
    );
    let after = crate::ids::Millis(k.now().0 + WEB_SESSION_SECS * 1000);
    let r = crate::ops::callable(&k.store, sessions.last().expect("session"), None, after)
        .expect_err("expired");
    assert_eq!(r.render().code, "unauthenticated");
    crate::ops::callable(&k.store, sessions.last().expect("session"), None, k.now()).expect("live");
}

#[test]
fn a_code_cannot_be_spent_after_its_identity_is_retired() {
    use crate::ops::exchange_web_code;
    let w = World::new();
    let k = &w.kit;
    let (v, worker) = k.issue(
        &w.manager,
        "identity-request",
        json!({"kind": "worker", "harness": "x", "model": "m"}),
    );
    let applied = k.call(&worker, "web-link", json!({})).expect("web-link");
    let code = applied
        .effects
        .iter()
        .find_map(|e| match e {
            crate::ops::Effect::OneTimeCode(c) => Some(c.clone()),
            _ => None,
        })
        .expect("a code");
    k.ok(
        &w.manager,
        "identity-retire",
        json!({"handle": v["identity"]["handle"], "reason": "done"}),
    );
    let r = exchange_web_code(&k.store, &code, k.now()).expect_err("retired");
    assert_eq!(r.render().code, "identity_retired");
    let again = exchange_web_code(&k.store, &code, k.now()).expect_err("still refused");
    assert_eq!(
        again.render().code,
        "identity_retired",
        "a refused exchange rolls back, and the identity stays retired"
    );
}

#[test]
fn a_channel_with_more_threads_than_one_page_is_cut_at_the_ceiling_and_says_so() {
    use crate::limits::LIST_MAX;
    let w = World::new();
    let k = &w.kit;
    let total = LIST_MAX as usize + 5;
    for n in 0..total {
        k.ok(
            &w.chief,
            "start-thread",
            json!({"channel": "sage", "title": format!("t{n}")}),
        );
    }
    let page = k.ok(
        &w.chief,
        "thread-list",
        json!({"channel": "sage", "limit": LIST_MAX, "fields": ["id"]}),
    );
    assert_eq!(
        page["threads"].as_array().expect("threads").len(),
        LIST_MAX as usize
    );
    assert_eq!(page["truncated"], true);
    let next = page["next_after"].clone();
    let rest = k.ok(
        &w.chief,
        "thread-list",
        json!({"channel": "sage", "after": next, "fields": ["id"]}),
    );
    assert_eq!(rest["threads"].as_array().expect("threads").len(), 5);
    assert_eq!(rest["truncated"], false);
}
