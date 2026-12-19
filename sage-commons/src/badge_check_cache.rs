use crate::badge_check::BadgeProof;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub(crate) const PROOF_CACHE_TTL: Duration = Duration::from_secs(5);
pub(crate) const PROOF_CACHE_MAX_ENTRIES: usize = 256;

#[derive(Debug)]
pub(crate) struct TtlCache<V> {
    entries: HashMap<[u8; 32], (V, Instant)>,
}

impl<V> Default for TtlCache<V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }
}

pub(crate) type ProofCache = TtlCache<BadgeProof>;
pub(crate) type SessionStatusCache = TtlCache<()>;

impl<V: Clone> TtlCache<V> {
    pub(crate) fn get(&mut self, key: &[u8; 32], now: Instant) -> Option<V> {
        let (value, expires_at) = self.entries.get(key)?;
        if now < *expires_at {
            Some(value.clone())
        } else {
            self.entries.remove(key);
            None
        }
    }

    pub(crate) fn insert(&mut self, key: [u8; 32], value: V, now: Instant) {
        if self.entries.len() >= PROOF_CACHE_MAX_ENTRIES {
            self.entries.retain(|_, (_, exp)| now < *exp);
            if self.entries.len() >= PROOF_CACHE_MAX_ENTRIES {
                self.entries.clear();
            }
        }
        self.entries.insert(key, (value, now + PROOF_CACHE_TTL));
    }

    pub(crate) fn evict(&mut self, key: &[u8; 32]) {
        self.entries.remove(key);
    }
}

pub(crate) fn cache_key(
    base_url: &str,
    secret: &str,
    service: &str,
    fingerprint: Option<&str>,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(base_url.as_bytes());
    hasher.update([0]);
    hasher.update(service.as_bytes());
    hasher.update([0]);
    if let Some(fp) = fingerprint.filter(|f| !f.trim().is_empty()) {
        hasher.update(fp.as_bytes());
    }
    hasher.update([0]);
    hasher.update(secret.as_bytes());
    hasher.finalize().into()
}

pub(crate) fn session_status_cache_key(
    base_url: &str,
    session_id: &str,
    badge_id: &str,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in [base_url, session_id, badge_id] {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update([0]);
        hasher.update(part.as_bytes());
    }
    hasher.finalize().into()
}
