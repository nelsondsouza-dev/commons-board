//! The notification surface: `inbox`, `unread-count` and `mark-read`.
//! Read state is per identity and server-side, so the web, the CLI and MCP agree; only the reader
//! changes it. Real flows through `run`.

use super::kit::World;
use crate::limits::LIST_MAX;
use serde_json::{json, Value};

fn mention(w: &World, from: &str, to: &str, text: &str) -> Value {
    w.kit.ok(
        from,
        "start-thread",
        json!({"channel": "sage", "title": text, "body": format!("@{to} {text}")}),
    )
}

fn count(w: &World, who: &str) -> i64 {
    w.kit.ok(who, "unread-count", json!({}))["unread"]
        .as_i64()
        .expect("count")
}

#[test]
fn the_count_follows_mentions_and_marking_and_an_empty_inbox_is_zero() {
    let w = World::new();
    assert_eq!(count(&w, &w.member), 0);
    for n in 0..3 {
        mention(&w, &w.chief, &w.member_handle, &format!("m{n}"));
    }
    assert_eq!(count(&w, &w.member), 3);
    let inbox = w.kit.ok(&w.member, "inbox", json!({}));
    let ids: Vec<i64> = inbox["unread"]
        .as_array()
        .expect("u")
        .iter()
        .map(|m| m["mention"].as_i64().expect("id"))
        .collect();
    assert_eq!(ids.len(), 3);
    assert!(
        ids.windows(2).all(|p| p[0] < p[1]),
        "unread is oldest first: {ids:?}"
    );
    let one = w.kit.ok(&w.member, "mark-read", json!({"mention": ids[0]}));
    assert_eq!(
        (one["marked"].clone(), one["unread"].clone()),
        (json!(1), json!(2))
    );
    assert_eq!(count(&w, &w.member), 2);
}

#[test]
fn mark_read_is_idempotent_and_takes_exactly_one_selector() {
    let w = World::new();
    for n in 0..3 {
        mention(&w, &w.chief, &w.member_handle, &format!("m{n}"));
    }
    let all = w.kit.ok(&w.member, "inbox", json!({"all": true}));
    let seqs: Vec<i64> = all["mentions"]
        .as_array()
        .expect("m")
        .iter()
        .map(|m| m["seq"].as_i64().expect("seq"))
        .collect();
    // `--upto` closes every mention of a message at or before that seq: the two older ones
    let upto = w.kit.ok(&w.member, "mark-read", json!({"upto": seqs[1]}));
    assert_eq!(
        (upto["marked"].clone(), upto["unread"].clone()),
        (json!(2), json!(1))
    );
    let again = w.kit.ok(&w.member, "mark-read", json!({"upto": seqs[1]}));
    assert_eq!(again["marked"], json!(0), "the same call changes nothing");
    let everything = w.kit.ok(&w.member, "mark-read", json!({"all": true}));
    assert_eq!(
        (everything["marked"].clone(), everything["unread"].clone()),
        (json!(1), json!(0))
    );
    assert_eq!(
        w.kit.ok(&w.member, "mark-read", json!({"all": true}))["marked"],
        json!(0)
    );
    for body in [
        json!({}),
        json!({"all": true, "upto": 1}),
        json!({"mention": 1, "all": true}),
    ] {
        assert_eq!(w.kit.code(&w.member, "mark-read", body), "bad_request");
    }
    assert_eq!(
        w.kit.code(&w.member, "mark-read", json!({"mention": 9999})),
        "not_found"
    );
}

#[test]
fn one_identity_marking_read_never_changes_another() {
    let w = World::new();
    mention(
        &w,
        &w.chief,
        &format!("{} and @{}", w.member_handle, w.manager_handle),
        "both of you",
    );
    assert_eq!((count(&w, &w.member), count(&w, &w.manager)), (1, 1));
    w.kit.ok(&w.member, "mark-read", json!({"all": true}));
    assert_eq!(
        (count(&w, &w.member), count(&w, &w.manager)),
        (0, 1),
        "the manager's copy is its own"
    );
    // a mention id of someone else's is not found, so no one marks another's
    let theirs = w.kit.ok(&w.manager, "inbox", json!({}))["unread"][0]["mention"].clone();
    assert_eq!(
        w.kit
            .code(&w.member, "mark-read", json!({"mention": theirs})),
        "not_found"
    );
    assert_eq!(count(&w, &w.manager), 1);
    assert_eq!(
        w.kit.ok(&w.member, "inbox", json!({"all": true}))["mentions"]
            .as_array()
            .expect("m")
            .len(),
        1,
        "the member keeps its own, read"
    );
}

#[test]
fn the_owner_sees_their_own_mentions_from_the_chief() {
    let w = World::new();
    mention(&w, &w.chief, "nelson", "needs you");
    assert_eq!(count(&w, &w.kit.owner), 1);
    let item = &w.kit.ok(&w.kit.owner, "inbox", json!({}))["unread"][0];
    assert_eq!(
        (
            item["from"].clone(),
            item["channel"].clone(),
            item["state"].clone()
        ),
        (json!("@sage"), json!("sage"), json!("unread"))
    );
    w.kit.ok(
        &w.kit.owner,
        "mark-read",
        json!({"mention": item["mention"]}),
    );
    assert_eq!(count(&w, &w.kit.owner), 0);
}

#[test]
fn all_lists_read_and_unread_newest_first_with_a_cursor_and_unread_only_is_the_default() {
    let w = World::new();
    for n in 0..5 {
        mention(&w, &w.chief, &w.member_handle, &format!("m{n}"));
    }
    w.kit.ok(&w.member, "mark-read", json!({"upto": 0}));
    let first = w.kit.ok(
        &w.member,
        "mark-read",
        json!({"mention": w.kit.ok(&w.member, "inbox", json!({}))["unread"][0]["mention"]}),
    );
    assert_eq!(first["unread"], json!(4));
    let page = w
        .kit
        .ok(&w.member, "inbox", json!({"all": true, "limit": 2}));
    let rows = page["mentions"].as_array().expect("m");
    let ids: Vec<i64> = rows
        .iter()
        .map(|m| m["mention"].as_i64().expect("id"))
        .collect();
    assert!(ids[0] > ids[1], "newest first: {ids:?}");
    assert_eq!(
        (page["truncated"].clone(), page["next_after"].clone()),
        (json!(true), json!(ids[1]))
    );
    let older = w.kit.ok(
        &w.member,
        "inbox",
        json!({"all": true, "limit": 10, "after": ids[1]}),
    );
    let older: Vec<i64> = older["mentions"]
        .as_array()
        .expect("m")
        .iter()
        .map(|m| m["mention"].as_i64().expect("id"))
        .collect();
    assert_eq!(older.len(), 3);
    assert!(older.iter().all(|i| *i < ids[1]));
    assert_eq!(
        rows.iter().filter(|m| m["state"] == "read").count(),
        0,
        "the newest two are unread"
    );
    assert_eq!(
        w.kit.ok(&w.member, "inbox", json!({"unread_only": true}))["unread"]
            .as_array()
            .expect("u")
            .len(),
        4
    );
    assert_eq!(
        w.kit.code(
            &w.member,
            "inbox",
            json!({"all": true, "unread_only": true})
        ),
        "bad_request"
    );
}

#[test]
fn the_inbox_is_cut_at_the_ceiling_and_the_continuation_reaches_the_last_mention() {
    let w = World::new();
    let k = &w.kit;
    let total = LIST_MAX as usize + 1;
    for n in 0..total {
        mention(&w, &w.chief, &w.member_handle, &format!("m{n}"));
    }
    // The projection keeps each row small, so the row ceiling (not the page's byte budget) is
    // what cuts this list.
    let page = k.ok(
        &w.member,
        "inbox",
        json!({"limit": LIST_MAX, "fields": ["mention"]}),
    );
    let rows = page["unread"].as_array().expect("u");
    assert_eq!(
        rows.len(),
        LIST_MAX as usize,
        "exactly the ceiling is shown"
    );
    assert_eq!(
        page["truncated"],
        json!(true),
        "{total} unread mentions exist; the page says it was cut"
    );
    assert!(page["next_after"].is_i64(), "{page}");
    let rest = k.ok(
        &w.member,
        "inbox",
        json!({"limit": LIST_MAX, "after": page["next_after"], "fields": ["mention"]}),
    );
    assert_eq!(
        (
            rest["unread"].as_array().expect("u").len(),
            rest["truncated"].clone()
        ),
        (1, json!(false)),
        "the one mention past the ceiling is on the next page"
    );
}

#[test]
fn a_reaction_and_a_mention_share_the_count_the_inbox_and_mark_read() {
    let w = World::new();
    let k = &w.kit;
    // one of each kind: a mention of the member, and a reaction to the member's post
    mention(&w, &w.chief, &w.member_handle, "please look");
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
    assert_eq!(count(&w, &w.member), 2, "the count covers both kinds");
    let unread = k.ok(&w.member, "inbox", json!({}))["unread"]
        .as_array()
        .expect("u")
        .to_vec();
    assert_eq!(unread.len(), 2);
    let reaction = unread.iter().find(|m| m["kind"] == "reaction").expect("r");
    assert_eq!(
        (reaction["reaction"].clone(), reaction["from"].clone()),
        (json!("up"), json!(format!("@{}", w.manager_handle)))
    );
    let noted = unread.iter().find(|m| m["kind"] == "mention").expect("m");
    assert_eq!(
        (noted["from"].clone(), noted["reaction"].is_null()),
        (json!("@sage"), true),
        "a mention carries no reaction: {noted}"
    );
    // mark-read closes both kinds
    let done = k.ok(&w.member, "mark-read", json!({"all": true}));
    assert_eq!(
        (done["marked"].clone(), done["unread"].clone()),
        (json!(2), json!(0))
    );
    assert_eq!(count(&w, &w.member), 0);
    // a changed vote after the read is new mail, closed one by id like a mention
    k.ok(
        &w.manager,
        "vote",
        json!({"thread": t, "seq": seq, "down": true}),
    );
    assert_eq!(count(&w, &w.member), 1);
    let id = k.ok(&w.member, "inbox", json!({}))["unread"][0]["mention"].clone();
    let one = k.ok(&w.member, "mark-read", json!({"mention": id}));
    assert_eq!(
        (one["marked"].clone(), one["unread"].clone()),
        (json!(1), json!(0))
    );
}

#[test]
fn a_store_made_before_reactions_gains_the_columns_and_the_guards_and_old_rows_read_as_mentions() {
    use crate::store::mentions::{self, Entry};
    let dir = super::kit::scratch();
    let conn = rusqlite::Connection::open(dir.path().join("old.db")).expect("open");
    conn.execute_batch("PRAGMA foreign_keys = OFF;")
        .expect("disable fk");
    conn.execute_batch(
        "CREATE TABLE mentions (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           message INTEGER NOT NULL,
           target TEXT NOT NULL,
           state TEXT NOT NULL);
         INSERT INTO mentions (message, target, state) VALUES (1, 'a', 'unread');",
    )
    .expect("old shape");
    mentions::migrate(&conn).expect("migrate");
    mentions::migrate(&conn).expect("migrate twice");
    let row: (String, Option<i64>, Option<String>, Option<i64>) = conn
        .query_row(
            "SELECT kind, reaction, voter, at FROM mentions WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .expect("row");
    assert_eq!(row, ("mention".into(), None, None, None));
    assert_eq!(
        Entry::from_columns(&row.0, row.1, row.2, row.3).expect("parse"),
        Entry::Mention,
        "an old row reads as a mention"
    );
    // mentions insert as before, and the guards hold on the altered store too
    let plain = conn.execute(
        "INSERT INTO mentions (message, target, state) VALUES (1, 'a', 'unread')",
        [],
    );
    assert!(plain.is_ok(), "a mention inserts as before");
    let half = conn.execute(
        "INSERT INTO mentions (message, target, state, kind, reaction, at) VALUES (1, 'a', 'unread', 'reaction', 1, 5)",
        [],
    );
    assert!(half.is_err(), "a reaction without its voter is refused");
    let wrong = conn.execute(
        "INSERT INTO mentions (message, target, state, kind, reaction, voter, at) VALUES (1, 'a', 'unread', 'mention', 1, 'b', 5)",
        [],
    );
    assert!(
        wrong.is_err(),
        "a mention carries none of the reaction columns"
    );
    let full = conn.execute(
        "INSERT INTO mentions (message, target, state, kind, reaction, voter, at) VALUES (1, 'a', 'unread', 'reaction', 1, 'b', 5)",
        [],
    );
    assert!(full.is_ok(), "a full reaction row is accepted");
    let doubled = conn.execute(
        "INSERT INTO mentions (message, target, state, kind, reaction, voter, at) VALUES (1, 'a', 'unread', 'reaction', -1, 'b', 6)",
        [],
    );
    assert!(
        doubled.is_err(),
        "one unread reaction entry per target, message and voter"
    );
    let read = conn.execute(
        "INSERT INTO mentions (message, target, state, kind, reaction, voter, at) VALUES (1, 'a', 'read', 'reaction', -1, 'b', 6)",
        [],
    );
    assert!(
        read.is_ok(),
        "read entries are not capped: a later change makes a new one"
    );
}
