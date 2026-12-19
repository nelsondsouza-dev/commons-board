//! Phone passkey sign-in endpoints: `GET /web/passkey-start` and `GET /web/badge-callback`.

use crate::badge_check::{validate_badge_url, BadgeCheck, BadgeCheckError, SERVICE};
use crate::limits::PHONE_WEB_SESSION_SECS;
use crate::ops::open_owner_passkey_session;
use crate::refusal::Refusal;
use crate::server::{guard, refused, App};
use crate::token;
use crate::web::{cookie_value, hardened, set_cookie};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use std::sync::Arc;
use subtle::ConstantTimeEq;

/// Cookie carrying the pre-auth CSRF state across the redirect to the badge office.
pub const PASSKEY_STATE_COOKIE: &str = "commons_passkey_state";

/// Lifetime of the pre-auth CSRF state cookie in seconds.
pub const PASSKEY_STATE_MAX_AGE: i64 = 300;

/// Validated public endpoints for the browser passkey login redirect flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyConfig {
    pub badge_public_url: String,
    pub callback_url: String,
}

/// Validate startup passkey login configuration. Fails closed if only one URL is provided,
/// either URL is blank/invalid (only HTTPS or loopback HTTP allowed), or `SAGE_BADGE_URL` is unset.
///
/// # Errors
/// [`anyhow::Error`] when the configuration is incomplete or invalid.
pub fn resolve_passkey_config(
    badge_public_url: Option<&str>,
    passkey_callback_url: Option<&str>,
    badge_configured: bool,
) -> anyhow::Result<Option<PasskeyConfig>> {
    let (pub_raw, cb_raw) = match (badge_public_url, passkey_callback_url) {
        (None, None) => return Ok(None),
        (Some(_), None) | (None, Some(_)) => {
            anyhow::bail!(
                "both --badge-public-url (SAGE_BADGE_PUBLIC_URL) and --passkey-callback-url (SAGE_COMMONS_CALLBACK_URL) must be set together"
            );
        }
        (Some(p), Some(c)) => (p, c),
    };
    anyhow::ensure!(
        badge_configured,
        "passkey sign-in requires SAGE_BADGE_URL to be configured"
    );
    let badge_public_url = validate_badge_url(pub_raw)
        .map_err(|e| anyhow::anyhow!("invalid --badge-public-url / SAGE_BADGE_PUBLIC_URL: {e}"))?;
    let callback_url = validate_badge_url(cb_raw).map_err(|e| {
        anyhow::anyhow!("invalid --passkey-callback-url / SAGE_COMMONS_CALLBACK_URL: {e}")
    })?;
    Ok(Some(PasskeyConfig {
        badge_public_url,
        callback_url,
    }))
}

fn not_configured_refusal() -> Refusal {
    Refusal::NotFound {
        what: "passkey sign-in".into(),
        fix: "configure --badge-public-url, --passkey-callback-url, and SAGE_BADGE_URL".into(),
    }
}

pub(crate) fn configured(app: &App) -> Result<(&BadgeCheck, PasskeyConfig), Refusal> {
    let Some(badge) = app.badge.as_deref() else {
        return Err(not_configured_refusal());
    };
    let Ok(Some(cfg)) = resolve_passkey_config(
        app.badge_public_url.as_deref(),
        app.passkey_callback_url.as_deref(),
        true,
    ) else {
        return Err(not_configured_refusal());
    };
    Ok((badge, cfg))
}

fn state_cookie(value: &str, max_age: i64, secure: bool) -> HeaderValue {
    let flags = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!("{PASSKEY_STATE_COOKIE}={value}; HttpOnly; SameSite=Lax; Path=/web/badge-callback; Max-Age={max_age}{flags}"))
        .expect("passkey state cookie is valid ASCII")
}

fn authorize_location(cfg: &PasskeyConfig, state: &str) -> HeaderValue {
    let mut url = reqwest::Url::parse(&format!("{}/web/authorize", cfg.badge_public_url))
        .expect("validated badge_public_url parses");
    url.query_pairs_mut()
        .append_pair("door", SERVICE)
        .append_pair("return_to", &cfg.callback_url)
        .append_pair("state", state);
    HeaderValue::from_str(url.as_str()).expect("authorize redirect URL is valid header")
}

/// Start browser passkey sign-in by minting a CSRF state cookie and redirecting to the badge office.
pub(crate) async fn start(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    if let Some(refusal) = guard(&app, &headers, false, false) {
        return refusal;
    }
    let Ok((_, cfg)) = configured(&app) else {
        return hardened(refused(&not_configured_refusal()));
    };
    let state = token::mint();
    let location = authorize_location(&cfg, &state);
    let mut response = (StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        state_cookie(&state, PASSKEY_STATE_MAX_AGE, app.secure_cookies),
    );
    hardened(response)
}

#[derive(Deserialize)]
pub(crate) struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
}

fn states_match(query_state: Option<&str>, cookie_state: Option<&str>) -> bool {
    let (Some(q), Some(c)) = (query_state, cookie_state) else {
        return false;
    };
    !q.is_empty() && !c.is_empty() && bool::from(q.as_bytes().ct_eq(c.as_bytes()))
}

fn exchange_refusal(err: BadgeCheckError) -> Refusal {
    match err {
        BadgeCheckError::Refused { cause, fix, .. } => Refusal::BadgeRefused { cause, fix },
        BadgeCheckError::Unreachable(cause) => Refusal::BadgeUnavailable { cause },
        other => Refusal::BadgeRefused {
            cause: other.to_string(),
            fix: "start passkey sign-in again".into(),
        },
    }
}

async fn callback_inner(app: &Arc<App>, headers: &HeaderMap, q: CallbackQuery) -> Response {
    let (badge, _) = match configured(app) {
        Ok(ok) => ok,
        Err(r) => return refused(&r),
    };
    let cookie_state = cookie_value(headers, PASSKEY_STATE_COOKIE);
    if !states_match(q.state.as_deref(), cookie_state.as_deref()) {
        return refused(&Refusal::BadgeRefused {
            cause: "the passkey sign-in state cookie is missing or does not match".into(),
            fix: "start sign-in again from the Commons sign-in page".into(),
        });
    }
    let code = q.code.as_deref().map(str::trim).unwrap_or("");
    if code.is_empty() {
        return refused(&Refusal::BadgeRefused {
            cause: "the passkey sign-in callback is missing its authorization code".into(),
            fix: "start sign-in again from the Commons sign-in page".into(),
        });
    }
    let exchanged = match badge.exchange_auth_code(code, SERVICE).await {
        Ok(ex) => ex,
        Err(err) => return refused(&exchange_refusal(err)),
    };
    let worker = Arc::clone(app);
    let handle = exchanged.handle;
    let badge_session_id = exchanged.session_id;
    let badge_id = exchanged.badge_id;
    let opened = tokio::task::spawn_blocking(move || {
        open_owner_passkey_session(
            &worker.store,
            &handle,
            &badge_session_id,
            &badge_id,
            worker.now_ms(),
        )
    })
    .await
    .expect("a command does not panic");
    match opened {
        Ok(secret) => {
            let mut response =
                (StatusCode::SEE_OTHER, [(header::LOCATION, "/web/")]).into_response();
            response.headers_mut().insert(
                header::SET_COOKIE,
                set_cookie(&secret, PHONE_WEB_SESSION_SECS, app.secure_cookies),
            );
            response
        }
        Err(r) => refused(&r),
    }
}

/// Complete browser passkey sign-in: verify CSRF state, exchange code, open 30d sliding session.
pub(crate) async fn callback(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(q): Query<CallbackQuery>,
) -> Response {
    if let Some(refusal) = guard(&app, &headers, false, false) {
        return refusal;
    }
    let mut response = callback_inner(&app, &headers, q).await;
    response
        .headers_mut()
        .append(header::SET_COOKIE, state_cookie("", 0, app.secure_cookies));
    hardened(response)
}

#[cfg(test)]
#[path = "web_passkey_tests.rs"]
mod tests;
