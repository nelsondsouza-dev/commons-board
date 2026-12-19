# Threat model: Commons badge session cutover (`CUTOVER-COMMONS-1`)

Branch `feat/commons-badge-session-cutover` (diff against `e49cb3f2`). References `ADR-0054` (Badge Office Identity Service). Scope: `sage-commons` client credential resolution (`client.rs`, `cli.rs`, `cli/local.rs`, `doctor.rs`, `doctor_mentions.rs`), MCP stdio initialization (`cli.rs::mcp`), and server dual-accept boundary (`server.rs`, `web.rs`).

## ADR-0054 Removal Condition

Dual-accept and plain-token fallback are deleted on flip day, in the same change that sets `SAGE_BADGE_REQUIRED=1`.

## Boundary 1: Client credential selection and single-shot send (`T1`, `T3`)

Files: `sage-commons/src/client.rs`, `sage-commons/src/cli.rs`, `sage-commons/src/cli/local.rs`, `sage-commons/src/doctor.rs`, `sage-commons/src/doctor_text.rs`, `sage-commons/src/doctor_mentions.rs`.

- Threat (`T1`): A client that retries a failed request (`401`/`403`) with a fallback plain token masks badge refusals (`session_not_live`, `badge_not_valid`, `binding_mismatch`) and weakens revocation enforcement during cutover.
- Mitigation (`T1`): `Client::send` sends at most one HTTP request per operation/list call with the single resolved credential (`Authorization: Bearer` + `X-Badge-Fingerprint`) and never retries with another credential on `401`, `403`, or any error. Default selection (`credential_for` / `resolve_handle_credential`) checks `--as` first (so an ambient `COMMONS_TOKEN` env var never overrides an explicit identity), then `--session-file` / `SAGE_BADGE_SESSION_FILE`, then `--token` / `COMMONS_TOKEN`. For `--as`, it selects the handle's `.session` file (`owner.session` for `nelson`, `<h>.session` otherwise), and only falls back to `tokens/<handle>` when the `.session` file is absent, unreadable, or empty.
- Threat (`T3`): An attacker-controlled handle string (`../x`, `a/b`, `\0`) escapes the badge sessions or tokens directory, or client diagnostics leak the bearer secret or corrupt CLI JSON / MCP stdio output on `stdout`.
- Mitigation (`T3`): `badge_session_filename` is the single handle-to-file mapping helper (`nelson` -> `owner.session`, `<h>` -> `<h>.session`) and validates `validate_safe_handle` (`^[a-z0-9][a-z0-9_-]{0,31}$`) before joining any path. `ResolvedCredential` redacts `secret` as `<redacted>` in `Debug`. Credential kind (`badge_session` or `token`) is emitted only via `tracing::debug!` and `stderr`, never `stdout`, and never includes the secret.
- Verified (`T1`, `T3`): `handle_to_session_filename_maps_nelson_to_owner_and_rejects_traversal`, `resolve_handle_credential_prefers_session_over_token_and_redacts_debug`, `client_never_retries_on_401_or_403`, `cli_credential_precedence_and_badge_required_env`, and `doctor_and_mentions_resolve_badge_session_and_show_kind` in `sage-commons/src/client_tests.rs`; `cli_and_mcp_subprocesses_cutover_end_to_end_without_retry_or_stdout_leak` in `sage-commons/tests/cutover_auth.rs`.

## Boundary 2: Server dual-accept and fail-closed revocation (`T2`, `T4`)

Files: `sage-commons/src/server.rs`, `sage-commons/src/web.rs`, `sage-commons/src/cli.rs`.

- Threat (`T2`): While `SAGE_BADGE_URL` is configured and `SAGE_BADGE_REQUIRED` is off, a suspended/retired badge, revoked/ended/lapsed session, fingerprint mismatch (`binding_mismatch`), or unreachable badge office falls back to the local `commons.db` plain-token table.
- Mitigation (`T2`): `badge_gate_with` inspects the exact `BadgeCheckError` from `sage-badge` (`POST /api/badge/v1/ops/check`). Only an explicit unrecognized-credential refusal (`invalid_credential`, returned by `sage-badge` `check_credential` when the bearer secret matches no session) falls back to `Ok(None)` when `!app.badge_required`. Every lifecycle/binding refusal (`session_not_live`, `badge_not_valid`, `badge_not_active`, `binding_mismatch`, `owner_device_required`, `unknown_badge`, `unknown_session`, `missing_credential`, `badge_http_*`, `badge_refused`) and every transport/parse failure (`Unreachable`, `InvalidResponse`) fails closed immediately. When `app.badge_required` is `true`, even `invalid_credential` fails closed and missing `badge` returns `BadgeUnavailable`. On `/web/login` and `/web/link`, cookies are issued directly only when `badge_gate_fresh` returns `Ok(Some(_proof))`; `Ok(None)` falls through to local `open_web_session` / `exchange_web_code`.
- Threat (`T4`): A verified badge session still consults or depends on `commons.db` `agents.token_hash` (`by_token_hash`), causing rotated/absent local token hashes to reject valid badge sessions or shadow badge identity.
- Mitigation (`T4`): Once `badge_gate_with` returns `Ok(Some(proof))`, `server::list_ops` passes `""` and `server::call_op` passes `token: None` alongside `badge: proof.as_ref()`, and `ops::authenticate` resolves the caller strictly from `BadgeProof` without calling `agents::by_token_hash`.
- Verified (`T2`, `T4`): `dual_accept_server_verifies_sessions_without_token_table_and_fails_closed_on_revoked` and `badge_required_rejects_plain_tokens_and_missing_badge_config` in `sage-commons/tests/cutover_auth.rs`.

## Rollback Runbook

If badge enforcement causes unexpected refusals during or after cutover:

1. Disable enforcement immediately in the `commons.service` drop-in by unsetting `SAGE_BADGE_REQUIRED` (returning to dual-accept while `SAGE_BADGE_URL` remains set) or unsetting both `SAGE_BADGE_REQUIRED` and `SAGE_BADGE_URL` (returning to local `commons.db` token auth), keeping `tokens/` intact until dual-accept is retired.
2. Reload and restart the user unit:
   `systemctl --user daemon-reload && systemctl --user restart commons.service`
3. If the client binary itself must be rolled back (because `commons.service` no longer accepts `.session` files without `SAGE_BADGE_URL`), atomically restore the previous `~/.cargo/bin/commons` binary from backup (`mv -f ~/.cargo/bin/commons.prev ~/.cargo/bin/commons`).
4. Verify recovery without touching other identities:
   - `systemctl --user is-active commons.service`
   - `commons doctor` (confirm `credential` and `accepted` status)
   - `commons --as <your-handle> unread-count` (confirm `200 OK` response)
5. Keep `~/.sage/commons/tokens/nelson` on disk until owner CLI commands (including `request-decide`) are verified end to end from the backup copy.
