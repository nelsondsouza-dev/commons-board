use super::*;
use crate::cli::{configure_serve_app, Cli, Command};
use crate::identity::Limits;
use crate::ids::Millis;
use crate::limits::PHONE_WEB_SESSION_SECS;
use crate::ops::mint::bootstrap_owner;
use crate::server::{router, App};
use crate::store::Store;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::Parser;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

#[path = "web_passkey_revocation_tests.rs"]
mod revocation_tests;
#[path = "web_passkey_session_tests.rs"]
mod session_tests;

const T0: i64 = 1_700_000_000_000;

fn scratch() -> tempfile::TempDir {
    let exe = std::env::current_exe().expect("exe");
    let target = exe.ancestors().nth(3).expect("target");
    let dir = target.join("sage-commons-scratch");
    std::fs::create_dir_all(&dir).expect("scratch");
    tempfile::tempdir_in(dir).expect("tempdir")
}

struct StubBadge {
    status: Mutex<StatusCode>,
    body: Mutex<Value>,
    raw: Mutex<Option<String>>,
    checks: Mutex<usize>,
    session_status: Mutex<(StatusCode, Value)>,
    session_status_hits: Mutex<usize>,
    last_session_status: Mutex<Option<Value>>,
}

impl StubBadge {
    fn ok(handle: &str) -> Self {
        Self {
            status: Mutex::new(StatusCode::OK),
            body: Mutex::new(ex_payload(handle, "owner", "commons", true)),
            raw: Mutex::new(None),
            checks: Mutex::new(0),
            session_status: Mutex::new((
                StatusCode::OK,
                json!({
                    "ok": true,
                    "live": true,
                    "session_expires_at_ms": T0 + PHONE_WEB_SESSION_SECS * 1000
                }),
            )),
            session_status_hits: Mutex::new(0),
            last_session_status: Mutex::new(None),
        }
    }
}

fn ex_payload(handle: &str, kind: &str, door: &str, verified: bool) -> Value {
    json!({
        "ok": true, "badge_id": "00000000-0000-7000-8000-000000000001",
        "handle": handle, "kind": kind, "door": door, "passkey_verified": verified,
        "session_id": "00000000-0000-7000-8000-000000000002",
        "session_expires_at_ms": T0 + PHONE_WEB_SESSION_SECS * 1000,
    })
}

async fn spawn_stub(stub: Arc<StubBadge>) -> (String, tokio::task::JoinHandle<()>) {
    let auth = get(|Query(q): Query<HashMap<String, String>>| async move {
        let to = q.get("return_to").cloned().unwrap_or_default();
        let st = q.get("state").cloned().unwrap_or_default();
        let loc = format!("{to}?code=stub-auth-code&state={st}");
        (StatusCode::SEE_OTHER, [(header::LOCATION, loc)]).into_response()
    });
    let ex = post({
        let s = Arc::clone(&stub);
        move || async move {
            let st = *s.status.lock().expect("lock");
            if let Some(raw) = s.raw.lock().expect("lock").clone() {
                return (st, raw).into_response();
            }
            (st, Json(s.body.lock().expect("lock").clone())).into_response()
        }
    });
    let chk = post({
        let s = Arc::clone(&stub);
        move || async move {
            *s.checks.lock().expect("lock") += 1;
            let body = json!({"ok": false, "refusal": {"code": "unknown_session", "cause": "x", "fix": "y"}});
            (StatusCode::UNAUTHORIZED, Json(body)).into_response()
        }
    });
    let status_ep = post({
        let s = Arc::clone(&stub);
        move |Json(payload): Json<Value>| async move {
            *s.session_status_hits.lock().expect("lock") += 1;
            *s.last_session_status.lock().expect("lock") = Some(payload);
            let (st, body) = s.session_status.lock().expect("lock").clone();
            (st, Json(body)).into_response()
        }
    });
    let app = Router::new()
        .route("/web/authorize", auth)
        .route("/api/badge/v1/auth-code/exchange", ex)
        .route("/api/badge/v1/auth-code/session-status", status_ep)
        .route("/api/badge/v1/ops/check", chk);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let h = tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    (format!("http://{addr}"), h)
}

struct Live {
    base: String,
    db: std::path::PathBuf,
    clock: Arc<AtomicI64>,
    http: reqwest::Client,
    _dir: tempfile::TempDir,
    _h: tokio::task::JoinHandle<()>,
}

impl Live {
    async fn get(&self, path: &str, cookie: Option<&str>) -> reqwest::Response {
        let mut req = self.http.get(format!("{}{path}", self.base));
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, c);
        }
        req.send().await.expect("get")
    }

    async fn post_op(&self, op: &str, cookie: &str, body: Value) -> reqwest::Response {
        self.http
            .post(format!("{}/api/commons/v1/ops/{op}", self.base))
            .header(header::COOKIE, cookie)
            .header(header::ORIGIN, &self.base)
            .header("Idempotency-Key", format!("k-{op}"))
            .json(&body)
            .send()
            .await
            .expect("post")
    }
}

async fn spawn_board(badge: Option<&str>, passkey: bool, secure: bool, owner: bool) -> Live {
    let dir = scratch();
    let db = dir.path().join("commons.db");
    let store = Store::open(&db).expect("store");
    if owner {
        let lim = Limits {
            max_claims: 4,
            crew_limit: 8,
        };
        bootstrap_owner(&store, Millis(T0), lim).expect("owner");
    }
    let clock = Arc::new(AtomicI64::new(T0));
    let clk = Arc::clone(&clock);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let base = format!("http://{addr}");
    let mut app = App::new(store, dir.path().join("tokens"), addr)
        .with_secure_cookies(secure)
        .with_clock(Arc::new(move || Millis(clk.load(Ordering::SeqCst))));
    if let Some(u) = badge {
        app = app.with_badge_check(BadgeCheck::new(u).expect("badge"));
        if passkey {
            app = app.with_passkey_login(u, format!("{base}/web/badge-callback"));
        }
    }
    let app = Arc::new(app);
    let h = tokio::spawn(async move { axum::serve(listener, router(app)).await.expect("serve") });
    let policy = reqwest::redirect::Policy::none();
    let http = reqwest::Client::builder()
        .redirect(policy)
        .build()
        .expect("c");
    Live {
        base,
        db,
        clock,
        http,
        _dir: dir,
        _h: h,
    }
}

fn cookie_hdr(resp: &reqwest::Response, name: &str) -> Option<String> {
    resp.headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with(&format!("{name}=")))
        .map(str::to_owned)
}

#[test]
fn config_validation_and_cli_flags_fail_closed() {
    assert_eq!(
        resolve_passkey_config(None, None, false).expect("off"),
        None
    );
    let cb = "https://board.example/web/badge-callback";
    for (p, c, b) in [
        (Some("https://badge.example"), None, true),
        (None, Some(cb), true),
        (Some("https://badge.example"), Some(cb), false),
        (Some(" "), Some(cb), true),
        (Some("http://remote.example"), Some(cb), true),
        (
            Some("https://badge.example"),
            Some("http://remote.example/cb"),
            true,
        ),
        (Some("ftp://127.0.0.1:4280"), Some(cb), true),
        (Some("https://u:p@badge.example"), Some(cb), true),
        (Some("https://badge.example?q=1"), Some(cb), true),
    ] {
        assert!(resolve_passkey_config(p, c, b).is_err(), "{p:?} {c:?} {b}");
    }
    for (p, c) in [
        (
            "http://127.0.0.1:4280/",
            "http://127.0.0.1:4290/web/badge-callback",
        ),
        (
            "http://[::1]:4280",
            "http://localhost:4290/web/badge-callback",
        ),
        ("https://badge.example:4280/", cb),
    ] {
        let cfg = resolve_passkey_config(Some(p), Some(c), true)
            .expect("ok")
            .expect("some");
        assert!(!cfg.badge_public_url.ends_with('/'));
        assert_eq!(cfg.callback_url, c);
    }
    let cli = Cli::try_parse_from([
        "commons",
        "serve",
        "--badge-public-url",
        "https://badge.example",
        "--passkey-callback-url",
        cb,
    ])
    .expect("parse");
    let Command::Serve(ref sargs) = cli.command else {
        panic!("serve")
    };
    let dir = scratch();
    let store = Store::open(&dir.path().join("c.db")).expect("store");
    let cfg = resolve_passkey_config(Some("https://badge.example"), Some(cb), true).expect("ok");
    let badge = BadgeCheck::new("http://127.0.0.1:4280").expect("b");
    let addr = "127.0.0.1:0".parse().expect("a");
    let app = configure_serve_app(store, dir.path().join("t"), addr, sargs, Some(badge), cfg);
    assert!(app.passkey_login_enabled());
}

#[tokio::test]
async fn passkey_start_and_config_respect_enabled_host_and_secure_cookies() {
    let off = spawn_board(None, false, false, true).await;
    let cfg: Value = off.get("/web/config", None).await.json().await.expect("j");
    assert_eq!(cfg["passkey_login"], false);
    assert_eq!(off.get("/web/passkey-start", None).await.status(), 404);

    let (badge_url, _bh) = spawn_stub(Arc::new(StubBadge::ok("nelson"))).await;
    let badge_only = spawn_board(Some(&badge_url), false, false, true).await;
    assert_eq!(
        badge_only.get("/web/passkey-start", None).await.status(),
        404
    );

    let on = spawn_board(Some(&badge_url), true, true, true).await;
    let cfg_on: Value = on.get("/web/config", None).await.json().await.expect("j");
    assert_eq!(cfg_on["passkey_login"], true);
    let bad_h = on
        .http
        .get(format!("{}/web/passkey-start", on.base))
        .header("Host", "evil.example")
        .send()
        .await
        .expect("h");
    assert_eq!(bad_h.status(), 422);

    let res = on.get("/web/passkey-start", None).await;
    assert_eq!(res.status(), 303);
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    let ck = cookie_hdr(&res, PASSKEY_STATE_COOKIE).expect("sc");
    for pat in [
        "HttpOnly",
        "SameSite=Lax",
        "Path=/web/badge-callback",
        "Max-Age=300",
        "; Secure",
    ] {
        assert!(ck.contains(pat), "{ck}");
    }
    let st = ck
        .split(';')
        .next()
        .expect("kv")
        .split_once('=')
        .expect("eq")
        .1;
    assert_eq!(st.len(), 64);
    let loc = res.headers()[header::LOCATION].to_str().expect("loc");
    assert!(loc.starts_with(&format!(
        "{badge_url}/web/authorize?door=commons&return_to="
    )));
    assert!(loc.contains(&format!("&state={st}")));

    let plain = spawn_board(Some(&badge_url), true, false, true).await;
    let res2 = plain.get("/web/passkey-start", None).await;
    assert!(!cookie_hdr(&res2, PASSKEY_STATE_COOKIE)
        .expect("sc")
        .contains("Secure"));
}

#[tokio::test]
async fn callback_enforces_state_cookie_and_clears_it_on_every_response() {
    let off = spawn_board(None, false, false, true).await;
    let u = off.get("/web/badge-callback?code=c&state=s", None).await;
    assert_eq!(u.status(), 404);
    assert!(cookie_hdr(&u, PASSKEY_STATE_COOKIE)
        .expect("c")
        .contains("Max-Age=0"));

    let (badge_url, _bh) = spawn_stub(Arc::new(StubBadge::ok("nelson"))).await;
    let on = spawn_board(Some(&badge_url), true, false, true).await;
    let bad_h = on
        .http
        .get(format!("{}/web/badge-callback?code=c&state=s", on.base))
        .header("Host", "evil.example")
        .send()
        .await
        .expect("h");
    assert_eq!(bad_h.status(), 422);

    for (q, ck) in [
        ("code=c", Some("commons_passkey_state=abc")),
        ("code=c&state=", Some("commons_passkey_state=abc")),
        ("code=c&state=abc", None),
        ("code=c&state=abc", Some("commons_passkey_state=")),
        ("code=c&state=abc", Some("commons_passkey_state=abd")),
        ("state=abc", Some("commons_passkey_state=abc")),
        ("code=%20&state=abc", Some("commons_passkey_state=abc")),
    ] {
        let r = on.get(&format!("/web/badge-callback?{q}"), ck).await;
        assert_eq!(r.status(), 403, "{q} {ck:?}");
        assert_eq!(r.headers()[header::CACHE_CONTROL], "no-store");
        assert!(cookie_hdr(&r, PASSKEY_STATE_COOKIE)
            .expect("c")
            .contains("Max-Age=0"));
        assert!(cookie_hdr(&r, crate::web::COOKIE).is_none());
    }
}
