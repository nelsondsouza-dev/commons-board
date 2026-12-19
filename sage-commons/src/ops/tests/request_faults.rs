//! What `request` and `request-decide` do when the store itself cannot take what the command
//! writes: a schema that lost a table, a store that refuses the request row. Real flows through
//! `run` against a real SQLite store whose schema the test broke, the way a corrupted or full
//! store breaks it.

use super::kit::World;
use serde_json::json;

#[test]
fn a_store_that_lost_its_threads_refuses_to_file_a_request_and_changes_nothing() {
    let w = World::new();
    w.kit.store.with(|i| {
        i.conn
            .execute_batch("DROP TABLE threads")
            .expect("drop threads")
    });
    let refused = w.kit.refused(
        &w.member,
        "request",
        json!({"kind": "other", "reason": "x"}),
    );
    assert_eq!(refused.code, "internal", "{refused:?}");
    assert!(
        refused.cause.contains("no such table: threads"),
        "{refused:?}"
    );
    // nothing was filed: the chief still sees no requests waiting
    let list = w.kit.ok(&w.chief, "request-list", json!({}));
    assert_eq!(list["requests"].as_array().expect("r").len(), 0, "{list}");
}

#[test]
fn a_store_that_refuses_to_write_the_request_row_refuses_the_whole_command() {
    let w = World::new();
    w.kit.store.with(|i| {
        i.conn
            .execute_batch(
                "CREATE TRIGGER requests_insert_read_only BEFORE INSERT ON requests
                 BEGIN SELECT RAISE(ABORT, 'no new requests here'); END;",
            )
            .expect("trigger");
    });
    let refused = w.kit.refused(
        &w.member,
        "request",
        json!({"kind": "other", "reason": "x"}),
    );
    assert_eq!(refused.code, "internal", "{refused:?}");
    assert!(
        refused.cause.contains("no new requests here"),
        "{refused:?}"
    );
}

#[test]
fn an_escalation_whose_note_cannot_be_filed_fails_and_the_request_stays_pending() {
    let w = World::new();
    let r = w.kit.ok(
        &w.member,
        "request",
        json!({"kind": "other", "reason": "a new tool"}),
    );
    w.kit.store.with(|i| {
        // the request's thread holds messages, so the drop needs the referential check off
        i.conn
            .execute_batch(
                "PRAGMA foreign_keys = OFF; DROP TABLE threads; PRAGMA foreign_keys = ON;",
            )
            .expect("drop threads");
    });
    let refused = w.kit.refused(
        &w.chief,
        "request-decide",
        json!({"request": r["request"], "decision": "escalate", "rule": "req-other"}),
    );
    assert_eq!(refused.code, "internal", "{refused:?}");
    assert!(
        refused.cause.contains("no such table: threads"),
        "{refused:?}"
    );
    // the transaction rolled back: the request is still pending, not escalated
    let list = w.kit.ok(&w.chief, "request-list", json!({}));
    assert_eq!(
        list["requests"][0]["state"]["state"],
        json!("pending"),
        "{list}"
    );
    assert_eq!(
        list["requests"][0]["state"]["escalated"],
        json!(false),
        "{list}"
    );
}
