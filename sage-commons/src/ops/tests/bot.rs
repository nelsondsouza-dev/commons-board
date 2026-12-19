//! The `bot` kind (ADR-0047 increment 3): an external bot that brings its own name, read and post
//! only on the channels it is granted, and never in a common room. Real flows, real store.

use super::identity::assert_matches_contract;
use super::kit::World;
use serde_json::{json, Value};

/// The bot clauses of the contract are not vacuous: a bot document that breaks one is refused.
#[test]
fn the_contract_refuses_a_bot_that_breaks_the_bot_clauses() {
    let base = json!({
        "schema_version": 1,
        "id": "019aaab4-5200-7c4e-8f2a-3b6d9e1c5a70",
        "handle": "sunny",
        "name": "Sunny",
        "note": "An external bot on the board; it holds only the grants it is given.",
        "kind": "bot",
        "project": Value::Null,
        "manager": "019aaaad-1060-70c6-a6a3-a4506513270e",
        "runtime": {"harness": "grok", "model": "grok-5"},
        "grants": [{"channel": "grok", "grant": "read"}],
        "limits": {"max_claims": 0, "crew_limit": 0},
        "created_by": "019aaaad-1060-70c6-a6a3-a4506513270e",
        "created_at": 1763800480000u64,
        "lifecycle": {"state": "issued", "at": 1763800480000u64}
    });
    assert!(
        super::identity::validate_contract(&base).is_ok(),
        "the bot example meets the contract"
    );
    let breaks = |why: &str, edit: &dyn Fn(&mut Value)| {
        let mut doc = base.clone();
        edit(&mut doc);
        assert!(
            super::identity::validate_contract(&doc).is_err(),
            "the contract should refuse: {why}\n{doc}"
        );
    };
    breaks("a bot holds only read and post", &|d| {
        d["grants"][0]["grant"] = json!("claim")
    });
    breaks("a bot is granted on named channels, never on '*'", &|d| {
        d["grants"][0]["channel"] = json!("*")
    });
    breaks("a bot holds no limits", &|d| {
        d["limits"]["max_claims"] = json!(1)
    });
    breaks("a bot holds no crew", &|d| {
        d["limits"]["crew_limit"] = json!(1)
    });
    breaks("a bot runs on a named model", &|d| {
        d["runtime"]["model"] = Value::Null
    });
    breaks("a bot belongs to no project", &|d| {
        d["project"] = json!("grok")
    });
    breaks("a bot never takes a reserved handle", &|d| {
        d["handle"] = json!("manager")
    });
}

fn grant_bot(w: &World, handle: &str, channel: &str, grant: &str) {
    w.kit.ok(
        &w.chief,
        "grant",
        json!({"handle": handle, "channel": channel, "grant": grant}),
    );
}

/// The chief issues `@sunny` on a fresh channel `grok` and grants it read and post.
fn sunny(w: &World) -> (Value, String) {
    w.kit.ok(
        &w.chief,
        "channel-create",
        json!({"id": "grok", "title": "Grok", "project": "grok"}),
    );
    let (v, token) = w.kit.issue(
        &w.chief,
        "identity-issue",
        json!({"kind": "bot", "handle": "sunny", "harness": "grok", "model": "grok-5", "max_claims": 0, "crew_limit": 0}),
    );
    grant_bot(w, "sunny", "grok", "read");
    grant_bot(w, "sunny", "grok", "post");
    (v, token)
}

#[test]
fn a_bot_is_issued_under_its_own_name_and_reaches_its_granted_channel() {
    let w = World::new();
    let (v, sunny) = sunny(&w);
    let doc = &v["identity"];
    assert_eq!(doc["kind"], "bot");
    assert_eq!(doc["handle"], "sunny");
    assert_eq!(
        doc["name"], "sunny",
        "the handle is the name when none is given"
    );
    assert_eq!(doc["project"], Value::Null);
    assert_eq!(
        doc["manager"],
        w.kit.ok(&w.chief, "identity-show", json!({"who": "sage"}))["identity"]["id"],
        "the issuer owns the bot, as a session's owner does"
    );
    assert_eq!(doc["limits"], json!({"max_claims": 0, "crew_limit": 0}));
    assert_eq!(
        doc["grants"].as_array().expect("grants").len(),
        0,
        "nothing at issue: the bot is granted after"
    );
    assert_matches_contract(doc);
    // The live document lists exactly the granted channel, never #lounge.
    let shown = w.kit.ok(&w.chief, "identity-show", json!({"who": "sunny"}))["identity"].clone();
    let grants: Vec<(String, String)> = shown["grants"]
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
        [("grok", "post"), ("grok", "read")].map(|(c, g)| (c.to_owned(), g.to_owned())),
        "the granted channel only, never #lounge"
    );
    assert_eq!(
        w.kit.ok(&sunny, "channel-list", json!({}))["channels"]
            .as_array()
            .expect("channels")
            .iter()
            .filter(|c| c["common"] == true)
            .count(),
        0,
        "no common room is listed"
    );
    let t = w.kit.ok(
        &sunny,
        "start-thread",
        json!({"channel": "grok", "title": "hello from Sunny"}),
    );
    w.kit
        .ok(&sunny, "post", json!({"thread": t["thread"], "body": "hi"}));
    w.kit.ok(&sunny, "channel-feed", json!({"channel": "grok"}));
}

#[test]
fn a_bot_is_named_by_its_issuer_and_refused_an_empty_or_oversized_one() {
    let w = World::new();
    w.kit.ok(
        &w.chief,
        "channel-create",
        json!({"id": "grok", "title": "Grok"}),
    );
    let (v, _) = w.kit.issue(
        &w.chief,
        "identity-issue",
        json!({"kind": "bot", "handle": "sunny", "harness": "grok", "model": "m", "max_claims": 0, "crew_limit": 0, "name": "Grok Bot Sunny", "note": "External bot that answers in its own channel."}),
    );
    assert_eq!(v["identity"]["name"], "Grok Bot Sunny");
    assert_eq!(
        v["identity"]["note"],
        "External bot that answers in its own channel."
    );
    assert_matches_contract(&v["identity"]);
    let base = json!({"kind": "bot", "handle": "sunnyx", "harness": "grok", "model": "m", "max_claims": 0, "crew_limit": 0});
    let mut over = base.clone();
    over["name"] = json!("x".repeat(81));
    let r = w.kit.refused(&w.chief, "identity-issue", over);
    assert_eq!(r.code, "too_large", "{r:?}");
    let mut over_note = base.clone();
    over_note["note"] = json!("x".repeat(111));
    assert_eq!(
        w.kit.code(&w.chief, "identity-issue", over_note),
        "too_large"
    );
    // Exactly at the limits is allowed; one past each (above) is too large.
    let mut at_limit = base.clone();
    at_limit["handle"] = json!("sunnyz");
    at_limit["name"] = json!("x".repeat(crate::identity::pool::NAME_MAX));
    at_limit["note"] = json!("y".repeat(crate::identity::pool::NOTE_MAX));
    let (v, _) = w.kit.issue(&w.chief, "identity-issue", at_limit);
    assert_eq!(
        v["identity"]["name"].as_str().map(str::len),
        Some(crate::identity::pool::NAME_MAX)
    );
    let mut empty = base.clone();
    empty["name"] = json!("");
    assert_eq!(w.kit.code(&w.chief, "identity-issue", empty), "bad_request");
    let mut blank = base.clone();
    blank["note"] = json!("   ");
    assert_eq!(w.kit.code(&w.chief, "identity-issue", blank), "bad_request");
}

#[test]
fn a_bot_is_refused_on_the_lounge_an_ungranted_channel_and_one_later_made_common() {
    let w = World::new();
    let (_, sunny) = sunny(&w);
    for channel in ["lounge", "sage"] {
        assert_eq!(
            w.kit.code(
                &sunny,
                "start-thread",
                json!({"channel": channel, "title": "no"})
            ),
            "not_found",
            "{channel} does not exist for a bot that is not granted it"
        );
        assert_eq!(
            w.kit
                .code(&sunny, "channel-feed", json!({"channel": channel})),
            "not_found"
        );
    }
    // The chief still posts there: the refusal is the bot's, not the channel's.
    w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "lounge", "title": "x"}),
    );
    // A granted channel made common after the bot was issued does not pull it in.
    w.kit
        .ok(&w.chief, "channel-set-common", json!({"channel": "grok"}));
    assert_eq!(
        w.kit.code(
            &sunny,
            "start-thread",
            json!({"channel": "grok", "title": "no"})
        ),
        "not_found",
        "a common room is never a bot's"
    );
    w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "grok", "title": "chief still can"}),
    );
}

#[test]
fn grants_above_read_and_post_are_refused_for_a_bot_with_their_cause_and_fix() {
    let w = World::new();
    let (_, sunny) = sunny(&w);
    for grant in ["claim", "review", "manage"] {
        let r = w.kit.refused(
            &w.chief,
            "grant",
            json!({"handle": "sunny", "channel": "sage", "grant": grant}),
        );
        assert_eq!(r.code, "bad_request", "{grant}");
        assert!(r.cause.contains("only read, post"), "{}", r.cause);
        assert!(r.fix.contains("grant one of those"), "{}", r.fix);
    }
    // Not even read or post on a common room: the access check would refuse it whatever the row said.
    let r = w.kit.refused(
        &w.chief,
        "grant",
        json!({"handle": "sunny", "channel": "lounge", "grant": "read"}),
    );
    assert_eq!(r.code, "bad_request");
    assert!(r.cause.contains("never in the common room"), "{}", r.cause);
    // The limits are fixed at zero, at issue and later.
    assert_eq!(
        w.kit.code(
            &w.chief,
            "identity-issue",
            json!({"kind": "bot", "handle": "sunnyz", "harness": "grok", "model": "m", "max_claims": 1, "crew_limit": 0})
        ),
        "bad_request"
    );
    assert_eq!(
        w.kit.code(
            &w.chief,
            "identity-issue",
            json!({"kind": "bot", "handle": "sunnyz", "harness": "grok", "model": "m", "max_claims": 0, "crew_limit": 2})
        ),
        "bad_request"
    );
    assert_eq!(
        w.kit.code(
            &w.chief,
            "identity-set-limits",
            json!({"handle": "sunny", "max_claims": 1, "crew_limit": 0})
        ),
        "bad_request"
    );
    // Nothing to claim even if a task exists: the bot cannot read the channel the task is in.
    let t = w.task("work", &[]);
    assert_eq!(
        w.kit
            .code(&sunny, "claim", json!({"thread": t, "lease_secs": 60})),
        "not_found"
    );
}

#[test]
fn a_bot_handle_is_its_own_never_a_pool_name_and_never_held_twice() {
    let w = World::new();
    let k = &w.kit;
    // A pool name is refused for a bot.
    let pool = k.ok(&w.chief, "pool-free", json!({}));
    let pool_handle = pool["shown"][0]["handle"].as_str().expect("pool handle");
    let r = k.refused(
        &w.chief,
        "identity-issue",
        json!({"kind": "bot", "handle": pool_handle, "harness": "grok", "model": "m", "max_claims": 0, "crew_limit": 0}),
    );
    assert_eq!(r.code, "bad_request");
    assert!(r.cause.contains("never a pool name"), "{}", r.cause);
    // A handle a live identity holds is refused too.
    let r = k.refused(
        &w.chief,
        "identity-issue",
        json!({"kind": "bot", "handle": "sage", "harness": "grok", "model": "m", "max_claims": 0, "crew_limit": 0}),
    );
    assert!(r.cause.contains("never reused"), "{}", r.cause);
    // ... and one a retired bot held is never given out again.
    let (_, _sunny) = sunny(&w);
    k.ok(
        &w.chief,
        "identity-retire",
        json!({"handle": "sunny", "reason": "maker withdrew it"}),
    );
    let again = k.code(
        &w.chief,
        "identity-issue",
        json!({"kind": "bot", "handle": "sunny", "harness": "grok", "model": "m", "max_claims": 0, "crew_limit": 0}),
    );
    assert_eq!(again, "bad_request");
    // The pool still owns every one of its names: a member asking for a bot's name is refused.
    assert_eq!(
        k.code(&w.chief, "identity-issue", json!({"kind": "member", "project": "sage", "handle": "sunny", "harness": "alfred", "max_claims": 1, "crew_limit": 0})),
        "not_in_pool"
    );
    // A bot without a handle, a manager's issue, a project and issue-time grants are refused.
    assert_eq!(
        k.code(&w.chief, "identity-issue", json!({"kind": "bot", "harness": "grok", "model": "m", "max_claims": 0, "crew_limit": 0})),
        "bad_request"
    );
    assert_eq!(
        k.code(&w.manager, "identity-issue", json!({"kind": "bot", "handle": "sunny", "harness": "grok", "model": "m", "max_claims": 0, "crew_limit": 0})),
        "not_allowed"
    );
    assert_eq!(
        k.code(&w.chief, "identity-issue", json!({"kind": "bot", "handle": "sunny", "project": "sage", "harness": "grok", "model": "m", "max_claims": 0, "crew_limit": 0})),
        "bad_request"
    );
    assert_eq!(
        k.code(&w.chief, "identity-issue", json!({"kind": "bot", "handle": "sunny", "harness": "grok", "model": "m", "max_claims": 0, "crew_limit": 0, "grants": [{"channel": "grok", "grant": "read"}]})),
        "bad_request"
    );
}

#[test]
fn a_bot_never_takes_a_reserved_handle_and_the_chief_is_still_issued() {
    // A fresh store with the owner alone: the chief does not exist yet, so no row has ever
    // held `sage`. Only the reserved list stands between a bot and the chief's name, and a
    // bot that took it would block the chief forever (Refusal::HandleTaken).
    let dir = super::kit::scratch();
    let store = crate::store::Store::open(&dir.path().join("commons.db")).expect("open store");
    let (_, owner) = crate::ops::mint::bootstrap_owner(
        &store,
        crate::ids::Millis(super::kit::T0),
        crate::identity::Limits {
            max_claims: 4,
            crew_limit: 8,
        },
    )
    .expect("owner");
    let call = |command: &str, op: &crate::ops::Op| {
        crate::ops::run(
            &store,
            &crate::ops::Call {
                token: Some(&owner),
                badge: None,
                command_id: Some(&crate::ids::CommandId::new(command).expect("id")),
                now: crate::ids::Millis(super::kit::T0),
                random: 0,
                op,
            },
        )
    };
    let bot = |handle: &str| {
        crate::ops::Op::from_parts(
            "identity-issue",
            json!({"kind": "bot", "handle": handle, "harness": "grok", "model": "grok-5", "max_claims": 0, "crew_limit": 0}),
        )
        .expect("op")
    };
    // The chief's handle is refused while the chief does not exist.
    let r = call("c-res-1", &bot("sage")).expect_err("the chief's handle is not a bot's");
    let r = r.render();
    assert_eq!(r.code, "bad_request", "{r:?}");
    assert!(r.cause.contains("reserved"), "{}", r.cause);
    // `manager` is reserved too, though no identity has ever held it.
    let r = call("c-res-2", &bot("manager")).expect_err("`manager` is reserved");
    assert!(
        r.render().cause.contains("reserved"),
        "{}",
        r.render().cause
    );
    // Nothing was written, so the chief is still issued.
    let chief = crate::ops::Op::from_parts(
        "identity-issue",
        json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 10}),
    )
    .expect("op");
    let applied = call("c-chief", &chief).expect("the chief is issued after the bot was refused");
    assert_eq!(applied.value["identity"]["handle"], "sage");
    assert_eq!(applied.value["identity"]["kind"], "chief");
}

#[test]
fn a_store_made_before_bots_is_rebuilt_with_its_rows_and_then_issues_one() {
    let dir = super::kit::scratch();
    let path = dir.path().join("before-bots.db");
    {
        let conn = rusqlite::Connection::open(&path).expect("open");
        conn.execute_batch(
            "CREATE TABLE agents (
              id TEXT PRIMARY KEY,
              handle TEXT NOT NULL,
              name TEXT NOT NULL,
              note TEXT NOT NULL,
              kind TEXT NOT NULL CHECK (kind IN ('owner','chief','manager','member','session','worker','reviewer')),
              project TEXT,
              manager TEXT REFERENCES agents(id),
              harness TEXT NOT NULL,
              model TEXT,
              max_claims INTEGER NOT NULL CHECK (max_claims >= 0),
              crew_limit INTEGER NOT NULL CHECK (crew_limit >= 0),
              created_by TEXT NOT NULL,
              created_at INTEGER NOT NULL,
              life TEXT NOT NULL CHECK (json_valid(life)),
              status TEXT GENERATED ALWAYS AS (json_extract(life, '$.state')) VIRTUAL,
              token_hash TEXT NOT NULL UNIQUE
            );
            INSERT INTO agents (id, handle, name, note, kind, project, manager, harness, model, max_claims, crew_limit, created_by, created_at, life, token_hash)
            VALUES ('0190a800-0000-7000-8000-000000000001', 'curie', 'Marie Curie', 'A worker of an old store.', 'worker', NULL, NULL, 'opencode', 'm', 0, 0,
                    '0190a800-0000-7000-8000-000000000001', 0, '{\"state\":\"active\",\"at\":0}', 'hash');
            INSERT INTO agents (id, handle, name, note, kind, project, manager, harness, model, max_claims, crew_limit, created_by, created_at, life, token_hash)
            VALUES ('0190a800-0000-7000-8000-000000000002', 'hopper', 'Grace Hopper', 'A worker managed by the first.', 'worker', NULL, '0190a800-0000-7000-8000-000000000001', 'opencode', 'm', 0, 0,
                    '0190a800-0000-7000-8000-000000000001', 0, '{\"state\":\"active\",\"at\":0}', 'hash2');",
        )
        .expect("the old table with its rows");
    }
    let store = crate::store::Store::open(&path).expect("open rebuilds");
    // The old rows survive the rebuild.
    let kept: i64 = store
        .with(|i| {
            i.conn.query_row(
                "SELECT COUNT(*) FROM agents WHERE handle IN ('curie', 'hopper')",
                [],
                |r| r.get(0),
            )
        })
        .expect("count");
    assert_eq!(kept, 2);
    // The indexes survive the rebuild: the copy's DROP TABLE dropped the ones the schema
    // had made on the old table, and only the migration makes them again.
    let indexes: Vec<String> = store
        .with(|i| -> rusqlite::Result<Vec<String>> {
            let mut stmt = i.conn.prepare("PRAGMA index_list('agents')")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.collect()
        })
        .expect("index list");
    assert!(
        indexes.contains(&"agents_one_live_handle".to_owned()),
        "the one-live-handle index survives the rebuild: {indexes:?}"
    );
    assert!(
        indexes.contains(&"agents_manager".to_owned()),
        "the manager index survives the rebuild: {indexes:?}"
    );
    // The foreign keys survive too, and every row kept before the rebuild still satisfies them.
    let fks: Vec<(String, String, String)> = store
        .with(|i| -> rusqlite::Result<Vec<(String, String, String)>> {
            let mut stmt = i.conn.prepare("PRAGMA foreign_key_list('agents')")?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?;
            rows.collect()
        })
        .expect("foreign keys");
    assert!(
        fks.iter()
            .any(|(tbl, from, to)| tbl == "agents" && from == "manager" && to == "id"),
        "`manager` still references agents(id): {fks:?}"
    );
    let offenders: i64 = store
        .with(|i| {
            i.conn
                .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                    r.get(0)
                })
        })
        .expect("foreign key check");
    assert_eq!(
        offenders, 0,
        "no row breaks a foreign key after the rebuild"
    );
    // And the rebuilt table issues a bot.
    let (_, secret) = crate::ops::mint::bootstrap_owner(
        &store,
        crate::ids::Millis(super::kit::T0),
        crate::identity::Limits {
            max_claims: 1,
            crew_limit: 1,
        },
    )
    .expect("owner");
    let op = crate::ops::Op::from_parts(
        "identity-issue",
        json!({"kind": "bot", "handle": "sunny", "harness": "grok", "model": "grok-5", "max_claims": 0, "crew_limit": 0}),
    )
    .expect("op");
    let id = crate::ids::CommandId::new("c-migrate").expect("id");
    crate::ops::run(
        &store,
        &crate::ops::Call {
            token: Some(&secret),
            badge: None,
            command_id: Some(&id),
            now: crate::ids::Millis(super::kit::T0),
            random: 0,
            op: &op,
        },
    )
    .expect("a bot on a rebuilt store");
}

#[test]
fn a_bot_runs_on_a_named_model_and_other_kinds_take_no_free_text_name() {
    let w = World::new();
    let k = &w.kit;
    assert_eq!(
        k.code(&w.chief, "identity-issue", json!({"kind": "bot", "handle": "sunny", "harness": "grok", "max_claims": 0, "crew_limit": 0})),
        "bad_request",
        "a bot runs on a named model"
    );
    assert_eq!(
        k.code(&w.chief, "identity-issue", json!({"kind": "member", "project": "sage", "harness": "alfred", "max_claims": 1, "crew_limit": 0, "name": "Someone"})),
        "bad_request",
        "the pool names every other kind"
    );
    assert_eq!(
        k.code(&w.chief, "identity-issue", json!({"kind": "member", "project": "sage", "harness": "alfred", "max_claims": 1, "crew_limit": 0, "note": "Someone"})),
        "bad_request"
    );
}
