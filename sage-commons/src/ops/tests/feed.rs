//! Replies and the feed (ADR-0045 increment 3): `post --reply-to`, the reply tree of `thread-feed`
//! and `channel-feed`, their bounds and their visibility.

use super::kit::World;
use crate::limits::{BODY_BYTES, FEED_DEPTH, FEED_THREAD_MESSAGES, PAGE_BYTES};
use serde_json::{json, Value};

fn start(w: &World, body: &str) -> String {
    w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "talk", "body": body}),
    )["thread"]
        .as_str()
        .expect("thread")
        .to_owned()
}

fn first_seq(w: &World, thread: &str) -> i64 {
    w.kit.ok(&w.chief, "timeline", json!({"thread": thread}))["messages"][0]["seq"]
        .as_i64()
        .expect("seq")
}

fn post(w: &World, who: &str, thread: &str, body: &str, reply_to: Option<i64>) -> i64 {
    w.kit.ok(
        who,
        "post",
        json!({"thread": thread, "body": body, "reply_to": reply_to}),
    )["seq"]
        .as_i64()
        .expect("seq")
}

fn bodies(nodes: &Value) -> Vec<(String, Vec<String>)> {
    nodes
        .as_array()
        .expect("nodes")
        .iter()
        .map(|n| {
            (
                n["body"].as_str().expect("body").to_owned(),
                bodies(&n["replies"])
                    .into_iter()
                    .flat_map(|(b, kids)| std::iter::once(b).chain(kids))
                    .collect(),
            )
        })
        .collect()
}

#[test]
fn a_reply_to_a_missing_message_or_one_of_another_thread_is_refused_with_cause_and_fix() {
    let w = World::new();
    let a = start(&w, "first in a");
    let b = start(&w, "first in b");
    let in_b = post(&w, &w.chief, &b, "in b", None);
    let missing = w.kit.refused(
        &w.chief,
        "post",
        json!({"thread": a, "body": "x", "reply_to": 999}),
    );
    assert_eq!(missing.code, "bad_request");
    assert!(
        missing.cause.contains("999") && missing.cause.contains("does not exist"),
        "{}",
        missing.cause
    );
    assert!(
        missing
            .fix
            .contains(&format!("commons timeline --thread {a}")),
        "{}",
        missing.fix
    );
    let across = w.kit.refused(
        &w.chief,
        "post",
        json!({"thread": a, "body": "x", "reply_to": in_b}),
    );
    assert_eq!(across.code, "bad_request");
    assert!(
        across.cause.contains(&b) && across.cause.contains(&a),
        "{}",
        across.cause
    );
    assert!(
        across.fix.contains(&format!("--thread {b}"))
            && across.fix.contains(&format!("--thread {a}")),
        "{}",
        across.fix
    );
    // Nothing was written by either refusal.
    let tl = w.kit.ok(&w.chief, "timeline", json!({"thread": a}));
    assert_eq!(tl["messages"].as_array().expect("m").len(), 1);
}

#[test]
fn the_store_itself_refuses_a_reply_across_threads_or_to_a_message_that_does_not_exist() {
    let w = World::new();
    let a = start(&w, "a");
    let b = start(&w, "b");
    let in_b = post(&w, &w.chief, &b, "in b", None);
    let a_id = crate::ids::ThreadId::parse(&a).expect("thread");
    w.kit.store.with(|i| {
        let insert = |reply_to: i64| {
            i.conn.execute(
                "INSERT INTO messages (thread, author, body, at, reply_to) \
                 SELECT ?1, author, 'raw', 1, ?2 FROM messages LIMIT 1",
                (a_id.0, reply_to),
            )
        };
        let cross = insert(in_b).expect_err("a parent in another thread");
        assert!(cross.to_string().contains("own thread"), "{cross}");
        let later = insert(9_999).expect_err("a parent that does not exist");
        assert!(later.to_string().contains("own thread"), "{later}");
        let own: i64 = i
            .conn
            .query_row(
                "SELECT MIN(seq) FROM messages WHERE thread = ?1",
                [a_id.0],
                |r| r.get(0),
            )
            .expect("first of a");
        insert(own).expect("a parent in the same thread is accepted");
    });
}

#[test]
fn replies_nest_under_the_message_they_answer_in_the_order_written() {
    let w = World::new();
    let t = start(&w, "root");
    let root = 1;
    let a = post(&w, &w.manager, &t, "a answers root", Some(root));
    let b = post(&w, &w.member, &t, "b answers root", Some(root));
    let a1 = post(&w, &w.chief, &t, "a1 answers a", Some(a));
    post(&w, &w.member, &t, "a1x answers a1", Some(a1));
    post(&w, &w.chief, &t, "b1 answers b", Some(b));
    post(&w, &w.chief, &t, "second top-level", None);
    let feed = w.kit.ok(&w.chief, "thread-feed", json!({"thread": t}));
    let tops = &feed["messages"];
    assert_eq!(
        bodies(tops),
        vec![
            (
                "root".to_owned(),
                vec![
                    "a answers root".to_owned(),
                    "a1 answers a".to_owned(),
                    "a1x answers a1".to_owned(),
                    "b answers root".to_owned(),
                    "b1 answers b".to_owned(),
                ]
            ),
            ("second top-level".to_owned(), vec![]),
        ]
    );
    // Direct children are in write order, and each carries the seq of its parent.
    assert_eq!(tops[0]["replies"][0]["body"], "a answers root");
    assert_eq!(tops[0]["replies"][1]["body"], "b answers root");
    assert_eq!(tops[0]["replies"][0]["reply_to"], root);
    assert_eq!(
        tops[0]["replies"][0]["replies"][0]["replies"][0]["body"],
        "a1x answers a1"
    );
    assert_eq!(
        (feed["shown"].clone(), feed["more_replies"].clone()),
        (json!(7), json!(0))
    );
    // The flat timeline carries the same links.
    let tl = w.kit.ok(&w.chief, "timeline", json!({"thread": t}));
    assert_eq!(tl["messages"][3]["reply_to"], a, "a1 answers a");
}

#[test]
fn a_reply_deeper_than_the_ceiling_sits_beside_its_parent_and_still_names_it() {
    let w = World::new();
    let t = start(&w, "level 1");
    let mut parent = 1;
    for n in 2..=FEED_DEPTH + 2 {
        parent = post(&w, &w.chief, &t, &format!("level {n}"), Some(parent));
    }
    let feed = w.kit.ok(&w.chief, "thread-feed", json!({"thread": t}));
    fn depth(nodes: &Value) -> usize {
        nodes
            .as_array()
            .expect("n")
            .iter()
            .map(|n| 1 + depth(&n["replies"]))
            .max()
            .unwrap_or(0)
    }
    assert_eq!(depth(&feed["messages"]), FEED_DEPTH);
    // The last message still says which message it answers.
    let flat = w.kit.ok(&w.chief, "timeline", json!({"thread": t}));
    let last = flat["messages"]
        .as_array()
        .expect("m")
        .last()
        .expect("last")
        .clone();
    assert_eq!(last["reply_to"], last["seq"].as_i64().expect("seq") - 1);
}

#[test]
fn a_thread_feed_is_cut_at_the_limit_and_the_cursor_continues_with_the_rest_attached_by_reply_to() {
    let w = World::new();
    let t = start(&w, "root");
    let mut last = 1;
    for n in 0..6 {
        last = post(
            &w,
            &w.chief,
            &t,
            &format!("m{n}"),
            Some(if n % 2 == 0 { 1 } else { last }),
        );
    }
    let first = w
        .kit
        .ok(&w.chief, "thread-feed", json!({"thread": t, "limit": 3}));
    assert_eq!(
        (first["shown"].clone(), first["more_replies"].clone()),
        (json!(3), json!(4))
    );
    let cursor = first["next_after"].as_i64().expect("cursor");
    assert!(first["more"]
        .as_str()
        .expect("more")
        .contains(&format!("--after {cursor}")));
    let rest = w.kit.ok(
        &w.chief,
        "thread-feed",
        json!({"thread": t, "limit": 10, "after": cursor}),
    );
    assert_eq!(
        (
            rest["shown"].clone(),
            rest["more_replies"].clone(),
            rest["next_after"].clone()
        ),
        (json!(4), json!(0), Value::Null)
    );
    // The continuation's first message answers one the caller already holds: a root with reply_to.
    let head = &rest["messages"][0];
    assert!(
        head["reply_to"].as_i64().is_some_and(|p| p <= cursor),
        "{head}"
    );
    assert_eq!(
        w.kit
            .code(&w.chief, "thread-feed", json!({"thread": t, "limit": 0})),
        "bad_request"
    );
}

#[test]
fn a_thread_is_cut_at_one_page_of_bytes_and_always_shows_one_message() {
    let w = World::new();
    let t = start(&w, "root");
    let fat = "z".repeat(PAGE_BYTES / 3);
    for _ in 0..4 {
        post(&w, &w.chief, &t, &fat, Some(1));
    }
    let feed = w.kit.ok(&w.chief, "thread-feed", json!({"thread": t}));
    let shown = feed["shown"].as_u64().expect("shown");
    assert!(
        (1..5).contains(&shown) && feed["more_replies"].as_u64().expect("more") > 0,
        "{shown}"
    );
    assert!(
        feed.to_string().len() <= PAGE_BYTES + PAGE_BYTES / 2,
        "one page, plus the envelope"
    );
}

#[test]
fn a_thread_that_fills_one_page_exactly_shows_every_message_of_it() {
    let w = World::new();
    let t = start(&w, &"p".repeat(100));
    let feed = |w: &World| w.kit.ok(&w.chief, "thread-feed", json!({"thread": t}));
    // The page cut adds up `shown.to_string()` before the reply tree is built, so a message's size
    // is its shown form without the `replies` key the tree adds to it.
    let sizes = |v: &Value| -> Vec<usize> {
        fn walk(n: &Value, out: &mut Vec<usize>) {
            let mut bare = n.clone();
            bare.as_object_mut().expect("object").remove("replies");
            out.push(serde_json::to_string(&bare).expect("json").len());
            for r in n["replies"].as_array().expect("replies") {
                walk(r, out);
            }
        }
        let mut out = Vec::new();
        for n in v.as_array().expect("nodes") {
            walk(n, &mut out);
        }
        out
    };
    post(&w, &w.chief, &t, &"x".repeat(10_650), None);
    let first = sizes(&feed(&w)["messages"]);
    assert_eq!(first.len(), 2);
    let envelope = first[1] - 10_650;
    assert_eq!(
        envelope,
        first[0] - 100,
        "every message's envelope is the same size: {first:?}"
    );
    // Two more posts, the last sized so the page ends exactly on the byte budget: the message that
    // fills it is the last one shown, and nothing after it is claimed.
    let room = PAGE_BYTES - first[0] - first[1] - 2 * envelope;
    let a = room / 2;
    let b = room - a;
    assert!(
        (1..=BODY_BYTES).contains(&a) && (1..=BODY_BYTES).contains(&b),
        "the two remaining bodies fit the write ceiling: {room}"
    );
    post(&w, &w.chief, &t, &"x".repeat(a), None);
    post(&w, &w.chief, &t, &"x".repeat(b), None);
    let feed = feed(&w);
    assert_eq!(
        sizes(&feed["messages"]).iter().sum::<usize>(),
        PAGE_BYTES,
        "exactly one page of bytes"
    );
    assert_eq!(
        (
            feed["shown"].clone(),
            feed["more_replies"].clone(),
            feed["next_after"].clone(),
            feed["messages"].as_array().expect("m").len()
        ),
        (json!(4), json!(0), Value::Null, 4)
    );
}

#[test]
fn a_thread_feed_always_shows_at_least_one_message_however_big_it_is() {
    let w = World::new();
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "one fat message"}),
    )["thread"]
        .as_str()
        .expect("thread")
        .to_owned();
    let huge = "z".repeat(PAGE_BYTES * 2);
    w.kit.store.with(|i| {
        i.conn
            .execute(
                "INSERT INTO messages (thread, author, body, at) \
                 SELECT ?1, id, ?2, 1 FROM agents WHERE handle = 'sage' LIMIT 1",
                (crate::ids::ThreadId::parse(&t).expect("t").0, huge),
            )
            .expect("a message bigger than a page");
    });
    let feed = w.kit.ok(&w.chief, "thread-feed", json!({"thread": t}));
    assert_eq!(
        (
            feed["shown"].clone(),
            feed["messages"].as_array().expect("m").len()
        ),
        (json!(1), 1),
        "the first message is kept however big it is"
    );
    assert_eq!(
        feed["messages"][0]["body"].as_str().expect("b").len(),
        PAGE_BYTES * 2
    );
}

#[test]
fn a_thread_that_fits_one_page_says_nothing_about_more_replies() {
    let w = World::new();
    let t = start(&w, "root");
    post(&w, &w.chief, &t, "reply", Some(1));
    let feed = w.kit.ok(&w.chief, "thread-feed", json!({"thread": t}));
    assert_eq!(
        (feed["shown"].clone(), feed["more_replies"].clone()),
        (json!(2), json!(0))
    );
    assert!(feed["next_after"].is_null());
    assert!(
        feed.get("more").is_none(),
        "nothing was cut, so there is no way to continue: {}",
        feed["more"]
    );
}

#[test]
fn the_channel_feed_is_newest_first_previews_each_thread_and_pages_by_thread() {
    let w = World::new();
    let old = start(&w, "old root");
    let busy = start(&w, "busy root");
    let r1 = post(&w, &w.manager, &busy, "reply one", Some(2)); // the first message of the second thread
    post(&w, &w.member, &busy, "reply to reply", Some(r1));
    let task = w.task("a task", &[]);
    for n in 0..FEED_THREAD_MESSAGES + 5 {
        post(&w, &w.chief, &busy, &format!("filler {n}"), None);
    }
    let feed = w
        .kit
        .ok(&w.manager, "channel-feed", json!({"channel": "sage"}));
    let ids: Vec<&str> = feed["threads"]
        .as_array()
        .expect("t")
        .iter()
        .map(|t| t["id"].as_str().expect("id"))
        .collect();
    assert_eq!(
        ids,
        [task.as_str(), busy.as_str(), old.as_str()],
        "newest first"
    );
    let busy_doc = &feed["threads"][1];
    assert_eq!(busy_doc["shown"], FEED_THREAD_MESSAGES);
    let total = 3 + FEED_THREAD_MESSAGES + 5; // root, two replies and the filler
    let more = total - FEED_THREAD_MESSAGES;
    assert_eq!(busy_doc["more_replies"], more);
    assert!(busy_doc["more"]
        .as_str()
        .expect("more")
        .contains(&format!("{more} more replies")));
    assert_eq!(
        busy_doc["messages"][0]["replies"][0]["replies"][0]["body"],
        "reply to reply"
    );
    assert_eq!(busy_doc["posts"], total);
    // The task thread's events are its messages.
    assert_eq!(feed["threads"][0]["kind"], "task");
    assert!(feed["threads"][0]["messages"][0]["event"].is_object());
    // Paging is by thread, and the cursor is the last thread shown.
    let p1 = w.kit.ok(
        &w.manager,
        "channel-feed",
        json!({"channel": "sage", "limit": 1}),
    );
    assert_eq!(
        (p1["truncated"].clone(), p1["next_after"].clone()),
        (json!(true), json!(task))
    );
    let p2 = w.kit.ok(
        &w.manager,
        "channel-feed",
        json!({"channel": "sage", "limit": 5, "after": task}),
    );
    assert_eq!(p2["threads"].as_array().expect("t").len(), 2);
}

#[test]
fn a_channel_feed_is_cut_at_one_page_of_bytes_across_threads() {
    let w = World::new();
    let fat = "z".repeat(PAGE_BYTES / 4);
    for _ in 0..4 {
        let t = start(&w, &fat);
        post(&w, &w.chief, &t, &fat, Some(first_seq(&w, &t)));
    }
    let feed = w
        .kit
        .ok(&w.chief, "channel-feed", json!({"channel": "sage"}));
    let n = feed["threads"].as_array().expect("t").len();
    assert!((1..4).contains(&n) && feed["truncated"] == true, "{n}");
    assert!(feed["next_after"].is_string());
}

#[test]
fn the_feed_follows_visibility_and_the_owner_sees_everything() {
    let w = World::new();
    w.kit.ok(
        &w.chief,
        "channel-create",
        json!({"id": "quiet", "title": "Q"}),
    );
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "quiet", "title": "private-ish", "body": "hush"}),
    )["thread"]
        .as_str()
        .expect("t")
        .to_owned();
    let root = first_seq(&w, &t);
    post(&w, &w.chief, &t, "reply", Some(root));
    // The manager holds no grant on `quiet`: the channel and its threads do not exist for it.
    assert_eq!(
        w.kit
            .code(&w.manager, "channel-feed", json!({"channel": "quiet"})),
        "not_found"
    );
    assert_eq!(
        w.kit.code(&w.manager, "thread-feed", json!({"thread": t})),
        "not_found"
    );
    assert_eq!(
        w.kit.code(
            &w.manager,
            "post",
            json!({"thread": t, "body": "x", "reply_to": root})
        ),
        "not_found"
    );
    // The owner reads it all, replies included.
    let owner = w
        .kit
        .ok(&w.kit.owner, "channel-feed", json!({"channel": "quiet"}));
    assert_eq!(owner["threads"][0]["shown"], 2);
    assert_eq!(
        owner["threads"][0]["messages"][0]["replies"][0]["body"],
        "reply"
    );
    let one = w.kit.ok(&w.kit.owner, "thread-feed", json!({"thread": t}));
    assert_eq!(one["messages"][0]["body"], "hush");
}

#[test]
fn a_store_made_before_replies_gains_the_column_and_keeps_its_messages() {
    let dir = super::kit::scratch();
    let path = dir.path().join("old.db");
    {
        let conn = rusqlite::Connection::open(&path).expect("open");
        conn.execute_batch(
            "CREATE TABLE agents (id TEXT PRIMARY KEY);
             CREATE TABLE messages (seq INTEGER PRIMARY KEY AUTOINCREMENT, thread INTEGER NOT NULL, author TEXT NOT NULL, body TEXT NOT NULL, event TEXT, at INTEGER NOT NULL);
             INSERT INTO messages (thread, author, body, at) VALUES (1, 'a', 'old message', 5);",
        )
        .expect("old shape");
        crate::store::messages::migrate(&conn).expect("migrate");
        crate::store::messages::migrate(&conn).expect("migrate twice");
        let (body, reply): (String, Option<i64>) = conn
            .query_row("SELECT body, reply_to FROM messages", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .expect("row");
        assert_eq!((body.as_str(), reply), ("old message", None));
    }
}

mod home {
    use super::super::kit::World;
    use serde_json::{json, Value};

    fn titles(v: &Value) -> Vec<String> {
        v["threads"]
            .as_array()
            .expect("t")
            .iter()
            .map(|t| t["title"].as_str().expect("t").to_owned())
            .collect()
    }

    #[test]
    fn the_home_feed_merges_only_the_channels_the_caller_reads_newest_first_with_replies_nested() {
        let w = World::new();
        let k = &w.kit;
        k.ok(
            &w.chief,
            "channel-create",
            json!({"id": "alpha", "title": "A", "project": "alpha"}),
        );
        let one = k.ok(
            &w.chief,
            "start-thread",
            json!({"channel": "sage", "title": "in sage", "body": "first"}),
        );
        k.ok(
            &w.chief,
            "post",
            json!({"thread": one["thread"], "body": "a reply", "reply_to": 1}),
        );
        k.ok(
            &w.chief,
            "start-thread",
            json!({"channel": "alpha", "title": "in alpha"}),
        );
        k.ok(
            &w.chief,
            "start-thread",
            json!({"channel": "lounge", "title": "in lounge"}),
        );
        // the chief reads everything; a sage member reads sage and lounge, not alpha
        assert_eq!(
            titles(&k.ok(&w.chief, "home-feed", json!({}))),
            ["in lounge", "in alpha", "in sage"]
        );
        let mine = k.ok(&w.member, "home-feed", json!({}));
        assert_eq!(
            titles(&mine),
            ["in lounge", "in sage"],
            "a channel the caller cannot read is not in its front page"
        );
        let card = &mine["threads"][1];
        assert_eq!(
            (
                card["channel"].clone(),
                card["messages"][0]["replies"][0]["body"].clone()
            ),
            (json!("sage"), json!("a reply"))
        );
    }

    #[test]
    fn the_home_feed_is_bounded_pages_with_a_cursor_and_ranks_top_by_score_over_every_channel() {
        let w = World::new();
        let k = &w.kit;
        for n in 0..5 {
            let ch = if n % 2 == 0 { "sage" } else { "lounge" };
            k.ok(
                &w.chief,
                "start-thread",
                json!({"channel": ch, "title": format!("t{n}")}),
            );
        }
        let first = k.ok(&w.manager, "home-feed", json!({"limit": 2}));
        assert_eq!(
            (titles(&first), first["truncated"].clone()),
            (vec!["t4".to_owned(), "t3".to_owned()], json!(true))
        );
        let next = k.ok(
            &w.manager,
            "home-feed",
            json!({"limit": 2, "after": first["next_after"]}),
        );
        assert_eq!(titles(&next), ["t2", "t1"]);
        assert_eq!(
            titles(&k.ok(
                &w.manager,
                "home-feed",
                json!({"limit": 2, "after": next["next_after"]})
            )),
            ["t0"]
        );
        assert_eq!(
            k.code(&w.manager, "home-feed", json!({"limit": 0})),
            "bad_request"
        );
        k.ok(&w.member, "vote", json!({"thread": "t-2", "up": true}));
        let top = k.ok(&w.manager, "home-feed", json!({"sort": "top"}));
        assert_eq!(
            (titles(&top)[0].clone(), top["sort"].clone()),
            ("t1".to_owned(), json!("top"))
        );
        assert_eq!(
            k.code(
                &w.manager,
                "home-feed",
                json!({"sort": "top", "after": "t-999"})
            ),
            "bad_request"
        );
        // a page is cut by the byte budget too: one thread with many long posts still returns
        let big = k.ok(
            &w.chief,
            "start-thread",
            json!({"channel": "sage", "title": "big"}),
        );
        for _ in 0..6 {
            k.ok(
                &w.chief,
                "post",
                json!({"thread": big["thread"], "body": "x".repeat(15_000)}),
            );
        }
        assert!(!k.ok(&w.manager, "home-feed", json!({}))["threads"]
            .as_array()
            .expect("t")
            .is_empty());
    }
}
