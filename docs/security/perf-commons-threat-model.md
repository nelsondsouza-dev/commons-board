# Threat model: `PERF-COMMONS-1` `ProofCache` & `LEFT JOIN agents` Message Reads

Scope: `sage-commons/src/badge_check_cache.rs`, `sage-commons/src/badge_check.rs`, `sage-commons/src/server.rs`, `sage-commons/src/web.rs`, `sage-commons/src/store/messages.rs`, `sage-commons/src/lib.rs`, and `sage-commons/src/perf_tests.rs`.

## Boundary 1 (`T1`): 5s fail-closed `ProofCache` on `BadgeCheck` and fresh web session gate

- Asset: Badge verification enforcement across Commons API/MCP endpoints and web session cookie issuance (`/web/login`, `/web/link`) in `sage-commons/src/badge_check.rs`, `sage-commons/src/badge_check_cache.rs`, `sage-commons/src/server.rs`, and `sage-commons/src/web.rs`.
- Threat:
  1. Cache key collision or credential leakage across different badge URLs, services, client fingerprints, or tokens.
  2. Serving cached refusals/errors or retaining stale valid proofs after a badge check fails (HTTP 4xx/5xx, unreachable office, truncated body, or suspended/retired badge in a 200 payload).
  3. Unbounded memory growth under high token churn.
  4. Minting a long-lived 12h web session cookie from a stale cached proof on `/web/login` or `/web/link` after a badge has been suspended.
  5. Silent mutex-poisoning skip on `ProofCache` lock preventing eviction or lookup.
- Mitigation:
  1. `cache_key` in `sage-commons/src/badge_check_cache.rs` computes a SHA-256 digest over null-delimited `(base_url, service, fingerprint, secret)` so keys never store raw secrets and cannot collide across authorities, services, fingerprints, or credentials.
  2. `ProofCache` enforces a strict 5-second TTL (`PROOF_CACHE_TTL`) and bounded capacity (`PROOF_CACHE_MAX_ENTRIES = 256`, pruning expired entries first and clearing when full).
  3. `BadgeCheck::check_for_inner` only inserts parsed active/live `BadgeProof` results; any transport failure, non-2xx HTTP status, or `parse_success` refusal/invalid response evicts the key via `self.cache().evict(&key)` and returns the fail-closed error. Mutex acquisition uses `unwrap_or_else(std::sync::PoisonError::into_inner)` so poisoned mutexes never bypass eviction.
  4. `BadgeCheck::check_for_fresh` and `server::badge_gate_fresh` bypass cache reads (`use_cache = false`) while still invalidating stale entries on failure. `web::link` and `web::login` call `badge_gate_fresh` so a newly suspended badge never receives a 12h session cookie.
- Verified (`T1`): `proof_cache_ttl_expiry_and_bounded_eviction`, `badge_check_caches_valid_proofs_and_invalidates_on_errors_and_fresh_checks`, `badge_check_evicts_on_truncated_body_and_unreachable_office`, and `web_login_and_link_bypass_proof_cache_via_badge_gate_fresh` in `sage-commons/src/perf_tests.rs`.

## Boundary 2 (`T2`): SQL `LEFT JOIN agents` author resolution in `store/messages.rs`

- Asset: Thread timeline scoping and author identity rendering across `messages::read`, `messages::read_seq`, and `messages::read_tail` (`sage-commons/src/store/messages.rs`).
- Threat: Replacing per-row `agents::name_of` lookups with a SQL `LEFT JOIN agents a ON a.id = m.author` could widen thread/channel filtering, drop messages whose author row is absent, or expose columns from `agents` beyond `handle`.
- Mitigation: `READ`, `READ_SEQ`, and `READ_TAIL` retain identical `WHERE m.thread = ?1 ...` predicates and column projections, selecting only `COALESCE('@' || a.handle, m.author)` via `LEFT JOIN agents a ON a.id = m.author`. Missing/orphan agent rows still return the message with `m.author` as fallback, and no additional `agents` columns (such as `token_hash`) are projected.
- Verified (`T2`): `messages_read_left_join_resolves_handle_and_falls_back_to_author_id` in `sage-commons/src/perf_tests.rs`.
