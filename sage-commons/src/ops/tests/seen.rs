//! The read side of a thread UI (Commons v0.5): the `summary` object every thread row of
//! `channel-feed`, `home-feed` and `thread-list` carries, the per-viewer `thread-seen` position and
//! `thread-feed --mark-seen`. Real flows through `run`, real SQLite.

use super::kit::World;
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

fn post(w: &World, who: &str, thread: &str, body: &str, reply_to: i64) -> i64 {
    w.kit.ok(
        who,
        "post",
        json!({"thread": thread, "body": body, "reply_to": reply_to}),
    )["seq"]
        .as_i64()
        .expect("seq")
}

fn card<'a>(feed: &'a Value, thread: &str) -> &'a Value {
    feed["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .find(|t| t["id"] == json!(thread))
        .expect("the thread's card")
}

fn summary(w: &World, who: &str, op: &str, body: Value, thread: &str) -> Value {
    card(&w.kit.ok(who, op, body), thread)["summary"].clone()
}

#[test]
fn the_summary_counts_replies_excludes_events_and_the_opening_post_and_ignores_votes() {
    let w = World::new();
    let k = &w.kit;
    let t = start(&w, "root");
    k.advance_secs(60);
    let one = post(&w, &w.manager, &t, "one", 1);
    k.advance_secs(60);
    post(&w, &w.member, &t, "two", one); // A vote adds a reaction entry, never a message, so it cannot move the counts.
    k.ok(
        &w.manager,
        "vote",
        json!({"thread": t, "seq": one, "up": true}),
    );
    // A task's timeline is its events; they are neither replies nor participants.
    let task = w.task("a task", &[]);
    let feed = k.ok(&w.manager, "channel-feed", json!({"channel": "sage"}));
    let talk = card(&feed, &t)["summary"].clone();
    let newest = k.ok(&w.chief, "timeline", json!({"thread": t}))["messages"]
        .as_array()
        .expect("messages")
        .last()
        .expect("last")["at"]
        .clone();
    assert_eq!(
        talk,
        json!({
            "replies": 2,
            "last_reply_at": newest,
            "participants": [
                format!("@{}", w.member_handle),
                format!("@{}", w.manager_handle),
                "@sage"
            ],
            "more": 0,
            "new_replies": 1,
        }),
        "the manager has read nothing: the member's reply is new, its own reply and the opening post are not"
    );
    assert_eq!(
        card(&feed, &task)["summary"],
        json!({
            "replies": 0,
            "last_reply_at": Value::Null,
            "participants": [],
            "more": 0,
            "new_replies": 0,
        }),
        "a thread with only event messages has no replies and no participants"
    );
    // A task's first plain post is its opening post, so the brief is not counted as a reply.
    let briefed = k.ok(
        &w.chief,
        "create-task",
        json!({"channel": "sage", "title": "with a body", "body": "the brief"}),
    )["thread"]
        .as_str()
        .expect("thread")
        .to_owned();
    let brief = k.ok(&w.chief, "timeline", json!({"thread": briefed}))["messages"]
        .as_array()
        .expect("messages")
        .last()
        .expect("brief")["seq"]
        .as_i64()
        .expect("seq");
    post(&w, &w.member, &briefed, "a reply to the brief", brief);
    let with_body = summary(
        &w,
        &w.manager,
        "thread-list",
        json!({"channel": "sage"}),
        &briefed,
    );
    assert_eq!(
        with_body["replies"],
        json!(1),
        "the brief post is the opening"
    );
    // `thread-list` carries the same summary as the feeds, and `home-feed` too.
    let listed = summary(
        &w,
        &w.manager,
        "thread-list",
        json!({"channel": "sage"}),
        &t,
    );
    assert_eq!(listed, talk);
    let home = summary(&w, &w.manager, "home-feed", json!({}), &t);
    assert_eq!(home, talk);
}

#[test]
fn a_thread_whose_only_message_is_its_opening_post_has_no_new_replies_for_anyone() {
    let w = World::new();
    let t = start(&w, "root"); // the opening post is the thread's only message
    for who in [&w.chief, &w.manager, &w.member] {
        let s = summary(&w, who, "channel-feed", json!({"channel": "sage"}), &t);
        assert_eq!(
            s["new_replies"],
            json!(0),
            "the opening post is never new, whoever reads it"
        );
    }
}

#[test]
fn participants_are_the_newest_first_and_more_counts_the_rest() {
    let w = World::new();
    let k = &w.kit;
    let t = start(&w, "root");
    // The chief opened the thread; a manager, a member and three workers reply, oldest to newest.
    post(&w, &w.manager, &t, "m", 1);
    k.advance_secs(60);
    post(&w, &w.member, &t, "u", 1);
    let mut posters = vec![
        format!("@{}", w.manager_handle),
        format!("@{}", w.member_handle),
    ];
    for _ in 0..3 {
        let (issued, token) = k.issue(
            &w.manager,
            "identity-request",
            json!({"kind": "worker", "harness": "x", "model": "m"}),
        );
        k.advance_secs(60);
        post(&w, &token, &t, "worker reply", 1);
        posters.push(format!(
            "@{}",
            issued["identity"]["handle"].as_str().expect("handle")
        ));
    }
    let s = summary(
        &w,
        &w.member,
        "channel-feed",
        json!({"channel": "sage"}),
        &t,
    );
    let shown = s["participants"].as_array().expect("participants");
    let newest_first: Vec<Value> = posters.iter().rev().map(|h| json!(h)).collect();
    assert_eq!(
        (*shown).to_vec(),
        newest_first,
        "the five most recent participants, newest first"
    );
    assert_eq!(
        s["more"],
        json!(1),
        "the chief, who only opened it, is the sixth"
    );
}

#[test]
fn new_replies_follow_the_seen_position_and_skip_the_viewers_own_messages() {
    let w = World::new();
    let k = &w.kit;
    let t = start(&w, "root"); // the chief's opening post
    let first = post(&w, &w.manager, &t, "one", 1);
    post(&w, &w.manager, &t, "two", 1);
    let last = post(&w, &w.member, &t, "three", first);
    let new = |w: &World, who: &str| {
        summary(w, who, "channel-feed", json!({"channel": "sage"}), &t)["new_replies"]
            .as_i64()
            .expect("new_replies")
    };
    assert_eq!(
        new(&w, &w.manager),
        1,
        "the manager's own two are not new to it, and the opening post never is"
    );
    assert_eq!(
        new(&w, &w.chief),
        3,
        "all three replies are new; the opening post the chief wrote is never counted"
    );
    assert_eq!(
        new(&w, &w.member),
        2,
        "its own reply is not new, and the opening post never is"
    );
    // Reading up to the manager's first reply leaves the manager's second (its own) and the member's.
    let seen = k.ok(
        &w.manager,
        "thread-seen",
        json!({"thread": t, "seq": first}),
    )["seen"]
        .as_i64()
        .expect("seen");
    assert_eq!((seen, new(&w, &w.manager)), (first, 1));
    // A lower seq succeeds and moves nothing back.
    let back = k.ok(&w.manager, "thread-seen", json!({"thread": t, "seq": 1}))["seen"]
        .as_i64()
        .expect("seen");
    assert_eq!((back, new(&w, &w.manager)), (first, 1));
    // Reading to the end leaves nothing new.
    assert_eq!(
        k.ok(&w.manager, "thread-seen", json!({"thread": t, "seq": last}))["seen"],
        json!(last)
    );
    assert_eq!(new(&w, &w.manager), 0);
    // Each viewer's position is its own.
    assert_eq!(
        new(&w, &w.member),
        2,
        "the member has read none of it: the manager's two replies are new"
    );
}

#[test]
fn thread_seen_refuses_a_seq_past_the_end_with_the_position_to_quote() {
    let w = World::new();
    let k = &w.kit;
    let t = start(&w, "root");
    let last = post(&w, &w.member, &t, "reply", 1);
    let r = k.refused(
        &w.manager,
        "thread-seen",
        json!({"thread": t, "seq": last + 1}),
    );
    assert_eq!(r.code, "bad_request");
    assert!(
        r.cause.contains(&format!("{}", last + 1))
            && r.cause.contains(&t)
            && r.cause.contains(&format!("last message is {last}")),
        "{}",
        r.cause
    );
    assert!(
        r.fix.contains(&format!("thread-feed --thread {t}")),
        "{}",
        r.fix
    );
    // Nothing was recorded by the refusal.
    let s = summary(
        &w,
        &w.manager,
        "channel-feed",
        json!({"channel": "sage"}),
        &t,
    );
    assert_eq!(
        s["new_replies"],
        json!(1),
        "the member's reply is new; the opening post never is"
    );
    // An empty thread has last message 0, so only the no-op 0 is accepted.
    let empty = k.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "empty"}),
    )["thread"]
        .as_str()
        .expect("thread")
        .to_owned();
    assert_eq!(
        k.ok(&w.chief, "thread-seen", json!({"thread": empty, "seq": 0}))["seen"],
        json!(0)
    );
    assert_eq!(
        k.code(&w.chief, "thread-seen", json!({"thread": empty, "seq": 1})),
        "bad_request"
    );
}

#[test]
fn thread_feed_mark_seen_records_the_highest_seq_returned_and_the_default_records_none() {
    let w = World::new();
    let k = &w.kit;
    let t = start(&w, "root");
    let one = post(&w, &w.manager, &t, "one", 1);
    let two = post(&w, &w.manager, &t, "two", 1);
    let last = post(&w, &w.member, &t, "three", two);
    let new = |w: &World, who: &str| {
        summary(w, who, "channel-feed", json!({"channel": "sage"}), &t)["new_replies"]
            .as_i64()
            .expect("new_replies")
    };
    // The default changes nothing: the chief has read none of it.
    k.ok(&w.chief, "thread-feed", json!({"thread": t}));
    assert_eq!(new(&w, &w.chief), 3);
    // A page of two marks the highest message it returned seen, so the two after it are new.
    let page = k.ok(
        &w.chief,
        "thread-feed",
        json!({"thread": t, "limit": 2, "mark_seen": true}),
    );
    assert_eq!(page["seen"], json!(one));
    assert_eq!(new(&w, &w.chief), 2);
    // The rest of the thread marks the last message seen.
    let rest = k.ok(
        &w.chief,
        "thread-feed",
        json!({"thread": t, "after": one, "mark_seen": true}),
    );
    assert_eq!(rest["seen"], json!(last));
    assert_eq!(new(&w, &w.chief), 0);
    // Reading a cursor past the end returns no message and records nothing.
    let empty = k.ok(
        &w.member,
        "thread-feed",
        json!({"thread": t, "after": last + 5, "mark_seen": true}),
    );
    assert_eq!(empty["shown"], json!(0));
    assert!(empty.get("seen").is_none(), "{}", empty);
    assert_eq!(
        new(&w, &w.member),
        2,
        "the member's own reply and the opening post are never new"
    );
    // It never moves back: the member reading the tail then the head keeps the tail.
    k.ok(
        &w.member,
        "thread-feed",
        json!({"thread": t, "mark_seen": true}),
    );
    k.ok(
        &w.member,
        "thread-feed",
        json!({"thread": t, "limit": 1, "mark_seen": true}),
    );
    assert_eq!(new(&w, &w.member), 0);
}

#[test]
fn marking_seen_is_refused_without_read_on_the_channel() {
    let w = World::new();
    let k = &w.kit;
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "quiet", "title": "Q"}),
    );
    let t = k.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "quiet", "title": "private-ish", "body": "hush"}),
    )["thread"]
        .as_str()
        .expect("thread")
        .to_owned();
    // The manager holds no grant on `quiet`: the channel and its threads do not exist for it.
    let seen = k.refused(&w.manager, "thread-seen", json!({"thread": t, "seq": 1}));
    assert_eq!(seen.code, "not_found");
    assert_eq!(
        k.code(
            &w.manager,
            "thread-feed",
            json!({"thread": t, "mark_seen": true})
        ),
        "not_found"
    );
    // The owner reads it all, so it marks its position.
    assert_eq!(
        k.ok(&k.owner, "thread-seen", json!({"thread": t, "seq": 1}))["seen"],
        json!(1)
    );
}
