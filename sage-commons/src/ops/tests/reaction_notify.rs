//! A vote notifies the author: every changed vote on someone else's message gives them one
//! unread reaction entry, in the vote's transaction, visible to the author alone and never
//! waking anyone (the wake rules are in `wake.rs`). Real flows through `run`, real SQLite.

use super::kit::World;
use serde_json::{json, Value};

/// How many unread entries `who` has.
fn unread(w: &World, who: &str) -> i64 {
    w.kit.ok(who, "unread-count", json!({}))["unread"]
        .as_i64()
        .expect("count")
}

/// A conversation thread the chief started, and its opening post's `seq`.
fn post(w: &World) -> (Value, i64) {
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "idea", "body": "we should do X"}),
    )["thread"]
        .clone();
    let seq = w.kit.ok(&w.chief, "timeline", json!({"thread": t}))["messages"][0]["seq"]
        .as_i64()
        .expect("seq");
    (t, seq)
}

#[test]
fn a_vote_on_someones_message_gives_its_author_one_reaction_entry_only_they_see() {
    let w = World::new();
    let (t, seq) = post(&w);
    w.kit.ok(
        &w.manager,
        "vote",
        json!({"thread": t, "seq": seq, "up": true}),
    );
    assert_eq!(unread(&w, &w.chief), 1);
    assert_eq!(unread(&w, &w.manager), 0, "only the author sees it");
    assert_eq!(unread(&w, &w.member), 0);
    let item = &w.kit.ok(&w.chief, "inbox", json!({}))["unread"][0];
    assert_eq!(
        (
            item["kind"].clone(),
            item["reaction"].clone(),
            item["from"].clone(),
            item["state"].clone()
        ),
        (
            json!("reaction"),
            json!("up"),
            json!(format!("@{}", w.manager_handle)),
            json!("unread")
        ),
        "{item}"
    );
    assert_eq!(
        (item["thread"].clone(), item["seq"].clone()),
        (t.clone(), json!(seq)),
        "it points at the reacted message"
    );
}

#[test]
fn a_vote_on_ones_own_message_notifies_nobody() {
    let w = World::new();
    let (t, seq) = post(&w);
    w.kit.ok(
        &w.chief,
        "vote",
        json!({"thread": t, "seq": seq, "up": true}),
    );
    assert_eq!(unread(&w, &w.chief), 0);
}

#[test]
fn a_thread_vote_is_not_a_reaction_to_a_message_and_notifies_nobody() {
    let w = World::new();
    let (t, _) = post(&w);
    w.kit
        .ok(&w.manager, "vote", json!({"thread": t, "up": true}));
    assert_eq!(unread(&w, &w.chief), 0);
    let all = w.kit.ok(&w.chief, "inbox", json!({"all": true}));
    assert!(all["mentions"].as_array().expect("m").is_empty());
}

#[test]
fn clearing_a_vote_makes_no_entry() {
    let w = World::new();
    let k = &w.kit;
    let (t, seq) = post(&w);
    k.ok(
        &w.manager,
        "vote",
        json!({"thread": t, "seq": seq, "up": true}),
    );
    assert_eq!(unread(&w, &w.chief), 1);
    k.ok(&w.chief, "mark-read", json!({"all": true}));
    k.ok(
        &w.manager,
        "vote",
        json!({"thread": t, "seq": seq, "clear": true}),
    );
    assert_eq!(unread(&w, &w.chief), 0, "a cleared vote notifies nobody");
    let all = k.ok(&w.chief, "inbox", json!({"all": true}));
    assert_eq!(
        all["mentions"].as_array().expect("m").len(),
        1,
        "the read entry stays, nothing is added"
    );
}

#[test]
fn voting_the_same_way_twice_makes_no_second_entry() {
    let w = World::new();
    let (t, seq) = post(&w);
    for _ in 0..2 {
        w.kit.ok(
            &w.manager,
            "vote",
            json!({"thread": t, "seq": seq, "up": true}),
        );
    }
    assert_eq!(unread(&w, &w.chief), 1);
    let all = w.kit.ok(&w.chief, "inbox", json!({"all": true}));
    assert_eq!(all["mentions"].as_array().expect("m").len(), 1);
}

#[test]
fn an_unchanged_repeat_vote_after_the_reaction_was_read_makes_no_new_entry() {
    let w = World::new();
    let k = &w.kit;
    let (t, seq) = post(&w);
    k.ok(
        &w.manager,
        "vote",
        json!({"thread": t, "seq": seq, "up": true}),
    );
    assert_eq!(unread(&w, &w.chief), 1);
    k.ok(&w.chief, "mark-read", json!({"all": true}));
    assert_eq!(unread(&w, &w.chief), 0);
    // The vote does not change: nothing is new, whatever the entry's read state was.
    k.ok(
        &w.manager,
        "vote",
        json!({"thread": t, "seq": seq, "up": true}),
    );
    assert_eq!(
        unread(&w, &w.chief),
        0,
        "an unchanged vote notifies nobody, after the entry was read too"
    );
    let all = k.ok(&w.chief, "inbox", json!({"all": true}));
    assert_eq!(
        all["mentions"].as_array().expect("m").len(),
        1,
        "only the read entry is there"
    );
}

#[test]
fn a_changed_vote_updates_the_unread_entry_instead_of_adding_one() {
    let w = World::new();
    let k = &w.kit;
    let (t, seq) = post(&w);
    k.ok(
        &w.manager,
        "vote",
        json!({"thread": t, "seq": seq, "up": true}),
    );
    let item = &k.ok(&w.chief, "inbox", json!({}))["unread"][0];
    assert_eq!(item["reaction"], json!("up"));
    k.ok(
        &w.manager,
        "vote",
        json!({"thread": t, "seq": seq, "down": true}),
    );
    assert_eq!(unread(&w, &w.chief), 1, "still one unread entry");
    let item = &k.ok(&w.chief, "inbox", json!({}))["unread"][0];
    assert_eq!(
        item["reaction"],
        json!("down"),
        "the entry carries the new value"
    );
    let all = k.ok(&w.chief, "inbox", json!({"all": true}));
    assert_eq!(
        all["mentions"].as_array().expect("m").len(),
        1,
        "no second entry"
    );
}

#[test]
fn once_read_a_later_change_makes_a_new_entry() {
    let w = World::new();
    let k = &w.kit;
    let (t, seq) = post(&w);
    k.ok(
        &w.manager,
        "vote",
        json!({"thread": t, "seq": seq, "up": true}),
    );
    k.ok(&w.chief, "mark-read", json!({"all": true}));
    assert_eq!(unread(&w, &w.chief), 0);
    k.ok(
        &w.manager,
        "vote",
        json!({"thread": t, "seq": seq, "down": true}),
    );
    assert_eq!(
        unread(&w, &w.chief),
        1,
        "the change after the read is new mail"
    );
    let all = k.ok(&w.chief, "inbox", json!({"all": true}));
    let rows = all["mentions"].as_array().expect("m");
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (
            rows[0]["state"].clone(),
            rows[0]["reaction"].clone(),
            rows[1]["state"].clone(),
            rows[1]["reaction"].clone()
        ),
        (json!("unread"), json!("down"), json!("read"), json!("up")),
        "newest first: the new unread entry, then the read one"
    );
    k.ok(&w.chief, "mark-read", json!({"all": true}));
    assert_eq!(unread(&w, &w.chief), 0);
}

#[test]
fn two_voters_each_get_their_own_entry_and_one_unread_entry_per_voter_is_the_cap() {
    let w = World::new();
    let k = &w.kit;
    let (t, seq) = post(&w);
    k.ok(
        &w.manager,
        "vote",
        json!({"thread": t, "seq": seq, "up": true}),
    );
    k.ok(
        &w.member,
        "vote",
        json!({"thread": t, "seq": seq, "up": true}),
    );
    assert_eq!(unread(&w, &w.chief), 2, "one entry per voter");
    let froms: Vec<String> = k.ok(&w.chief, "inbox", json!({}))["unread"]
        .as_array()
        .expect("u")
        .iter()
        .map(|m| m["from"].as_str().expect("f").to_owned())
        .collect();
    assert!(froms.contains(&format!("@{}", w.manager_handle)));
    assert!(froms.contains(&format!("@{}", w.member_handle)));
    k.ok(
        &w.member,
        "vote",
        json!({"thread": t, "seq": seq, "down": true}),
    );
    assert_eq!(
        unread(&w, &w.chief),
        2,
        "the member's changed vote refreshes its entry"
    );
    let all = k.ok(&w.chief, "inbox", json!({"all": true}));
    assert_eq!(all["mentions"].as_array().expect("m").len(), 2);
}
