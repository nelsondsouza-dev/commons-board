//! High-entropy fencing tokens for effect claims.
//!
//! Every claim gets a fresh token stored beside the effect. A finish must
//! present both the current owner/attempt and that exact token, so a worker
//! whose lease was taken over can never finish the newer attempt even if it
//! somehow reuses the old owner and attempt number.

use std::fs::File;
use std::io::Read as _;

use rusqlite::{params, Connection, OptionalExtension};

use super::parse;
use crate::effect::EffectState;
use crate::error::{StoreError, TransitionError};
use crate::ids::EffectId;

const FENCE_BYTES: usize = 32;

/// Generate a fresh cryptographic fence from the operating system's random
/// source. Failure is fatal to the claim: no token means no claim.
pub(crate) fn new_token() -> Result<String, StoreError> {
    let mut bytes = [0_u8; FENCE_BYTES];
    File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|error| {
            StoreError::FenceUnavailable(format!("operating system randomness: {error}"))
        })?;
    Ok(hex_encode(&bytes))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[usize::from(byte >> 4)] as char);
        out.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    out
}

pub(crate) fn remember(conn: &Connection, id: EffectId, token: &str) -> Result<(), StoreError> {
    let updated = conn
        .prepare_cached("UPDATE effects SET fence = ?2 WHERE id = ?1")?
        .execute(params![id.0, token])?;
    if updated == 1 {
        Ok(())
    } else {
        Err(StoreError::UnknownEffect(id))
    }
}

pub(crate) fn clear(conn: &Connection, id: EffectId) -> Result<(), StoreError> {
    conn.prepare_cached("UPDATE effects SET fence = NULL WHERE id = ?1")?
        .execute([id.0])?;
    Ok(())
}

/// Refuse a finish whose owner/attempt or fence token is not the current
/// claim. Runs under the caller's transaction.
pub(crate) fn verify(
    conn: &Connection,
    id: EffectId,
    attempt: u32,
    presented: &str,
) -> Result<(), StoreError> {
    let row: Option<(Option<String>, String)> = conn
        .prepare_cached("SELECT fence, state FROM effects WHERE id = ?1")?
        .query_row([id.0], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    let (stored, state) = row.ok_or(StoreError::UnknownEffect(id))?;
    let state: EffectState = parse(&state)?;
    let attempt_matches = state.claimed_attempt() == Some(attempt);
    let fence_matches = stored
        .as_deref()
        .is_some_and(|token| constant_time_eq(token, presented));
    if attempt_matches && fence_matches {
        Ok(())
    } else {
        Err(TransitionError::StaleClaim.into())
    }
}

fn constant_time_eq(left: &str, right: &str) -> bool {
    let (left, right) = (left.as_bytes(), right.as_bytes());
    let mut difference = u8::from(left.len() != right.len());
    let longest = left.len().max(right.len());
    for index in 0..longest {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        difference |= a ^ b;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_high_entropy_hex_and_distinct() {
        let first = new_token().expect("random token");
        let second = new_token().expect("random token");
        assert_eq!(first.len(), FENCE_BYTES * 2);
        assert!(first.chars().all(|ch| ch.is_ascii_hexdigit()));
        assert_ne!(first, second, "each claim needs a fresh fence");
    }

    #[test]
    fn constant_time_compare_accepts_only_equal_tokens() {
        assert!(constant_time_eq("deadbeef", "deadbeef"));
        assert!(!constant_time_eq("deadbeef", "deadbeee"));
        assert!(!constant_time_eq("deadbeef", "deadbeef00"));
        assert!(!constant_time_eq("", "0"));
        assert!(constant_time_eq("", ""));
    }
}
