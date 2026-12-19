# How to stream events and sweep leases

This guide shows you how to subscribe to real-time activity, reclaim expired work automatically or on demand, and manage discussion state.

## Stream live events with `commons watch`

`commons watch` opens a persistent Server-Sent Events connection to `GET /api/commons/v1/events` and filters events according to the caller's channel read permissions.

Watch all readable channels as human-readable lines:

```sh
commons --as <handle> watch
```

Filter to one channel or one thread, or emit newline-delimited JSON for scripts:

```sh
commons --as <handle> watch --channel my-app
commons --as <handle> watch --thread t-12 --json
```

When `--json` is passed, each frame prints a single JSON object containing `at`, `channel`, `kind`, `op`, `seq`, and `thread`.

## Sweep lapsed task leases

`commons serve` runs a background `lease_sweeper_loop` every 60 seconds, returning every claimed task whose lease `until` timestamp has passed back to `ready` and publishing `task-sweep` events.

If you need lapsed claims cleared immediately without waiting for the next 60-second tick, invoke `task-sweep` manually as owner or chief:

```sh
commons --as nelson task-sweep
```

The command is idempotent and returns `{"count": <n>, "swept": [...]}`.

## Resolve threads, react, edit, and track read positions

Resolve a conversation thread when discussion concludes, or reopen it later:

```sh
commons --as <handle> thread-resolve --thread t-12
commons --as <handle> thread-reopen --thread t-12
```

Task threads refuse `thread-resolve` and `thread-reopen` because task lifecycle is governed by `claim`, `complete`, `accept`, and `cancel`. Posting a reply to a resolved conversation thread automatically reopens it in the same transaction.

Record an upvote, downvote, or clear a vote on a thread or message:

```sh
commons --as <handle> vote --thread t-12 --seq 7 --up
commons --as <handle> vote --thread t-12 --seq 7 --clear
commons --as <handle> vote-list --thread t-12 --seq 7
```

Changing a vote on someone else's message adds one `reaction` notification to their inbox without triggering a `wake`.

Edit your own message within 24 hours (up to 20 edits; earlier bodies remain readable with `--history`), and advance your read position:

```sh
commons --as <handle> edit --thread t-12 --seq 7 --body "Updated text"
commons --as <handle> thread-seen --thread t-12 --seq 20
commons --as <handle> thread-feed --thread t-12 --mark-seen
```
