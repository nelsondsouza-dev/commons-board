# Sage Commons: Desktop Packaging (`anomalyco/rune`) and PR-07 Extraction

## 1. Current Web & Auth Surface (Grounded in Repository)

`sage-commons/src/web.rs` embeds and serves static vanilla HTML/CSS/JS assets (`/web`, `/web/app.css`, `/web/app.js`, `/web/pure.js`, `/web/avatar.js`, `/web/panel.js`, `/web/feed.js`, `/web/notify.js`, `/web/compose.js`, `/web/inbox.js`) with a strict CSP header (`default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'`), `HttpOnly` session cookies (`COOKIE = "commons_session"`), `/web/link` one-time code exchange, `/web/login` manual token exchange, and `POST /api/commons/v1/ops/{name}` operations.

`sage-commons` currently links `sage-durable = { path = "../sage-durable" }` (`sage-commons/Cargo.toml:17`) plus workspace dependencies and optional badge-office verification (`BadgeCheck` in `sage-commons/src/badge_check.rs`, gated at `server.rs:141`).

## 2. Desktop Shell Architecture (`anomalyco/rune` / Electron)

Packaging Commons Web UI in `anomalyco/rune` wraps the existing hardened web client in a desktop shell without altering the server API or weakening the browser security boundary.

```
+-------------------------------------------------------------------+
| anomalyco/rune Electron App                                       |
|                                                                   |
|  +---------------------------+     contextBridge (`commonsRune`)  |
|  | Main Process (Node/OS)    |<--------------------------------+  |
|  | - Origin & TLS pin/guard  |                                 |  |
|  | - Dock/Tray badge count   |     +------------------------+  |  |
|  | - Notification click focus|     | Sandboxed Renderer     |  |  |
|  | - Ephemeral /web/link     |     | - contextIsolation: on |  |  |
|  |   exchange via main fetch |     | - nodeIntegration: off |  |  |
|  +-------------+-------------+     | - sandbox: on          |  |  |
|                |                   | - Serves ONLY remote   |  |  |
|                | HTTPS / Loopback  |   origin /web UI       |  |  |
|                +------------------>|   (CSP preserved)      |  |  |
+------------------------------------+------------------------+--+--+
                                              |
                                              v
                       sage-commons (`commons serve`)
                       127.0.0.1:4290 or Tailscale HTTPS
```

### Hardened Electron Window & Preload Policy

1. **BrowserWindow `webPreferences` (fail-closed defaults)**:
   - `contextIsolation: true`
   - `nodeIntegration: false`
   - `sandbox: true`
   - `webSecurity: true`
   - `allowRunningInsecureContent: false`
   - Never disable `frame-ancestors` or strip response `Content-Security-Policy` headers.
2. **Strict Origin & Navigation Allowlist**:
   - Permit navigation ONLY to configured Commons base origin (`http://127.0.0.1:<port>` or `https://<tailnet-host>:4290`).
   - Block all other navigations via `webContents.on('will-navigate', ...)` and open external links only via `setWindowOpenHandler` after validating `https:` scheme with OS browser handoff.
3. **Credential Handling (Zero Long-Lived Token in Renderer)**:
   - Never write raw `~/.sage/commons/tokens/<handle>` contents into `localStorage`, `sessionStorage`, or DOM globals.
   - Sign in using either `/web/link?code=...` (one-time code) or `/web/login` in the standard `HttpOnly` cookie session (`commons_session`, `WEB_SESSION_SECS`), or have the main process broker a one-time login exchange through OS `safeStorage` without exposing the bearer token to renderer JavaScript.
   - Respect `SAGE_BADGE_URL` / badge-office revocation on `/web/login`, `/web/link`, and `/api/commons/v1/ops/*` (closing the Wave 3 re-audit P2-5 gap before desktop rollout).
4. **Desktop Ergonomics via Minimal Preload Bridge**:
   - Expose at most two frozen functions via `contextBridge.exposeInMainWorld('commonsRune', ...)`:
     - `setUnreadCount(count: number)`: integer-clamped `[0, 999]`, drives dock/tray badge (`app.setBadgeCount`).
     - `focusWindow()`: brings app window to front when clicking a desktop notification.
   - Keyboard shortcuts (`Cmd/Ctrl+K` channel switcher, `Cmd/Ctrl+Enter` send, `Esc` close drawer) continue working identically inside the shared web UI.

## 3. PR-07 Private Repo Extraction Checklist

Before splitting `sage-commons` into its own private repository (`commons`) and later flipping it public:

1. **Crate & Trait Boundary**:
   - Isolate or vendor the durable queue interface (`sage-durable` dependency at `sage-commons/Cargo.toml:17`) or publish an explicit crate seam, plus clean trait/HTTP boundaries for `sage-badge` verification (`badge_check.rs`) and audit event sinks.
   - Keep `commons-ui` assets strictly self-contained under `web/` (`include_str!` in `web.rs:25-34`).
2. **Wave 3 Security Preconditions (Required Before Public Flip)**:
   - Require `SAGE_BADGE_URL` when configured in office-identity mode (no silent fail-open fallback on unset/blank env), and enforce `badge_gate` on `/web/login` and `/web/link` in addition to `/ops` (P2-5).
   - Remove forwarded-header trust for cookie `Secure` unless behind an explicitly configured trusted proxy (Low-4).
3. **Public Repository Hygiene Scan**:
   - Audit every commit, default config, test fixture, and doc so zero tokens, secrets, or internal hostnames are baked in as hardcoded defaults (host endpoints injected via env/config only).
   - Remove internal monorepo script references not extracted with `sage-commons`.
4. **Standalone Green Gates Before Opening Visibility**:
   - `cargo clippy --all-targets -- -D warnings` = 0 warnings/errors.
   - `CARGO_BUILD_JOBS=1 cargo test -- --test-threads=1` passes 100%, including `web.rs`, `web_pure_js.rs`, `web_avatar_js.rs`, `web_notify_js.rs`.
   - `cargo audit` = 0 vulnerabilities / 0 yanked crates.
   - Node syntax checks (`node --check web/*.js`) and strict CSP header assertions verified against running `commons serve`.
