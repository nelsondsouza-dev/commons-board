//! Cutover verification against the Badge Office (ADR-0054 section 8).
//!
//! While both authorities are live, a Commons token or web session is still checked locally. When a
//! badge service is configured, every credential is also checked there first, so suspending or
//! retiring a badge revokes access on its next request even if the local token has not expired.
//! The check fails closed: an unreachable office, a non-success status, a malformed answer, a
//! suspended or retired badge, or a non-live session all refuse the request.
//!
//! The presented secret is carried only in the `Authorization` header. It is never part of the URL
//! and never appears in an error string: a refusal body from the office is scrubbed before it is
//! rendered, and transport errors drop the request URL.

use reqwest::Url;
use serde_json::{json, Value};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use thiserror::Error;

#[path = "badge_check_cache.rs"]
pub(crate) mod cache;
use cache::{cache_key, ProofCache, SessionStatusCache};

/// The environment variable that names the badge office.
pub const ENV_BADGE_URL: &str = "SAGE_BADGE_URL";

/// The environment variable that makes a badge office mandatory: a truthy value means this
/// service must not start without one.
pub const ENV_BADGE_REQUIRED: &str = "SAGE_BADGE_REQUIRED";

/// The service name in the badge office's door catalogue.
pub const SERVICE: &str = "commons";

/// Every check is bounded: a badge office that does not answer is a refusal, not a wait.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(5);

const CHECK_PATH: &str = "/api/badge/v1/ops/check";
const BODY_EXCERPT_BYTES: usize = 400;

/// Why a credential could not be verified by the badge office.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BadgeCheckError {
    /// The configured URL is not a badge office URL this service will call.
    #[error("the badge URL is not usable: {0}")]
    InvalidUrl(String),
    /// The office answered, and refused the credential (suspended, retired, revoked, binding, ...).
    #[error("the badge office refused the credential: {code}: {cause}")]
    Refused {
        code: String,
        cause: String,
        fix: String,
    },
    /// The office did not answer, or answered with a transport failure.
    #[error("the badge office is not answering: {0}")]
    Unreachable(String),
    /// The office answered with something this service cannot trust.
    #[error("the badge office sent an unreadable answer: {0}")]
    InvalidResponse(String),
    /// The service was told a badge office is required, but none is configured.
    #[error("a badge office is required by SAGE_BADGE_REQUIRED but SAGE_BADGE_URL names none: refusing to run unchecked")]
    MissingRequired,
}

/// One door grant carried in a [`BadgeProof`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct BadgeDoor {
    #[serde(default)]
    pub service: String,
    #[serde(default)]
    pub scope: Value,
    #[serde(default)]
    pub right: String,
    #[serde(default)]
    pub max_live: Option<u32>,
}

/// What an accepted check proved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadgeProof {
    pub badge: String,
    pub handle: String,
    pub session: String,
    pub kind: String,
    pub project: Option<String>,
    pub manager: Option<String>,
    pub name: String,
    pub note: String,
    pub harness: String,
    pub model: Option<String>,
    pub web_session: bool,
    pub doors: Vec<BadgeDoor>,
}

/// A client for one badge office, with no ambient proxy and no redirects.
#[derive(Debug, Clone)]
pub struct BadgeCheck {
    pub(crate) base_url: String,
    service: String,
    pub(crate) client: reqwest::Client,
    cache: Arc<Mutex<ProofCache>>,
    pub(crate) session_cache: Arc<Mutex<SessionStatusCache>>,
}

impl BadgeCheck {
    /// The badge office configured in `SAGE_BADGE_URL`, if any. A set but unusable URL is an error:
    /// a service configured to check badges must not silently run without the check. This ignores
    /// [`ENV_BADGE_REQUIRED`], so an offline board still starts when no office is configured.
    ///
    /// # Errors
    /// [`BadgeCheckError::InvalidUrl`] when the variable is set to a URL this service refuses.
    pub fn from_env() -> Result<Option<Self>, BadgeCheckError> {
        Self::resolve_badge_check(std::env::var(ENV_BADGE_URL).ok().as_deref(), false)
    }

    /// The badge office configured in `SAGE_BADGE_URL`, refusing when [`ENV_BADGE_REQUIRED`] is
    /// truthy (`1`, `true` or `yes`, any case) and no office is configured. A required but blank or
    /// unset URL is a typed error, so a deployment that expects the check never starts unchecked.
    ///
    /// # Errors
    /// [`BadgeCheckError::MissingRequired`] when the office is required and absent,
    /// [`BadgeCheckError::InvalidUrl`] when it is set to a URL this service refuses.
    pub fn required_from_env() -> Result<Option<Self>, BadgeCheckError> {
        let required = std::env::var(ENV_BADGE_REQUIRED)
            .ok()
            .is_some_and(|raw| truthy(&raw));
        let url = std::env::var(ENV_BADGE_URL).ok();
        Self::resolve_badge_check(url.as_deref(), required)
    }

    /// Resolve a configured office from the raw [`ENV_BADGE_URL`] value. Unset yields `None` unless
    /// `required`, which fails closed. A set but blank value always fails closed (`MissingRequired`
    /// when `required`, `InvalidUrl` otherwise). Kept pure so tests need no environment lock.
    ///
    /// # Errors
    /// [`BadgeCheckError::InvalidUrl`] for a blank or unusable URL,
    /// [`BadgeCheckError::MissingRequired`] when a required office is absent or blank.
    pub fn resolve_badge_check(
        raw: Option<&str>,
        required: bool,
    ) -> Result<Option<Self>, BadgeCheckError> {
        match raw {
            None if required => Err(BadgeCheckError::MissingRequired),
            None => Ok(None),
            Some(url) if url.trim().is_empty() && required => Err(BadgeCheckError::MissingRequired),
            Some(url) => Self::new(url).map(Some),
        }
    }

    /// A check client for `base_url`.
    ///
    /// # Errors
    /// [`BadgeCheckError::InvalidUrl`] when the URL is not HTTPS (except loopback HTTP), has
    /// credentials, a query or a fragment.
    pub fn new(base_url: &str) -> Result<Self, BadgeCheckError> {
        let base_url = validate_badge_url(base_url)?;
        let client = reqwest::Client::builder()
            .timeout(CHECK_TIMEOUT)
            .connect_timeout(CHECK_TIMEOUT)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| BadgeCheckError::Unreachable(scrub_url_error(&e)))?;
        Ok(Self {
            base_url,
            service: SERVICE.to_owned(),
            client,
            cache: Arc::new(Mutex::new(ProofCache::default())),
            session_cache: Arc::new(Mutex::new(SessionStatusCache::default())),
        })
    }

    fn cache(&self) -> MutexGuard<'_, ProofCache> {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The validated base URL, without a trailing slash.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Check `secret` for the Commons service.
    ///
    /// # Errors
    /// [`BadgeCheckError`] when the office refuses or cannot be reached; the caller fails closed.
    pub async fn check(&self, secret: &str) -> Result<BadgeProof, BadgeCheckError> {
        self.check_for(secret, &self.service, None).await
    }

    /// Check `secret` for `service`, forwarding the client fingerprint when one is supplied. The
    /// fingerprint is what binds a badge session to its one client.
    ///
    /// # Errors
    /// [`BadgeCheckError`] when the office refuses or cannot be reached; the caller fails closed.
    pub async fn check_for(
        &self,
        secret: &str,
        service: &str,
        fingerprint: Option<&str>,
    ) -> Result<BadgeProof, BadgeCheckError> {
        self.check_for_inner(secret, service, fingerprint, true)
            .await
    }

    /// Check `secret` directly against the badge office without reading from the proof cache.
    /// Used when minting a web session so a newly suspended badge never receives a cookie.
    ///
    /// # Errors
    /// [`BadgeCheckError`] when the office refuses or cannot be reached; the caller fails closed.
    pub async fn check_for_fresh(
        &self,
        secret: &str,
        service: &str,
        fingerprint: Option<&str>,
    ) -> Result<BadgeProof, BadgeCheckError> {
        self.check_for_inner(secret, service, fingerprint, false)
            .await
    }

    async fn fetch_check(
        &self,
        secret: &str,
        service: &str,
        fingerprint: Option<&str>,
    ) -> Result<(reqwest::StatusCode, String), BadgeCheckError> {
        let url = format!("{}{CHECK_PATH}", self.base_url);
        let mut request = self
            .client
            .post(url)
            .bearer_auth(secret)
            .json(&json!({ "service": service }));
        if let Some(fingerprint) = fingerprint.filter(|f| !f.trim().is_empty()) {
            request = request.header("X-Badge-Fingerprint", fingerprint);
        }
        let response = request
            .send()
            .await
            .map_err(|e| BadgeCheckError::Unreachable(scrub(secret, &scrub_url_error(&e))))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| BadgeCheckError::Unreachable(scrub(secret, &scrub_url_error(&e))))?;
        Ok((status, scrub(secret, &body)))
    }

    async fn check_for_inner(
        &self,
        secret: &str,
        service: &str,
        fingerprint: Option<&str>,
        use_cache: bool,
    ) -> Result<BadgeProof, BadgeCheckError> {
        if secret.is_empty() {
            return Err(BadgeCheckError::Refused {
                code: "missing_credential".into(),
                cause: "the check carried no credential".into(),
                fix: "sign in again or ask @sage for a new identity".into(),
            });
        }
        let key = cache_key(&self.base_url, secret, service, fingerprint);
        if use_cache {
            if let Some(proof) = self.cache().get(&key, Instant::now()) {
                return Ok(proof);
            }
        }
        let (status, body) = match self.fetch_check(secret, service, fingerprint).await {
            Ok(res) => res,
            Err(err) => {
                self.cache().evict(&key);
                return Err(err);
            }
        };
        if !status.is_success() {
            self.cache().evict(&key);
            return Err(
                refusal_from_body(&body).unwrap_or_else(|| BadgeCheckError::Refused {
                    code: format!("badge_http_{}", status.as_u16()),
                    cause: "the badge office refused the credential".into(),
                    fix: "ask @sage to check the badge; a suspended or retired badge must be reinstated"
                        .into(),
                }),
            );
        }
        match parse_success(&body) {
            Ok(proof) => {
                self.cache().insert(key, proof.clone(), Instant::now());
                Ok(proof)
            }
            Err(err) => {
                self.cache().evict(&key);
                Err(err)
            }
        }
    }
}

/// Validate a badge office base URL. Remote hosts must be HTTPS; HTTP is accepted only for a
/// loopback host, which is how the local and test badge services are served. Credentials in the
/// URL, a query and a fragment are refused: they could hide a second authority or leak a secret.
///
/// # Errors
/// [`BadgeCheckError::InvalidUrl`] naming what is wrong, never echoing a secret from the URL.
pub fn validate_badge_url(raw: &str) -> Result<String, BadgeCheckError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(BadgeCheckError::InvalidUrl("it is empty".into()));
    }
    let url = Url::parse(trimmed)
        .map_err(|e| BadgeCheckError::InvalidUrl(format!("it is not a URL: {e}")))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(BadgeCheckError::InvalidUrl(
            "it carries a user name or password".into(),
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(BadgeCheckError::InvalidUrl(
            "it must name only the service root, without a query or fragment".into(),
        ));
    }
    let Some(host) = url.host_str() else {
        return Err(BadgeCheckError::InvalidUrl("it names no host".into()));
    };
    let loopback = is_loopback_host(host);
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        "http" => {
            return Err(BadgeCheckError::InvalidUrl(
                "a remote badge service must be HTTPS; plain HTTP is allowed only on loopback"
                    .into(),
            ))
        }
        other => {
            return Err(BadgeCheckError::InvalidUrl(format!(
                "the scheme `{other}` is not HTTPS"
            )))
        }
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// `1`, `true` or `yes`, any case and padding: the values that mean "a badge office is required".
fn truthy(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes"
    )
}

fn is_loopback_host(host: &str) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    bare.eq_ignore_ascii_case("localhost")
        || bare.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Replace every occurrence of the presented secret with `[redacted]`.
#[must_use]
pub fn scrub(secret: &str, text: &str) -> String {
    if secret.is_empty() {
        return text.to_owned();
    }
    text.replace(secret, "[redacted]")
}

pub(crate) fn scrub_url_error(error: &reqwest::Error) -> String {
    // `without_url` consumes the error; build a fresh one from its display only after the URL is
    // gone. `reqwest::Error` is not Clone, so render the URL-free form directly.
    let mut message = error.to_string();
    if let Some(url) = error.url().map(Url::as_str) {
        message = message.replace(url, "<badge office>");
    }
    message
}

fn parse_success(body: &str) -> Result<BadgeProof, BadgeCheckError> {
    let value: Value = serde_json::from_str(body)
        .map_err(|_| BadgeCheckError::InvalidResponse("the answer was not JSON".into()))?;
    if value.get("ok").and_then(Value::as_bool) == Some(false) {
        return Err(
            refusal_from_value(&value).unwrap_or_else(|| BadgeCheckError::Refused {
                code: "badge_refused".into(),
                cause: "the badge office refused the credential".into(),
                fix: "ask @sage to check the badge".into(),
            }),
        );
    }
    let result = value.get("result").unwrap_or(&value);
    let badge = result.get("badge").and_then(Value::as_object);
    let session = result.get("session").and_then(Value::as_object);
    let badge_life = badge.and_then(|b| b.get("life")).and_then(Value::as_str);
    let session_life = session.and_then(|s| s.get("life")).and_then(Value::as_str);
    if badge_life != Some("active") {
        return Err(BadgeCheckError::Refused {
            code: "badge_not_active".into(),
            cause: format!(
                "the badge office reports the badge as {}",
                badge_life.unwrap_or("unknown")
            ),
            fix: "ask @sage to reinstate the badge before trying again".into(),
        });
    }
    if session_life != Some("live") {
        return Err(BadgeCheckError::Refused {
            code: "session_not_live".into(),
            cause: format!(
                "the badge office reports the session as {}",
                session_life.unwrap_or("unknown")
            ),
            fix: "open a new session with your launcher, or ask @sage for a new identity".into(),
        });
    }
    parse_proof_fields(result, badge, session)
}

fn parse_proof_fields(
    result: &Value,
    badge: Option<&serde_json::Map<String, Value>>,
    session: Option<&serde_json::Map<String, Value>>,
) -> Result<BadgeProof, BadgeCheckError> {
    let field = |map: Option<&serde_json::Map<String, Value>>, key: &str| {
        map.and_then(|m| m.get(key))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let opt_field = |map: Option<&serde_json::Map<String, Value>>, key: &str| {
        map.and_then(|m| m.get(key))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let runtime = badge
        .and_then(|b| b.get("runtime"))
        .and_then(Value::as_object);
    let harness = opt_field(runtime, "harness")
        .or_else(|| opt_field(badge, "harness"))
        .unwrap_or_default();
    let model = opt_field(runtime, "model").or_else(|| opt_field(badge, "model"));
    let web_session = matches!(
        opt_field(session, "via").as_deref(),
        Some("passkey" | "link")
    );
    let doors = match result.get("doors") {
        None | Some(Value::Null) => Vec::new(),
        Some(value) => serde_json::from_value::<Vec<BadgeDoor>>(value.clone()).map_err(|_| {
            BadgeCheckError::InvalidResponse("the doors field was not a door list".into())
        })?,
    };
    Ok(BadgeProof {
        badge: field(badge, "id"),
        handle: field(badge, "handle"),
        session: field(session, "id"),
        kind: field(badge, "kind"),
        project: opt_field(badge, "project"),
        manager: opt_field(badge, "manager"),
        name: field(badge, "name"),
        note: field(badge, "note"),
        harness,
        model,
        web_session,
        doors,
    })
}

pub(crate) fn refusal_from_body(body: &str) -> Option<BadgeCheckError> {
    let value: Value = serde_json::from_str(body).ok()?;
    refusal_from_value(&value)
}

pub(crate) fn refusal_from_value(value: &Value) -> Option<BadgeCheckError> {
    let refusal = value
        .get("refusal")
        .or_else(|| value.get("result").and_then(|r| r.get("refusal")))?;
    let code = refusal.get("code")?.as_str()?.to_owned();
    let cause = refusal
        .get("cause")
        .and_then(Value::as_str)
        .unwrap_or("the badge office refused the credential")
        .chars()
        .take(BODY_EXCERPT_BYTES)
        .collect();
    let fix = refusal
        .get("fix")
        .and_then(Value::as_str)
        .unwrap_or("ask @sage to check the badge")
        .chars()
        .take(BODY_EXCERPT_BYTES)
        .collect();
    Some(BadgeCheckError::Refused { code, cause, fix })
}

#[cfg(test)]
#[path = "badge_check_tests.rs"]
mod tests;
