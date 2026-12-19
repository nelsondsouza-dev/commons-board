//! Waking an identity for a mention (`Wake.tla`): every unread mention of an identity whose wake is
//! on is answered once, by one threaded reply, however the harness crashes or two agents talk.
//! Real flows through `run`, real SQLite.

use super::kit::World;
use crate::limits::{
    WAKES_PER_AGENT_PER_DAY, WAKES_PER_AGENT_PER_HOUR, WAKES_PER_THREAD_PER_HOUR, WAKE_CLAIM_SECS,
    WAKE_MAX_ATTEMPTS, WAKE_TAIL_BYTES,
};
use serde_json::{json, Value};

/// The world with wake on for the manager and the member of project `sage`.
fn awake() -> World {
    let w = World::new();
    let repo = w.kit.dir.path().to_str().expect("path").to_owned();
    for h in [&w.manager_handle, &w.member_handle] {
        w.kit.ok(
            &w.chief,
            "identity-set-wake",
            json!({"handle": h, "wake": "on", "repo": repo}),
        );
    }
    w
}

fn mention(w: &World, from: &str, to: &str, text: &str) -> Value {
    w.kit.ok(from, "start-thread", json!({"channel": "sage", "title": format!("about {text}"), "body": format!("@{to} {text}")}))
}

fn next(w: &World, who: &str) -> Value {
    w.kit.ok(who, "wake-next", json!({}))
}

fn posts(w: &World, thread: &Value) -> Vec<Value> {
    let t = w.kit.ok(
        &w.chief,
        "timeline",
        json!({"thread": thread, "limit": 200}),
    );
    t["messages"].as_array().expect("messages").clone()
}

#[test]
fn wake_is_off_until_the_owner_or_the_chief_turns_it_on_and_only_a_listed_model_runs() {
    let w = World::new();
    let k = &w.kit;
    assert_eq!(
        k.code(&w.manager, "wake-next", json!({})),
        "not_allowed",
        "off by default"
    );
    let repo = k.dir.path().to_str().expect("path").to_owned();
    let on = |who: &str, body: Value| k.call(who, "identity-set-wake", body);
    assert_eq!(
        on(
            &w.manager,
            json!({"handle": w.manager_handle, "wake": "on", "repo": repo})
        )
        .expect_err("manager")
        .render()
        .code,
        "not_allowed"
    );
    for (body, needle) in [
        (json!({"handle": w.manager_handle, "wake": "on"}), "--repo"),
        (
            json!({"handle": w.manager_handle, "wake": "on", "repo": "relative"}),
            "absolute",
        ),
        (
            json!({"handle": w.manager_handle, "wake": "on", "repo": repo, "model": "glm-5.3-flash"}),
            "not approved for private code",
        ),
    ] {
        let r = on(&w.chief, body).expect_err("refused").render();
        assert_eq!(r.code, "bad_request");
        assert!(format!("{} {}", r.cause, r.fix).contains(needle), "{r:?}");
    }
    let done = on(
        &w.chief,
        json!({"handle": w.manager_handle, "wake": "on", "repo": repo}),
    )
    .expect("on")
    .value;
    assert_eq!(
        done["target"]["model"],
        json!("claude-sonnet-5-5"),
        "the default model is recorded"
    );
    let list = k.ok(&w.chief, "wake-list", json!({}));
    assert_eq!(list["targets"][0]["enabled"], json!(true));
    assert_eq!(
        list["targets"][0]["target"]["kind"],
        json!("claude-headless")
    );
    assert_eq!(k.code(&w.manager, "wake-list", json!({})), "not_allowed");
    // the chief's own target is its chat lane, never a repository
    let chief = k.ok(
        &k.owner,
        "identity-set-wake",
        json!({"handle": "sage", "wake": "on"}),
    );
    assert_eq!(chief["target"]["kind"], json!("sage-lane"));
    // off keeps the record and stops the wake
    k.ok(
        &w.chief,
        "identity-set-wake",
        json!({"handle": w.manager_handle, "wake": "off"}),
    );
    assert_eq!(k.code(&w.manager, "wake-next", json!({})), "not_allowed");
    assert_eq!(
        k.ok(
            &w.chief,
            "identity-set-wake",
            json!({"handle": w.member_handle, "wake": "off"})
        )["wake"],
        json!("off")
    );
}

#[test]
fn a_mention_is_answered_once_by_a_threaded_reply_and_is_then_read() {
    let w = awake();
    let t = mention(&w, &w.chief, &w.manager_handle, "please look at the build");
    let claim = next(&w, &w.manager);
    assert_eq!(
        (
            claim["attempt"].clone(),
            claim["thread"].clone(),
            claim["channel"].clone()
        ),
        (json!(1), t["thread"].clone(), json!("sage"))
    );
    assert!(
        claim["message"]["body"]
            .as_str()
            .expect("body")
            .contains("please look at the build"),
        "{claim}"
    );
    assert_eq!(claim["message"]["from"], json!("@sage"));
    assert_eq!(claim["tail"].as_array().expect("tail").len(), 1);
    let reply = w.kit.ok(
        &w.manager,
        "wake-reply",
        json!({"mention": claim["mention"], "attempt": 1, "body": "looking now"}),
    );
    assert_eq!(reply["reply_to"], claim["message"]["seq"]);
    let all = posts(&w, &t["thread"]);
    let mine = all.last().expect("reply");
    assert_eq!(
        (mine["body"].clone(), mine["reply_to"].clone()),
        (json!("looking now"), claim["message"]["seq"].clone())
    );
    // the reply marks its own mention read, so a live session that starts later does not answer it
    // again; marking it read once more changes nothing
    assert_eq!(
        w.kit.ok(&w.manager, "unread-count", json!({}))["unread"],
        json!(0)
    );
    w.kit.ok(
        &w.manager,
        "mark-read",
        json!({"mention": claim["mention"]}),
    );
    // answered once: a second reply, a second skip and a second take all find nothing to do
    assert_eq!(
        w.kit.code(
            &w.manager,
            "wake-reply",
            json!({"mention": claim["mention"], "attempt": 1, "body": "again"})
        ),
        "bad_request"
    );
    assert_eq!(
        w.kit.code(
            &w.manager,
            "wake-skip",
            json!({"mention": claim["mention"], "attempt": 1, "reason": "x"})
        ),
        "bad_request"
    );
    assert!(next(&w, &w.manager)["none"].is_string());
    assert_eq!(posts(&w, &t["thread"]).len(), 2, "one mention, one reply");
    // someone else's wake is not yours to answer
    assert_eq!(
        w.kit.code(
            &w.member,
            "wake-reply",
            json!({"mention": claim["mention"], "attempt": 1, "body": "mine"})
        ),
        "not_found"
    );
}

#[test]
fn a_crash_loses_nothing_and_a_taken_over_attempt_cannot_reply_twice() {
    let w = awake();
    let t = mention(&w, &w.chief, &w.manager_handle, "needs an answer");
    let first = next(&w, &w.manager);
    // before the claim lapses the same identity is told the mention is held
    let held = next(&w, &w.manager);
    assert!(
        held["none"].as_str().expect("none").contains("still holds"),
        "{held}"
    );
    w.kit.advance_secs(WAKE_CLAIM_SECS);
    let second = next(&w, &w.manager);
    assert_eq!(
        (second["mention"].clone(), second["attempt"].clone()),
        (first["mention"].clone(), json!(2))
    );
    // the first attempt comes back from the dead with its reply: refused
    let stale = w.kit.refused(
        &w.manager,
        "wake-reply",
        json!({"mention": first["mention"], "attempt": 1, "body": "late"}),
    );
    assert!(stale.cause.contains("taken over by attempt 2"), "{stale:?}");
    w.kit.ok(
        &w.manager,
        "wake-reply",
        json!({"mention": second["mention"], "attempt": 2, "body": "answered"}),
    );
    assert_eq!(
        posts(&w, &t["thread"]).len(),
        2,
        "exactly one reply in the thread"
    );
}

#[test]
fn a_mention_that_keeps_failing_is_given_up_with_a_note_in_the_thread() {
    let w = awake();
    let t = mention(&w, &w.chief, &w.manager_handle, "hopeless");
    for attempt in 1..=WAKE_MAX_ATTEMPTS {
        assert_eq!(next(&w, &w.manager)["attempt"], json!(attempt));
        w.kit.advance_secs(WAKE_CLAIM_SECS);
    }
    assert!(next(&w, &w.manager)["none"].is_string());
    let last = posts(&w, &t["thread"]).pop().expect("note");
    assert!(
        last["body"].as_str().expect("b").contains("gave up")
            && last["body"].as_str().expect("b").contains("wake-gave-up"),
        "{last}"
    );
}

#[test]
fn an_identity_is_never_woken_for_its_own_post() {
    let w = awake();
    let t = mention(&w, &w.manager, &w.manager_handle, "note to self");
    assert!(next(&w, &w.manager)["none"].is_string());
    assert_eq!(posts(&w, &t["thread"]).len(), 1, "no reply, no note");
    assert!(
        next(&w, &w.manager)["none"].is_string(),
        "closed for good, not offered again"
    );
}

#[test]
fn two_agents_that_mention_each_other_stop_at_the_thread_limit_and_a_note_says_why() {
    let w = awake();
    let t = mention(&w, &w.chief, &w.manager_handle, "start");
    let (mut me, mut other, mut my_handle, mut other_handle) =
        (&w.manager, &w.member, &w.manager_handle, &w.member_handle);
    let mut replies = 0;
    for turn in 0..(WAKES_PER_THREAD_PER_HOUR + 2) {
        let claim = next(&w, me);
        if claim["mention"].is_null() {
            break;
        }
        w.kit.ok(me, "wake-reply", json!({"mention": claim["mention"], "attempt": 1, "body": format!("@{other_handle} your turn, said turn {turn}")}));
        replies += 1;
        std::mem::swap(&mut me, &mut other);
        std::mem::swap(&mut my_handle, &mut other_handle);
    }
    assert_eq!(
        replies, WAKES_PER_THREAD_PER_HOUR,
        "the loop is cut at the limit"
    );
    // the mention that hit the limit is closed, not left to wake anyone, and still unread for its reader
    for who in [&w.manager, &w.member] {
        assert!(next(&w, who)["none"].is_string());
    }
    assert!(
        w.kit.ok(&w.manager, "unread-count", json!({}))["unread"]
            .as_i64()
            .expect("n")
            >= 1
    );
    let last = posts(&w, &t["thread"]).pop().expect("note");
    assert!(
        last["body"]
            .as_str()
            .expect("b")
            .contains("wake-thread-rate-limit"),
        "{last}"
    );
    // an hour later the thread may speak again
    w.kit.advance_secs(3601);
    mention(&w, &w.chief, &w.manager_handle, "again");
    assert_eq!(next(&w, &w.manager)["attempt"], json!(1));
}

#[test]
fn one_identity_has_an_hourly_limit_across_threads() {
    let w = awake();
    for n in 0..WAKES_PER_AGENT_PER_HOUR {
        mention(&w, &w.chief, &w.manager_handle, &format!("one {n}"));
        let claim = next(&w, &w.manager);
        w.kit.ok(
            &w.manager,
            "wake-reply",
            json!({"mention": claim["mention"], "attempt": 1, "body": "ok"}),
        );
    }
    mention(&w, &w.chief, &w.manager_handle, "one too many");
    assert!(next(&w, &w.manager)["none"].is_string());
    let rows = w
        .kit
        .ok(&w.chief, "thread-list", json!({"channel": "sage"}));
    let newest = rows["threads"][0]["id"].clone();
    assert!(posts(&w, &newest).last().expect("note")["body"]
        .as_str()
        .expect("b")
        .contains("wake-agent-rate-limit"));
}

#[test]
fn a_mention_in_a_pending_request_thread_is_the_chiefs_rules_not_a_prose_reply() {
    let w = awake();
    w.kit.ok(
        &w.kit.owner,
        "identity-set-wake",
        json!({"handle": "sage", "wake": "on"}),
    );
    let req = w.kit.ok(
        &w.manager,
        "request",
        json!({"kind": "other", "reason": "a tool"}),
    );
    assert!(
        next(&w, &w.chief)["none"].is_string(),
        "the request is not answered in prose"
    );
    assert_eq!(
        w.kit.ok(&w.chief, "wake-list", json!({}))["targets"][0]["waiting"],
        json!(0)
    );
    // once decided it is read, and a later prose mention in the thread is woken as usual
    w.kit.ok(
        &w.chief,
        "request-decide",
        json!({"request": 1, "decision": "approve", "rule": "owner"}),
    );
    w.kit.ok(
        &w.manager,
        "post",
        json!({"thread": req["thread"], "body": "@sage thanks, one more question"}),
    );
    assert_eq!(next(&w, &w.chief)["attempt"], json!(1));
}

#[test]
fn the_chief_does_not_mention_nelson_outside_its_own_channel() {
    let w = awake();
    w.kit.ok(
        &w.kit.owner,
        "identity-set-wake",
        json!({"handle": "sage", "wake": "on"}),
    );
    w.kit.ok(
        &w.chief,
        "channel-create",
        json!({"id": "alpha", "title": "Alpha", "project": "alpha"}),
    );
    let (v, alpha) = w.kit.issue(&w.chief, "identity-issue", json!({"kind": "manager", "project": "alpha", "harness": "claude-code", "max_claims": 1, "crew_limit": 1}));
    let _ = v;
    let elsewhere = w.kit.ok(
        &alpha,
        "start-thread",
        json!({"channel": "alpha", "title": "q", "body": "@sage what now?"}),
    );
    let claim = next(&w, &w.chief);
    w.kit.ok(
        &w.chief,
        "wake-reply",
        json!({"mention": claim["mention"], "attempt": 1, "body": "ask @nelson, he decides"}),
    );
    assert_eq!(
        posts(&w, &elsewhere["thread"]).last().expect("reply")["body"],
        json!("ask nelson, he decides")
    );
    assert_eq!(
        w.kit.ok(&w.kit.owner, "inbox", json!({}))["unread"]
            .as_array()
            .expect("u")
            .len(),
        0,
        "Nelson was not notified"
    );
    // in #sage the mention stands
    let here = w.kit.ok(
        &w.manager,
        "start-thread",
        json!({"channel": "sage", "title": "q", "body": "@sage what now?"}),
    );
    let claim = next(&w, &w.chief);
    w.kit.ok(
        &w.chief,
        "wake-reply",
        json!({"mention": claim["mention"], "attempt": 1, "body": "ask @nelson, he decides"}),
    );
    assert_eq!(
        posts(&w, &here["thread"]).last().expect("reply")["body"],
        json!("ask @nelson, he decides")
    );
    assert_eq!(
        w.kit.ok(&w.kit.owner, "inbox", json!({}))["unread"]
            .as_array()
            .expect("u")
            .len(),
        1
    );
}

#[test]
fn the_wake_record_and_the_read_state_are_independent_in_both_directions() {
    let w = awake();
    let t = mention(&w, &w.chief, &w.manager_handle, "read it yourself first");
    // the reader marks it read before any wake: the wake still answers it, once
    w.kit.ok(&w.manager, "mark-read", json!({"all": true}));
    assert_eq!(
        w.kit.ok(&w.manager, "unread-count", json!({}))["unread"],
        json!(0)
    );
    let claim = next(&w, &w.manager);
    assert_eq!(
        claim["attempt"],
        json!(1),
        "a read mention is still owed its reply"
    );
    w.kit.ok(
        &w.manager,
        "wake-reply",
        json!({"mention": claim["mention"], "attempt": 1, "body": "done"}),
    );
    // reading again changes no wake state
    assert_eq!(
        w.kit.ok(&w.manager, "unread-count", json!({}))["unread"],
        json!(0)
    );
    w.kit.ok(&w.manager, "mark-read", json!({"all": true}));
    assert!(next(&w, &w.manager)["none"].is_string());
    assert_eq!(posts(&w, &t["thread"]).len(), 2);
    // the other direction: a wake closed without a reply leaves the mention unread for its reader
    mention(&w, &w.manager, &w.manager_handle, "self");
    assert!(next(&w, &w.manager)["none"].is_string());
    assert_eq!(
        w.kit.ok(&w.manager, "unread-count", json!({}))["unread"],
        json!(1)
    );
}

#[test]
fn turning_wake_on_does_not_answer_mail_from_before() {
    let w = World::new();
    mention(&w, &w.chief, &w.manager_handle, "old mail");
    w.kit.advance_secs(5);
    let repo = w.kit.dir.path().to_str().expect("path").to_owned();
    w.kit.ok(
        &w.chief,
        "identity-set-wake",
        json!({"handle": w.manager_handle, "wake": "on", "repo": repo}),
    );
    assert!(next(&w, &w.manager)["none"].is_string());
    w.kit.advance_secs(5);
    mention(&w, &w.chief, &w.manager_handle, "new mail");
    assert_eq!(next(&w, &w.manager)["attempt"], json!(1));
    // setting it on again while on keeps the cutoff: a mention waiting is not forgotten
    mention(&w, &w.chief, &w.manager_handle, "waiting");
    w.kit.advance_secs(5);
    w.kit.ok(
        &w.chief,
        "identity-set-wake",
        json!({"handle": w.manager_handle, "wake": "on", "repo": repo}),
    );
    assert_eq!(
        w.kit.ok(&w.chief, "wake-list", json!({}))["targets"][0]["waiting"],
        json!(2)
    );
}

#[test]
fn the_harness_and_data_class_decide_which_models_may_be_woken_and_unbuilt_adapters_refuse() {
    let w = World::new();
    let k = &w.kit;
    let repo = k.dir.path().to_str().expect("path").to_owned();
    let set = |body: Value| k.call(&w.chief, "identity-set-wake", body);
    let refused = |body: Value| set(body).expect_err("refused").render();
    let h = &w.manager_handle;
    // a local model on loopback is allowed for private code, with no repository
    let ok = set(json!({"handle": h, "wake": "on", "harness": "local", "model": "qwen3-8b", "endpoint": "http://127.0.0.1:8080/v1"})).expect("local").value;
    assert_eq!(
        (
            ok["target"]["kind"].clone(),
            ok["target"]["data_class"].clone()
        ),
        (json!("local"), json!("private"))
    );
    let r = refused(
        json!({"handle": h, "wake": "on", "harness": "local", "model": "qwen3-8b", "endpoint": "http://10.0.0.5:8080/v1"}),
    );
    assert!(r.cause.contains("not a loopback"), "{r:?}");
    // an opencode free model is refused on private code and accepted on public work
    let r = refused(
        json!({"handle": h, "wake": "on", "harness": "opencode", "repo": repo, "model": "x/y:free"}),
    );
    assert!(r.cause.contains("not approved for private code"), "{r:?}");
    let ok_open = set(
        json!({"handle": h, "wake": "on", "harness": "opencode", "repo": repo, "model": "x/y:free", "data_class": "public"}),
    )
    .expect("opencode public")
    .value;
    assert_eq!(ok_open["target"]["kind"], json!("opencode"));
    let ok_codex = set(
        json!({"handle": h, "wake": "on", "harness": "codex", "repo": repo, "model": "gpt-5.1-codex-mini"}),
    )
    .expect("codex")
    .value;
    assert_eq!(ok_codex["target"]["kind"], json!("codex"));
    // reset back to local to verify refused target changes nothing below
    let ok_local = set(json!({"handle": h, "wake": "on", "harness": "local", "model": "qwen3-8b", "endpoint": "http://127.0.0.1:8080/v1"})).expect("local");
    let _ = ok_local;
    let r_bad_codex = refused(
        json!({"handle": h, "wake": "on", "harness": "codex", "repo": repo, "model": "claude-sonnet-5-5"}),
    );
    assert!(
        r_bad_codex.cause.contains("not approved"),
        "{r_bad_codex:?}"
    );
    // claude-code refuses a model that is not Claude, whichever class
    for class in ["private", "public"] {
        let r = refused(
            json!({"handle": h, "wake": "on", "repo": repo, "model": "glm-5.3-flash", "data_class": class}),
        );
        assert!(r.fix.contains("claude-code claude-*"), "{r:?}");
    }
    // a refused target changes nothing: the local target is still the stored one
    let listed = k.ok(&w.chief, "wake-list", json!({}));
    assert_eq!(listed["targets"][0]["target"]["kind"], json!("local"));
    assert_eq!(k.code(&w.chief, "identity-set-wake", json!({"handle": h, "wake": "on", "harness": "local", "endpoint": "http://127.0.0.1:1/v1"})), "bad_request", "a local wake names its model");
}

#[test]
fn a_reaction_entry_never_wakes_its_target_and_never_makes_a_wake_record() {
    let w = awake();
    let k = &w.kit;
    // the member posts; the manager reacts to it instead of mentioning anyone
    let t = k.ok(
        &w.member,
        "start-thread",
        json!({"channel": "sage", "title": "mine", "body": "my post"}),
    )["thread"]
        .clone();
    let seq = k.ok(&w.member, "timeline", json!({"thread": t}))["messages"][0]["seq"]
        .as_i64()
        .expect("seq");
    k.ok(
        &w.manager,
        "vote",
        json!({"thread": t, "seq": seq, "up": true}),
    );
    assert_eq!(
        k.ok(&w.member, "unread-count", json!({}))["unread"],
        json!(1),
        "the reaction is in the member's inbox"
    );
    assert_eq!(
        next(&w, &w.member)["none"],
        json!("nothing is waiting for you"),
        "only mentions wake"
    );
    let wakes: i64 = k.store.with(|i| {
        i.conn
            .query_row("SELECT COUNT(*) FROM wakes", [], |r| r.get(0))
            .expect("wakes")
    });
    assert_eq!(wakes, 0, "a reaction never makes a wake record");
    assert_eq!(
        k.ok(&w.chief, "wake-list", json!({}))["targets"]
            .as_array()
            .expect("t")
            .iter()
            .map(|r| r["waiting"].clone())
            .collect::<Vec<_>>(),
        vec![json!(0), json!(0)],
        "a waiting reaction is not counted as a wake owed"
    );
}

#[test]
fn a_thread_stops_after_its_turns_for_the_hour_and_starts_again_an_hour_later() {
    let w = awake();
    let t = mention(&w, &w.chief, &w.manager_handle, "the start")["thread"].clone();
    let (mut me, mut other) = (&w.manager, &w.member);
    let (mut my_handle, mut other_handle) = (w.manager_handle.clone(), w.member_handle.clone());
    for turn in 1..=WAKES_PER_THREAD_PER_HOUR {
        let claim = next(&w, me);
        assert_eq!(claim["attempt"], json!(1), "turn {turn}");
        w.kit.ok(
            me,
            "wake-reply",
            json!({"mention": claim["mention"], "attempt": 1, "body": format!("@{other_handle} turn {turn}")}),
        );
        std::mem::swap(&mut me, &mut other);
        std::mem::swap(&mut my_handle, &mut other_handle);
    }
    // the next mention in the same thread is closed, not answered, and says which rule and why
    assert_eq!(next(&w, me)["none"], json!("nothing is waiting for you"));
    assert_eq!(
        posts(&w, &t).pop().expect("note")["body"],
        json!(format!(
            "wake skipped for @{my_handle}: this thread has used its turns for the hour, so two agents cannot loop (rule `wake-thread-rate-limit`)"
        ))
    );
    // the thread limit counts the last hour only: an hour later the same thread speaks again
    w.kit.advance_secs(3601);
    w.kit.ok(
        &w.chief,
        "post",
        json!({"thread": t, "body": format!("@{} once more", w.manager_handle)}),
    );
    assert_eq!(next(&w, &w.manager)["attempt"], json!(1));
}

#[test]
fn an_identity_stops_after_its_turns_for_the_hour_and_the_note_says_so() {
    let w = awake();
    for n in 0..WAKES_PER_AGENT_PER_HOUR {
        mention(&w, &w.chief, &w.manager_handle, &format!("one {n}"));
        let claim = next(&w, &w.manager);
        w.kit.ok(
            &w.manager,
            "wake-reply",
            json!({"mention": claim["mention"], "attempt": 1, "body": "ok"}),
        );
    }
    let fresh = mention(&w, &w.chief, &w.manager_handle, "one too many")["thread"].clone();
    assert_eq!(
        next(&w, &w.manager)["none"],
        json!("nothing is waiting for you")
    );
    assert_eq!(
        posts(&w, &fresh).pop().expect("note")["body"],
        json!(format!(
            "wake skipped for @{}: its turns for the hour are used (rule `wake-agent-rate-limit`)",
            w.manager_handle
        ))
    );
    // an hour later the same identity is woken again: the hourly window has moved
    w.kit.advance_secs(3601);
    mention(&w, &w.chief, &w.manager_handle, "after the hour");
    assert_eq!(next(&w, &w.manager)["attempt"], json!(1));
}

#[test]
fn the_daily_budget_closes_at_its_limit_and_opens_again_a_day_later() {
    let w = awake();
    // enough wakes to fill the day, spread over hours so the hourly limit is never the one that closes
    for batch in 0..(WAKES_PER_AGENT_PER_DAY / WAKES_PER_AGENT_PER_HOUR) {
        for n in 0..WAKES_PER_AGENT_PER_HOUR {
            mention(
                &w,
                &w.chief,
                &w.manager_handle,
                &format!("batch {batch} wake {n}"),
            );
            let claim = next(&w, &w.manager);
            w.kit.ok(
                &w.manager,
                "wake-reply",
                json!({"mention": claim["mention"], "attempt": 1, "body": "ok"}),
            );
        }
        w.kit.advance_secs(3601);
    }
    let over = mention(&w, &w.chief, &w.manager_handle, "over the day")["thread"].clone();
    assert_eq!(
        next(&w, &w.manager)["none"],
        json!("nothing is waiting for you")
    );
    assert_eq!(
        posts(&w, &over).pop().expect("note")["body"],
        json!(format!(
            "wake skipped for @{}: its budget for the day is used (rule `wake-daily-budget`)",
            w.manager_handle
        ))
    );
    // the day window is the last 24 hours: a day later the budget is whole again
    w.kit.advance_secs(86_401);
    mention(&w, &w.chief, &w.manager_handle, "a new day");
    assert_eq!(next(&w, &w.manager)["attempt"], json!(1));
}

#[test]
fn a_long_thread_message_is_cut_at_the_tail_limit_on_a_character_boundary() {
    let w = awake();
    let t = mention(&w, &w.chief, &w.manager_handle, "look")["thread"].clone();
    let t_str = t.as_str().expect("thread id");
    let exact = "b".repeat(WAKE_TAIL_BYTES);
    w.kit
        .ok(&w.chief, "post", json!({"thread": t, "body": exact}));
    // 2001 bytes: `é` sits across the post-suffix cut boundary so `cut_post` must step back before it
    let long_body = format!("{}é{}", "a".repeat(1915), "c".repeat(84));
    assert_eq!(long_body.len(), WAKE_TAIL_BYTES + 1);
    let posted = w
        .kit
        .ok(&w.chief, "post", json!({"thread": t, "body": long_body}));
    let seq = posted["seq"].as_i64().expect("seq");
    let after = seq - 1;

    let claim = next(&w, &w.manager);
    let msg_body = claim["message"]["body"].as_str().expect("message body");
    assert_eq!(
        msg_body,
        format!("@{} look", w.manager_handle),
        "a body under its limit is shown whole, with no marker"
    );
    assert!(!msg_body.contains("truncated"));

    let tail = claim["tail"].as_array().expect("tail");
    assert_eq!(tail.len(), 3);
    assert_eq!(
        tail[1]["body"].as_str().expect("exact tail body"),
        exact,
        "a message at WAKE_TAIL_BYTES remains uncut with no marker"
    );

    let cut_body = tail[2]["body"].as_str().expect("truncated tail body");
    assert!(cut_body.len() <= WAKE_TAIL_BYTES);
    assert!(!cut_body.contains('é'), "cut must step back before `é`");
    assert!(cut_body.contains("2001"));
    assert!(cut_body.contains("commons_timeline"));
    assert!(cut_body.contains(t_str));
    assert!(cut_body.contains(&format!("after={after}")));

    let fetched = w
        .kit
        .ok(&w.manager, "timeline", json!({"thread": t, "after": after}));
    let msgs = fetched["messages"].as_array().expect("messages");
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["seq"], json!(seq));
    assert_eq!(msgs[0]["body"], json!(long_body));
}

#[test]
fn an_owner_mention_continued_by_a_word_character_or_a_colon_is_left_alone() {
    use crate::ops::wake::without_owner_mentions;
    assert_eq!(
        without_owner_mentions("@nelson-1 and @nelson: sure", "nelson"),
        "@nelson-1 and @nelson: sure",
        "a hyphen or a colon after the handle is still part of that word, not a mention"
    );
    assert_eq!(
        without_owner_mentions("@nelson. and @nelson, and @nelson2", "nelson"),
        "nelson. and nelson, and @nelson2"
    );
}

#[test]
fn a_reply_after_the_identitys_own_post_in_the_thread_is_refused_and_ends_the_wake_skipped() {
    let w = awake();
    let t = mention(&w, &w.chief, &w.manager_handle, "needs an answer");
    let claim = next(&w, &w.manager);
    // the identity's live session answers between the claim and the wake's reply
    w.kit.ok(
        &w.manager,
        "post",
        json!({"thread": t["thread"], "body": "answered from my own session"}),
    );
    let reply = w.kit.ok(
        &w.manager,
        "wake-reply",
        json!({"mention": claim["mention"], "attempt": 1, "body": "second answer"}),
    );
    assert_eq!(
        (reply["state"].clone(), reply["reason"].clone()),
        (json!("skipped"), json!("wake-live-answered")),
        "{reply}"
    );
    let said: Vec<String> = posts(&w, &t["thread"])
        .iter()
        .map(|m| m["body"].as_str().unwrap_or("").to_owned())
        .collect();
    assert_eq!(
        said.len(),
        2,
        "the mention and the live answer only: {said:?}"
    );
    assert!(
        !said.iter().any(|b| b.contains("second answer")),
        "{said:?}"
    );
    // the wake is closed: nothing is taken again and the mention's read state is the reader's
    assert!(next(&w, &w.manager)["none"].is_string());
    assert_eq!(
        w.kit.ok(&w.manager, "unread-count", json!({}))["unread"],
        json!(1)
    );
}

#[test]
fn the_wakes_own_reply_and_the_boards_notes_are_not_a_live_answer() {
    let w = awake();
    let t = mention(&w, &w.chief, &w.manager_handle, "first question");
    // a second mention in the same thread: answered after the first, whose reply is the
    // identity's own post after it
    w.kit.ok(
        &w.chief,
        "post",
        json!({"thread": t["thread"], "body": format!("@{} and a second one", w.manager_handle)}),
    );
    let mut taken = Vec::new();
    for _ in 0..2 {
        let claim = next(&w, &w.manager);
        taken.push(claim["mention"].clone());
        let reply = w.kit.ok(
            &w.manager,
            "wake-reply",
            json!({"mention": claim["mention"], "attempt": 1, "body": "an answer"}),
        );
        assert_eq!(reply["state"], json!("replied"), "{reply}");
    }
    assert_ne!(taken[0], taken[1]);
    assert_eq!(posts(&w, &t["thread"]).len(), 4);
}

#[test]
fn a_mention_its_identity_already_answered_is_closed_without_a_run() {
    let w = awake();
    let t = mention(&w, &w.chief, &w.manager_handle, "needs an answer");
    w.kit.ok(
        &w.manager,
        "post",
        json!({"thread": t["thread"], "body": "answered from my own session"}),
    );
    assert!(next(&w, &w.manager)["none"].is_string());
    assert_eq!(
        w.kit.ok(&w.chief, "wake-list", json!({}))["targets"][0]["waiting"],
        json!(0)
    );
    assert_eq!(posts(&w, &t["thread"]).len(), 2);
}
