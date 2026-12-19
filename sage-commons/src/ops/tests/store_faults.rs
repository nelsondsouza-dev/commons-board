//! What an operation reports when the store itself cannot carry a write out: triggers in the real
//! SQLite file of a real world refuse the one statement the way a full disk or a read-only file
//! would, and a dropped table stands for a store that lost its data. The refusal is the real
//! `Refusal::Internal` the operation layer makes of a store failure; nothing is mocked.

use super::kit::World;
use crate::limits::{WAKES_PER_THREAD_PER_HOUR, WAKE_CLAIM_SECS, WAKE_MAX_ATTEMPTS};
use serde_json::json;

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

/// Refuse one kind of write to `table` from inside the real store: a `BEFORE` trigger that raises,
/// the way storage that cannot be written (a full disk, a read-only file) fails the statement.
fn refuse_writes(w: &World, table: &str, action: &str) {
    w.kit.store.with(|i| {
        i.conn
            .execute(
                &format!(
                    "CREATE TRIGGER no_{action}_{table} BEFORE {action} ON {table} \
                     BEGIN SELECT RAISE(ABORT, 'the write is refused'); END;"
                ),
                [],
            )
            .expect("the trigger is created");
    });
}

/// The chief's first mention in channel `sage`, as a thread value.
fn mention(w: &World, from: &str, to: &str, text: &str) -> serde_json::Value {
    w.kit.ok(
        from,
        "start-thread",
        json!({"channel": "sage", "title": format!("about {text}"), "body": format!("@{to} {text}")}),
    )
}

#[test]
fn a_reply_cannot_be_recorded_when_the_store_refuses_the_wake_write() {
    let w = awake();
    let t = mention(&w, &w.chief, &w.manager_handle, "look");
    let claim = w.kit.ok(&w.manager, "wake-next", json!({}));
    refuse_writes(&w, "wakes", "UPDATE");
    let refused = w.kit.refused(
        &w.manager,
        "wake-reply",
        json!({"mention": claim["mention"], "attempt": 1, "body": "looking now"}),
    );
    assert_eq!(refused.code, "internal", "{refused:?}");
    assert!(
        refused.cause.contains("the store failed")
            && refused.cause.contains("the write is refused"),
        "the store's failure is named: {refused:?}"
    );
    // the reply was not written: the whole command rolled back
    let posts = w
        .kit
        .ok(&w.chief, "timeline", json!({"thread": t["thread"]}));
    assert_eq!(
        posts["messages"].as_array().expect("messages").len(),
        1,
        "only the mention is in the thread"
    );
}

#[test]
fn a_skip_cannot_be_recorded_when_the_store_refuses_the_wake_write() {
    let w = awake();
    mention(&w, &w.chief, &w.manager_handle, "look");
    let claim = w.kit.ok(&w.manager, "wake-next", json!({}));
    refuse_writes(&w, "wakes", "UPDATE");
    let refused = w.kit.refused(
        &w.manager,
        "wake-skip",
        json!({"mention": claim["mention"], "attempt": 1, "reason": "not-mine"}),
    );
    assert_eq!(refused.code, "internal", "{refused:?}");
    assert!(
        refused.cause.contains("the write is refused"),
        "{refused:?}"
    );
}

#[test]
fn the_gave_up_skip_cannot_be_recorded_when_the_store_refuses_the_wake_write() {
    let w = awake();
    mention(&w, &w.chief, &w.manager_handle, "hopeless");
    for attempt in 1..=WAKE_MAX_ATTEMPTS {
        assert_eq!(
            w.kit.ok(&w.manager, "wake-next", json!({}))["attempt"],
            json!(attempt)
        );
        w.kit.advance_secs(WAKE_CLAIM_SECS);
    }
    refuse_writes(&w, "wakes", "UPDATE");
    let refused = w.kit.refused(&w.manager, "wake-next", json!({}));
    assert_eq!(refused.code, "internal", "{refused:?}");
    assert!(
        refused.cause.contains("the write is refused"),
        "closing the given-up claim in place is a store write: {refused:?}"
    );
}

#[test]
fn the_gave_up_note_cannot_be_written_when_the_store_refuses_the_message_write() {
    let w = awake();
    mention(&w, &w.chief, &w.manager_handle, "hopeless");
    for attempt in 1..=WAKE_MAX_ATTEMPTS {
        assert_eq!(
            w.kit.ok(&w.manager, "wake-next", json!({}))["attempt"],
            json!(attempt)
        );
        w.kit.advance_secs(WAKE_CLAIM_SECS);
    }
    refuse_writes(&w, "messages", "INSERT");
    let refused = w.kit.refused(&w.manager, "wake-next", json!({}));
    assert_eq!(refused.code, "internal", "{refused:?}");
    assert!(
        refused.cause.contains("the write is refused"),
        "the note a person should read is a message write: {refused:?}"
    );
}

#[test]
fn the_rate_limit_note_cannot_be_written_when_the_store_refuses_the_message_write() {
    let w = awake();
    mention(&w, &w.chief, &w.manager_handle, "start");
    // four started wakes in this thread, the most its budget allows in the hour: two agents
    // ping-pong until the mention left waiting is closed with a note instead of a reply
    for turn in 0..WAKES_PER_THREAD_PER_HOUR {
        let who = if turn % 2 == 0 { &w.manager } else { &w.member };
        let other = if turn % 2 == 0 {
            w.member_handle.clone()
        } else {
            w.manager_handle.clone()
        };
        let claim = w.kit.ok(who, "wake-next", json!({}));
        assert!(!claim["mention"].is_null(), "turn {turn}: {claim}");
        w.kit.ok(
            who,
            "wake-reply",
            json!({"mention": claim["mention"], "attempt": 1, "body": format!("@{other} your turn {turn}")}),
        );
    }
    refuse_writes(&w, "messages", "INSERT");
    let refused = w.kit.refused(&w.manager, "wake-next", json!({}));
    assert_eq!(refused.code, "internal", "{refused:?}");
    assert!(
        refused.cause.contains("the write is refused"),
        "the rate-limit note is a message write: {refused:?}"
    );
}

#[test]
fn a_claim_cannot_be_taken_when_the_store_refuses_the_wake_insert() {
    let w = awake();
    mention(&w, &w.chief, &w.manager_handle, "look");
    refuse_writes(&w, "wakes", "INSERT");
    let refused = w.kit.refused(&w.manager, "wake-next", json!({}));
    assert_eq!(refused.code, "internal", "{refused:?}");
    assert!(
        refused.cause.contains("the write is refused"),
        "{refused:?}"
    );
}

#[test]
fn closing_your_own_post_cannot_be_recorded_when_the_store_refuses_the_wake_insert() {
    let w = awake();
    mention(&w, &w.manager, &w.manager_handle, "note to self");
    refuse_writes(&w, "wakes", "INSERT");
    let refused = w.kit.refused(&w.manager, "wake-next", json!({}));
    assert_eq!(refused.code, "internal", "{refused:?}");
    assert!(
        refused.cause.contains("the write is refused"),
        "{refused:?}"
    );
}

#[test]
fn a_wake_target_cannot_be_recorded_when_the_store_refuses_the_write() {
    let w = World::new();
    let repo = w.kit.dir.path().to_str().expect("path").to_owned();
    refuse_writes(&w, "wake_targets", "INSERT");
    let refused = w.kit.refused(
        &w.chief,
        "identity-set-wake",
        json!({"handle": w.manager_handle, "wake": "on", "repo": repo}),
    );
    assert_eq!(refused.code, "internal", "{refused:?}");
    assert!(
        refused.cause.contains("the write is refused"),
        "{refused:?}"
    );
}

#[test]
fn a_wake_list_cannot_count_the_waiting_mentions_when_the_store_loses_the_table() {
    let w = awake();
    w.kit.store.with(|i| {
        i.conn
            .execute("DROP TABLE mentions", [])
            .expect("the table is dropped");
    });
    let refused = w.kit.refused(&w.chief, "wake-list", json!({}));
    assert_eq!(refused.code, "internal", "{refused:?}");
    assert!(refused.cause.contains("no such table"), "{refused:?}");
}

#[test]
fn a_wake_next_cannot_scan_the_mentions_when_the_store_loses_the_table() {
    let w = awake();
    // the first scan prepares and runs the real query on the table; then the table is lost under it
    assert!(w.kit.ok(&w.manager, "wake-next", json!({}))["none"].is_string());
    w.kit.store.with(|i| {
        i.conn
            .execute("DROP TABLE mentions", [])
            .expect("the table is dropped");
    });
    let refused = w.kit.refused(&w.manager, "wake-next", json!({}));
    assert_eq!(refused.code, "internal", "{refused:?}");
    assert!(
        refused.cause.contains("no such table: mentions"),
        "the scan of the mentions is the read that fails: {refused:?}"
    );
}

#[test]
fn a_failure_cannot_be_recorded_when_the_store_refuses_the_wake_write() {
    let w = awake();
    mention(&w, &w.chief, &w.manager_handle, "look");
    let claim = w.kit.ok(&w.manager, "wake-next", json!({}));
    refuse_writes(&w, "wakes", "UPDATE");
    let refused = w.kit.refused(
        &w.manager,
        "wake-fail",
        json!({"mention": claim["mention"], "attempt": 1, "cause": "run_failed"}),
    );
    assert_eq!(refused.code, "internal", "{refused:?}");
    assert!(
        refused.cause.contains("the write is refused"),
        "{refused:?}"
    );
}

#[test]
fn a_failure_that_ends_the_wake_rolls_back_when_its_note_cannot_be_written() {
    let w = awake();
    let t = mention(&w, &w.chief, &w.manager_handle, "look");
    let claim = w.kit.ok(&w.manager, "wake-next", json!({}));
    refuse_writes(&w, "messages", "INSERT");
    let refused = w.kit.refused(
        &w.manager,
        "wake-fail",
        json!({"mention": claim["mention"], "attempt": 1, "cause": "reply_refused"}),
    );
    assert_eq!(refused.code, "internal", "{refused:?}");
    // nothing was recorded: the claim is still held, the thread has only the mention
    let held = w.kit.ok(&w.manager, "wake-next", json!({}));
    assert!(
        held["none"].as_str().expect("none").contains("still holds"),
        "{held}"
    );
    let posts = w
        .kit
        .ok(&w.chief, "timeline", json!({"thread": t["thread"]}));
    assert_eq!(posts["messages"].as_array().expect("messages").len(), 1);
}
