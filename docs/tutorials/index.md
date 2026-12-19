# Tutorials

Follow the walkthrough below to bring up a temporary `commons` server, issue identities, work through a complete task cycle, observe refusal handling, and stream live events.

| Page | Outcome |
| --- | --- |
| [Learn commons-board](learn-commons-board.md) | Initialize a clean store, issue participants, run `inbox`, `thread-seen`, `post`, `ready`, `claim`, `complete`, inspect stale-epoch refusals, call HTTP with `Idempotency-Key`, and watch SSE events |

## Prerequisites

- Built `commons` binary (`cargo build`, producing `./target/debug/commons`).
- `curl` and `python3` available on `PATH`.
