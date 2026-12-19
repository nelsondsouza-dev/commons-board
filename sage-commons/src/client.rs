//! The client the CLI and the MCP server share: it posts an [`Op`] to the HTTP API and returns the
//! outcome or the refusal, with its cause and fix.

use crate::ids::CommandId;
use crate::ops::Op;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};

#[path = "client_sse.rs"]
mod sse;
pub use sse::{EventStream, SseEvent};

/// A refusal as the server sent it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Refused {
    pub code: String,
    pub status: u16,
    pub cause: String,
    pub fix: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("{}: {} Fix: {}", .0.code, .0.cause, .0.fix)]
    Refused(Refused),
    #[error("cannot reach Commons at {url}: {why}. Fix: start it with `commons serve`, or set COMMONS_URL")]
    Transport { url: String, why: String },
    #[error("Commons sent a reply that is not understood: {0}")]
    Reply(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub value: Value,
    /// A new token, shown once; the server also wrote it to the identity's token file.
    pub token: Option<String>,
    /// A one-time web sign-in code (`web-link`), shown once.
    pub code: Option<String>,
    pub replayed: bool,
}

/// One operation as `GET /ops` describes it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct OpInfo {
    pub name: String,
    pub access: String,
    pub needs: String,
    pub summary: String,
    pub input: Value,
}

impl Reply {
    /// The outcome with its new token, if any, merged in: what the CLI prints and MCP returns.
    #[must_use]
    pub fn with_token(self) -> Value {
        let mut value = self.value;
        if let Value::Object(map) = &mut value {
            if let Some(token) = self.token {
                map.insert("token".into(), Value::String(token));
            }
            if let Some(code) = self.code {
                map.insert("code".into(), Value::String(code));
            }
        }
        value
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct BadgeFingerprint {
    harness: String,
    harness_session: Option<String>,
    host: String,
    cwd: String,
    pid: u32,
    process_start: String,
}

const HARNESS_ENVS: &[(&str, &[&str])] = &[
    (
        "claude-code",
        &["CLAUDE_SESSION_ID", "CLAUDE_CODE_SESSION_ID"],
    ),
    ("codex", &["CODEX_SESSION_ID", "CODEX_THREAD_ID"]),
    ("opencode", &["OPENCODE_SESSION_ID"]),
    (
        "gemini",
        &["GEMINI_SESSION_ID", "ANTIGRAVITY_CONVERSATION_ID"],
    ),
];

fn env_first(env_lookup: &dyn Fn(&str) -> Option<String>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .filter_map(|key| env_lookup(key))
        .find(|value| !value.trim().is_empty())
}

fn proc_self_start() -> Option<String> {
    let text = std::fs::read_to_string("/proc/self/stat").ok()?;
    let close = text.rfind(')')?;
    let rest = text.get(close + 1..)?;
    rest.split_whitespace()
        .nth(19)
        .filter(|field| !field.is_empty())
        .map(str::to_owned)
}

fn collect_fingerprint(
    env_lookup: &dyn Fn(&str) -> Option<String>,
    cwd: &Path,
) -> BadgeFingerprint {
    let explicit_harness = env_first(env_lookup, &["SAGE_HARNESS"]);
    let detected = HARNESS_ENVS
        .iter()
        .find_map(|(name, vars)| env_first(env_lookup, vars).map(|sid| ((*name).to_owned(), sid)));
    let (harness, harness_session) = match (explicit_harness, detected) {
        (Some(h), Some((_, sid))) => (h, Some(sid)),
        (Some(h), None) => (h, None),
        (None, Some((h, sid))) => (h, Some(sid)),
        (None, None) => ("commons".to_owned(), None),
    };
    let host =
        env_first(env_lookup, &["HOSTNAME", "HOST"]).unwrap_or_else(|| "localhost".to_owned());
    let process_start = env_first(env_lookup, &["SAGE_PROCESS_START"])
        .or_else(proc_self_start)
        .unwrap_or_else(|| "unknown".to_owned());
    BadgeFingerprint {
        harness,
        harness_session,
        host,
        cwd: cwd.display().to_string(),
        pid: std::process::id(),
        process_start,
    }
}

fn collect_fingerprint_json() -> String {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let fp = collect_fingerprint(&|key| std::env::var(key).ok(), &cwd);
    serde_json::to_string(&fp).unwrap_or_default()
}

/// Which credential kind the client resolved and sends as `Authorization: Bearer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialKind {
    BadgeSession,
    Token,
}

impl CredentialKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BadgeSession => "badge_session",
            Self::Token => "token",
        }
    }
}

/// A resolved client credential and its kind. `Debug` redacts the secret value.
#[derive(Clone, PartialEq, Eq)]
pub struct ResolvedCredential {
    pub secret: String,
    pub kind: CredentialKind,
    pub path: Option<PathBuf>,
}

impl fmt::Debug for ResolvedCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedCredential")
            .field("secret", &"<redacted>")
            .field("kind", &self.kind)
            .field("path", &self.path)
            .finish()
    }
}

fn validate_safe_handle(handle: &str) -> Result<&str, String> {
    let valid = !handle.is_empty()
        && handle.len() <= 32
        && handle
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && handle
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if valid {
        Ok(handle)
    } else {
        Err(format!(
            "invalid handle `{handle}`: must be a safe single-segment handle"
        ))
    }
}

/// Map a Commons handle to its badge session filename in one place:
/// `nelson` -> `owner.session`, every other valid handle `<h>` -> `<h>.session`.
///
/// # Errors
/// When `handle` is empty, contains path separators, `..`, NUL, or unsafe characters.
pub fn badge_session_filename(handle: &str) -> Result<String, String> {
    let safe = validate_safe_handle(handle)?;
    if safe == "nelson" {
        Ok("owner.session".to_owned())
    } else {
        Ok(format!("{safe}.session"))
    }
}

/// Resolve the badge sessions directory (`<SAGE_HOME>/badge/sessions`) for a Commons `data_dir`.
#[must_use]
pub fn badge_sessions_dir(
    data_dir: &Path,
    explicit_data_dir: bool,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> PathBuf {
    if let Some(badge_home) = env_first(env_lookup, &["SAGE_BADGE_HOME"]) {
        return PathBuf::from(badge_home.trim()).join("sessions");
    }
    if !explicit_data_dir {
        if let Some(sage_home) = env_first(env_lookup, &["SAGE_HOME"]) {
            return PathBuf::from(sage_home.trim())
                .join("badge")
                .join("sessions");
        }
    }
    if data_dir.file_name() == Some(OsStr::new("commons")) {
        return data_dir
            .parent()
            .unwrap_or(data_dir)
            .join("badge")
            .join("sessions");
    }
    data_dir.join("badge").join("sessions")
}

/// Resolve a handle's credential in one shared place (CLI, MCP, and doctor):
/// 1. If the mapped `<sessions_dir>/<session_file>` exists, is readable, and non-empty (trimmed),
///    use it as [`CredentialKind::BadgeSession`].
/// 2. Otherwise read `<tokens_dir>/<handle>` as [`CredentialKind::Token`].
///
/// # Errors
/// When `handle` is invalid or neither credential is readable and non-empty.
pub fn resolve_handle_credential(
    sessions_dir: &Path,
    tokens_dir: &Path,
    handle: &str,
) -> Result<ResolvedCredential, String> {
    let session_filename = badge_session_filename(handle)?;
    let session_path = sessions_dir.join(&session_filename);
    if let Ok(text) = std::fs::read_to_string(&session_path) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return Ok(ResolvedCredential {
                secret: trimmed.to_owned(),
                kind: CredentialKind::BadgeSession,
                path: Some(session_path),
            });
        }
    }
    let token_path = tokens_dir.join(handle);
    let text = std::fs::read_to_string(&token_path).map_err(|e| {
        format!(
            "cannot read {}: {e}. Fix: ask the chief to issue it, or use --token",
            token_path.display()
        )
    })?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(format!(
            "token file {} is empty. Fix: ask the chief to reissue it, or use --token",
            token_path.display()
        ));
    }
    Ok(ResolvedCredential {
        secret: trimmed.to_owned(),
        kind: CredentialKind::Token,
        path: Some(token_path),
    })
}

pub struct Client {
    http: reqwest::Client,
    base: String,
    token: Option<String>,
    credential_kind: Option<CredentialKind>,
    fingerprint: String,
}

impl Client {
    #[must_use]
    pub fn new(base: &str, token: Option<String>) -> Self {
        let credential_kind = token.as_ref().map(|_| CredentialKind::Token);
        Self {
            http: reqwest::Client::new(),
            base: base.trim_end_matches('/').to_owned(),
            token,
            credential_kind,
            fingerprint: collect_fingerprint_json(),
        }
    }

    #[must_use]
    pub fn from_credential(base: &str, credential: Option<ResolvedCredential>) -> Self {
        let (token, credential_kind) = match credential {
            Some(c) => (Some(c.secret), Some(c.kind)),
            None => (None, None),
        };
        Self {
            http: reqwest::Client::new(),
            base: base.trim_end_matches('/').to_owned(),
            token,
            credential_kind,
            fingerprint: collect_fingerprint_json(),
        }
    }

    #[must_use]
    pub fn credential_kind(&self) -> Option<CredentialKind> {
        self.credential_kind
    }

    fn transport(&self, e: &reqwest::Error) -> ClientError {
        ClientError::Transport {
            url: self.base.clone(),
            why: e.to_string(),
        }
    }

    /// The same client with a hard timeout on every request, for a caller that must not wait (the
    /// hook that runs before each prompt).
    #[must_use]
    pub fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.http = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        self
    }

    fn authorize(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.token {
            Some(token) => {
                let kind = self.credential_kind.unwrap_or(CredentialKind::Token);
                tracing::debug!(credential_kind = kind.as_str(), "sending commons request");
                let mut req = request.bearer_auth(token);
                if let Ok(fp) = reqwest::header::HeaderValue::from_str(&self.fingerprint) {
                    req = req.header("X-Badge-Fingerprint", fp);
                }
                req
            }
            None => request,
        }
    }

    /// Send a request once with this client's selected credential and return the reply body, or the
    /// refusal in it. Never retries with another credential.
    async fn send(&self, request: reqwest::RequestBuilder) -> Result<Value, ClientError> {
        let request = self.authorize(request);
        let response = request.send().await.map_err(|e| self.transport(&e))?;
        let json: Value = response
            .json()
            .await
            .map_err(|e| ClientError::Reply(e.to_string()))?;
        match json.get("refused") {
            Some(refused) => Err(ClientError::Refused(
                serde_json::from_value(refused.clone())
                    .map_err(|e| ClientError::Reply(e.to_string()))?,
            )),
            None => Ok(json),
        }
    }

    /// Open the live SSE stream (`GET /api/commons/v1/events`). Never retries on `401`/`403` or
    /// any refusal.
    ///
    /// # Errors
    /// [`ClientError`] for a refusal, a transport failure or an unreadable reply.
    pub async fn events(&self) -> Result<EventStream, ClientError> {
        let url = format!("{}/api/commons/v1/events", self.base);
        let req = self
            .authorize(self.http.get(&url))
            .header(reqwest::header::ACCEPT, "text/event-stream");
        let response = req.send().await.map_err(|e| self.transport(&e))?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response
                .text()
                .await
                .map_err(|e| ClientError::Reply(e.to_string()))?;
            if let Ok(json) = serde_json::from_str::<Value>(&body) {
                if let Some(refused) = json.get("refused") {
                    return Err(ClientError::Refused(
                        serde_json::from_value(refused.clone())
                            .map_err(|e| ClientError::Reply(e.to_string()))?,
                    ));
                }
            }
            return Err(ClientError::Reply(format!(
                "unexpected HTTP {status} from {url}: {body}"
            )));
        }
        Ok(EventStream::new(self.base.clone(), response))
    }

    /// The operations this client's identity may call (all of them without a token).
    ///
    /// # Errors
    /// [`ClientError`] for a refusal, a transport failure or an unreadable reply.
    pub async fn list_ops(&self) -> Result<Vec<OpInfo>, ClientError> {
        let url = format!("{}/api/commons/v1/ops", self.base);
        let json = self.send(self.http.get(&url)).await?;
        serde_json::from_value(json["ops"].clone()).map_err(|e| ClientError::Reply(e.to_string()))
    }

    /// Post one operation. A write carries the command id as its `Idempotency-Key`, so a retry
    /// with the same id converges.
    ///
    /// # Errors
    /// [`ClientError`] for a refusal, a transport failure or an unreadable reply.
    pub async fn call(&self, op: &Op, command_id: &CommandId) -> Result<Reply, ClientError> {
        let mut body = serde_json::to_value(op).map_err(|e| ClientError::Reply(e.to_string()))?;
        body.as_object_mut().map(|map| map.remove("op"));
        let url = format!("{}/api/commons/v1/ops/{}", self.base, op.name());
        let post = self
            .http
            .post(&url)
            .header("Idempotency-Key", command_id.as_str())
            .json(&body);
        let json = self.send(post).await?;
        let value = json
            .get("ok")
            .cloned()
            .ok_or_else(|| ClientError::Reply(json.to_string()))?;
        Ok(Reply {
            value,
            token: json.get("token").and_then(Value::as_str).map(str::to_owned),
            code: json.get("code").and_then(Value::as_str).map(str::to_owned),
            replayed: json.get("replayed").and_then(Value::as_bool) == Some(true),
        })
    }
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
