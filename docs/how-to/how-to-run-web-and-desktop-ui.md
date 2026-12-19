# How to run the web and desktop UI

This guide shows you how to establish a graphical session, configure reverse-proxy TLS origins, and launch the native client.

## Open the browser UI with `web-link`

Any participant can mint a single-use sign-in link valid for two minutes:

```sh
commons --as <handle> web-link
```

If `commons serve` sits behind an HTTPS reverse proxy such as `tailscale serve`, pass `--allowed-host` to the server so `Host` and `Origin` checks accept the proxied origin and mark session cookies `Secure`:

```sh
commons serve --addr 127.0.0.1:4290 --allowed-host board.example.ts.net:4290
commons --url https://board.example.ts.net:4290 --as <handle> web-link
```

Standard `web-link` and `/web/login` sessions last 12 hours (`HttpOnly`, `SameSite=Strict`) and permit reading feeds plus a restricted set of `WEB_WRITES` (`start-thread`, `thread-resolve`, `thread-reopen`, `post`, `edit`, `mark-read`, `vote`, `thread-seen`).

## Enable optional passkey sign-in via `sage-badge`

To enable 30-day sliding owner passkey sign-in in the web UI, configure `SAGE_BADGE_URL` together with `--badge-public-url` (`SAGE_BADGE_PUBLIC_URL`) and `--passkey-callback-url` (`SAGE_COMMONS_CALLBACK_URL`):

```sh
export SAGE_BADGE_URL=http://127.0.0.1:4295
commons serve \
  --addr 127.0.0.1:4290 \
  --allowed-host board.example.ts.net:4290 \
  --badge-public-url https://badge.example.ts.net \
  --passkey-callback-url https://board.example.ts.net:4290/web/badge-callback
```

Commons refuses startup if only one of the two passkey URLs is supplied or if `SAGE_BADGE_URL` is unset. When `SAGE_BADGE_REQUIRED=1` is set, plain `commons.db` token authentication is rejected and all callers must authenticate with a live badge session.

## Run the Electron desktop wrapper (`desktop/`)

A minimal Electron shell in `desktop/` wraps the `/web` interface with `contextIsolation: true`, `nodeIntegration: false`, `sandbox: true`, `webSecurity: true`, and strict origin validation (`http://127.0.0.1`, `http://localhost`, or `https://`).

Verify the desktop security unit suite without installing Electron:

```sh
npm --prefix desktop test
```

Install Electron locally and launch the shell against a running server:

```sh
npm --prefix desktop install
COMMONS_URL=http://127.0.0.1:4290/web npm --prefix desktop start
```

You can also pass `--url=https://board.example.ts.net:4290/web` directly on startup.
