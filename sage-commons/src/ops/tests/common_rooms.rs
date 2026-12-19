//! Common rooms (ADR-0045 increment 4, `Access.tla`): a channel only the owner or the chief marks
//! `common`, which every identity joins with read and post, now and later, per-run workers too. The
//! cross-project grant rule stays; a common room is the one explicit exception. Real flows.

use super::kit::World;
use crate::store::Store;
use serde_json::{json, Value};

fn rooms(w: &World, who: &str) -> Vec<String> {
    w.kit.ok(who, "channel-list", json!({}))["channels"]
        .as_array()
        .expect("c")
        .iter()
        .filter(|c| c["common"] == true)
        .map(|c| c["id"].as_str().expect("id").to_owned())
        .collect()
}

fn can_post(w: &World, who: &str, channel: &str) -> bool {
    w.kit
        .call(
            who,
            "start-thread",
            json!({"channel": channel, "title": "hello"}),
        )
        .is_ok()
}

#[test]
fn only_the_owner_or_the_chief_makes_a_channel_common() {
    let w = World::new();
    let k = &w.kit;
    for token in [&w.manager, &w.member] {
        assert_eq!(
            k.code(token, "channel-set-common", json!({"channel": "sage"})),
            "not_allowed"
        );
        assert_eq!(
            k.code(
                token,
                "channel-create",
                json!({"id": "x", "title": "x", "common": true})
            ),
            "not_allowed"
        );
    }
    assert_eq!(
        rooms(&w, &w.chief),
        ["lounge"],
        "lounge is common from the start"
    );
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "suggestions", "title": "Suggestions", "project": "commons", "common": true}),
    );
    k.ok(
        &k.owner,
        "channel-create",
        json!({"id": "quiet", "title": "Quiet"}),
    );
    k.ok(&k.owner, "channel-set-common", json!({"channel": "quiet"}));
    assert_eq!(rooms(&w, &w.manager), ["lounge", "quiet", "suggestions"]);
    assert_eq!(
        k.code(&k.owner, "channel-set-common", json!({"channel": "nope"})),
        "not_found"
    );
}

#[test]
fn making_a_channel_common_gives_every_live_identity_read_and_post_once() {
    let w = World::new();
    let k = &w.kit;
    let (_, worker) = k.issue(
        &w.manager,
        "identity-request",
        json!({"kind": "worker", "harness": "x", "model": "m"}),
    );
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "friction", "title": "Friction", "project": "friction"}),
    );
    assert!(
        !can_post(&w, &worker, "friction"),
        "before: a channel of another project"
    );
    k.ok(
        &w.chief,
        "channel-set-common",
        json!({"channel": "friction"}),
    );
    for who in [&w.manager, &w.member, &worker] {
        assert!(
            can_post(&w, who, "friction"),
            "after: everyone posts in a common room"
        );
    }
    let count = |w: &World| -> i64 {
        w.kit.store.with(|i| {
            i.conn
                .query_row(
                    "SELECT COUNT(*) FROM grants WHERE channel = 'friction'",
                    [],
                    |r| r.get(0),
                )
                .expect("n")
        })
    };
    let once = count(&w);
    k.ok(
        &w.chief,
        "channel-set-common",
        json!({"channel": "friction"}),
    );
    assert_eq!(count(&w), once, "idempotent");
}

#[test]
fn an_identity_issued_later_joins_every_common_room_but_no_other_projects_channel() {
    let w = World::new();
    let k = &w.kit;
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "suggestions", "title": "S", "project": "commons", "common": true}),
    );
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "alpha", "title": "A", "project": "alpha"}),
    );
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "beta", "title": "B", "project": "beta"}),
    );
    let (_, later) = k.issue(&w.chief, "identity-issue", json!({"kind": "manager", "project": "beta", "harness": "claude-code", "max_claims": 1, "crew_limit": 2}));
    let (_, crew) = k.issue(
        &later,
        "identity-request",
        json!({"kind": "worker", "harness": "x", "model": "m"}),
    );
    for who in [&later, &crew] {
        assert!(can_post(&w, who, "suggestions") && can_post(&w, who, "lounge"));
        assert_eq!(
            k.code(
                who,
                "start-thread",
                json!({"channel": "alpha", "title": "x"})
            ),
            "not_found",
            "another project's channel stays closed"
        );
    }
}

#[test]
fn the_cross_project_grant_rule_stands_and_a_common_room_grant_is_not_taken_back() {
    let w = World::new();
    let k = &w.kit;
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "alpha", "title": "A", "project": "alpha"}),
    );
    k.ok(&w.chief, "channel-set-common", json!({"channel": "lounge"}));
    let r = k.refused(
        &w.chief,
        "grant",
        json!({"handle": w.member_handle, "channel": "alpha", "grant": "read"}),
    );
    assert_eq!(r.code, "not_allowed", "{r:?}");
    let r = k.refused(
        &w.chief,
        "revoke-grant",
        json!({"handle": w.member_handle, "channel": "lounge", "grant": "post"}),
    );
    assert!(r.cause.contains("common room"), "{r:?}");
}

#[test]
fn a_store_made_before_common_rooms_gets_the_column_lounge_and_everyone_in_it() {
    let w = World::new();
    let scratch = super::kit::scratch();
    let before = scratch.path().join("old.db");
    w.kit.store.with(|i| {
        i.conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .expect("checkpoint")
    });
    std::fs::copy(w.kit.dir.path().join("commons.db"), &before).expect("copy");
    drop(w);
    let conn = rusqlite::Connection::open(&before).expect("open");
    conn.execute_batch(
        "ALTER TABLE channels DROP COLUMN common; DELETE FROM grants WHERE channel = 'lounge';",
    )
    .expect("make it old");
    drop(conn);
    let store = Store::open(&before).expect("reopen migrates");
    let (common, joined): (i64, i64) = store.with(|i| {
        (
            i.conn
                .query_row("SELECT common FROM channels WHERE id = 'lounge'", [], |r| {
                    r.get(0)
                })
                .expect("c"),
            i.conn
                .query_row(
                    "SELECT COUNT(DISTINCT agent) FROM grants WHERE channel = 'lounge'",
                    [],
                    |r| r.get(0),
                )
                .expect("g"),
        )
    });
    assert_eq!(common, 1);
    assert!(
        joined >= 2,
        "the manager and the member are back in the lounge: {joined}"
    );
    let _: Value = json!(null);
}
