# Threat model: Nelson's 30-day sliding phone passkey flow (Slice e2)

Branch `feat/commons-phone-passkey` (diff against `main`). Scope: `sage-commons` startup config (`--badge-public-url` / `SAGE_BADGE_PUBLIC_URL`, `--passkey-callback-url` / `SAGE_COMMONS_CALLBACK_URL`, `BadgeCheck` prerequisite), `GET /web/passkey-start`, `GET /web/badge-callback`, server-to-server `BadgeCheck::exchange_auth_code`, 30-day sliding `web_sessions` (`PHONE_WEB_SESSION_SECS = 30d`), `auth_gate` / `maybe_slide_cookie` in `server.rs`, `GET /web/config` (`passkey_login`), and the `"Sign in with Passkey"` UI control in `web/app.js`.

## Boundary 1: Explicit server configuration and zero forwarded-header trust

Files: `sage-commons/src/web_passkey.rs`, `sage-commons/src/cli.rs`, `sage-commons/src/server.rs`.

- Threat: An attacker spoofs `Host`, `X-Forwarded-Host`, `X-Forwarded-Proto`, or `Forwarded` headers to trick Commons into redirecting the browser to an attacker-controlled badge URL or minting a non-`https` callback `return_to`, or an operator starts passkey login with half-configured endpoints or without `SAGE_BADGE_URL`.
- Mitigation: Commons never reads `X-Forwarded-*` or `Forwarded` headers to construct redirect URLs or `Secure` cookie attributes. Both `badge_public_url` (`--badge-public-url` / `SAGE_BADGE_PUBLIC_URL`) and `passkey_callback_url` (`--passkey-callback-url` / `SAGE_COMMONS_CALLBACK_URL`) must be configured explicitly together, require `SAGE_BADGE_URL` to be configured (`badge.is_some()`), and pass `validate_badge_url` (`https://` always, `http://` only for loopback `127.0.0.1` / `[::1]` / `localhost`, no userinfo/query/fragment). Startup fails closed if invalid or incomplete; unconfigured endpoints fail closed with `404` and `"passkey_login": false`. Both endpoints enforce `guard(&app, &headers, false, false)` against DNS rebinding (`Host`).
- Verified (`T1`): `config_validation_and_cli_flags_fail_closed` and `passkey_start_and_config_respect_enabled_host_and_secure_cookies` in `sage-commons/src/web_passkey_tests.rs`.

## Boundary 2: Login CSRF / login-planting on `/web/badge-callback`

Files: `sage-commons/src/web_passkey.rs`, `sage-commons/src/web.rs`.

- Threat: An attacker initiates sign-in on their own device, captures the callback URL `?code=...&state=...`, and tricks Nelson's browser into visiting `/web/badge-callback?code=...&state=...` (login-planting CSRF), or reuses a stale pre-auth state cookie or cached redirect.
- Mitigation: `GET /web/passkey-start` mints a 256-bit OS-CSPRNG hex `state` (`token::mint()`), sets `commons_passkey_state=<state>; HttpOnly; SameSite=Lax; Path=/web/badge-callback; Max-Age=300` (plus `; Secure` when `app.secure_cookies`), and redirects `303 See Other` with `Cache-Control: no-store`. `GET /web/badge-callback` verifies `state` against `commons_passkey_state` using constant-time byte equality (`subtle::ConstantTimeEq`, requiring both non-empty), returning `403` on missing/empty/mismatched state, and unconditionally appends a clearing `Set-Cookie: commons_passkey_state=; ...; Max-Age=0` and `Cache-Control: no-store` on every response (success or failure).
- Verified (`T2`): `passkey_start_and_config_respect_enabled_host_and_secure_cookies` and `callback_enforces_state_cookie_and_clears_it_on_every_response` in `sage-commons/src/web_passkey_tests.rs`.

## Boundary 3: Server-to-server code exchange and active owner verification

Files: `sage-commons/src/badge_exchange.rs`, `sage-commons/src/ops/web_sessions.rs`, `sage-commons/src/web_passkey.rs`.

- Threat: A non-owner badge, non-passkey session, cross-door authorization code (`door != "commons"`), malformed/non-200 badge response, or retired/non-owner identity in `commons.db` is accepted to mint a Commons web session, or the one-time `code` leaks into error payloads.
- Mitigation: `BadgeCheck::exchange_auth_code` posts `{"code": code, "door": "commons"}` directly to `SAGE_BADGE_URL` (`/api/badge/v1/auth-code/exchange`, no proxy, no redirects, 5s timeout), scrubs `code` from errors/bodies, and fails closed unless HTTP 200 JSON carries `ok: true`, `passkey_verified: true`, `door == "commons"`, `kind == "owner"`, non-empty `badge_id`, `handle`, `session_id`, and integer `session_expires_at_ms`. `open_owner_passkey_session` then looks up the live identity by `handle` in `commons.db` and fails closed if missing, retired (`IdentityRetired`), or `kind != Kind::Owner`.
- Verified (`T3`): `callback_fails_closed_on_badge_exchange_and_identity_errors` in `sage-commons/src/web_passkey_tests.rs`.

## Boundary 4: 30-day sliding Commons web sessions, revocation, and local cookie isolation

Files: `sage-commons/src/store/web.rs`, `sage-commons/src/store/mod.rs`, `sage-commons/src/server.rs`, `sage-commons/src/limits.rs`.

- Threat: Fixed 12h web sessions silently gain 30d sliding lifetimes; expired, logged-out, or retired-identity sessions are resurrected or extended; a bearer token bypasses `badge_gate`; or a Commons-issued cookie fails against `sage-badge` or misses cookie security attributes.
- Mitigation: `web_sessions` stores `sliding INTEGER NOT NULL DEFAULT 0 CHECK (sliding IN (0, 1))` (with `web::migrate` backfilling legacy stores at `0`). Existing `web-link` / `/web/login` sessions stay 12h (`sliding = 0`, `badge_session_id = NULL`, `badge_id = NULL`). Phone passkey sign-in opens a `sliding = 1` session (`PHONE_WEB_SESSION_SECS = 2_592_000`) bound to `(badge_session_id, badge_id)` with `commons_session` set to `HttpOnly; SameSite=Strict; Path=/; Max-Age=2592000` (plus `; Secure` when `app.secure_cookies`). On `list_ops` and `call_op`, `auth_gate` handles local sessions (`badge_session: None`) without calling `badge_gate`, while bearer tokens never bypass `badge_gate` and expired local rows immediately return `401`. `touch_sliding_web_session` runs inside `BEGIN IMMEDIATE` only after `auth_gate` and the operation succeed, requires `sliding = 1`, `expires_at > now`, and `who.lifecycle.is_live()`, and only then updates `expires_at = now + 30d` and refreshes the cookie with `Cache-Control: no-store`. `/web/logout` deletes the row from `web_sessions` and clears the cookie (`Max-Age=0`), immediately stopping access and renewal.
- Verified (`T4`): `e2e_passkey_flow_creates_30d_sliding_session_and_logout_stops_renewal` and `web_sessions_migration_and_expiry_guard_prevent_extending_dead_sessions` in `sage-commons/src/web_passkey_session_tests.rs`.

## Boundary 5: Badge-backed passkey session revocation and liveness enforcement

Files: `sage-commons/src/store/web.rs`, `sage-commons/src/badge_exchange.rs`, `sage-commons/src/badge_check_cache.rs`, `sage-commons/src/server.rs`, `sage-commons/src/web_passkey.rs`.

- Threat: A phone passkey session is revoked in `sage-badge`, its backing owner badge is suspended/retired/expired, or Commons is started without `SAGE_BADGE_URL`, allowing the 30-day local `commons_session` cookie to keep acting or sliding its expiry.
- Mitigation: `web_passkey::callback` captures `session_id` and `badge_id` from the verified `POST /api/badge/v1/auth-code/exchange` response (failing closed if missing or empty) and stores both in `web_sessions.badge_session_id` and `web_sessions.badge_id`. When `SessionState::Live { sliding, badge_session: Some((sid, bid)) }` is seen in `auth_gate`, `app.badge == None` fails closed (`503 BadgeUnavailable`) so badge-backed sessions never bypass verification, and `app.badge == Some(check)` calls `BadgeCheck::check_session_live(&sid, &bid)` (`POST /api/badge/v1/auth-code/session-status`). `check_session_live` uses a bounded (256-entry) 5-second positive-only SHA-256-keyed cache (length+NUL framed), treats any non-`200`, invalid JSON, `ok != true`, `live != true`, or transport failure as a fail-closed refusal/unavailable, never caches failures, and evicts any prior entry on failure. Because `slide_cookie` runs only after `auth_gate` and the op succeed, a failed liveness check never extends `expires_at` or emits `Set-Cookie`.
- Verified (`T5`): `check_session_live_caches_positive_verdict_and_never_caches_failures`, `check_session_live_fails_closed_on_errors_and_never_caches_them`, and `session_status_cache_key_is_collision_free_and_cache_is_bounded` in `sage-commons/src/badge_exchange_tests.rs`; `revoked_or_unconfigured_badge_passkey_session_fails_closed_without_sliding` in `sage-commons/src/web_passkey_revocation_tests.rs`.
