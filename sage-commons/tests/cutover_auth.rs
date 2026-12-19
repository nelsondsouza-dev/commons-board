//! Cutover integration tests (`CUTOVER-COMMONS-1`):
//! - Server dual-accept boundary (`SAGE_BADGE_URL` set, `SAGE_BADGE_REQUIRED` off vs on)
//! - Verified badge session never consults local `commons.db` token hash
//! - Suspended/revoked/mismatch badge or session fails closed (never falls back to plain token)
//! - Real `commons` CLI and MCP stdio subprocesses prefer `.session`, log kind to stderr, never
//!   corrupt stdout JSON, and never retry with the other credential on 401/403.

mod common;

use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use rusqlite::Connection;
use sage_commons::badge_check::BadgeCheck;
use sage_commons::client::Client;
use sage_commons::identity::Limits;
use sage_commons::ids::{CommandId, Millis};
use sage_commons::ops::mint::bootstrap_owner;
use sage_commons::server::{router, App};
use sage_commons::store::Store;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};

const BIN: &str = env!("CARGO_BIN_EXE_commons");

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Default)]
struct StubState {
    sessions: HashMap<String, Value>,
    refusals: HashMap<String, (StatusCode, Value)>,
    seen_bearers: Vec<String>,
}

async fn stub_check(
    axum::extract::State(state): axum::extract::State<Arc<Mutex<StubState>>>,
    headers: HeaderMap,
) -> Response {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default()
        .to_owned();
    let mut guard = state.lock().expect("stub lock");
    guard.seen_bearers.push(bearer.clone());
    if let Some(ok) = guard.sessions.get(&bearer) {
        return (StatusCode::OK, Json(ok.clone())).into_response();
    }
    if let Some((status, body)) = guard.refusals.get(&bearer) {
        return (*status, Json(body.clone())).into_response();
    }
    (
        StatusCode::FORBIDDEN,
        Json(json!({
            "ok": false,
            "refusal": {
                "code": "invalid_credential",
                "cause": "presented credential does not match any session",
                "fix": "present the session credential issued at open time"
            }
        })),
    )
        .into_response()
}

async fn spawn_stub_badge() -> (String, Arc<Mutex<StubState>>, tokio::task::JoinHandle<()>) {
    let state = Arc::new(Mutex::new(StubState::default()));
    let app = Router::new()
        .route("/api/badge/v1/ops/check", post(stub_check))
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind stub");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let handle = tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    (base, state, handle)
}

fn badge_ok_body(id: &str, handle: &str, kind: &str, via: &str) -> Value {
    json!({
        "ok": true,
        "result": {
            "badge": {
                "id": id,
                "handle": handle,
                "kind": kind,
                "name": handle,
                "note": "stub",
                "runtime": {"harness": "claude-code"},
                "life": "active"
            },
            "session": {"id": "sess-cutover", "via": via, "life": "live"},
            "doors": []
        }
    })
}

fn badge_refusal_body(code: &str, cause: &str) -> Value {
    json!({
        "ok": false,
        "refusal": {
            "code": code,
            "cause": cause,
            "fix": "reinstate or rejoin"
        }
    })
}

#[tokio::test]
async fn dual_accept_server_verifies_sessions_without_token_table_and_fails_closed_on_revoked() {
    let (badge_url, stub, _bh) = spawn_stub_badge().await;
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let db_path = dir.path().join("commons.db");
    let store = Store::open(&db_path).expect("store");
    let (owner, owner_token) = bootstrap_owner(
        &store,
        Millis(1_700_000_000_000),
        Limits {
            max_claims: 4,
            crew_limit: 8,
        },
    )
    .expect("owner");

    {
        let mut g = stub.lock().expect("lock");
        g.sessions.insert(
            "live-owner-session".into(),
            badge_ok_body(&owner.id.to_string(), "nelson", "owner", "launcher"),
        );
        g.refusals.insert(
            "revoked-owner-session".into(),
            (
                StatusCode::UNAUTHORIZED,
                badge_refusal_body("session_not_live", "session is revoked"),
            ),
        );
        g.refusals.insert(
            "suspended-owner-session".into(),
            (
                StatusCode::FORBIDDEN,
                badge_refusal_body("badge_not_valid", "badge is suspended"),
            ),
        );
        g.refusals.insert(
            "mismatch-owner-session".into(),
            (
                StatusCode::FORBIDDEN,
                badge_refusal_body("binding_mismatch", "fingerprint mismatch"),
            ),
        );
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = Arc::new(
        App::new(store, dir.path().join("tokens"), addr)
            .with_badge_check(BadgeCheck::new(&badge_url).expect("badge"))
            .with_badge_required(false),
    );
    let _srv =
        tokio::spawn(async move { axum::serve(listener, router(app)).await.expect("serve") });
    let base = format!("http://{addr}");

    // 1. Plain token works in dual-accept mode (sage-badge returns invalid_credential -> fallback).
    let tok_client = Client::new(&base, Some(owner_token.clone()));
    let tok_ops = tok_client.list_ops().await.expect("plain token list_ops");
    assert!(tok_ops.iter().any(|o| o.name == "channel-list"));
    let reply = tok_client
        .call(
            &sage_commons::ops::Op::from_parts("channel-list", json!({})).expect("op"),
            &CommandId::new("c-tok-1").expect("id"),
        )
        .await
        .expect("plain token call");
    assert!(reply.value["channels"].is_array());

    // 2. Corrupt the local token_hash in commons.db so plain token stops matching, proving a
    // verified badge session NEVER consults the plain token hash in commons.db.
    {
        let conn = Connection::open(&db_path).expect("open db");
        conn.execute("UPDATE agents SET token_hash = 'corrupted-hash'", [])
            .expect("corrupt hash");
    }
    let bad_tok_err = tok_client
        .list_ops()
        .await
        .expect_err("corrupted local token must fail");
    assert!(bad_tok_err.to_string().contains("unauthenticated"));

    let sess_client = Client::new(&base, Some("live-owner-session".into()));
    let sess_ops = sess_client.list_ops().await.expect("badge session wins");
    assert!(sess_ops.iter().any(|o| o.name == "channel-list"));

    // 3. Suspended, revoked, and binding-mismatch sessions FAIL CLOSED even with badge_required=0.
    for bad_sess in [
        "revoked-owner-session",
        "suspended-owner-session",
        "mismatch-owner-session",
    ] {
        let c = Client::new(&base, Some(bad_sess.into()));
        let err = c.list_ops().await.expect_err(bad_sess);
        assert!(
            err.to_string().contains("badge_refused"),
            "{bad_sess}: {err}"
        );
    }

    // 4. Web login/link under dual-accept: badge session sets cookie directly; plain token falls
    // through to local DB (rejected after hash corruption; accepted if hash restored).
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("http");
    let badge_login = http
        .post(format!("{base}/web/login"))
        .header("Origin", &base)
        .json(&json!({"token": "live-owner-session"}))
        .send()
        .await
        .expect("badge login");
    assert_eq!(badge_login.status(), 200);
    let bad_web = http
        .post(format!("{base}/web/login"))
        .header("Origin", &base)
        .json(&json!({"token": "unknown-plain-token"}))
        .send()
        .await
        .expect("bad web login");
    assert_eq!(bad_web.status(), 401);

    let bad_link = http
        .get(format!("{base}/web/link?code=unknown-web-code"))
        .send()
        .await
        .expect("bad web link");
    assert_eq!(bad_link.status(), 422);
}

#[tokio::test]
async fn badge_required_rejects_plain_tokens_and_missing_badge_config() {
    let (badge_url, _stub, _bh) = spawn_stub_badge().await;
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let store = Store::open(&dir.path().join("commons.db")).expect("store");
    let (_owner, owner_token) = bootstrap_owner(
        &store,
        Millis(1_700_000_000_000),
        Limits {
            max_claims: 4,
            crew_limit: 8,
        },
    )
    .expect("owner");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = Arc::new(
        App::new(store, dir.path().join("tokens"), addr)
            .with_badge_check(BadgeCheck::new(&badge_url).expect("badge"))
            .with_badge_required(true),
    );
    let _srv =
        tokio::spawn(async move { axum::serve(listener, router(app)).await.expect("serve") });
    let base = format!("http://{addr}");

    let tok_client = Client::new(&base, Some(owner_token));
    let err = tok_client.list_ops().await.expect_err("required mode");
    assert!(err.to_string().contains("badge_refused"), "{err}");

    let l2 = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind2");
    let a2 = l2.local_addr().expect("a2");
    let unconfigured = App::new(
        Store::open(std::path::Path::new(":memory:")).expect("mem"),
        dir.path().join("tokens"),
        a2,
    )
    .with_badge_required(true);
    let gate_err = sage_commons::server::router(Arc::new(unconfigured));
    let _s2 = tokio::spawn(async move { axum::serve(l2, gate_err).await.expect("s2") });
    let res = reqwest::Client::new()
        .get(format!("http://{a2}/api/commons/v1/ops"))
        .bearer_auth("any-token")
        .send()
        .await
        .expect("send");
    assert_eq!(res.status(), 503);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_and_mcp_subprocesses_cutover_end_to_end_without_retry_or_stdout_leak() {
    let (badge_url, stub, _bh) = spawn_stub_badge().await;
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let home = root.path().join("home");
    let commons_home = home.join(".sage/commons");
    let sessions_dir = home.join(".sage/badge/sessions");
    std::fs::create_dir_all(&commons_home).expect("commons home");
    std::fs::create_dir_all(&sessions_dir).expect("sessions");

    // Initialize owner via real `commons init`.
    let init = common::commons_cmd(BIN)
        .args(["init", "--max-claims", "4", "--crew-limit", "8"])
        .env("HOME", &home)
        .env_remove("SAGE_BADGE_HOME")
        .env_remove("SAGE_HOME")
        .output()
        .expect("init");
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let owner_token = std::fs::read_to_string(commons_home.join("tokens/nelson"))
        .expect("token")
        .trim()
        .to_owned();

    let owner_id: String = Connection::open(commons_home.join("commons.db"))
        .expect("db")
        .query_row("SELECT id FROM agents WHERE handle = 'nelson'", [], |r| {
            r.get(0)
        })
        .expect("owner id");

    {
        let mut g = stub.lock().expect("lock");
        g.sessions.insert(
            "cli-owner-session".into(),
            badge_ok_body(&owner_id, "nelson", "owner", "launcher"),
        );
        g.refusals.insert(
            "cli-revoked-session".into(),
            (
                StatusCode::UNAUTHORIZED,
                badge_refusal_body("session_not_live", "revoked"),
            ),
        );
    }

    let (serve_child, port) = common::spawn_serve(
        common::commons_cmd(BIN)
            .args(["serve", "--addr", "127.0.0.1:0"])
            .env("HOME", &home)
            .env("SAGE_BADGE_URL", &badge_url)
            .env("SAGE_BADGE_REQUIRED", "0"),
    );
    let _guard = ChildGuard(serve_child);
    let url = format!("http://127.0.0.1:{port}");

    // Case A: Default stderr is quiet; `COMMONS_LOG_CREDENTIAL=1` logs `credential=token`.
    let quiet_out = common::commons_cmd(BIN)
        .args(["--url", &url, "--as", "nelson", "channel-list"])
        .env("HOME", &home)
        .env_remove("SAGE_BADGE_HOME")
        .env_remove("SAGE_HOME")
        .env_remove("COMMONS_LOG_CREDENTIAL")
        .output()
        .expect("cli quiet token");
    assert!(
        quiet_out.status.success(),
        "{}",
        String::from_utf8_lossy(&quiet_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&quiet_out.stderr).trim().is_empty(),
        "default stderr must be quiet: {}",
        String::from_utf8_lossy(&quiet_out.stderr)
    );

    let tok_out = common::commons_cmd(BIN)
        .args(["--url", &url, "--as", "nelson", "channel-list"])
        .env("HOME", &home)
        .env("COMMONS_LOG_CREDENTIAL", "1")
        .env_remove("SAGE_BADGE_HOME")
        .env_remove("SAGE_HOME")
        .output()
        .expect("cli token");
    assert!(
        tok_out.status.success(),
        "{}",
        String::from_utf8_lossy(&tok_out.stderr)
    );
    let tok_stdout = String::from_utf8_lossy(&tok_out.stdout);
    let tok_stderr = String::from_utf8_lossy(&tok_out.stderr);
    let parsed: Value = serde_json::from_str(&tok_stdout).expect("pure JSON stdout");
    assert!(parsed["channels"].is_array());
    assert!(tok_stderr.contains("credential=token"), "{tok_stderr}");
    assert!(!tok_stderr.contains(&owner_token), "secret leaked!");
    assert!(!tok_stdout.contains(&owner_token), "secret leaked!");

    // Case B: `owner.session` exists -> CLI prefers `.session`, logs `badge_session`, pure JSON stdout.
    std::fs::write(sessions_dir.join("owner.session"), "cli-owner-session\n").expect("write sess");
    let sess_out = common::commons_cmd(BIN)
        .args(["--url", &url, "--as", "nelson", "channel-list"])
        .env("HOME", &home)
        .env("COMMONS_LOG_CREDENTIAL", "1")
        .env_remove("SAGE_BADGE_HOME")
        .env_remove("SAGE_HOME")
        .output()
        .expect("cli session");
    assert!(
        sess_out.status.success(),
        "{}",
        String::from_utf8_lossy(&sess_out.stderr)
    );
    let sess_stdout = String::from_utf8_lossy(&sess_out.stdout);
    let sess_stderr = String::from_utf8_lossy(&sess_out.stderr);
    let _: Value = serde_json::from_str(&sess_stdout).expect("pure JSON stdout");
    assert!(
        sess_stderr.contains("credential=badge_session"),
        "{sess_stderr}"
    );
    assert!(!sess_stderr.contains("cli-owner-session"), "secret leaked!");

    // Case C: Revoked `.session` even while valid `tokens/nelson` exists -> client sends 1 request
    // (never retries with `tokens/nelson`) and server refuses!
    stub.lock().expect("lock").seen_bearers.clear();
    std::fs::write(sessions_dir.join("owner.session"), "cli-revoked-session\n")
        .expect("write revoked");
    let revoked_out = common::commons_cmd(BIN)
        .args(["--url", &url, "--as", "nelson", "channel-list"])
        .env("HOME", &home)
        .env_remove("SAGE_BADGE_HOME")
        .env_remove("SAGE_HOME")
        .output()
        .expect("cli revoked");
    assert_eq!(revoked_out.status.code(), Some(1));
    assert_eq!(
        stub.lock().expect("lock").seen_bearers,
        vec!["cli-revoked-session".to_owned()],
        "client must send exactly one request and never retry with token"
    );

    // Case D: `commons --as nelson mcp` over stdio uses `owner.session` and emits clean JSON-RPC.
    std::fs::write(sessions_dir.join("owner.session"), "cli-owner-session\n").expect("restore");
    let mut mcp_child = common::commons_cmd(BIN)
        .args(["--url", &url, "--as", "nelson", "mcp"])
        .env("HOME", &home)
        .env("COMMONS_LOG_CREDENTIAL", "1")
        .env_remove("SAGE_BADGE_HOME")
        .env_remove("SAGE_HOME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn mcp");
    let mut mcp_in = mcp_child.stdin.take().expect("stdin");
    let mcp_out = mcp_child.stdout.take().expect("stdout");
    let mut reader = BufReader::new(mcp_out);

    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": {"name": "cutover-test", "version": "1.0"}
        }
    });
    writeln!(mcp_in, "{init_req}").expect("write init");
    let mut line = String::new();
    reader.read_line(&mut line).expect("read init reply");
    let init_resp: Value = serde_json::from_str(&line).expect("valid json-rpc on stdout");
    assert_eq!(init_resp["id"], 1);

    writeln!(
        mcp_in,
        "{}",
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
    )
    .expect("write initialized");
    writeln!(
        mcp_in,
        "{}",
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
    )
    .expect("write tools/list");
    line.clear();
    reader.read_line(&mut line).expect("read tools/list reply");
    let tools_resp: Value = serde_json::from_str(&line).expect("valid tools/list json-rpc");
    assert!(tools_resp["result"]["tools"].is_array());
    drop(mcp_in);
    let mcp_done = mcp_child.wait_with_output().expect("wait mcp");
    let mcp_err = String::from_utf8_lossy(&mcp_done.stderr);
    assert!(mcp_err.contains("credential=badge_session"), "{mcp_err}");
    assert!(!mcp_err.contains("cli-owner-session"), "secret leaked!");
}
