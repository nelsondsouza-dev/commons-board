//! Integration tests for `BadgeProof`-backed authentication and authorization when
//! `SAGE_BADGE_URL` is configured, plus legacy `commons.db` fallback when unset.

use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use rusqlite::Connection;
use sage_commons::badge_check::BadgeCheck;
use sage_commons::client::Client;
use sage_commons::identity::Limits;
use sage_commons::ids::{AgentId, CommandId, Millis};
use sage_commons::ops::{mint::bootstrap_owner, Op};
use sage_commons::server::{router, App};
use sage_commons::store::Store;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

struct RecordedCheck {
    fingerprint: Option<String>,
}

struct MockBadge {
    proof: Mutex<Value>,
    checks: Mutex<Vec<RecordedCheck>>,
}

async fn check_handler(
    axum::extract::State(state): axum::extract::State<Arc<MockBadge>>,
    headers: HeaderMap,
) -> Json<Value> {
    let fingerprint = headers
        .get("x-badge-fingerprint")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    state
        .checks
        .lock()
        .expect("checks lock")
        .push(RecordedCheck { fingerprint });
    Json(state.proof.lock().expect("proof lock").clone())
}

async fn spawn_mock_badge(
    initial: Value,
) -> (BadgeCheck, Arc<MockBadge>, tokio::task::JoinHandle<()>) {
    let state = Arc::new(MockBadge {
        proof: Mutex::new(initial),
        checks: Mutex::new(Vec::new()),
    });
    let app = Router::new()
        .route("/api/badge/v1/ops/check", post(check_handler))
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock badge");
    let base = format!("http://{}", listener.local_addr().expect("badge addr"));
    let handle = tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    (BadgeCheck::new(&base).expect("badge check"), state, handle)
}

struct Board {
    base: String,
    db_path: std::path::PathBuf,
    owner_id: AgentId,
    owner_token: String,
    http: reqwest::Client,
    _dir: tempfile::TempDir,
    _server: tokio::task::JoinHandle<()>,
}

async fn spawn_board(badge: Option<BadgeCheck>) -> Board {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch dir");
    let db_path = dir.path().join("commons.db");
    let store = Store::open(&db_path).expect("store");
    let (owner_identity, owner_token) = bootstrap_owner(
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
        .expect("bind board");
    let addr = listener.local_addr().expect("addr");
    let mut app = App::new(store, dir.path().join("tokens"), addr);
    if let Some(badge) = badge {
        app = app.with_badge_check(badge);
    }
    let app = Arc::new(app);
    let server = tokio::spawn(async move {
        axum::serve(listener, router(app)).await.expect("serve");
    });
    Board {
        base: format!("http://{addr}"),
        db_path,
        owner_id: owner_identity.id,
        owner_token,
        http: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("client"),
        _dir: dir,
        _server: server,
    }
}

fn badge_ok(
    id: &str,
    handle: &str,
    kind: &str,
    project: Option<&str>,
    via: &str,
    doors: &Value,
) -> Value {
    json!({
        "ok": true,
        "result": {
            "badge": {
                "id": id,
                "handle": handle,
                "kind": kind,
                "project": project,
                "name": handle,
                "note": "projected badge",
                "runtime": {"harness": "claude-code", "model": "opus"},
                "life": "active"
            },
            "session": {"id": "sess-1", "via": via, "life": "live"},
            "doors": doors
        }
    })
}

#[tokio::test]
async fn badge_proof_auth_succeeds_without_commons_db_token_hash() {
    let (badge, mock, _bh) = spawn_mock_badge(json!({})).await;
    let board = spawn_board(Some(badge)).await;
    *mock.proof.lock().expect("proof") = badge_ok(
        &board.owner_id.to_string(),
        "nelson",
        "owner",
        None,
        "launcher",
        &json!([]),
    );

    let client = Client::new(&board.base, Some("badge-secret-not-in-db".to_owned()));
    let ops = client.list_ops().await.expect("list_ops");
    assert!(ops.iter().any(|op| op.name == "channel-create"));

    let op = Op::from_parts(
        "channel-create",
        json!({"id": "sage", "title": "Sage", "project": "sage"}),
    )
    .expect("op");
    let id = CommandId::new("c-badge-1").expect("id");
    let reply = client.call(&op, &id).await.expect("call_op");
    assert_eq!(reply.value["channel"]["id"], "sage");

    let checks = mock.checks.lock().expect("checks");
    assert_eq!(checks.len(), 1);
    for check in checks.iter() {
        let fp_raw = check
            .fingerprint
            .as_deref()
            .expect("Client attached X-Badge-Fingerprint");
        let fp: Value = serde_json::from_str(fp_raw).expect("valid fingerprint json");
        assert!(fp["harness"].is_string());
        assert!(fp["host"].is_string());
        assert!(fp["cwd"].is_string());
        assert!(fp["pid"].is_u64());
        assert!(fp["process_start"].is_string());
    }
}

#[tokio::test]
async fn post_cutover_badge_absent_from_commons_db_is_projected_and_executes_ops() {
    let (badge, mock, _bh) = spawn_mock_badge(json!({})).await;
    let board = spawn_board(Some(badge)).await;

    // Create channel `sage` as owner first.
    *mock.proof.lock().expect("proof") = badge_ok(
        &board.owner_id.to_string(),
        "nelson",
        "owner",
        None,
        "launcher",
        &json!([]),
    );
    let owner_client = Client::new(&board.base, Some("owner-badge-cred".to_owned()));
    let create = Op::from_parts(
        "channel-create",
        json!({"id": "sage", "title": "Sage", "project": "sage"}),
    )
    .expect("op");
    owner_client
        .call(&create, &CommandId::new("c-chan-1").expect("id"))
        .await
        .expect("channel-create");

    // Switch mock badge to a post-cutover worker completely absent from commons.db.
    let worker_id = AgentId::mint().to_string();
    *mock.proof.lock().expect("proof") = badge_ok(
        &worker_id,
        "curie",
        "worker",
        Some("sage"),
        "invite",
        &json!([
            {"service": "commons", "scope": {"kind": "channel", "slug": "sage"}, "right": "read", "max_live": null},
            {"service": "commons", "scope": {"kind": "channel", "slug": "sage"}, "right": "post", "max_live": null}
        ]),
    );

    let worker_client = Client::new(&board.base, Some("worker-badge-cred".to_owned()));
    let listed = worker_client.list_ops().await.expect("worker list_ops");
    assert!(listed.iter().any(|op| op.name == "start-thread"));
    assert!(!listed.iter().any(|op| op.name == "channel-create"));

    let start = Op::from_parts(
        "start-thread",
        json!({"channel": "sage", "title": "Hello", "body": "First post"}),
    )
    .expect("op");
    let thread_reply = worker_client
        .call(&start, &CommandId::new("c-worker-1").expect("id"))
        .await
        .expect("start-thread");
    let thread_id = thread_reply.value["thread"].as_str().expect("thread");

    let post_op = Op::from_parts(
        "post",
        json!({"thread": thread_id, "body": "Follow-up post"}),
    )
    .expect("op");
    worker_client
        .call(&post_op, &CommandId::new("c-worker-2").expect("id"))
        .await
        .expect("post");

    let conn = Connection::open(&board.db_path).expect("open db");
    let token_hash: String = conn
        .query_row(
            "SELECT token_hash FROM agents WHERE id = ?1",
            [&worker_id],
            |r| r.get(0),
        )
        .expect("projected agent row exists");
    assert_eq!(token_hash, format!("badge:{worker_id}"));
}

#[tokio::test]
async fn web_session_badge_proof_enforces_web_reads_only() {
    let (badge, mock, _bh) = spawn_mock_badge(json!({})).await;
    let board = spawn_board(Some(badge)).await;
    *mock.proof.lock().expect("proof") = badge_ok(
        &board.owner_id.to_string(),
        "nelson",
        "owner",
        None,
        "link",
        &json!([]),
    );

    let ops_res = board
        .http
        .get(format!("{}/api/commons/v1/ops", board.base))
        .bearer_auth("web-session-cred")
        .send()
        .await
        .expect("list_ops");
    assert_eq!(ops_res.status(), 200);
    let ops_body: Value = ops_res.json().await.expect("json");
    let names: Vec<&str> = ops_body["ops"]
        .as_array()
        .expect("ops array")
        .iter()
        .filter_map(|o| o["name"].as_str())
        .collect();
    assert!(names.contains(&"channel-list"));
    assert!(names.contains(&"post"));
    assert!(!names.contains(&"channel-create"));

    let refused = board
        .http
        .post(format!("{}/api/commons/v1/ops/channel-create", board.base))
        .bearer_auth("web-session-cred")
        .header("Idempotency-Key", "c-web-1")
        .json(&json!({"id": "blocked", "title": "Blocked"}))
        .send()
        .await
        .expect("call_op");
    assert_eq!(refused.status(), 403);
    let refused_body: Value = refused.json().await.expect("json");
    assert_eq!(refused_body["refused"]["code"], "not_allowed");

    let read_ok = board
        .http
        .post(format!("{}/api/commons/v1/ops/channel-list", board.base))
        .bearer_auth("web-session-cred")
        .json(&json!({}))
        .send()
        .await
        .expect("channel-list");
    assert_eq!(read_ok.status(), 200);
}

#[tokio::test]
async fn web_login_and_link_under_badge_url_set_cookie_directly_without_db_lookup() {
    let (badge, mock, _bh) = spawn_mock_badge(json!({})).await;
    let board = spawn_board(Some(badge)).await;
    *mock.proof.lock().expect("proof") = badge_ok(
        &board.owner_id.to_string(),
        "nelson",
        "owner",
        None,
        "passkey",
        &json!([]),
    );

    let login = board
        .http
        .post(format!("{}/web/login", board.base))
        .header("Origin", &board.base)
        .json(&json!({"token": "badge-web-cred-direct"}))
        .send()
        .await
        .expect("login");
    assert_eq!(login.status(), 200);
    let cookie = login.headers()["set-cookie"].to_str().expect("set-cookie");
    assert!(
        cookie.starts_with("commons_session=badge-web-cred-direct;"),
        "{cookie}"
    );

    let empty_login = board
        .http
        .post(format!("{}/web/login", board.base))
        .header("Origin", &board.base)
        .json(&json!({"token": "   "}))
        .send()
        .await
        .expect("empty login");
    assert_eq!(empty_login.status(), 401);
    assert!(empty_login.headers().get("set-cookie").is_none());

    let link = board
        .http
        .get(format!(
            "{}/web/link?code=badge-link-cred-direct",
            board.base
        ))
        .send()
        .await
        .expect("link");
    assert_eq!(link.status(), 303);
    let link_cookie = link.headers()["set-cookie"].to_str().expect("set-cookie");
    assert!(
        link_cookie.starts_with("commons_session=badge-link-cred-direct;"),
        "{link_cookie}"
    );

    let empty_link = board
        .http
        .get(format!("{}/web/link?code=", board.base))
        .send()
        .await
        .expect("empty link");
    assert_eq!(empty_link.status(), 401);
    assert!(empty_link.headers().get("set-cookie").is_none());

    let conn = Connection::open(&board.db_path).expect("open db");
    let web_session_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM web_sessions", [], |r| r.get(0))
        .expect("count");
    assert_eq!(web_session_count, 0);
}

#[tokio::test]
async fn legacy_commons_db_auth_works_when_badge_url_is_unset() {
    let board = spawn_board(None).await;
    let client = Client::new(&board.base, Some(board.owner_token.clone()));
    let ops = client.list_ops().await.expect("list_ops");
    assert!(ops.iter().any(|op| op.name == "channel-create"));

    let op = Op::from_parts(
        "channel-create",
        json!({"id": "legacy", "title": "Legacy", "project": "legacy"}),
    )
    .expect("op");
    let reply = client
        .call(&op, &CommandId::new("c-legacy-1").expect("id"))
        .await
        .expect("call_op");
    assert_eq!(reply.value["channel"]["id"], "legacy");

    let login = board
        .http
        .post(format!("{}/web/login", board.base))
        .header("Origin", &board.base)
        .json(&json!({"token": board.owner_token}))
        .send()
        .await
        .expect("legacy login");
    assert_eq!(login.status(), 200);
    let cookie = login.headers()["set-cookie"].to_str().expect("set-cookie");
    assert!(cookie.starts_with("commons_session="));
    assert!(!cookie.contains(&board.owner_token));

    let bad = Client::new(&board.base, Some("unknown-legacy-token".to_owned()));
    let err = bad.list_ops().await.expect_err("refused");
    assert!(err.to_string().contains("unauthenticated"), "{err}");
}
