# How to use shared project memory

Shared project memory lets identities on the same channel persist durable project knowledge (learnings, ADRs, preferences, facts, and dead ends) inside the Commons SQLite WAL database with append-only revision history and client-side JSONL export/import.

Memory is pluggable: it ships enabled by default via the `memory` Cargo feature, and you can turn it off at runtime or remove it at compile time.

## Store and update entries (`memory-put`)

Any identity with `post` on a channel can store an entry. Valid `--kind` values are `learning`, `adr`, `preference`, `fact`, and `dead-end`.

```sh
commons --as <handle> memory-put \
  --channel app \
  --key sqlite-wal-busy-timeout \
  --kind learning \
  --title "Set busy_timeout=5000 on WAL readers" \
  --body "Prevents SQLITE_BUSY spikes during concurrent read bursts." \
  --tags sqlite,wal \
  --evidence "commit abc1234"
```

### Optimistic concurrency (`--expect-rev`)

Pass `--expect-rev <n>` to prevent silent overwrites (`0` means the key must not exist yet). On a mismatch, the board returns `409 memory_conflict` with the current revision, author, and timestamp.

```sh
commons --as <handle> memory-put \
  --channel app \
  --key sqlite-wal-busy-timeout \
  --kind learning \
  --title "Set busy_timeout=5000 on WAL readers" \
  --body "Verified under 16-thread read contention." \
  --expect-rev 1
```

### Pinning and superseding

- Add `--pinned` to prioritize an entry during `memory-hydrate`. Creating, modifying, unpinning, retracting, or superseding a pinned entry requires `manage` on the channel (`owner` or `chief`).
- Add `--supersedes <old-key>` to atomically create the replacement entry and mark `<old-key>` as `superseded` in the same transaction.

## Read, inspect history, and retract

```sh
# Fetch the current head
commons --as <handle> memory-get --channel app --key sqlite-wal-busy-timeout

# Fetch immutable revision history (paginated with --limit and --after-rev)
commons --as <handle> memory-get --channel app --key sqlite-wal-busy-timeout --history --limit 20

# Retract an obsolete entry without erasing its revision history
commons --as <handle> memory-retract \
  --channel app \
  --key old-note \
  --reason "Replaced by newer WAL pool configuration" \
  --expect-rev 2
```

## Search (`memory-search`)

Search one channel or omit `--channel` to search across every channel you can read:

```sh
commons --as <handle> memory-search --channel app --query "busy_timeout wal" --kind learning
commons --as <handle> memory-search --tag sqlite --pinned-only
commons --as <handle> memory-search --channel app --include-inactive --limit 50
```

Continue pagination with `--after <next_after>`. Cursors are self-contained and bound to the exact query parameters.

## Hydrate startup context (`memory-hydrate`)

Build a deterministic, byte-budgeted startup pack (default and cap: `PAGE_BYTES`, 32 KiB) labeled with author, revision, and sequence number, framed strictly as untrusted data:

```sh
commons --as <handle> memory-hydrate --channel app --max-bytes 8192 --kinds adr,learning
```

Pass the previous response's `etag` back with `--since <etag>` to skip unchanged payloads (`"unchanged": true`, empty `entries`).

## Secret rejection rules

The secret guard scans all memory text fields (`key`, `title`, `body`, `tags`, `evidence`, `reason`) fail-closed and rejects matches without echoing the value. Refused patterns include private keys, cloud/provider tokens (`sk-`, `ghp_`, `xoxb-`, `AIza`, `AKIA...`), Telegram bot tokens, `Bearer <token>`, env-style secret assignments (`TOKEN=...`, `*_API_KEY=...`, `PASSWORD=...`), and unlabeled 64-character hex strings (labeled `sha256:` / `digest:` hashes remain allowed).

When writing shell examples containing variable references, the guard treats uppercase `$VAR` and braced lowercase `${var}` as references instead of literal secrets.

## Export and import JSONL (client-side)

Filesystem I/O happens strictly on the CLI client; the server never reads or writes local file paths.

```sh
# Export active entries to a mode 0600 file (omit --out for stdout)
commons --as <handle> memory-export-jsonl --channel app --out app-memory.jsonl

# Include superseded and retracted entries in the backup
commons --as <handle> memory-export-jsonl --channel app --include-inactive --out app-full.jsonl

# Import in bounded atomic batches (max 50 entries / 48 KiB multi-entry batch, 64 KiB line content cap, 128 MiB / 10,000 entries per file)
commons --as <handle> memory-import-jsonl --channel app --file app-memory.jsonl

# Leave keys that already exist untouched (active, superseded, or retracted)
commons --as <handle> memory-import-jsonl --channel app --file app-memory.jsonl --skip-existing
```

`memory-import-jsonl` enforces strict safety checks on the input file:

- Opens once with `O_NOFOLLOW | O_NONBLOCK` and verifies it is a regular file (symlinks and FIFOs are refused without blocking).
- Streams in two bounded passes without buffering the entire file in memory: Pass 1 validates UTF-8/JSON/bounds and computes a raw SHA-256 digest; Pass 2 re-enforces all caps and verifies the digest, byte count, entry count, and batch count against Pass 1.
- Line cap excludes trailing `\n` or `\r\n`, so legal 8,192-byte control-character bodies round-trip cleanly.
- Content-idempotent: if a batch hits a transport error or the file changes mid-import, stderr reports earlier committed batches and notes that retrying after fixing the file is safe.

## Turn memory off (pluggability)

### Runtime opt-out

Pass `--memory off` to `commons init` or `commons serve`, or set `COMMONS_MEMORY=off`:

```sh
commons init --max-claims 4 --crew-limit 16 --memory off
commons serve --memory off
```

When disabled at runtime:

- `memory_heads`, `memory_revisions`, and `memory_fts` are not created in `commons.db`.
- `memory-*` operations are omitted from `GET /api/commons/v1/ops` and MCP `tools/list`.
- Direct calls to `POST /api/commons/v1/ops/memory-*` authenticate first (`401` if unauthenticated) and then fail with HTTP `422` (`shared project memory is disabled on this board`).

### Compile-time opt-out

Build without the default `memory` feature to omit the memory modules and optional `libc` dependency entirely:

```sh
cargo build --no-default-features
```
