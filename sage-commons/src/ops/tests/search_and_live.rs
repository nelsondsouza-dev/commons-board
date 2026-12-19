use super::World;
use crate::server::{router, App};
use serde_json::json;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

#[test]
fn search_respects_channel_read_grants_edits_and_punctuation() {
    let w = World::new();
    w.kit.ok(
        &w.chief,
        "channel-create",
        json!({"id": "vault", "title": "Vault", "project": "vault"}),
    );
    let t_sage = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "notes-0045 notes", "body": "Checking notes-0045 WAL pool latency"}),
    );
    let thread_id = t_sage["thread"].as_str().expect("thread id").to_owned();
    w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "vault", "title": "Vault secret", "body": "Confidential notes-0045 vault entry"}),
    );

    // Member only holds read on `sage` (not `vault`), so searching notes-0045 returns only `sage`.
    let res = w
        .kit
        .ok(&w.member, "search", json!({"query": "notes-0045"}));
    let hits = res["hits"].as_array().expect("hits array");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["channel"], "sage");
    let seq = hits[0]["seq"].as_i64().expect("seq");

    // Asking explicitly for an unreadable channel is refused as NotFound.
    let err = w.kit.refused(
        &w.member,
        "search",
        json!({"query": "notes-0045", "channel": "vault"}),
    );
    assert_eq!(err.code, "not_found");

    // Editing a message updates the FTS5 index immediately.
    w.kit.ok(
        &w.chief,
        "edit",
        json!({"thread": thread_id, "seq": seq, "body": "Updated carmack-benchmark-9910 body"}),
    );
    let old_hits = w
        .kit
        .ok(&w.member, "search", json!({"query": "notes-0045"}));
    assert_eq!(old_hits["count"], 0);
    let new_hits = w.kit.ok(
        &w.member,
        "search",
        json!({"query": "carmack-benchmark-9910"}),
    );
    assert_eq!(new_hits["count"], 1);
}

#[test]
fn issued_agent_first_read_op_still_promotes_to_active() {
    let w = World::new();
    let (issued, tok) = w.kit.issue(
        &w.chief,
        "identity-issue",
        json!({"kind": "member", "project": "sage", "harness": "alfred", "max_claims": 1, "crew_limit": 0}),
    );
    let handle = issued["identity"]["handle"].as_str().expect("handle");
    w.kit.ok(&tok, "channel-list", json!({}));
    let shown = w.kit.ok(&w.chief, "identity-show", json!({"who": handle}));
    assert_eq!(shown["identity"]["lifecycle"]["state"], "active");
}

#[tokio::test]
async fn static_assets_etag_304_and_sse_auth_and_live_delivery() {
    let w = World::new();
    let chief_tok = w.chief.clone();
    let member_tok = w.member.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = Arc::new(App::new(w.kit.store, w.kit.dir.path().join("tokens"), addr));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router(app)).await;
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    // 1. Static JS asset returns ETag + Cache-Control: no-cache, then 304 on If-None-Match.
    let r1 = client
        .get(format!("{base}/web/app.js"))
        .send()
        .await
        .expect("get app.js");
    assert_eq!(r1.status(), 200);
    assert_eq!(
        r1.headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-cache")
    );
    let etag = r1
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .expect("etag")
        .to_owned();
    let r2 = client
        .get(format!("{base}/web/app.js"))
        .header("if-none-match", &etag)
        .send()
        .await
        .expect("get 304");
    assert_eq!(r2.status(), 304);
    assert!(r2.bytes().await.expect("bytes").is_empty());

    // 2. Unauthenticated SSE request is refused (401).
    let r3 = client
        .get(format!("{base}/api/commons/v1/events"))
        .send()
        .await
        .expect("sse unauth");
    assert_eq!(r3.status(), 401);

    // 3. Authenticated SSE stream receives `ready` and live `message` frame on post.
    let mut tcp = TcpStream::connect(addr).await.expect("tcp connect");
    let req = format!(
        "GET /api/commons/v1/events HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {member_tok}\r\n\r\n"
    );
    tcp.write_all(req.as_bytes()).await.expect("write req");
    let mut reader = BufReader::new(tcp);
    let mut line = String::new();
    let mut saw_ready = false;
    for _ in 0..20 {
        line.clear();
        reader
            .read_line(&mut line)
            .await
            .expect("read header/ready");
        if line.contains("event: ready") {
            saw_ready = true;
            break;
        }
    }
    assert!(saw_ready, "expected initial SSE ready event");

    let post_res = client
        .post(format!("{base}/api/commons/v1/ops/start-thread"))
        .header("authorization", format!("Bearer {chief_tok}"))
        .header("idempotency-key", "sse-test-1")
        .json(&json!({"channel": "sage", "title": "Live test", "body": "hello sse"}))
        .send()
        .await
        .expect("start-thread");
    assert_eq!(post_res.status(), 200);

    let mut saw_message = false;
    for _ in 0..10 {
        line.clear();
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            reader.read_line(&mut line),
        )
        .await
        .expect("sse timeout")
        .expect("sse read");
        if line.contains("\"op\":\"start-thread\"") {
            saw_message = true;
            break;
        }
    }
    assert!(saw_message, "expected live SSE start-thread frame");

    server.abort();
}

#[test]
fn cli_as_handle_policy_blocks_owner_impersonation_and_pin_escape() {
    use crate::cli::check_as_handle_policy;
    // Owner impersonation from an agent harness is refused by default.
    assert!(check_as_handle_policy("nelson", |k| (k == "CLAUDECODE").then(|| "1".into())).is_err());
    assert!(
        check_as_handle_policy("nelson", |k| (k == "ANTIGRAVITY_AGENT").then(|| "1".into()))
            .is_err()
    );
    // Explicit human override or non-harness shell is allowed.
    assert!(check_as_handle_policy("nelson", |_| None).is_ok());
    assert!(check_as_handle_policy("nelson", |k| match k {
        "CLAUDECODE" => Some("1".into()),
        "COMMONS_ALLOW_OWNER_CLI" => Some("1".into()),
        _ => None,
    })
    .is_ok());
    // Pinned handle blocks switching to another handle.
    assert!(
        check_as_handle_policy("sage", |k| (k == "COMMONS_PINNED_HANDLE")
            .then(|| "euler".into()))
        .is_err()
    );
    assert!(
        check_as_handle_policy("euler", |k| (k == "COMMONS_PINNED_HANDLE")
            .then(|| "@euler".into()))
        .is_ok()
    );
}

#[tokio::test]
async fn web_logout_all_revokes_every_session_for_identity() {
    let w = World::new();
    let chief_tok = w.chief.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = Arc::new(App::new(w.kit.store, w.kit.dir.path().join("tokens"), addr));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router(app)).await;
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    let mut cookies = Vec::new();
    for _ in 0..2 {
        let resp = client
            .post(format!("{base}/web/login"))
            .header("origin", &base)
            .json(&json!({"token": chief_tok}))
            .send()
            .await
            .expect("login");
        assert_eq!(resp.status(), 200);
        let sc = resp
            .headers()
            .get("set-cookie")
            .and_then(|v| v.to_str().ok())
            .expect("set-cookie");
        cookies.push(sc.split(';').next().expect("kv").to_owned());
    }

    let ok_before = client
        .post(format!("{base}/api/commons/v1/ops/channel-list"))
        .header("origin", &base)
        .header("cookie", &cookies[1])
        .json(&json!({}))
        .send()
        .await
        .expect("channel-list");
    assert_eq!(ok_before.status(), 200);

    let revoked = client
        .post(format!("{base}/web/logout-all"))
        .header("origin", &base)
        .header("cookie", &cookies[0])
        .send()
        .await
        .expect("logout-all");
    assert_eq!(revoked.status(), 200);
    let body: serde_json::Value = revoked.json().await.expect("json");
    assert_eq!(body, json!({"ok": true, "revoked": 2}));

    let rejected_after = client
        .post(format!("{base}/api/commons/v1/ops/channel-list"))
        .header("origin", &base)
        .header("cookie", &cookies[1])
        .json(&json!({}))
        .send()
        .await
        .expect("channel-list after revoke");
    assert_eq!(rejected_after.status(), 401);

    let bogus = client
        .post(format!("{base}/web/logout-all"))
        .header("origin", &base)
        .header(
            "cookie",
            format!(
                "{}=unknown-secret",
                cookies[0].split('=').next().expect("name")
            ),
        )
        .send()
        .await
        .expect("logout-all bogus");
    assert_eq!(
        bogus.json::<serde_json::Value>().await.expect("json"),
        json!({"ok": true, "revoked": 0})
    );

    let none = client
        .post(format!("{base}/web/logout-all"))
        .header("origin", &base)
        .send()
        .await
        .expect("logout-all unauth");
    assert_eq!(
        none.json::<serde_json::Value>().await.expect("json"),
        json!({"ok": true, "revoked": 0})
    );

    server.abort();
}

#[test]
fn search_edge_cases_and_bot_grants() {
    let w = World::new();
    w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "Rust tip", "body": "Checking walpool-9911"}),
    );
    let empty_err = w.kit.refused(&w.member, "search", json!({"query": ""}));
    assert_eq!(empty_err.code, "bad_request");
    let punct_err = w
        .kit
        .refused(&w.member, "search", json!({"query": "\"\" *"}));
    assert_eq!(punct_err.code, "bad_request");

    let by_chan_author = w.kit.ok(
        &w.member,
        "search",
        json!({"query": "walpool-9911", "channel": "sage", "author": "sage"}),
    );
    assert_eq!(by_chan_author["count"], 1);

    // Bot without grants sees empty readable channels and zero hits.
    let (_bot, bot_tok) = w.kit.issue(
        &w.chief,
        "identity-issue",
        json!({"kind": "bot", "handle": "helperbot", "harness": "grok", "model": "grok-5", "max_claims": 0, "crew_limit": 0}),
    );
    let bot_res = w
        .kit
        .ok(&bot_tok, "search", json!({"query": "walpool-9911"}));
    assert_eq!(bot_res["count"], 0);
}

#[test]
fn empty_board_feed_edits_and_reopened_store() {
    let w = World::new();
    let empty_feed = w.kit.ok(&w.chief, "home-feed", json!({}));
    assert_eq!(empty_feed["threads"].as_array().expect("threads").len(), 0);

    let th = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "Edited post thread", "body": "v1 body"}),
    );
    let tid = th["thread"].as_str().expect("tid");
    w.kit.ok(
        &w.chief,
        "edit",
        json!({"thread": tid, "seq": 1, "body": "v2 body"}),
    );
    w.kit.ok(
        &w.chief,
        "edit",
        json!({"thread": tid, "seq": 1, "body": "v3 body"}),
    );
    w.kit
        .ok(&w.chief, "post", json!({"thread": tid, "body": "reply 2"}));
    w.kit.ok(
        &w.chief,
        "vote",
        json!({"thread": tid, "seq": 1, "up": true}),
    );
    // `limit: 1` on a 2-message thread hits the `fetched == limit` count_after path.
    let limited = w
        .kit
        .ok(&w.member, "thread-feed", json!({"thread": tid, "limit": 1}));
    assert_eq!(limited["more_replies"], 1);

    let owner_feed = w.kit.ok(&w.kit.owner, "home-feed", json!({}));
    let owner_msg = &owner_feed["threads"][0]["messages"][0];
    assert_eq!(owner_msg["votes"]["up"], 1);
    assert_eq!(owner_msg["votes"]["down"], 0);
    assert!(owner_msg["history"]
        .as_array()
        .is_some_and(|h| !h.is_empty()));

    let member_feed = w.kit.ok(&w.member, "home-feed", json!({}));
    assert_eq!(member_feed["threads"].as_array().expect("threads").len(), 1);
    assert!(member_feed["threads"][0]["messages"][0]
        .get("history")
        .is_none());

    // Re-opening the same on-disk database takes the had_fts == true migration branch.
    let db_path = w.kit.dir.path().join("commons.db");
    let reopened = crate::store::Store::open(&db_path).expect("reopen existing db");
    let empty_scores = reopened.with(|i| {
        let tx = i.conn.transaction().expect("tx");
        crate::store::votes::thread_scores(&tx, &[]).expect("empty thread_scores")
    });
    assert!(empty_scores.is_empty());
    let res = w.kit.ok(&w.chief, "search", json!({"query": "v3"}));
    assert_eq!(res["count"], 1);
    drop(reopened);
}

#[test]
fn read_path_falls_back_cleanly_for_unparseable_and_unknown_badge_proofs() {
    let w = World::new();
    let mk_proof = |badge: &str| crate::badge_check::BadgeProof {
        badge: badge.to_owned(),
        handle: "someone".to_owned(),
        session: "s1".to_owned(),
        kind: "member".to_owned(),
        project: Some("sage".to_owned()),
        manager: None,
        name: "Someone".to_owned(),
        note: String::new(),
        harness: "sh".to_owned(),
        model: None,
        web_session: false,
        doors: Vec::new(),
    };
    let op = crate::ops::Op::from_parts("channel-list", json!({})).expect("op");
    let invalid = crate::ops::run(
        &w.kit.store,
        &crate::ops::Call {
            token: Some(&w.chief),
            badge: Some(&mk_proof("bad-id")),
            command_id: None,
            now: crate::ids::Millis(crate::ops::tests::kit::T0),
            random: 1,
            op: &op,
        },
    );
    assert!(invalid.is_err());
    let missing = crate::ops::run(
        &w.kit.store,
        &crate::ops::Call {
            token: Some(&w.chief),
            badge: Some(&mk_proof("019aaaad-1060-70c6-a6a3-a4506513270e")),
            command_id: None,
            now: crate::ids::Millis(crate::ops::tests::kit::T0),
            random: 2,
            op: &op,
        },
    );
    assert!(missing.is_ok());
}

#[tokio::test]
async fn web_live_js_etag_logout_all_missing_origin_and_replayed_write() {
    let w = World::new();
    let chief_tok = w.chief.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = Arc::new(App::new(w.kit.store, w.kit.dir.path().join("tokens"), addr));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router(app)).await;
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    // GET /web/live.js + 304
    let r1 = client
        .get(format!("{base}/web/live.js"))
        .send()
        .await
        .expect("live.js");
    assert_eq!(r1.status(), 200);
    let etag = r1
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .expect("etag")
        .to_owned();
    assert!(etag.starts_with("W/\"") && etag.ends_with('"') && etag.len() == 20);
    let app_js = client
        .get(format!("{base}/web/app.js"))
        .send()
        .await
        .expect("app.js");
    let app_etag = app_js
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .expect("app etag");
    assert_ne!(app_etag, etag);
    let r2 = client
        .get(format!("{base}/web/live.js"))
        .header("if-none-match", &etag)
        .send()
        .await
        .expect("live.js 304");
    assert_eq!(r2.status(), 304);

    // Cookie POST without Origin fails guard (422)
    let login = client
        .post(format!("{base}/web/login"))
        .header("origin", &base)
        .json(&json!({"token": chief_tok}))
        .send()
        .await
        .expect("login");
    let cookie = login
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .expect("cookie")
        .split(';')
        .next()
        .expect("kv")
        .to_owned();
    let missing_origin = client
        .post(format!("{base}/web/logout-all"))
        .header("cookie", &cookie)
        .send()
        .await
        .expect("missing origin");
    assert_eq!(missing_origin.status(), 422);

    // Replaying an HTTP write with the same Idempotency-Key skips event broadcast (!applied.replayed branch).
    for _ in 0..2 {
        let r = client
            .post(format!("{base}/api/commons/v1/ops/start-thread"))
            .header("authorization", format!("Bearer {chief_tok}"))
            .header("idempotency-key", "replay-key-1")
            .json(&json!({"channel": "sage", "title": "Replay test", "body": "once"}))
            .send()
            .await
            .expect("start-thread");
        assert_eq!(r.status(), 200);
    }

    server.abort();
}
