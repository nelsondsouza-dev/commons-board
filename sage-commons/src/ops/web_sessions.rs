//! Store-level web session helpers for owner phone passkey sign-in and sliding expiry.

use crate::identity::Life;
use crate::ids::{Handle, Kind, Millis};
use crate::refusal::Refusal;
use crate::store::{agents, web, Store};
use rusqlite::TransactionBehavior;

/// Open a 30-day sliding web session for an active `owner` identity matching `handle`.
///
/// # Errors
/// [`Refusal::BadgeRefused`] or [`Refusal::IdentityRetired`] when no live owner matches `handle`.
pub fn open_owner_passkey_session(
    store: &Store,
    handle: &str,
    badge_session_id: &str,
    badge_id: &str,
    now: Millis,
) -> Result<String, Refusal> {
    let handle = Handle::new(handle).map_err(|e| Refusal::BadgeRefused {
        cause: format!("the badge office returned an invalid handle: {e}"),
        fix: "check the owner badge handle in the badge office".into(),
    })?;
    store.with(|inner| {
        let tx = inner
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(who) = agents::live_by_handle(&tx, &handle)? else {
            if let Some(Life::Retired { at, by, reason }) = agents::retired_holders(&tx, &handle)?
                .into_iter()
                .next()
                .map(|r| r.lifecycle)
            {
                return Err(Refusal::IdentityRetired {
                    handle: format!("@{}", handle.as_str()),
                    at,
                    by: agents::name_of(&tx, &by),
                    reason,
                });
            }
            return Err(Refusal::BadgeRefused {
                cause: format!(
                    "no active owner identity @{} exists in Commons",
                    handle.as_str()
                ),
                fix: "run `commons init` or check the owner handle".into(),
            });
        };
        if who.kind != Kind::Owner || !who.lifecycle.is_live() {
            return Err(Refusal::BadgeRefused {
                cause: format!(
                    "@{} is a {}, not an active owner",
                    handle.as_str(),
                    who.kind.as_str()
                ),
                fix: "sign in with an active owner identity".into(),
            });
        }
        let secret = web::open_sliding_session(&tx, &who.id, badge_session_id, badge_id, now)?;
        tx.commit()?;
        Ok(secret)
    })
}

/// Inspect whether `secret` belongs to a Commons-managed web session.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn web_session_state(
    store: &Store,
    secret: &str,
    now: Millis,
) -> Result<web::SessionState, Refusal> {
    store.with(|inner| {
        let tx = inner
            .conn
            .transaction_with_behavior(TransactionBehavior::Deferred)?;
        web::session_state(&tx, secret, now)
    })
}

/// Slide an active, live sliding web session forward to `now + PHONE_WEB_SESSION_SECS`.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn touch_sliding_web_session(
    store: &Store,
    secret: &str,
    now: Millis,
) -> Result<bool, Refusal> {
    store.with(|inner| {
        let tx = inner
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let slid = web::touch_sliding_session(&tx, secret, now)?;
        tx.commit()?;
        Ok(slid)
    })
}

/// Revoke every web session and pending sign-in link for the identity holding `secret`.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn close_all_web_sessions(store: &Store, secret: &str, now: Millis) -> Result<usize, Refusal> {
    store.with(|inner| {
        let tx = inner
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let revoked = web::close_all_sessions(&tx, secret, now)?;
        tx.commit()?;
        Ok(revoked)
    })
}
