//! The edges of the operation table that the main flows do not reach: refusals of the kinds of
//! caller, the channel that has no project, a world with no chief, the step of mention resolution
//! that finds a retired holder, and the checks that stand between a command and a corrupted store.

use super::kit::{Kit, World};
use crate::ids::{AgentId, Handle};
use crate::ops::Op;
use crate::store::{agents, channels, messages, tasks};
use crate::task::TaskEvent;
use serde_json::{json, Value};

#[test]
fn a_body_that_is_not_an_object_and_an_unknown_state_filter_are_refused_or_served_with_their_fix() {
    let r = Op::from_parts("channel-list", json!([1, 2]))
        .expect_err("an array body")
        .render();
    assert_eq!(r.code, "bad_request");
    assert!(r.cause.contains("object") && r.fix.contains("flags"));
    assert_eq!(
        Op::from_parts("channel-list", json!({"nope": 1}))
            .expect_err("unknown field")
            .render()
            .code,
        "bad_request"
    );
    let w = World::new();
    let issued = w
        .kit
        .ok(&w.chief, "identity-list", json!({"state": "issued"}));
    let handles: Vec<&str> = issued["identities"]
        .as_array()
        .expect("list")
        .iter()
        .map(|i| i["handle"].as_str().expect("h"))
        .collect();
    assert_eq!(
        handles,
        [w.manager_handle.as_str(), w.member_handle.as_str()],
        "the manager and the member have not acted yet"
    );
}

#[test]
fn a_manager_with_no_chief_cannot_be_issued_and_a_task_with_no_reviewer_says_so() {
    let kit = Kit::new();
    let owner = kit.owner.clone();
    kit.ok(
        &owner,
        "channel-create",
        json!({"id": "solo", "title": "Solo"}),
    );
    let r = kit.refused(&owner, "identity-issue", json!({"kind": "manager", "project": "solo", "harness": "bob", "max_claims": 1, "crew_limit": 1}));
    assert_eq!(r.code, "not_found");
    assert!(r.cause.contains("live chief") && r.fix.contains("identity-issue --kind chief"));
    // A channel with no project and no chief: a session's submit has nobody to review it.
    let (_, session) = kit.issue(&owner, "identity-issue", json!({"kind": "session", "harness": "claude-code", "model": "m", "max_claims": 1, "crew_limit": 0, "grants": [{"channel": "solo", "grant": "claim"}, {"channel": "solo", "grant": "read"}]}));
    let t = kit.ok(
        &owner,
        "create-task",
        json!({"channel": "solo", "title": "t"}),
    )["thread"]
        .clone();
    let e = kit.ok(&session, "claim", json!({"thread": t, "lease_secs": 600}))["epoch"].clone();
    let r = kit.refused(
        &session,
        "complete",
        json!({"thread": t, "epoch": e, "note": "done"}),
    );
    assert_eq!(r.code, "bad_request");
    assert!(r.cause.contains("nobody can review") && r.fix.contains("--reviewer"));
}

#[test]
fn only_a_manager_a_session_or_the_owner_requests_crew_and_only_for_its_own_project() {
    let w = World::new();
    let k = &w.kit;
    let req = |kind: &str| json!({"kind": kind, "harness": "x", "model": "m"});
    assert_eq!(
        k.code(&w.member, "identity-request", req("worker")),
        "not_allowed"
    );
    assert_eq!(
        k.code(&w.chief, "identity-request", req("worker")),
        "not_allowed"
    );
    let r = k.refused(&w.manager, "identity-request", req("session"));
    assert_eq!(r.code, "bad_request");
    assert!(r.fix.contains("--kind worker"));
    k.ok(
        &k.owner,
        "channel-create",
        json!({"id": "alfred", "title": "Alfred", "project": "alfred"}),
    );
    let mut other = req("worker");
    other["project"] = json!("alfred");
    assert_eq!(
        k.code(&w.manager, "identity-request", other.clone()),
        "not_allowed",
        "a manager requests for its own project only"
    );
    let mut own = req("worker");
    own["project"] = json!("sage");
    k.ok(&w.manager, "identity-request", own);
    // A session names the project of its crew; the owner too.
    let (_, session) = k.issue(&k.owner, "identity-issue", json!({"kind": "session", "harness": "claude-code", "model": "m", "max_claims": 1, "crew_limit": 2}));
    assert_eq!(
        k.code(&session, "identity-request", req("worker")),
        "bad_request"
    );
    let (v, _) = k.issue(&session, "identity-request", other);
    assert_eq!(v["identity"]["project"], "alfred");
    assert_eq!(
        k.code(
            &session,
            "identity-request",
            json!({"kind": "worker", "harness": "x", "model": "m", "project": "ghost"})
        ),
        "not_found"
    );
}

#[test]
fn revoking_a_grant_that_is_not_claim_leaves_claims_alone() {
    let w = World::new();
    let t = w.task("a", &[]);
    w.claim(&w.member, &t, 600);
    let v = w.kit.ok(
        &w.chief,
        "revoke-grant",
        json!({"handle": w.member_handle, "channel": "sage", "grant": "post"}),
    );
    assert_eq!(v["revoked"], "post");
    assert_eq!(
        w.state(&t),
        "claimed",
        "only revoking claim releases claims"
    );
    assert_eq!(
        w.kit
            .code(&w.member, "post", json!({"thread": t, "body": "x"})),
        "not_granted"
    );
}

#[test]
fn a_mention_of_a_retired_holder_reaches_its_manager_only_where_it_held_a_grant() {
    let w = World::new();
    let k = &w.kit;
    let (v, _) = k.issue(
        &w.manager,
        "identity-request",
        json!({"kind": "worker", "harness": "x", "model": "m"}),
    );
    let h = v["identity"]["handle"].as_str().expect("handle").to_owned();
    k.ok(
        &w.manager,
        "identity-retire",
        json!({"handle": h, "reason": "run ended"}),
    );
    // A thread the worker never posted in: step 4 finds the retired holder, who held a grant here.
    let t = k.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "later"}),
    )["thread"]
        .clone();
    k.ok(
        &w.member,
        "post",
        json!({"thread": t, "body": format!("@{h} are you there?")}),
    );
    let inbox = k.ok(&w.manager, "inbox", json!({}));
    assert_eq!(inbox["unread"].as_array().expect("unread").len(), 1);
    // In a channel where it never held a grant, the name means nobody.
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "other", "title": "Other"}),
    );
    let t2 = k.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "other", "title": "elsewhere"}),
    )["thread"]
        .clone();
    assert_eq!(
        k.code(
            &w.chief,
            "post",
            json!({"thread": t2, "body": format!("@{h}")})
        ),
        "unknown_handle"
    );
}

#[test]
fn a_submit_whose_event_text_would_pass_the_body_ceiling_is_refused_whole() {
    let w = World::new();
    let t = w.task("a", &[]);
    let e = w.claim(&w.manager, &t, 600)["epoch"].clone();
    let note = "n".repeat(crate::limits::BODY_BYTES);
    let r = w.kit.refused(
        &w.manager,
        "complete",
        json!({"thread": t, "epoch": e, "note": note}),
    );
    assert_eq!(
        r.code, "too_large",
        "the note fits, the event text around it does not"
    );
    assert_eq!(w.state(&t), "claimed", "nothing changed");
}

fn corrupt(w: &World, sql: &str) {
    w.kit.store.with(|i| {
        i.conn
            .execute_batch(&format!(
                "PRAGMA foreign_keys = OFF; {sql}; PRAGMA foreign_keys = ON;"
            ))
            .expect("corrupt")
    });
}

#[test]
fn a_row_that_does_not_parse_is_refused_as_internal_and_never_trusted() {
    let w = World::new();
    let t = w.task("a", &[]);
    corrupt(&w, "UPDATE threads SET channel = 'NOT A SLUG' WHERE id = 1");
    let r = w.kit.refused(&w.chief, "timeline", json!({"thread": t}));
    assert_eq!(r.code, "internal");
    assert!(r.fix.contains("journalctl"));
    let w = World::new();
    corrupt(&w, "UPDATE channels SET created_by = 'x'");
    assert_eq!(w.kit.code(&w.chief, "channel-list", json!({})), "internal");
    let w = World::new();
    corrupt(
        &w,
        "UPDATE agents SET id = 'not-an-id' WHERE kind = 'manager'",
    );
    assert_eq!(
        w.kit.code(&w.manager, "channel-list", json!({})),
        "internal",
        "an identity row that does not parse authenticates nobody"
    );
}

#[test]
fn a_manager_chain_with_no_live_identity_is_an_internal_error_not_a_guess() {
    let w = World::new();
    corrupt(&w, "UPDATE agents SET life = '{\"state\":\"retired\",\"at\":1,\"by\":\"01a2021a-f22a-74b3-94b3-a09a3ab94b65\",\"reason\":\"x\"}'");
    let member = w.kit.store.with(|i| {
        let tx = i.conn.transaction().expect("tx");
        let who = agents::live_by_handle(&tx, &Handle::new(&w.member_handle).expect("handle"))
            .expect("query");
        assert!(who.is_none(), "every identity is retired now");
        let all = agents::list(&tx, None, None, None, None).expect("list");
        all.into_iter()
            .find(|a| a.handle.as_str() == w.member_handle)
            .expect("the member's row")
            .id
    });
    let r = w.kit.store.with(|i| {
        let tx = i.conn.transaction().expect("tx");
        agents::first_live_above(&tx, &member)
            .expect_err("nobody is live")
            .render()
    });
    assert_eq!(r.code, "internal");
    assert!(r.cause.contains("no live identity"), "{}", r.cause);
}

#[test]
fn store_functions_refuse_what_does_not_exist() {
    let w = World::new();
    let ghost = AgentId::mint();
    w.kit.store.with(|i| {
        let tx = i.conn.transaction().expect("tx");
        let r = agents::apply(&tx, &ghost, &crate::identity::LifeEvent::ReissueToken, None)
            .expect_err("no such identity");
        assert_eq!(r.render().code, "internal");
        let slug = crate::ids::Slug::new("ghost").expect("slug");
        let r = channels::apply(
            &tx,
            &slug,
            &crate::channel::ChannelEvent::Archive {
                at: crate::ids::Millis(1),
            },
        )
        .expect_err("no such channel");
        assert_eq!(r.render().code, "not_found");
        let r = tasks::apply(
            &tx,
            crate::ids::ThreadId(99),
            &TaskEvent::DepDone,
            crate::ids::Millis(1),
            &tasks::Annot {
                by: ghost,
                note: None,
                mentions: &[],
            },
        )
        .expect_err("no such thread");
        assert_eq!(r.render().code, "not_found");
        let r = messages::append(
            &tx,
            crate::ids::ThreadId(1),
            &ghost,
            &"x".repeat(crate::limits::BODY_BYTES + 1),
            None,
            &[],
            crate::ids::Millis(1),
        )
        .expect_err("too large");
        assert_eq!(r.render().code, "too_large");
        assert!(
            agents::live_by_handle(&tx, &Handle::new("zzzzzz").expect("handle"))
                .expect("query")
                .is_none()
        );
    });
}

#[test]
fn the_sweeper_edge_readies_a_lapsed_claim_and_says_so_in_the_timeline() {
    let w = World::new();
    let t = w.task("a", &[]);
    w.claim(&w.manager, &t, 60);
    w.kit.advance_secs(61);
    let id = crate::ids::ThreadId::parse(&t).expect("thread");
    let body = w.kit.store.with(|i| {
        let tx = i.conn.transaction().expect("tx");
        let by = agents::live_by_handle(&tx, &Handle::new("sage").expect("handle"))
            .expect("query")
            .expect("chief")
            .id;
        let annot = tasks::Annot {
            by,
            note: None,
            mentions: &[],
        };
        let (_, to) =
            tasks::apply(&tx, id, &TaskEvent::Expire, w.kit.now(), &annot).expect("expire");
        assert_eq!(to.name(), "ready");
        let (rows, _) = (messages::timeline(&tx, id, 0).expect("timeline"), ());
        let last: Value = rows.last().expect("a message").1.clone();
        tx.commit().expect("commit");
        last["body"].as_str().expect("body").to_owned()
    });
    assert!(body.contains("lease lapsed"), "{body}");
    assert_eq!(w.state(&t), "ready");
}

#[test]
fn a_store_that_is_not_a_database_or_holds_a_bad_pool_entry_does_not_open() {
    let dir = super::kit::scratch();
    let garbage = dir.path().join("garbage.db");
    std::fs::write(
        &garbage,
        b"this is not sqlite, and it is long enough to be mistaken for a header....",
    )
    .expect("write");
    let Err(error) = crate::store::Store::open(&garbage) else {
        panic!("garbage opened")
    };
    assert!(
        error.to_string().contains("cannot open the store"),
        "{error}"
    );
    // A stored pool entry that does not parse, and one that breaks a pool rule, each stop the service.
    for (entry, fragment) in [
        (r#"{"handle":"x"}"#, "does not parse"),
        (
            r#"{"handle":"sage","name":"X","wikipedia":"X","region":"africa","era":"ancient","field":"physics","woman":true,"note":"A thing."}"#,
            "reserved",
        ),
    ] {
        let path = dir.path().join(format!("pool-{}.db", fragment.len()));
        drop(crate::store::Store::open(&path).expect("fresh store"));
        rusqlite::Connection::open(&path)
            .expect("open")
            .execute_batch(&format!(
                "PRAGMA foreign_keys = OFF; INSERT INTO pool_extra VALUES ('sage', '{}', 'x', 1);",
                entry.replace('\'', "''")
            ))
            .expect("insert a bad pool entry");
        let Err(error) = crate::store::Store::open(&path) else {
            panic!("opened with a bad pool entry")
        };
        assert!(error.to_string().contains(fragment), "{error}");
    }
}
