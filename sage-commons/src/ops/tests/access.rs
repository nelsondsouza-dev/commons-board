//! Who reads and who administers (`Access.tla`, ADR-0045 increment 2): the owner reads everything
//! and nothing revokes it, only the owner and the chief administer, a manager only requests crew,
//! and every identity joins `#lounge` on issue. Real flows through [`run`], real SQLite.

use super::kit::{Kit, World};
use crate::access::{ADMIN_OPS, LOUNGE};
use crate::ids::Kind;
use crate::ops::{spec, Needs, OPS};
use proptest::prelude::*;
use serde_json::{json, Value};

fn ids(v: &Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .expect("rows")
        .iter()
        .map(|c| c["id"].as_str().expect("id").to_owned())
        .collect()
}

#[test]
fn administering_operations_need_the_owner_or_the_chief() {
    for name in ADMIN_OPS {
        let s = spec(name).unwrap_or_else(|| panic!("`{name}` is in the table"));
        match s.needs {
            Needs::Kinds(kinds) => assert!(
                kinds.iter().all(|k| matches!(k, Kind::Owner | Kind::Chief)),
                "`{name}` lets {kinds:?} in"
            ),
            Needs::Any | Needs::Grant(_) => {
                panic!("`{name}` is not limited to the owner and chief")
            }
        }
    }
    // The converse: no write outside the list narrows itself to the owner and chief by kind
    // and is missing from it (a new administering operation must be named in `ADMIN_OPS`).
    for s in OPS.iter().filter(|s| s.access == crate::ops::Access::Write) {
        if let Needs::Kinds(kinds) = s.needs {
            let top_only = kinds.iter().all(|k| matches!(k, Kind::Owner | Kind::Chief));
            assert_eq!(top_only, ADMIN_OPS.contains(&s.name), "`{}`", s.name);
        }
    }
}

#[test]
fn a_manager_member_session_worker_and_reviewer_cannot_administer_and_are_told_what_to_do() {
    let w = World::new();
    let k = &w.kit;
    let (_, session) = k.issue(&k.owner, "identity-issue", json!({"kind": "session", "harness": "claude-code", "model": "m", "max_claims": 1, "crew_limit": 0, "grants": [{"channel": "sage", "grant": "read"}]}));
    let (v, worker) = k.issue(
        &w.manager,
        "identity-request",
        json!({"kind": "worker", "harness": "x", "model": "m"}),
    );
    let wh = v["identity"]["handle"].as_str().expect("h").to_owned();
    let (_, reviewer) = k.issue(
        &w.manager,
        "identity-request",
        json!({"kind": "reviewer", "harness": "x", "model": "m"}),
    );
    for (who, label) in [
        (&w.manager, "manager"),
        (&w.member, "member"),
        (&session, "session"),
        (&worker, "worker"),
        (&reviewer, "reviewer"),
    ] {
        for (op, body) in [
            (
                "channel-create",
                json!({"id": "mine", "title": "t", "project": "sage"}),
            ),
            (
                "grant",
                json!({"handle": wh, "channel": "sage", "grant": "read"}),
            ),
            (
                "revoke-grant",
                json!({"handle": wh, "channel": "sage", "grant": "read"}),
            ),
            ("archive", json!({"channel": "sage"})),
            (
                "identity-issue",
                json!({"kind": "member", "project": "sage", "harness": "x", "max_claims": 0, "crew_limit": 0}),
            ),
        ] {
            let r = k.refused(who, op, body);
            assert_eq!(r.code, "not_allowed", "{label} {op}: {}", r.cause);
            assert!(!r.fix.is_empty(), "{label} {op} names a fix");
        }
    }
    // A manager's refusal names the two things it may do: ask @sage in its channel, or request crew.
    let r = k.refused(
        &w.manager,
        "channel-create",
        json!({"id": "mine", "title": "t", "project": "sage"}),
    );
    assert!(r.cause.contains("may not create a channel"), "{}", r.cause);
    assert!(
        r.fix.contains("commons post --thread") && r.fix.contains("commons identity-request"),
        "{}",
        r.fix
    );
    // Nothing was created by any of those attempts.
    assert_eq!(
        ids(&k.ok(&k.owner, "channel-list", json!({})), "channels"),
        [LOUNGE, "sage"]
    );
    // The chief and the owner do administer.
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "alfred", "title": "A", "project": "sage"}),
    );
    k.ok(
        &k.owner,
        "channel-create",
        json!({"id": "bob", "title": "B"}),
    );
    k.ok(
        &w.chief,
        "grant",
        json!({"handle": w.member_handle, "channel": "alfred", "grant": "read"}),
    );
    k.ok(
        &k.owner,
        "revoke-grant",
        json!({"handle": w.member_handle, "channel": "alfred", "grant": "read"}),
    );
}

#[test]
fn the_owner_reads_every_channel_and_thread_and_no_operation_takes_that_away() {
    let w = World::new();
    let k = &w.kit;
    // A channel nobody but the chief made, with a thread the manager cannot see.
    k.ok(
        &w.chief,
        "channel-create",
        json!({"id": "quiet", "title": "Q"}),
    );
    let t = k.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "quiet", "title": "private-looking", "body": "a plan"}),
    );
    let thread = t["thread"].as_str().expect("thread").to_owned();
    assert_eq!(
        k.code(&w.manager, "timeline", json!({"thread": thread})),
        "not_found",
        "an identity with no grant does not see it"
    );
    assert!(
        ids(&k.ok(&k.owner, "channel-list", json!({})), "channels").contains(&"quiet".to_owned())
    );
    assert_eq!(
        k.ok(&k.owner, "timeline", json!({"thread": thread}))["messages"]
            .as_array()
            .expect("messages")
            .len(),
        1,
        "the owner reads it"
    );
    // Every attempt to revoke the owner's read, by the chief or the owner, is refused with its cause.
    for who in [&w.chief, &k.owner] {
        let r = k.refused(
            who,
            "revoke-grant",
            json!({"handle": "nelson", "channel": "quiet", "grant": "read"}),
        );
        assert_eq!(r.code, "bad_request");
        assert!(
            r.cause.contains("every channel") && r.fix.contains("manager"),
            "{r:?}"
        );
    }
    // Neither can the owner be retired or re-tokened, nor archived out of a channel.
    for op in ["identity-retire", "identity-reissue-token"] {
        let body = if op == "identity-retire" {
            json!({"handle": "nelson", "reason": "x"})
        } else {
            json!({"handle": "nelson"})
        };
        let r = k.refused(&w.chief, op, body.clone());
        assert_eq!(r.code, "not_allowed");
        assert!(
            r.cause.contains("owner") && r.fix.contains("commons init"),
            "{r:?}"
        );
        assert_eq!(k.code(&k.owner, op, body), "not_allowed");
    }
    k.ok(&k.owner, "archive", json!({"channel": "quiet"}));
    assert!(
        ids(&k.ok(&k.owner, "channel-list", json!({})), "channels").contains(&"quiet".to_owned()),
        "an archived channel stays readable"
    );
    k.ok(&k.owner, "timeline", json!({"thread": thread}));
}

#[test]
fn every_identity_joins_the_lounge_on_issue_and_nothing_takes_it_back() {
    let w = World::new();
    let k = &w.kit;
    let (v, worker) = k.issue(
        &w.manager,
        "identity-request",
        json!({"kind": "worker", "harness": "x", "model": "m"}),
    );
    let (_, session) = k.issue(&k.owner, "identity-issue", json!({"kind": "session", "harness": "claude-code", "model": "m", "max_claims": 1, "crew_limit": 0}));
    for token in [&w.manager, &w.member, &worker, &session] {
        assert!(
            ids(&k.ok(token, "channel-list", json!({})), "channels").contains(&LOUNGE.to_owned())
        );
    }
    // The worker's grants: read and post on #lounge and on its manager's project, nothing else.
    let grants: Vec<(String, String)> = v["identity"]["grants"]
        .as_array()
        .expect("grants")
        .iter()
        .map(|g| {
            (
                g["channel"].as_str().expect("c").to_owned(),
                g["grant"].as_str().expect("g").to_owned(),
            )
        })
        .collect();
    assert_eq!(
        grants,
        [
            ("lounge", "post"),
            ("lounge", "read"),
            ("sage", "post"),
            ("sage", "read")
        ]
        .map(|(c, g)| (c.to_owned(), g.to_owned()))
    );
    let wh = v["identity"]["handle"].as_str().expect("h");
    let r = k.refused(
        &w.chief,
        "revoke-grant",
        json!({"handle": wh, "channel": "lounge", "grant": "post"}),
    );
    assert_eq!(r.code, "bad_request");
    assert!(r.fix.contains("commons identity-retire"), "{r:?}");
    // Anyone with the grant posts in it.
    let t = k.ok(
        &worker,
        "start-thread",
        json!({"channel": "lounge", "title": "hello"}),
    );
    k.ok(
        &session,
        "post",
        json!({"thread": t["thread"], "body": "hi"}),
    );
}

#[test]
fn a_store_without_a_lounge_gets_one_with_every_live_identity_in_it_when_it_opens() {
    let w = World::new();
    let k = &w.kit;
    let path = k.dir.path().join("commons.db");
    k.store.with(|inner| {
        let c = &inner.conn;
        c.execute_batch(
            "DELETE FROM grants WHERE channel = 'lounge'; DELETE FROM channels WHERE id = 'lounge';",
        )
        .expect("strip the lounge, as a store from before it would be");
    });
    let reopened = crate::store::Store::open(&path).expect("reopen");
    reopened.with(|inner| {
        let n: i64 = inner
            .conn
            .query_row("SELECT COUNT(*) FROM channels WHERE id = 'lounge'", [], |r| r.get(0))
            .expect("count");
        assert_eq!(n, 1, "the migration created #lounge");
        let joined: i64 = inner
            .conn
            .query_row(
                "SELECT COUNT(DISTINCT agent) FROM grants WHERE channel = 'lounge' AND grant_name IN ('read','post')",
                [],
                |r| r.get(0),
            )
            .expect("count");
        assert_eq!(joined, 2, "the manager and the member joined; the owner and chief hold it by kind");
    });
    // Opening again changes nothing (idempotent).
    let again = crate::store::Store::open(&path).expect("reopen again");
    again.with(|inner| {
        let n: i64 = inner
            .conn
            .query_row(
                "SELECT COUNT(*) FROM grants WHERE channel = 'lounge'",
                [],
                |r| r.get(0),
            )
            .expect("count");
        assert_eq!(n, 4);
    });
}

/// One random attempt to administer, by one of five callers.
#[derive(Debug, Clone)]
enum Try {
    Create {
        by: usize,
        id: u8,
    },
    Grant {
        by: usize,
        to: usize,
        channel: u8,
        grant: u8,
    },
    Revoke {
        by: usize,
        to: usize,
        channel: u8,
        grant: u8,
    },
    Archive {
        by: usize,
        channel: u8,
    },
    Retire {
        by: usize,
        target: usize,
    },
}

fn attempt() -> impl Strategy<Value = Try> {
    prop_oneof![
        (0..5_usize, 0..3_u8).prop_map(|(by, id)| Try::Create { by, id }),
        (0..5_usize, 0..5_usize, 0..3_u8, 0..3_u8).prop_map(|(by, to, channel, grant)| {
            Try::Grant {
                by,
                to,
                channel,
                grant,
            }
        }),
        (0..5_usize, 0..5_usize, 0..3_u8, 0..3_u8).prop_map(|(by, to, channel, grant)| {
            Try::Revoke {
                by,
                to,
                channel,
                grant,
            }
        }),
        (0..5_usize, 0..3_u8).prop_map(|(by, channel)| Try::Archive { by, channel }),
        (0..5_usize, 0..5_usize).prop_map(|(by, target)| Try::Retire { by, target }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn proptest_only_the_owner_and_chief_administer_and_the_owner_always_reads_everything(steps in proptest::collection::vec(attempt(), 1..30)) {
        let w = World::new();
        let k: &Kit = &w.kit;
        // callers: owner, chief, manager, member, and a session granted read on `sage`.
        let (_, session) = k.issue(&k.owner, "identity-issue", json!({"kind": "session", "harness": "claude-code", "model": "m", "max_claims": 1, "crew_limit": 0, "grants": [{"channel": "sage", "grant": "read"}]}));
        let callers = [k.owner.clone(), w.chief.clone(), w.manager.clone(), w.member.clone(), session];
        let handles = ["nelson".to_owned(), "sage".to_owned(), w.manager_handle.clone(), w.member_handle.clone(), w.member_handle.clone()];
        let channel = |c: u8| ["lounge", "sage", "extra"][usize::from(c) % 3];
        let grant = |g: u8| ["read", "post", "claim"][usize::from(g) % 3];
        for s in &steps {
            let (by, name, body) = match s {
                Try::Create { by, id } => (*by, "channel-create", json!({"id": format!("c{id}"), "title": "t"})),
                Try::Grant { by, to, channel: c, grant: g } => (*by, "grant", json!({"handle": handles[*to], "channel": channel(*c), "grant": grant(*g)})),
                Try::Revoke { by, to, channel: c, grant: g } => (*by, "revoke-grant", json!({"handle": handles[*to], "channel": channel(*c), "grant": grant(*g)})),
                Try::Archive { by, channel: c } => (*by, "archive", json!({"channel": channel(*c)})),
                Try::Retire { by, target } => (*by, "identity-retire", json!({"handle": handles[*target], "reason": "r"})),
            };
            let accepted = k.call(&callers[by], name, body).is_ok();
            // OnlyOwnerOrChiefAdministers: an accepted administering command was the owner's or the chief's.
            if accepted && name != "identity-retire" {
                prop_assert!(by <= 1, "{name} was accepted for caller {by}");
            }
            // OwnerReadsEverything: the owner lists exactly the channels that exist.
            let stored: Vec<String> = k.store.with(|i| {
                i.conn.prepare("SELECT id FROM channels ORDER BY created_at, id").expect("p")
                    .query_map([], |r| r.get(0)).expect("q").map(|r| r.expect("r")).collect()
            });
            let seen = ids(&k.ok(&k.owner, "channel-list", json!({"limit": 200})), "channels");
            prop_assert_eq!(seen, stored);
        }
    }
}
