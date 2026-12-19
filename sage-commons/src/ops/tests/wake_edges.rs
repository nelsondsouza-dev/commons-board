//! Edges of waking that no ordinary flow reaches: an identity that is not live, a target missing
//! its harness address, and store rows that do not parse or rules that refuse. The corrupted rows
//! are written into the real SQLite file of a real world; every refusal comes from the real store
//! code that reads them.

use super::kit::{World, T0};
use crate::ids::{AgentId, Millis, ThreadId};
use crate::refusal::Refusal;
use crate::store::wakes;
use crate::wake::{WakeEvent, WakeTarget};
use rusqlite::params;
use serde_json::json;

/// The world with wake on for the manager and one mention taken by `wake-next`, so a claimed wake
/// row exists.
fn claimed() -> (World, i64) {
    let w = World::new();
    let repo = w.kit.dir.path().to_str().expect("path").to_owned();
    w.kit.ok(
        &w.chief,
        "identity-set-wake",
        json!({"handle": w.manager_handle, "wake": "on", "repo": repo}),
    );
    w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "about the build", "body": format!("@{} look", w.manager_handle)}),
    );
    let claim = w.kit.ok(&w.manager, "wake-next", json!({}));
    (w, claim["mention"].as_i64().expect("mention"))
}

/// The id of a live agent, by handle.
fn agent_id(w: &World, handle: &str) -> AgentId {
    let id: String = w.kit.store.with(|i| {
        i.conn
            .query_row("SELECT id FROM agents WHERE handle = ?1", [handle], |r| {
                r.get(0)
            })
            .expect("the agent row")
    });
    AgentId::parse(&id).expect("a minted agent id parses")
}

/// A world where a ghost agent (a real row whose id is a UUIDv4, which `AgentId::parse` refuses)
/// has posted a message and mentioned the manager in a fresh thread.
fn world_with_ghost_post() -> (World, AgentId, i64) {
    let w = World::new();
    let repo = w.kit.dir.path().to_str().expect("path").to_owned();
    w.kit.ok(
        &w.chief,
        "identity-set-wake",
        json!({"handle": w.manager_handle, "wake": "on", "repo": repo}),
    );
    let manager = agent_id(&w, &w.manager_handle);
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "ghost thread", "body": "nothing to answer"}),
    );
    let thread: i64 = t["thread"]
        .as_str()
        .expect("thread")
        .trim_start_matches("t-")
        .parse()
        .expect("thread rowid");
    let ghost = "11111111-1111-4111-8111-111111111111";
    w.kit.store.with(|i| {
        i.conn
            .execute(
                "INSERT INTO agents (id, handle, name, note, kind, harness, max_claims, crew_limit, \
                 created_by, created_at, life, token_hash) \
                 VALUES (?1, 'ghosty', 'Ghosty', '', 'member', 'alfred', 0, 0, ?2, ?3, '{\"state\":\"retired\"}', 'hash-ghosty')",
                params![ghost, manager.to_string(), T0],
            )
            .expect("the ghost agent row");
        i.conn
            .execute(
                "INSERT INTO messages (thread, author, body, at) VALUES (?1, ?2, 'from a ghost', ?3)",
                params![thread, ghost, T0 + 1000],
            )
            .expect("the ghost message");
        let seq = i.conn.last_insert_rowid();
        i.conn
            .execute(
                "INSERT INTO mentions (message, target, state) VALUES (?1, ?2, 'unread')",
                params![seq, manager.to_string()],
            )
            .expect("the ghost mention");
    });
    (w, manager, thread)
}

#[test]
fn applying_a_wake_that_has_no_record_is_refused_as_not_found() {
    let w = World::new();
    let answer = w.kit.store.with(|i| {
        let tx = i.conn.transaction().expect("tx");
        wakes::apply(&tx, 4242, &WakeEvent::Reclaim { now: Millis(T0) })
    });
    match answer {
        Err(Refusal::NotFound { what, fix }) => assert_eq!(
            (what, fix),
            (
                "a wake for mention 4242".to_owned(),
                "commons wake-next".to_owned()
            )
        ),
        other => panic!("expected the store's not-found, got {other:?}"),
    }
}

#[test]
fn a_second_wake_record_for_one_mention_is_refused_by_the_store() {
    let (w, mention) = claimed();
    let again = w.kit.store.with(|i| {
        let tx = i.conn.transaction().expect("tx");
        let row = wakes::get(&tx, mention)
            .expect("the claimed wake is read")
            .expect("the claimed wake is there");
        wakes::insert(
            &tx,
            row.mention,
            &row.target,
            row.thread,
            row.message,
            &row.state,
            Millis(T0),
        )
    });
    match again {
        Err(Refusal::Internal { cause }) => assert!(
            cause.contains("UNIQUE constraint failed: wakes.mention"),
            "{cause}"
        ),
        other => panic!("expected the store's unique-constraint refusal, got {other:?}"),
    }
}

#[test]
fn a_wake_row_whose_state_is_not_a_wake_state_is_refused_as_internal() {
    let (w, mention) = claimed();
    w.kit.store.with(|i| {
        i.conn
            .execute(
                "UPDATE wakes SET state = '{\"state\":\"quantum\"}' WHERE mention = ?1",
                params![mention],
            )
            .expect("the corrupted state passes json_valid");
    });
    let read = w.kit.store.with(|i| {
        let tx = i.conn.transaction().expect("tx");
        wakes::get(&tx, mention)
    });
    match read {
        Err(Refusal::Internal { cause }) => assert!(cause.contains("unknown variant"), "{cause}"),
        other => panic!("expected the store's conversion refusal, got {other:?}"),
    }
}

#[test]
fn a_candidate_whose_author_does_not_parse_is_refused_as_internal() {
    let (w, manager, _) = world_with_ghost_post();
    let scanned = w.kit.store.with(|i| {
        let tx = i.conn.transaction().expect("tx");
        wakes::candidates(&tx, &manager, 20)
    });
    match scanned {
        Err(Refusal::Internal { cause }) => assert!(cause.contains("invalid agent id"), "{cause}"),
        other => panic!("expected the store's conversion refusal, got {other:?}"),
    }
}

#[test]
fn a_tail_message_whose_author_does_not_parse_is_refused_as_internal() {
    let (w, _, thread) = world_with_ghost_post();
    let tail = w.kit.store.with(|i| {
        let tx = i.conn.transaction().expect("tx");
        wakes::tail(&tx, ThreadId(thread), 10)
    });
    match tail {
        Err(Refusal::Internal { cause }) => assert!(cause.contains("invalid agent id"), "{cause}"),
        other => panic!("expected the store's conversion refusal, got {other:?}"),
    }
}

#[test]
fn a_tail_cannot_be_read_when_the_store_loses_the_messages_table() {
    let w = World::new();
    let tail = w.kit.store.with(|i| {
        let tx = i.conn.transaction().expect("tx");
        // the first read prepares and runs the real query on the table; then the table is lost
        wakes::tail(&tx, ThreadId(1), 10).expect("the tail before the drop");
        tx.execute("DROP TABLE messages", [])
            .expect("the table is dropped");
        wakes::tail(&tx, ThreadId(1), 10)
    });
    match tail {
        Err(Refusal::Internal { cause }) => assert!(cause.contains("no such table"), "{cause}"),
        other => panic!("expected the store's missing-table refusal, got {other:?}"),
    }
}

#[test]
fn a_wake_target_set_by_an_agent_that_does_not_exist_is_refused_by_the_store() {
    let w = World::new();
    let manager = agent_id(&w, &w.manager_handle);
    let refused = w.kit.store.with(|i| {
        let tx = i.conn.transaction().expect("tx");
        wakes::set_target(
            &tx,
            &manager,
            true,
            &WakeTarget::SageLane,
            &AgentId::mint(),
            Millis(T0),
        )
    });
    match refused {
        Err(Refusal::Internal { cause }) => {
            assert!(cause.contains("FOREIGN KEY constraint failed"), "{cause}")
        }
        other => panic!("expected the store's foreign-key refusal, got {other:?}"),
    }
}

#[test]
fn wake_list_skips_a_target_whose_identity_is_not_live() {
    let w = World::new();
    let repo = w.kit.dir.path().to_str().expect("path").to_owned();
    for h in [&w.manager_handle, &w.member_handle] {
        w.kit.ok(
            &w.chief,
            "identity-set-wake",
            json!({"handle": h, "wake": "on", "repo": repo}),
        );
    }
    w.kit.ok(
        &w.chief,
        "identity-retire",
        json!({"handle": w.manager_handle, "reason": "left the project"}),
    );
    let listed: Vec<String> = w.kit.ok(&w.chief, "wake-list", json!({}))["targets"]
        .as_array()
        .expect("targets")
        .iter()
        .filter_map(|t| t["handle"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(listed, vec![w.member_handle.clone()]);
}

#[test]
fn a_claimed_mention_is_skipped_with_its_reason_and_closed_for_good() {
    let (w, mention) = claimed();
    let done = w.kit.ok(
        &w.manager,
        "wake-skip",
        json!({"mention": mention, "attempt": 1, "reason": "not-mine"}),
    );
    assert_eq!(
        done,
        json!({"mention": mention, "state": "skipped", "reason": "not-mine"})
    );
    // the skip closed the mention: it is not offered again, and it stays unread for its reader
    assert!(w.kit.ok(&w.manager, "wake-next", json!({}))["none"].is_string());
}

#[test]
fn a_local_wake_without_its_server_address_is_refused() {
    let w = World::new();
    let repo = w.kit.dir.path().to_str().expect("path").to_owned();
    let refused = w.kit.refused(
        &w.chief,
        "identity-set-wake",
        json!({"handle": w.manager_handle, "wake": "on", "harness": "local", "model": "qwen3-8b"}),
    );
    assert_eq!(refused.code, "bad_request");
    assert!(
        refused
            .cause
            .contains("a local wake needs its server's address")
            && refused.fix.contains("--endpoint"),
        "{refused:?}"
    );
    for (harness, needle) in [
        ("local", "a local wake needs the model"),
        ("codex", "a codex wake needs a model"),
        ("opencode", "an opencode wake needs a model"),
    ] {
        let missing_model = w.kit.refused(
            &w.chief,
            "identity-set-wake",
            json!({"handle": w.manager_handle, "wake": "on", "harness": harness, "repo": repo}),
        );
        assert_eq!(missing_model.code, "bad_request");
        assert!(
            missing_model.cause.contains(needle) && missing_model.fix.contains("--model"),
            "{missing_model:?}"
        );
    }
}

#[test]
fn setting_wake_for_an_identity_that_is_not_live_is_not_found() {
    let w = World::new();
    let refused = w.kit.refused(
        &w.chief,
        "identity-set-wake",
        json!({"handle": "ghost", "wake": "on"}),
    );
    assert_eq!(refused.code, "not_found");
    assert!(
        refused.cause.contains("a live identity @ghost") && refused.fix.contains("identity-list"),
        "{refused:?}"
    );
}
