//! Votes and edits (ADR-0045 increment 4): one vote per identity per target, changed or cleared,
//! attributed and counted in every read; an author's edits within a window with every earlier body
//! kept. Real flows through `run`, real SQLite.

use super::kit::World;
use crate::limits::{EDIT_HISTORY, EDIT_WINDOW_SECS, LIST_MAX};
use serde_json::{json, Value};

fn thread(w: &World) -> Value {
    w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "idea", "body": "we should do X"}),
    )["thread"]
        .clone()
}

fn votes(v: &Value) -> (i64, i64, i64, i64) {
    (
        v["score"].as_i64().expect("s"),
        v["up"].as_i64().expect("u"),
        v["down"].as_i64().expect("d"),
        v["mine"].as_i64().expect("m"),
    )
}

#[test]
fn one_vote_per_identity_per_target_is_changed_cleared_and_idempotent() {
    let w = World::new();
    let t = thread(&w);
    let k = &w.kit;
    let up = |who: &str, flag: &str| k.ok(who, "vote", json!({"thread": t, flag: true}));
    assert_eq!(votes(&up(&w.manager, "up")["votes"]), (1, 1, 0, 1));
    assert_eq!(
        votes(&up(&w.manager, "up")["votes"]),
        (1, 1, 0, 1),
        "the same vote again changes nothing"
    );
    assert_eq!(votes(&up(&w.member, "up")["votes"]), (2, 2, 0, 1));
    assert_eq!(
        votes(&up(&w.manager, "down")["votes"]),
        (0, 1, 1, -1),
        "a changed vote replaces the first, not adds"
    );
    assert_eq!(
        votes(&k.ok(&w.manager, "vote", json!({"thread": t, "clear": true}))["votes"]),
        (1, 1, 0, 0)
    );
    assert_eq!(
        votes(&k.ok(&w.manager, "vote", json!({"thread": t, "clear": true}))["votes"]),
        (1, 1, 0, 0),
        "clearing twice is fine"
    );
    for body in [
        json!({"thread": t}),
        json!({"thread": t, "up": true, "down": true}),
        json!({"thread": t, "up": true, "clear": true}),
    ] {
        assert_eq!(k.code(&w.manager, "vote", body), "bad_request");
    }
}

#[test]
fn a_post_and_the_thread_are_separate_targets_and_events_and_strangers_posts_are_refused() {
    let w = World::new();
    let t = thread(&w);
    let k = &w.kit;
    let tl = k.ok(&w.chief, "timeline", json!({"thread": t}));
    let seq = tl["messages"][0]["seq"].as_i64().expect("seq");
    k.ok(
        &w.manager,
        "vote",
        json!({"thread": t, "seq": seq, "up": true}),
    );
    let tl = k.ok(&w.manager, "timeline", json!({"thread": t}));
    assert_eq!(votes(&tl["messages"][0]["votes"]), (1, 1, 0, 1));
    assert_eq!(
        votes(&tl["votes"]),
        (0, 0, 0, 0),
        "the thread has its own score"
    );
    assert_eq!(
        k.code(
            &w.manager,
            "vote",
            json!({"thread": t, "seq": 99999, "up": true})
        ),
        "bad_request"
    );
    let task = w.task("a task", &[]);
    let events = k.ok(&w.chief, "timeline", json!({"thread": task}));
    let ev_seq = events["messages"][0]["seq"].as_i64().expect("ev");
    assert_eq!(
        k.code(
            &w.manager,
            "vote",
            json!({"thread": task, "seq": ev_seq, "up": true})
        ),
        "bad_request",
        "an event is the board's record"
    );
    // another thread's seq is not this thread's post
    assert_eq!(
        k.code(
            &w.manager,
            "vote",
            json!({"thread": task, "seq": seq, "up": true})
        ),
        "bad_request"
    );
}

#[test]
fn votes_are_attributed_to_who_cast_them_and_show_in_the_feeds() {
    let w = World::new();
    let t = thread(&w);
    let k = &w.kit;
    k.ok(&w.manager, "vote", json!({"thread": t, "up": true}));
    k.ok(&w.member, "vote", json!({"thread": t, "down": true}));
    let who = k.ok(&k.owner, "vote-list", json!({"thread": t}));
    let mut seen: Vec<(String, i64)> = who["votes"]
        .as_array()
        .expect("v")
        .iter()
        .map(|v| {
            (
                v["voter"].as_str().expect("h").to_owned(),
                v["value"].as_i64().expect("n"),
            )
        })
        .collect();
    seen.sort();
    let mut want = vec![
        (format!("@{}", w.manager_handle), 1),
        (format!("@{}", w.member_handle), -1),
    ];
    want.sort();
    assert_eq!(seen, want, "the owner sees who voted");
    let feed = k.ok(&w.manager, "thread-feed", json!({"thread": t}));
    assert_eq!(votes(&feed["votes"]), (0, 1, 1, 1));
    let chan = k.ok(&w.manager, "channel-feed", json!({"channel": "sage"}));
    assert_eq!(votes(&chan["threads"][0]["votes"]), (0, 1, 1, 1));
}

#[test]
fn channel_feed_sorts_new_by_default_and_top_by_score_then_newest_with_a_cursor() {
    let w = World::new();
    let k = &w.kit;
    let mut ids = Vec::new();
    for n in 0..4 {
        ids.push(
            k.ok(
                &w.chief,
                "start-thread",
                json!({"channel": "sage", "title": format!("t{n}")}),
            )["thread"]
                .clone(),
        );
    }
    // scores: t0 = 2, t1 = 0, t2 = -1, t3 = 0
    k.ok(&w.manager, "vote", json!({"thread": ids[0], "up": true}));
    k.ok(&w.member, "vote", json!({"thread": ids[0], "up": true}));
    k.ok(&w.manager, "vote", json!({"thread": ids[2], "down": true}));
    let titles = |v: &Value| -> Vec<String> {
        v["threads"]
            .as_array()
            .expect("t")
            .iter()
            .map(|t| t["title"].as_str().expect("t").to_owned())
            .collect()
    };
    assert_eq!(
        titles(&k.ok(&w.chief, "channel-feed", json!({"channel": "sage"}))),
        ["t3", "t2", "t1", "t0"],
        "new is the default"
    );
    let top = k.ok(
        &w.chief,
        "channel-feed",
        json!({"channel": "sage", "sort": "top"}),
    );
    assert_eq!(titles(&top), ["t0", "t3", "t1", "t2"]);
    assert_eq!(top["sort"], json!("top"));
    let first = k.ok(
        &w.chief,
        "channel-feed",
        json!({"channel": "sage", "sort": "top", "limit": 2}),
    );
    assert_eq!(
        (titles(&first), first["truncated"].clone()),
        (vec!["t0".to_owned(), "t3".to_owned()], json!(true))
    );
    let next = k.ok(
        &w.chief,
        "channel-feed",
        json!({"channel": "sage", "sort": "top", "limit": 2, "after": first["next_after"]}),
    );
    assert_eq!(titles(&next), ["t1", "t2"]);
    assert_eq!(
        k.code(
            &w.chief,
            "channel-feed",
            json!({"channel": "sage", "sort": "top", "after": "t-999"})
        ),
        "bad_request"
    );
}

#[test]
fn an_author_edits_within_the_window_and_every_earlier_body_is_kept() {
    let w = World::new();
    let t = thread(&w);
    let k = &w.kit;
    let seq = k.ok(&w.chief, "timeline", json!({"thread": t}))["messages"][0]["seq"]
        .as_i64()
        .expect("seq");
    let done = k.ok(
        &w.chief,
        "edit",
        json!({"thread": t, "seq": seq, "body": "we should do Y"}),
    );
    assert_eq!(done["edits"], json!(1));
    k.ok(
        &w.chief,
        "edit",
        json!({"thread": t, "seq": seq, "body": "we should do Z"}),
    );
    let plain = k.ok(&w.manager, "timeline", json!({"thread": t}));
    let m = &plain["messages"][0];
    assert_eq!(
        (m["body"].clone(), m["edits"].clone()),
        (json!("we should do Z"), json!(2))
    );
    assert!(
        m["edited_at"].is_i64() && m["history"].is_null(),
        "an editor mark, no history without the flag: {m}"
    );
    let with = k.ok(
        &w.manager,
        "timeline",
        json!({"thread": t, "history": true}),
    );
    let history = with["messages"][0]["history"].as_array().expect("h");
    assert_eq!(
        history
            .iter()
            .map(|h| (h["n"].as_i64().expect("n"), h["body"].as_str().expect("b")))
            .collect::<Vec<_>>(),
        [(1, "we should do X"), (2, "we should do Y")],
        "the first edit is history entry 1, the second entry 2"
    );
    let bodies: Vec<&str> = history.iter().filter_map(|h| h["body"].as_str()).collect();
    assert_eq!(
        bodies,
        ["we should do X", "we should do Y"],
        "nothing is lost"
    );
    let owner = k.ok(&k.owner, "thread-feed", json!({"thread": t}));
    assert_eq!(
        owner["messages"][0]["history"].as_array().expect("h").len(),
        2,
        "the owner always reads it"
    );
    assert!(
        k.ok(&w.manager, "thread-feed", json!({"thread": t}))["messages"][0]["history"].is_null()
    );
    assert_eq!(
        k.ok(
            &w.manager,
            "thread-feed",
            json!({"thread": t, "history": true})
        )["messages"][0]["history"]
            .as_array()
            .expect("h")
            .len(),
        2
    );
}

#[test]
fn only_the_author_edits_and_only_within_the_window_and_the_history_is_bounded() {
    let w = World::new();
    let t = thread(&w);
    let k = &w.kit;
    let seq = k.ok(&w.chief, "timeline", json!({"thread": t}))["messages"][0]["seq"]
        .as_i64()
        .expect("seq");
    let r = k.refused(
        &w.manager,
        "edit",
        json!({"thread": t, "seq": seq, "body": "mine now"}),
    );
    assert_eq!(r.code, "not_allowed");
    assert!(r.fix.contains("--reply-to"), "{r:?}");
    assert_eq!(
        k.code(
            &w.chief,
            "edit",
            json!({"thread": t, "seq": seq, "body": "we should do X"})
        ),
        "bad_request",
        "unchanged"
    );
    assert_eq!(
        k.code(
            &w.chief,
            "edit",
            json!({"thread": t, "seq": 99999, "body": "x"})
        ),
        "bad_request"
    );
    let task = w.task("a task", &[]);
    let ev = k.ok(&w.chief, "timeline", json!({"thread": task}))["messages"][0]["seq"]
        .as_i64()
        .expect("ev");
    assert_eq!(
        k.code(
            &w.chief,
            "edit",
            json!({"thread": task, "seq": ev, "body": "x"})
        ),
        "bad_request",
        "events are not edited"
    );
    for n in 0..EDIT_HISTORY {
        k.ok(
            &w.chief,
            "edit",
            json!({"thread": t, "seq": seq, "body": format!("v{n}")}),
        );
    }
    let r = k.refused(
        &w.chief,
        "edit",
        json!({"thread": t, "seq": seq, "body": "one too many"}),
    );
    assert!(r.cause.contains("the most one post keeps"), "{r:?}");
    let late = thread(&w);
    let late_seq = k.ok(&w.chief, "timeline", json!({"thread": late}))["messages"][0]["seq"]
        .as_i64()
        .expect("seq");
    k.advance_secs(EDIT_WINDOW_SECS + 1);
    let r = k.refused(
        &w.chief,
        "edit",
        json!({"thread": late, "seq": late_seq, "body": "too late"}),
    );
    assert!(
        r.cause.contains("may be edited for 24 hours") && r.fix.contains("new post"),
        "{r:?}"
    );
}

#[test]
fn an_edit_exactly_at_the_window_is_the_last_one_allowed_and_one_second_later_is_refused() {
    let w = World::new();
    let k = &w.kit;
    let t = k.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "window", "body": "first"}),
    )["thread"]
        .clone();
    let seq = k.ok(&w.chief, "timeline", json!({"thread": t}))["messages"][0]["seq"]
        .as_i64()
        .expect("seq");
    k.advance_secs(EDIT_WINDOW_SECS);
    let done = k.ok(
        &w.chief,
        "edit",
        json!({"thread": t, "seq": seq, "body": "still in time"}),
    );
    assert_eq!(
        (done["edits"].clone(), done["edited_at"].clone()),
        (json!(1), json!(k.now().0)),
        "the edit is stamped with the moment it was made"
    );
    k.advance_secs(1);
    let r = k.refused(
        &w.chief,
        "edit",
        json!({"thread": t, "seq": seq, "body": "one second late"}),
    );
    assert_eq!(r.code, "bad_request");
    assert!(r.cause.contains("may be edited for 24 hours"), "{r:?}");
}

#[test]
fn the_voter_list_is_cut_at_the_ceiling_and_the_continuation_reaches_the_last_voter() {
    let w = World::new();
    let k = &w.kit;
    let t = thread(&w);
    let voters = LIST_MAX as usize + 1;
    for _ in 0..voters {
        let (_, token) = k.issue(
            &w.chief,
            "identity-issue",
            json!({"kind": "member", "project": "sage", "harness": "x", "max_claims": 0, "crew_limit": 0}),
        );
        k.ok(&token, "vote", json!({"thread": t, "up": true}));
    }
    let page = k.ok(
        &w.chief,
        "vote-list",
        json!({"thread": t, "limit": LIST_MAX}),
    );
    assert_eq!(
        page["votes"].as_array().expect("v").len(),
        LIST_MAX as usize,
        "exactly the ceiling is shown"
    );
    assert_eq!(
        page["truncated"],
        json!(true),
        "{voters} voters exist; the page says it was cut"
    );
    assert!(page["next_after"].is_string());
    let cursor = page["next_after"]
        .as_str()
        .expect("cursor")
        .trim_start_matches('@')
        .to_owned();
    let rest = k.ok(
        &w.chief,
        "vote-list",
        json!({"thread": t, "limit": LIST_MAX, "after": cursor}),
    );
    assert_eq!(
        (
            rest["votes"].as_array().expect("v").len(),
            rest["truncated"].clone()
        ),
        (1, json!(false)),
        "the one voter past the ceiling is on the next page"
    );
}

#[test]
fn the_voter_list_cannot_be_read_when_the_store_loses_the_votes_table() {
    let w = World::new();
    let k = &w.kit;
    let t = thread(&w);
    // the first listing prepares and runs the real query on the table; then the table is lost
    k.ok(&w.chief, "vote-list", json!({"thread": t}));
    k.store.with(|i| {
        i.conn
            .execute("DROP TABLE votes", [])
            .expect("the table is dropped");
    });
    let refused = k.refused(&w.chief, "vote-list", json!({"thread": t}));
    assert_eq!(refused.code, "internal", "{refused:?}");
    assert!(
        refused.cause.contains("no such table: votes"),
        "the voters' read is the one that fails: {refused:?}"
    );
}
