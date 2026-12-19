//! Server-to-server authorization code exchange against the Badge Office (`AUTH-BADGE-1`).

use crate::badge_check::cache::{session_status_cache_key, SessionStatusCache};
use crate::badge_check::{
    refusal_from_body, refusal_from_value, scrub, scrub_url_error, BadgeCheck, BadgeCheckError,
};
use serde_json::{json, Value};
use std::sync::MutexGuard;
use std::time::Instant;

const EXCHANGE_PATH: &str = "/api/badge/v1/auth-code/exchange";
const SESSION_STATUS_PATH: &str = "/api/badge/v1/auth-code/session-status";

/// Verified outcome of exchanging a single-use phone passkey authorization code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthCodeExchange {
    pub badge_id: String,
    pub handle: String,
    pub kind: String,
    pub door: String,
    pub passkey_verified: bool,
    pub session_id: String,
    pub session_expires_at_ms: i64,
}

fn required_non_empty_str(value: &Value, field: &str) -> Result<String, BadgeCheckError> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            BadgeCheckError::InvalidResponse(format!("missing or empty `{field}` field"))
        })
}

fn parse_exchange_body(
    body: &str,
    expected_door: &str,
) -> Result<AuthCodeExchange, BadgeCheckError> {
    let value: Value = serde_json::from_str(body)
        .map_err(|_| BadgeCheckError::InvalidResponse("the answer was not JSON".into()))?;
    match value.get("ok").and_then(Value::as_bool) {
        Some(true) => {}
        Some(false) => {
            return Err(
                refusal_from_value(&value).unwrap_or_else(|| BadgeCheckError::Refused {
                    code: "badge_refused".into(),
                    cause: "the badge office refused the authorization code".into(),
                    fix: "start passkey sign-in again".into(),
                }),
            );
        }
        None => {
            return Err(BadgeCheckError::InvalidResponse(
                "missing boolean `ok` field".into(),
            ));
        }
    }
    let passkey_verified = value
        .get("passkey_verified")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !passkey_verified {
        return Err(BadgeCheckError::Refused {
            code: "passkey_not_verified".into(),
            cause: "the badge office did not verify a passkey for this code".into(),
            fix: "sign in with your passkey and try again".into(),
        });
    }
    let door = required_non_empty_str(&value, "door")?;
    if door != expected_door {
        return Err(BadgeCheckError::Refused {
            code: "wrong_door".into(),
            cause: format!("authorization code was minted for `{door}`, not `{expected_door}`"),
            fix: "start passkey sign-in from Commons".into(),
        });
    }
    let kind = required_non_empty_str(&value, "kind")?;
    if kind != "owner" {
        return Err(BadgeCheckError::Refused {
            code: "owner_required".into(),
            cause: format!("passkey web sign-in requires an owner badge, got `{kind}`"),
            fix: "sign in with the owner badge".into(),
        });
    }
    let session_expires_at_ms = value
        .get("session_expires_at_ms")
        .and_then(Value::as_i64)
        .ok_or_else(|| {
            BadgeCheckError::InvalidResponse("missing integer `session_expires_at_ms` field".into())
        })?;
    Ok(AuthCodeExchange {
        badge_id: required_non_empty_str(&value, "badge_id")?,
        handle: required_non_empty_str(&value, "handle")?,
        kind,
        door,
        passkey_verified,
        session_id: required_non_empty_str(&value, "session_id")?,
        session_expires_at_ms,
    })
}

impl BadgeCheck {
    /// Exchange a one-time callback `code` for an owner passkey sign-in assertion bound to `door`.
    ///
    /// # Errors
    /// [`BadgeCheckError`] when the badge office refuses, is unreachable, or fails validation.
    pub async fn exchange_auth_code(
        &self,
        code: &str,
        door: &str,
    ) -> Result<AuthCodeExchange, BadgeCheckError> {
        let code = code.trim();
        if code.is_empty() {
            return Err(BadgeCheckError::Refused {
                code: "missing_credential".into(),
                cause: "the callback carried no authorization code".into(),
                fix: "start passkey sign-in again".into(),
            });
        }
        let url = format!("{}{EXCHANGE_PATH}", self.base_url);
        let response = self
            .client
            .post(url)
            .json(&json!({ "code": code, "door": door }))
            .send()
            .await
            .map_err(|e| BadgeCheckError::Unreachable(scrub(code, &scrub_url_error(&e))))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| BadgeCheckError::Unreachable(scrub(code, &scrub_url_error(&e))))?;
        if !status.is_success() {
            let scrubbed = scrub(code, &body);
            return Err(
                refusal_from_body(&scrubbed).unwrap_or_else(|| BadgeCheckError::Refused {
                    code: format!("badge_http_{}", status.as_u16()),
                    cause: "the badge office refused the authorization code".into(),
                    fix: "start passkey sign-in again".into(),
                }),
            );
        }
        parse_exchange_body(&body, door)
    }

    fn session_cache(&self) -> MutexGuard<'_, SessionStatusCache> {
        self.session_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Check whether a badge-backed phone passkey session and its owner badge are still live.
    ///
    /// # Errors
    /// [`BadgeCheckError`] when the badge office refuses, is unreachable, or fails validation.
    pub async fn check_session_live(
        &self,
        session_id: &str,
        badge_id: &str,
    ) -> Result<(), BadgeCheckError> {
        self.check_session_live_at(session_id, badge_id, true, Instant::now())
            .await
    }

    #[cfg(test)]
    pub(crate) async fn check_session_live_fresh(
        &self,
        session_id: &str,
        badge_id: &str,
    ) -> Result<(), BadgeCheckError> {
        self.check_session_live_at(session_id, badge_id, false, Instant::now())
            .await
    }

    pub(crate) async fn check_session_live_at(
        &self,
        session_id: &str,
        badge_id: &str,
        use_cache: bool,
        now: Instant,
    ) -> Result<(), BadgeCheckError> {
        let session_id = session_id.trim();
        let badge_id = badge_id.trim();
        if session_id.is_empty() || badge_id.is_empty() {
            return Err(BadgeCheckError::Refused {
                code: "missing_credential".into(),
                cause: "the web session is missing its badge session or badge id".into(),
                fix: "sign in with your passkey again".into(),
            });
        }
        let key = session_status_cache_key(&self.base_url, session_id, badge_id);
        if use_cache && self.session_cache().get(&key, now).is_some() {
            return Ok(());
        }
        let url = format!("{}{SESSION_STATUS_PATH}", self.base_url);
        let response = match self
            .client
            .post(url)
            .json(&json!({ "session_id": session_id, "badge_id": badge_id }))
            .send()
            .await
        {
            Ok(res) => res,
            Err(e) => {
                self.session_cache().evict(&key);
                return Err(BadgeCheckError::Unreachable(scrub_url_error(&e)));
            }
        };
        let status = response.status();
        let body = match response.text().await {
            Ok(body) => body,
            Err(e) => {
                self.session_cache().evict(&key);
                return Err(BadgeCheckError::Unreachable(scrub_url_error(&e)));
            }
        };
        if status != reqwest::StatusCode::OK {
            self.session_cache().evict(&key);
            return Err(
                refusal_from_body(&body).unwrap_or_else(|| BadgeCheckError::Refused {
                    code: format!("badge_http_{}", status.as_u16()),
                    cause: "the badge office refused the passkey session".into(),
                    fix: "sign in with your passkey again".into(),
                }),
            );
        }
        match parse_session_status_body(&body) {
            Ok(()) => {
                self.session_cache().insert(key, (), now);
                Ok(())
            }
            Err(err) => {
                self.session_cache().evict(&key);
                Err(err)
            }
        }
    }
}

fn parse_session_status_body(body: &str) -> Result<(), BadgeCheckError> {
    let value: Value = serde_json::from_str(body)
        .map_err(|_| BadgeCheckError::InvalidResponse("the answer was not JSON".into()))?;
    match value.get("ok").and_then(Value::as_bool) {
        Some(true) => {}
        Some(false) => {
            return Err(
                refusal_from_value(&value).unwrap_or_else(|| BadgeCheckError::Refused {
                    code: "badge_refused".into(),
                    cause: "the badge office refused the passkey session".into(),
                    fix: "sign in with your passkey again".into(),
                }),
            );
        }
        None => {
            return Err(BadgeCheckError::InvalidResponse(
                "missing boolean `ok` field".into(),
            ));
        }
    }
    match value.get("live").and_then(Value::as_bool) {
        Some(true) => Ok(()),
        Some(false) => Err(BadgeCheckError::Refused {
            code: "session_not_live".into(),
            cause: "the badge office reports the passkey session is not live".into(),
            fix: "sign in with your passkey again".into(),
        }),
        None => Err(BadgeCheckError::InvalidResponse(
            "missing boolean `live` field".into(),
        )),
    }
}

#[cfg(test)]
#[path = "badge_exchange_tests.rs"]
mod tests;
