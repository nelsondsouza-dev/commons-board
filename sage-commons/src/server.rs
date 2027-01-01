//! The HTTP face of the operation table: `POST /api/commons/v1/ops/{name}` and `GET .../ops`.
//! Bound to 127.0.0.1 only; the `Host` header is checked against DNS rebinding. No route is
//! written per operation.

use crate::badge_check::{BadgeCheck, BadgeCheckError, BadgeProof, SERVICE};
use crate::events::{self, BoardEvent};
use crate::host::{AllowedHost, HostPolicy};
use crate::ids::{CommandId, Millis};
use crate::ops::{self, Access, Applied, Call, Effect, Op};
use crate::refusal::{Refusal, Rendered};
use crate::store::Store;
use crate::token;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

/// A request body is at most this many bytes: a message body (16 KiB) with its JSON envelope.
const BODY_LIMIT: usize = 64 * 1024;

pub struct App {
    pub store: Store,
    /// `<data dir>/tokens`: one file per live identity, mode 0600, read by `commons --as <handle>`.
    pub token_dir: PathBuf,
    /// The address this server is bound to.
    pub addr: SocketAddr,
    /// The `Host` and `Origin` values accepted: the loopback forms plus `--allowed-host`.
    pub hosts: HostPolicy,
    /// Where alfred's pages are, for the "See more" link on a person's card (`--alfred-url`).
    pub alfred_url: String,
    /// The badge office, when one is configured: every credential is checked there before it acts.
    pub badge: Option<Arc<BadgeCheck>>,
    /// When true (`SAGE_BADGE_REQUIRED`), dual-accept plain-token fallback is disabled and every
    /// credential must verify against the badge office.
    pub badge_required: bool,
    /// Public URL of the badge office for browser passkey redirects.
    pub badge_public_url: Option<String>,
    /// Exact callback URL on this server for browser passkey sign-in.
    pub passkey_callback_url: Option<String>,
    /// Bounded live event bus for `GET /api/commons/v1/events` SSE subscribers.
    pub events: tokio::sync::broadcast::Sender<BoardEvent>,
    /// Shutdown signal for long-lived handlers (SSE streams); `true` or closed means stop.
    pub shutdown: tokio::sync::watch::Receiver<bool>,
    /// Keeps the default `App::new` watch channel open when no external signal is wired.
    _shutdown_guard: Option<tokio::sync::watch::Sender<bool>>,
    /// Emit `Secure` on session cookies (explicitly configured or enabled via `--allowed-host`).
    pub secure_cookies: bool,
    pub(crate) clock: Arc<dyn Fn() -> Millis + Send + Sync>,
}

impl App {
    #[must_use]
    pub fn new(store: Store, token_dir: PathBuf, addr: SocketAddr) -> Self {
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        Self {
            store,
            token_dir,
            addr,
            hosts: HostPolicy::new(addr, &[]),
            alfred_url: DEFAULT_ALFRED_URL.to_owned(),
            badge: None,
            badge_required: false,
            badge_public_url: None,
            passkey_callback_url: None,
            events: events::channel_bus(),
            shutdown: shutdown_rx,
            _shutdown_guard: Some(shutdown_tx),
            secure_cookies: false,
            clock: Arc::new(now),
        }
    }

    /// Wire a shutdown watch channel so long-lived handlers (such as SSE streams) close on stop.
    #[must_use]
    pub fn with_shutdown(mut self, shutdown: tokio::sync::watch::Receiver<bool>) -> Self {
        self.shutdown = shutdown;
        self._shutdown_guard = None;
        self
    }

    /// Configure the badge office public URL and this server's callback URL for phone passkey sign-in.
    #[must_use]
    pub fn with_passkey_login(
        mut self,
        badge_public_url: impl Into<String>,
        passkey_callback_url: impl Into<String>,
    ) -> Self {
        self.badge_public_url = Some(
            badge_public_url
                .into()
                .trim()
                .trim_end_matches('/')
                .to_owned(),
        );
        self.passkey_callback_url = Some(passkey_callback_url.into().trim().to_owned());
        self
    }

    /// Whether browser passkey sign-in is completely and validly configured.
    #[must_use]
    pub fn passkey_login_enabled(&self) -> bool {
        crate::web_passkey::configured(self).is_ok()
    }

    /// Override the wall clock (for deterministic tests).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Fn() -> Millis + Send + Sync>) -> Self {
        self.clock = clock;
        self
    }

    #[must_use]
    pub(crate) fn now_ms(&self) -> Millis {
        (self.clock)()
    }

    /// Check every credential against this badge office before the local token or session acts.
    #[must_use]
    pub fn with_badge_check(mut self, badge: BadgeCheck) -> Self {
        self.badge = Some(Arc::new(badge));
        self
    }

    /// Require badge office verification (`SAGE_BADGE_REQUIRED`), disabling dual-accept fallback.
    #[must_use]
    pub fn with_badge_required(mut self, required: bool) -> Self {
        self.badge_required = required;
        self
    }

    /// Accept these `Host` values in addition to the loopback ones. Non-empty allowed hosts imply
    /// a TLS-terminating proxy, so session cookies are marked `Secure`.
    #[must_use]
    pub fn allowing(mut self, allowed: &[AllowedHost]) -> Self {
        self.hosts = HostPolicy::new(self.addr, allowed);
        if !allowed.is_empty() {
            self.secure_cookies = true;
        }
        self
    }

    /// Configure whether session cookies carry the `Secure` attribute.
    #[must_use]
    pub fn with_secure_cookies(mut self, secure: bool) -> Self {
        self.secure_cookies = secure;
        self
    }

    #[must_use]
    pub fn with_alfred_url(mut self, url: &str) -> Self {
        self.alfred_url = url.trim_end_matches('/').to_owned();
        self
    }
}

/// alfred's default address on this box (its dev and service port).
pub const DEFAULT_ALFRED_URL: &str = "http://127.0.0.1:5173";

#[must_use]
pub fn now() -> Millis {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    Millis(i64::try_from(ms).unwrap_or(i64::MAX))
}

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/api/commons/v1/ops", get(list_ops))
        .route("/api/commons/v1/ops/{name}", post(call_op))
        .route("/api/commons/v1/events", get(events::stream))
        .merge(crate::web::routes())
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(app)
}

pub(crate) fn refused(r: &Refusal) -> Response {
    let rendered: Rendered = r.render();
    let status = StatusCode::from_u16(rendered.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(json!({"refused": rendered}))).into_response()
}

/// The secret a request carries, and whether it came from the web session cookie. A bearer token
/// wins over the cookie.
pub(crate) fn credential(headers: &HeaderMap) -> (Option<String>, bool) {
    if let Some(token) = bearer(headers) {
        return (Some(token), false);
    }
    let cookie = crate::web::session_cookie(headers);
    let by_cookie = cookie.is_some();
    (cookie, by_cookie)
}

/// A browser's request is checked against DNS rebinding (`Host`) and cross-site posting (`Origin`):
/// an `Origin`, when sent, must be accepted, and a request authenticated by the cookie must send one.
pub(crate) fn guard(
    app: &App,
    headers: &HeaderMap,
    post: bool,
    by_cookie: bool,
) -> Option<Response> {
    if !app.hosts.host_ok(headers) {
        return Some(bad_host(headers));
    }
    if !post {
        return None;
    }
    match app.hosts.origin(headers) {
        Err(origin) => Some(refused(&Refusal::BadRequest {
            cause: format!("the Origin `{origin}` is not this server's address"),
            fix: "call the board from a page it served, or from the CLI".into(),
        })),
        Ok(false) if by_cookie => Some(refused(&Refusal::BadRequest {
            cause: "a request signed in by cookie must carry an Origin header".into(),
            fix: "use the page the board serves, or the CLI with a token".into(),
        })),
        Ok(_) => None,
    }
}

fn badge_error_refusal(error: BadgeCheckError) -> Refusal {
    match error {
        BadgeCheckError::Refused { cause, fix, .. } => Refusal::BadgeRefused { cause, fix },
        other => Refusal::BadgeUnavailable {
            cause: other.to_string(),
        },
    }
}

fn is_unrecognized_badge_credential(code: &str) -> bool {
    code == "invalid_credential"
}

/// Cutover boundary: when a badge office is configured, check the credential there
/// first. Once a badge session verifies, the plain token table is never consulted. While
/// `SAGE_BADGE_REQUIRED` is off (`!app.badge_required`), an unrecognized credential falls back to
/// local `commons.db` token verification, whereas any suspended/revoked/mismatch/unreachable error
/// fails closed. Removal condition: delete dual-accept and token fallback when setting
/// `SAGE_BADGE_REQUIRED=1`.
async fn badge_gate_with(
    app: &App,
    secret: Option<&str>,
    headers: &HeaderMap,
    use_cache: bool,
) -> Result<Option<BadgeProof>, Refusal> {
    let Some(secret) = secret.filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let Some(check) = app.badge.as_ref() else {
        if app.badge_required {
            return Err(Refusal::BadgeUnavailable {
                cause: "a badge office is required by SAGE_BADGE_REQUIRED but none is configured"
                    .into(),
            });
        }
        return Ok(None);
    };
    let fingerprint = headers
        .get("x-badge-fingerprint")
        .and_then(|h| h.to_str().ok());
    let res = if use_cache {
        check.check_for(secret, SERVICE, fingerprint).await
    } else {
        check.check_for_fresh(secret, SERVICE, fingerprint).await
    };
    match res {
        Ok(proof) => Ok(Some(proof)),
        Err(BadgeCheckError::Refused { ref code, .. })
            if !app.badge_required && is_unrecognized_badge_credential(code) =>
        {
            tracing::debug!(refusal_code = %code, "dual-accept fallback to local token");
            Ok(None)
        }
        Err(err) => Err(badge_error_refusal(err)),
    }
}

pub(crate) async fn badge_gate(
    app: &App,
    secret: Option<&str>,
    headers: &HeaderMap,
) -> Result<Option<BadgeProof>, Refusal> {
    badge_gate_with(app, secret, headers, true).await
}

pub(crate) async fn badge_gate_fresh(
    app: &App,
    secret: Option<&str>,
    headers: &HeaderMap,
) -> Result<Option<BadgeProof>, Refusal> {
    badge_gate_with(app, secret, headers, false).await
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .map(str::to_owned)
}

pub(crate) async fn auth_gate(
    app: &Arc<App>,
    headers: &HeaderMap,
    secret: Option<&str>,
    by_cookie: bool,
) -> Result<(Option<BadgeProof>, bool), Box<Response>> {
    if let (true, Some(cookie)) = (by_cookie, secret.filter(|s| !s.is_empty())) {
        let worker = Arc::clone(app);
        let cookie_owned = cookie.to_owned();
        let state =
            blocking(move || ops::web_session_state(&worker.store, &cookie_owned, worker.now_ms()))
                .await;
        match state {
            Ok(crate::store::web::SessionState::Live {
                sliding,
                badge_session,
            }) => {
                if let Some((sid, bid)) = badge_session {
                    let Some(check) = app.badge.as_ref() else {
                        return Err(Box::new(refused(&Refusal::BadgeUnavailable {
                            cause: "a badge office is required to verify this passkey session"
                                .into(),
                        })));
                    };
                    if let Err(err) = check.check_session_live(&sid, &bid).await {
                        return Err(Box::new(refused(&badge_error_refusal(err))));
                    }
                }
                return Ok((None, sliding));
            }
            Ok(crate::store::web::SessionState::Expired) => {
                return Err(Box::new(refused(&Refusal::Unauthenticated)));
            }
            Ok(crate::store::web::SessionState::Absent) => {}
            Err(r) => return Err(Box::new(refused(&r))),
        }
    }
    let proof = badge_gate(app, secret, headers)
        .await
        .map_err(|r| Box::new(refused(&r)))?;
    Ok((proof, false))
}

pub(crate) async fn slide_cookie(app: &Arc<App>, response: &mut Response, secret: &str) {
    let worker = Arc::clone(app);
    let owned = secret.to_owned();
    let slid =
        blocking(move || ops::touch_sliding_web_session(&worker.store, &owned, worker.now_ms()))
            .await;
    if matches!(slid, Ok(true)) {
        crate::web::refresh_sliding_cookie(response, secret, app.secure_cookies);
    }
}

/// The operation table as JSON, with each operation's input schema. With a token, only the
/// operations that identity may call: a worker's list is a third of the chief's. Typed clients and
/// the web UI are generated from this, so there is no second schema to keep in step.
async fn list_ops(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    if let Some(refusal) = guard(&app, &headers, false, false) {
        return refusal;
    }
    let (secret, by_cookie) = credential(&headers);
    let (proof, sliding) = match auth_gate(&app, &headers, secret.as_deref(), by_cookie).await {
        Ok(res) => res,
        Err(resp) => return *resp,
    };
    let worker = Arc::clone(&app);
    let slide_secret = secret.clone();
    let listed = blocking(move || match secret {
        Some(token) => ops::callable(
            &worker.store,
            if proof.is_some() { "" } else { &token },
            proof.as_ref(),
            worker.now_ms(),
        )
        .map(|(who, ops)| (Some(who.handle.to_string()), ops)),
        None => Ok((None, ops::specs_for(&worker.store))),
    })
    .await;
    match listed {
        Ok((who, specs)) => {
            let ops: Vec<Value> = specs
                .iter()
                .map(|s| json!({"name": s.name, "access": s.access, "needs": s.needs_text, "summary": s.summary, "input": (s.schema)()}))
                .collect();
            let mut response = Json(json!({"for": who, "ops": ops})).into_response();
            if let (true, Some(s)) = (sliding, slide_secret.as_deref()) {
                slide_cookie(&app, &mut response, s).await;
            }
            response
        }
        Err(r) => refused(&r),
    }
}

/// Run a store command on a thread that may block: SQLite is synchronous. A panic in a command is a
/// bug and stops that request (the connection closes), never a wrong answer.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f)
        .await
        .expect("a command does not panic")
}

fn bad_host(headers: &HeaderMap) -> Response {
    let sent = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map_or("no Host header".to_owned(), |h| format!("`{h}`"));
    refused(&Refusal::BadRequest {
        cause: format!("the Host header ({sent}) is not this server's address"),
        fix: "call it as 127.0.0.1:<port>, or start the service with --allowed-host <host:port> for a proxied name".into(),
    })
}

pub(crate) fn should_broadcast(is_write: bool, receivers: usize) -> bool {
    is_write && receivers > 0
}

async fn call_op(
    State(app): State<Arc<App>>,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (secret, by_cookie) = credential(&headers);
    if let Some(refusal) = guard(&app, &headers, true, by_cookie) {
        return refusal;
    }
    let (proof, sliding) = match auth_gate(&app, &headers, secret.as_deref(), by_cookie).await {
        Ok(res) => res,
        Err(resp) => return *resp,
    };
    if !app.store.memory_enabled() && ops::is_memory_op_name(&name) {
        let worker = Arc::clone(&app);
        let check = blocking(move || match secret {
            Some(token) => ops::callable(
                &worker.store,
                if proof.is_some() { "" } else { &token },
                proof.as_ref(),
                worker.now_ms(),
            )
            .map(|_| ()),
            None => Err(Refusal::Unauthenticated),
        })
        .await;
        return match check {
            Ok(()) => refused(&ops::memory_disabled_refusal()),
            Err(r) => refused(&r),
        };
    }
    let parsed: Result<Op, Refusal> = (|| {
        let value = if body.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&body).map_err(|e| Refusal::BadRequest {
                cause: format!("the body is not JSON: {e}"),
                fix: "send the operation's flags as one JSON object".into(),
            })?
        };
        Op::from_parts(&name, value)
    })();
    let op = match parsed {
        Ok(op) => op,
        Err(r) => return refused(&r),
    };
    let command_id = headers
        .get("idempotency-key")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| CommandId::new(h).ok());
    let is_write = op.access() == Access::Write;
    let worker = Arc::clone(&app);
    let slide_secret = secret.clone();
    let outcome = blocking(move || {
        let ts = worker.now_ms();
        let call = Call {
            token: if proof.is_some() {
                None
            } else {
                secret.as_deref()
            },
            badge: proof.as_ref(),
            command_id: command_id.as_ref(),
            now: ts,
            random: token::random_u64(),
            op: &op,
        };
        let res = ops::run(&worker.store, &call);
        if should_broadcast(is_write, worker.events.receiver_count()) {
            if let Ok(ref applied) = res {
                if !applied.replayed {
                    for ev in events::events_from_op(&worker.store, &op, &applied.value, ts) {
                        let _ = worker.events.send(ev);
                    }
                }
            }
        }
        res
    })
    .await;
    match outcome {
        Ok(applied) => {
            let mut response = accepted(&app, &applied);
            if let (true, Some(s)) = (sliding, slide_secret.as_deref()) {
                slide_cookie(&app, &mut response, s).await;
            }
            response
        }
        Err(r) => refused(&r),
    }
}

fn accepted(app: &App, applied: &Applied) -> Response {
    let mut body = json!({"ok": applied.value});
    for effect in &applied.effects {
        match effect {
            Effect::WriteToken { handle, token } => {
                if let Err(e) = write_token(&app.token_dir, handle.as_str(), token) {
                    // The identity exists but its token file could not be written: say so, and give
                    // the token, which is shown only now.
                    tracing::error!(handle = handle.as_str(), "cannot write the token file: {e}");
                }
                body["token"] = json!(token);
            }
            Effect::RemoveToken { handle } => {
                let _ = std::fs::remove_file(app.token_dir.join(handle.as_str()));
            }
            Effect::OneTimeCode(code) => body["code"] = json!(code),
            Effect::PoolPush(_) => {}
        }
    }
    if applied.replayed {
        body["replayed"] = json!(true);
    }
    Json(body).into_response()
}

/// Expire every claimed task whose lease has lapsed and broadcast live events when subscribers listen.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn sweep_once(app: &App) -> Result<usize, Refusal> {
    let ts = app.now_ms();
    let swept = app.store.with(|inner| {
        let tx = inner
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let swept = crate::store::tasks::sweep_lapsed_leases(&tx, ts)?;
        tx.commit()?;
        Ok::<_, Refusal>(swept)
    })?;
    let count = swept.len();
    if count > 0 {
        tracing::info!(swept = count, "swept lapsed task leases");
        if app.events.receiver_count() > 0 {
            for item in swept {
                let _ = app.events.send(events::sweep_event(
                    item.channel.as_str(),
                    &item.thread.to_string(),
                    ts,
                ));
            }
        }
    }
    Ok(count)
}

/// Periodically sweep lapsed task leases until `stop` becomes `true` or closes.
pub async fn lease_sweeper_loop(
    app: Arc<App>,
    interval: std::time::Duration,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await;
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                let worker = Arc::clone(&app);
                match tokio::task::spawn_blocking(move || sweep_once(&worker)).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) => tracing::warn!(error = %e, "background lease sweep failed"),
                    Err(e) => tracing::warn!(error = %e, "background lease sweep panicked"),
                }
            }
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    break;
                }
            }
        }
    }
}

/// Write a token file readable only by its owner. A new file is created with mode 0600 and then
/// renamed over the old one, so no reader ever sees a wider mode or a half-written token.
///
/// # Errors
/// When the directory or file cannot be written.
pub fn write_token(dir: &std::path::Path, handle: &str, secret: &str) -> std::io::Result<()> {
    token::write_secret_file(dir, handle, secret).map(|_| ())
}
