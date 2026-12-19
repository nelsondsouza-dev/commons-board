//! The web view's HTTP side (ADR-0045 increment 2): the embedded page, sign-in and sign-out. The
//! page is plain HTML, CSS and JS with no framework and no build step; every datum on it comes
//! from an operation of the table, called through `POST /api/commons/v1/ops/{name}` with the
//! session cookie, so the page is a client of the same API as the CLI and MCP (CODE_STANDARD 4b).
//! The session reads and talks as its identity (post, reply, start a thread, edit its own post, vote,
//! mark its mentions read); every other write is refused (`ops::run`).

use crate::limits::{PHONE_WEB_SESSION_SECS, WEB_SESSION_SECS};
use crate::ops::{close_all_web_sessions, close_web_session, exchange_web_code, open_web_session};
use crate::refusal::Refusal;
use crate::server::{badge_gate_fresh, guard, refused, App};
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::Arc;

/// The cookie that carries a web session. `HttpOnly`, so the page's script cannot read it.
pub const COOKIE: &str = "commons_session";

const INDEX: &str = include_str!("../web/index.html");
const PURE_JS: &str = include_str!("../web/pure.js");
const AVATAR_JS: &str = include_str!("../web/avatar.js");
const APP_JS: &str = include_str!("../web/app.js");
const PANEL_JS: &str = include_str!("../web/panel.js");
const FEED_JS: &str = include_str!("../web/feed.js");
const NOTIFY_JS: &str = include_str!("../web/notify.js");
const COMPOSE_JS: &str = include_str!("../web/compose.js");
const INBOX_JS: &str = include_str!("../web/inbox.js");
const LIVE_JS: &str = include_str!("../web/live.js");
const APP_CSS: &str = include_str!("../web/app.css");

/// What the browser may load: this origin only, no inline script or style, no framing, no base
/// rewriting. The page needs nothing else, so nothing else is allowed.
const CSP: &str = "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/web", get(index))
        .route("/web/", get(index))
        .route("/web/app.js", get(asset_js))
        .route("/web/panel.js", get(asset_panel))
        .route("/web/feed.js", get(asset_feed))
        .route("/web/pure.js", get(asset_pure))
        .route("/web/avatar.js", get(asset_avatar))
        .route("/web/notify.js", get(asset_notify))
        .route("/web/compose.js", get(asset_compose))
        .route("/web/inbox.js", get(asset_inbox))
        .route("/web/live.js", get(asset_live))
        .route("/web/app.css", get(asset_css))
        .route("/web/config", get(config))
        .route("/web/link", get(link))
        .route("/web/passkey-start", get(crate::web_passkey::start))
        .route("/web/badge-callback", get(crate::web_passkey::callback))
        .route("/web/login", post(login))
        .route("/web/logout", post(logout))
        .route("/web/logout-all", post(logout_all))
}

pub(crate) fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find_map(|(k, v)| (k == name && !v.is_empty()).then(|| v.to_owned()))
}

/// The session secret in the request's cookies.
#[must_use]
pub fn session_cookie(headers: &HeaderMap) -> Option<String> {
    cookie_value(headers, COOKIE)
}

pub(crate) fn set_cookie(secret: &str, max_age: i64, secure: bool) -> HeaderValue {
    let flags = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{COOKIE}={secret}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{flags}"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static(""))
}

pub(crate) fn refresh_sliding_cookie(response: &mut Response, secret: &str, secure: bool) {
    let h = response.headers_mut();
    h.insert(
        header::SET_COOKIE,
        set_cookie(secret, PHONE_WEB_SESSION_SECS, secure),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

/// Headers every web response carries.
pub(crate) fn hardened(mut response: Response) -> Response {
    let h = response.headers_mut();
    let fixed: [(HeaderName, &'static str); 4] = [
        (header::CONTENT_SECURITY_POLICY, CSP),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    for (name, value) in fixed {
        h.insert(name, HeaderValue::from_static(value));
    }
    response
}

fn page(
    app: &App,
    headers: &HeaderMap,
    content_type: &'static str,
    body: &'static str,
) -> Response {
    if let Some(refusal) = guard(app, headers, false, false) {
        return refusal;
    }
    hardened(([(header::CONTENT_TYPE, content_type)], body).into_response())
}

fn asset_etag(body: &str) -> String {
    let digest = Sha256::digest(body.as_bytes());
    let mut hex = String::with_capacity(20);
    hex.push_str("W/\"");
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex.push('"');
    hex
}

/// Serve a compiled-in static asset with `ETag` + `304 Not Modified` revalidation (`no-cache`)
/// while preserving every security header (`CSP`, `nosniff`, `no-referrer`).
fn static_asset(
    app: &App,
    headers: &HeaderMap,
    content_type: &'static str,
    body: &'static str,
) -> Response {
    if let Some(refusal) = guard(app, headers, false, false) {
        return refusal;
    }
    let etag = asset_etag(body);
    let matched = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|raw| raw.split(',').any(|tag| tag.trim() == etag));
    let mut response = if matched {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        ([(header::CONTENT_TYPE, content_type)], body).into_response()
    };
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    let val = HeaderValue::from_str(&etag).expect("hex etag is valid header value");
    h.insert(header::ETAG, val);
    response
}

async fn index(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    page(&app, &headers, "text/html; charset=utf-8", INDEX)
}

async fn asset_js(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    static_asset(&app, &headers, "text/javascript; charset=utf-8", APP_JS)
}

async fn asset_pure(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    static_asset(&app, &headers, "text/javascript; charset=utf-8", PURE_JS)
}

async fn asset_avatar(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    static_asset(&app, &headers, "text/javascript; charset=utf-8", AVATAR_JS)
}

async fn asset_panel(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    static_asset(&app, &headers, "text/javascript; charset=utf-8", PANEL_JS)
}

async fn asset_feed(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    static_asset(&app, &headers, "text/javascript; charset=utf-8", FEED_JS)
}

async fn asset_notify(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    static_asset(&app, &headers, "text/javascript; charset=utf-8", NOTIFY_JS)
}

async fn asset_compose(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    static_asset(&app, &headers, "text/javascript; charset=utf-8", COMPOSE_JS)
}

async fn asset_inbox(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    static_asset(&app, &headers, "text/javascript; charset=utf-8", INBOX_JS)
}

async fn asset_live(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    static_asset(&app, &headers, "text/javascript; charset=utf-8", LIVE_JS)
}

async fn asset_css(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    static_asset(&app, &headers, "text/css; charset=utf-8", APP_CSS)
}

/// What the page needs that is not an operation: where alfred's pages are.
async fn config(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    if let Some(refusal) = guard(&app, &headers, false, false) {
        return refusal;
    }
    hardened(
        Json(json!({
            "alfred_url": app.alfred_url,
            "passkey_login": app.passkey_login_enabled(),
        }))
        .into_response(),
    )
}

#[derive(Deserialize)]
struct LinkQuery {
    code: String,
}

/// Exchange a one-time code for a session cookie, then send the browser to the page, so the code is
/// not left in the address bar. When a badge office is configured the minted session secret is
/// checked exactly as every later cookie request is, and no cookie is issued on a refusal: the
/// code is already spent, so a reinstated badge needs a fresh link.
async fn link(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(q): Query<LinkQuery>,
) -> Response {
    if let Some(refusal) = guard(&app, &headers, false, false) {
        return refusal;
    }
    let secure = app.secure_cookies;
    if app.badge.is_some() {
        let presented = q.code.trim();
        if presented.is_empty() {
            return refused(&Refusal::Unauthenticated);
        }
        match badge_gate_fresh(&app, Some(presented), &headers).await {
            Ok(Some(_proof)) => return signed_in(presented, secure, StatusCode::SEE_OTHER),
            Ok(None) => {}
            Err(refusal) => return refused(&refusal),
        }
    }
    let worker = Arc::clone(&app);
    let opened = tokio::task::spawn_blocking(move || {
        exchange_web_code(&worker.store, &q.code, worker.now_ms())
    })
    .await
    .expect("a command does not panic");
    match opened {
        Ok(secret) => signed_in(&secret, secure, StatusCode::SEE_OTHER),
        Err(r) => refused(&r),
    }
}

fn signed_in(secret: &str, secure: bool, status: StatusCode) -> Response {
    let mut response = (status, [(header::LOCATION, "/web/")]).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        set_cookie(secret, WEB_SESSION_SECS, secure),
    );
    hardened(response)
}

#[derive(Deserialize)]
struct Login {
    token: String,
}

/// Sign in by pasting the identity's token: the page posts it once; the server answers with the
/// cookie and the page never holds the token again. When a badge office is configured the pasted
/// token — the same credential a bearer request presents — is checked before any session is
/// opened, so a suspended badge never receives a cookie. A blank token skips that check only
/// because `open_web_session` refuses it anyway.
async fn login(State(app): State<Arc<App>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(refusal) = guard(&app, &headers, true, true) {
        return refusal;
    }
    let secure = app.secure_cookies;
    let Ok(Login { token }) = serde_json::from_slice::<Login>(&body) else {
        return refused(&Refusal::BadRequest {
            cause: "the body is not {\"token\": \"<your token>\"}".into(),
            fix: "paste the token `commons identity-issue` printed, or use a link: commons --as <handle> web-link".into(),
        });
    };
    if app.badge.is_some() {
        let presented = token.trim();
        if presented.is_empty() {
            return refused(&Refusal::Unauthenticated);
        }
        match badge_gate_fresh(&app, Some(presented), &headers).await {
            Ok(Some(_proof)) => {
                let mut response = Json(json!({"ok": true})).into_response();
                response.headers_mut().insert(
                    header::SET_COOKIE,
                    set_cookie(presented, WEB_SESSION_SECS, secure),
                );
                return hardened(response);
            }
            Ok(None) => {}
            Err(refusal) => return refused(&refusal),
        }
    }
    let worker = Arc::clone(&app);
    let opened = tokio::task::spawn_blocking(move || {
        open_web_session(&worker.store, &token, worker.now_ms())
    })
    .await
    .expect("a command does not panic");
    match opened {
        Ok(secret) => {
            let mut response = Json(json!({"ok": true})).into_response();
            response.headers_mut().insert(
                header::SET_COOKIE,
                set_cookie(&secret, WEB_SESSION_SECS, secure),
            );
            hardened(response)
        }
        Err(r) => refused(&r),
    }
}

async fn logout(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    if let Some(refusal) = guard(&app, &headers, true, true) {
        return refusal;
    }
    let secure = app.secure_cookies;
    let worker = Arc::clone(&app);
    let secret = session_cookie(&headers);
    let ended = tokio::task::spawn_blocking(move || {
        secret.map_or(Ok(()), |s| close_web_session(&worker.store, &s))
    })
    .await
    .expect("a command does not panic");
    ended.map_or_else(|r| refused(&r), |()| signed_out(secure))
}

async fn logout_all(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    if let Some(refusal) = guard(&app, &headers, true, true) {
        return refusal;
    }
    let secure = app.secure_cookies;
    let worker = Arc::clone(&app);
    let secret = session_cookie(&headers);
    let ended = tokio::task::spawn_blocking(move || {
        secret.map_or(Ok(0), |s| {
            close_all_web_sessions(&worker.store, &s, worker.now_ms())
        })
    })
    .await
    .expect("a command does not panic");
    ended.map_or_else(|r| refused(&r), |n| signed_out_revoked(n, secure))
}

fn signed_out_revoked(revoked: usize, secure: bool) -> Response {
    let mut response = Json(json!({"ok": true, "revoked": revoked})).into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, set_cookie("", 0, secure));
    hardened(response)
}

fn signed_out(secure: bool) -> Response {
    let mut response = Json(json!({"ok": true})).into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, set_cookie("", 0, secure));
    hardened(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::AllowedHost;
    use crate::store::Store;

    fn test_app(dir: &std::path::Path) -> App {
        let store = Store::open(&dir.join("commons.db")).expect("store");
        let addr: std::net::SocketAddr = "127.0.0.1:4290".parse().expect("addr");
        App::new(store, dir.join("tokens"), addr)
    }

    #[test]
    fn secure_cookies_is_explicit_server_state_defaulting_false_and_enabled_by_allowing() {
        let dir = tempfile::tempdir().expect("scratch");
        let plain = test_app(dir.path());
        assert!(!plain.secure_cookies);
        assert!(!plain.allowing(&[]).secure_cookies);

        let allowed: AllowedHost = "board.example:4290".parse().expect("allowed host");
        let proxied = test_app(dir.path()).allowing(&[allowed]);
        assert!(proxied.secure_cookies);

        let forced = test_app(dir.path()).with_secure_cookies(true);
        assert!(forced.secure_cookies);
        assert!(!forced.with_secure_cookies(false).secure_cookies);
    }

    #[test]
    fn the_cookie_carries_every_hardening_flag_with_secure_only_when_configured() {
        for (secure, expected) in [
            (
                true,
                "commons_session=x; Path=/; HttpOnly; SameSite=Strict; Max-Age=60; Secure",
            ),
            (
                false,
                "commons_session=x; Path=/; HttpOnly; SameSite=Strict; Max-Age=60",
            ),
        ] {
            let value = set_cookie("x", 60, secure);
            assert_eq!(value.to_str().expect("cookie"), expected);
        }
    }
}
