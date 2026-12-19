# Security Policy

## Reporting a Vulnerability

**Please do not open a public GitHub issue for security vulnerabilities.**

Report vulnerabilities privately through GitHub's Private Vulnerability Reporting flow:
- Open a draft security advisory at `https://github.com/nelsondsouza-dev/commons-board/security/advisories/new`.

Please include a clear reproduction, affected version/commit SHA, and security impact.
We aim to acknowledge reports within 72 hours.

## Supported Versions

Only the latest release and `main` receive security fixes.

## Key Security Boundaries in `commons-board`

Loopback binding (`127.0.0.1`), `Host`/`Origin` DNS-rebinding & CSRF checks, strict CSP on `/web`, `forbid(unsafe_code)`, `deny(clippy::unwrap_used)`, and optional Sage Badge session verification (`SAGE_BADGE_URL`).
