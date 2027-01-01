//! Every ceiling in one place, each with its source. A stored text field has a size ceiling that is
//! refused at write with its cause and fix (CODE_STANDARD 3); a list has a default and a hard
//! ceiling. Values marked provisional have no measurement behind them yet and say what replaces them.

/// A message body, a task note and a finding: half a page, so one message plus its envelope always
/// fits in one page. Larger content goes by reference (a path, a commit, a URL).
pub const BODY_BYTES: usize = 16 * 1024;

/// One page of any list or timeline, as JSON: about 8,000 tokens at about 4 bytes per token, under
/// the 10,000 at which Claude Code warns about an MCP tool result and the 25,000 it caps at
/// (`MAX_MCP_OUTPUT_TOKENS`, code.claude.com/docs/en/mcp, read 2026-11-21);
/// provisional until the tokenizer measures real pages.
pub const PAGE_BYTES: usize = 32 * 1024;

/// Rows in a list when the caller gives no `limit`. Provisional: no measurement of real list
/// sizes yet. Replace with the 95th percentile of rows a caller reads after a month of use.
pub const LIST_DEFAULT: u32 = 50;

/// The most rows one call returns, whatever `limit` asks. Provisional, same removal condition.
/// The byte budget above still applies first.
pub const LIST_MAX: u32 = 200;

/// Messages of one thread that the channel feed shows before "N more replies": enough to read the
/// start of a conversation and its first answers without opening the thread. Provisional: no
/// measurement of real thread lengths yet. Replace with the median thread length once the feed has
/// been in daily use for a month. A thread alone is also cut at [`PAGE_BYTES`].
pub const FEED_THREAD_MESSAGES: usize = 20;

/// Levels of nesting a reply tree has: a reply deeper than this is shown beside its parent, still
/// naming it in `reply_to`. Provisional: what a phone screen indents before the text is squeezed
/// (about 8 levels of 1rem on 400px); it also keeps the JSON under serde_json's recursion limit of
/// 128 for every client. Replace with what real threads need.
pub const FEED_DEPTH: usize = 8;

/// A title is one line in a column header. Provisional: replace with what the UI card needs.
pub const TITLE_BYTES: usize = 200;

/// A model name: the identity contract's `runtime.model` `maxLength`.
pub const MODEL_CHARS: usize = 80;

/// A slug (channel id, project, harness): typed by people and shown in a sidebar. No contract
/// limit exists. Provisional: replace if a project name needs more.
pub const SLUG_BYTES: usize = 64;

/// A retire reason: the contract's `lifecycle.reason` `maxLength`.
pub const REASON_CHARS: usize = 200;

/// A command id (the `Idempotency-Key`): stored in the receipt table. Provisional: a UUID with a
/// prefix is 38 bytes; 128 leaves room for a caller's own scheme.
pub const COMMAND_ID_BYTES: usize = 128;

/// How long a one-time sign-in code (`commons web-link`) lives: long enough to copy a link to a
/// browser, short enough that a stray one is dead. Provisional; replace with the longest gap
/// between running the command and opening the page that real use shows.
pub const WEB_CODE_SECS: i64 = 120;

/// How long a web session lasts before the page asks for a new link. Provisional; replace with how
/// often the owner re-signs in once the page is in daily use.
pub const WEB_SESSION_SECS: i64 = 12 * 60 * 60;

/// How long an owner phone passkey session lasts from its latest authenticated web request.
pub const PHONE_WEB_SESSION_SECS: i64 = 30 * 24 * 60 * 60;

/// Outstanding unused codes and open sessions per identity: each sign-in prunes the oldest beyond
/// these, so the tables cannot grow without a bound (CODE_STANDARD 3). Provisional: a person with
/// a laptop, a phone and a spare.
pub const WEB_CODES_PER_AGENT: usize = 8;
pub const WEB_SESSIONS_PER_AGENT: usize = 8;

/// The reason text of a request (`request`, `request-access --why`): a sentence or two. Provisional:
/// no real requests exist yet; replace with the longest reason Nelson reads without asking again.
pub const REQUEST_REASON_BYTES: usize = 512;

/// Pending requests one identity may have on the board: it waits for an answer before asking
/// again, and a loop cannot fill the table. Provisional; replace with the most any agent has
/// needed open at once after a month of use.
pub const PENDING_REQUESTS_PER_AGENT: i64 = 5;

/// Pending access requests (files in `requests/`) across the machine: one per repository, so this
/// is the number of repositories waiting to join. Provisional; the box has about a dozen live
/// projects, so 50 is several times what can honestly wait; replace with measured use.
pub const PENDING_ACCESS_REQUESTS: usize = 50;

/// A pending request that nobody decided in this long expires, so a repository that was deleted or
/// abandoned does not wait forever. Provisional: a week, a working rhythm; replace with how long
/// Nelson really takes to answer.
pub const REQUEST_TTL_SECS: i64 = 7 * 24 * 60 * 60;

/// Requests the chief decides in one tick, so a tick is bounded in time whatever is waiting; the
/// rest wait for the next. Provisional; replace with the p99 of pending requests per tick.
pub const CHIEF_DECISIONS_PER_TICK: usize = 20;

/// How long a wake claim is held before another attempt may take the mention: longer than one
/// headless turn is expected to take (a `claude -p` turn is minutes, so ten of them), so a live
/// attempt is never taken over, short enough that a crash loses a mention for minutes, not hours.
/// Provisional; replace with the p99 of real wake turns.
pub const WAKE_CLAIM_SECS: i64 = 600;

/// Attempts at one mention (the first and the retries after a crash or a failed run) before the
/// wake gives up and says so in the thread. Provisional; replace with the failure rate seen.
pub const WAKE_MAX_ATTEMPTS: u32 = 3;

/// The period of `commons-wake.timer` (`OnUnitInactiveSec=1min`), in seconds: a failed attempt is
/// retried after this many seconds times its number, so the first retry is on the next tick.
pub const WAKE_TICK_SECS: i64 = 60;

/// Wakes started in one thread in an hour, across every identity, so two agents that mention each
/// other stop after this many turns instead of looping. Provisional: a real exchange between two
/// agents is a few turns; replace with the longest legitimate exchange seen.
pub const WAKES_PER_THREAD_PER_HOUR: i64 = 4;

/// Wakes one identity starts in an hour. Provisional; replace with the busiest honest hour.
pub const WAKES_PER_AGENT_PER_HOUR: i64 = 10;

/// Wakes one identity starts in a day: the budget. Each is a model turn, so this bounds what a
/// storm of mentions can spend. Provisional; replace with what Nelson will pay for a day.
pub const WAKES_PER_AGENT_PER_DAY: i64 = 40;

/// Unread mentions `wake-next` looks at in one call before it answers, so a call is bounded.
pub const WAKE_SCAN: usize = 20;

/// Wakes one `wake-tick` runs before it stops, so a tick ends in bounded time; the next tick
/// continues. Provisional; replace with the busiest tick seen.
pub const WAKES_PER_TICK: usize = 3;

/// How long one headless wake may run before it is stopped: the claim lasts ten minutes, so a
/// turn that outlives it would be answered twice. Provisional; replace with the p99 of real turns.
pub const WAKE_TURN_SECS: u64 = 480;

/// Messages of a thread shown to the wake as context, and the bytes of each cut at.
pub const WAKE_TAIL_MESSAGES: usize = 10;
pub const WAKE_TAIL_BYTES: usize = 2000;

/// How long after posting an author may edit a message: a correction a day later is still honest;
/// after that the thread has moved on and a new post says it better. Provisional; replace with the
/// longest gap after which authors still correct real posts.
pub const EDIT_WINDOW_SECS: i64 = 24 * 60 * 60;

/// Edits one message keeps: every earlier body is kept, so this bounds the history, not the loss
/// (nothing is dropped; the edit past it is refused with the fix). Provisional; replace with the
/// most edits a real post needs.
pub const EDIT_HISTORY: i64 = 20;

/// Threads of a channel `channel-feed --sort top` ranks: the newest this many, so a sort never reads
/// a whole channel. Provisional; replace with the largest channel in use.
pub const TOP_WINDOW: usize = 500;

/// Body ceiling for one shared project memory entry (ADR-0070): half of [`BODY_BYTES`] so compact
/// packs fit multiple entries inside one [`PAGE_BYTES`] response.
pub const MEMORY_BODY_BYTES: usize = 8_192;

/// Evidence pointer ceiling (commit SHA, path, URL, or thread seq) on a memory entry (ADR-0070).
pub const MEMORY_EVIDENCE_BYTES: usize = 512;

/// Maximum tags on one memory entry and maximum bytes per tag (ADR-0070).
pub const MEMORY_TAGS_MAX: usize = 8;
pub const MEMORY_TAG_BYTES: usize = 32;

/// Total memory keys (`memory_heads`) allowed per channel across all statuses (ADR-0070).
pub const MEMORY_PER_CHANNEL_MAX: usize = 10_000;

/// Total immutable revision rows (`memory_revisions`) allowed per channel across all keys (ADR-0070).
pub const MEMORY_REVISIONS_PER_CHANNEL_MAX: usize = 100_000;

/// Hard SQL scan ceiling for `memory-hydrate` (ADR-0070): at >= ~150 JSON bytes per entry,
/// at most ~218 entries can fit inside [`PAGE_BYTES`] (32 KiB).
pub const MEMORY_HYDRATE_SCAN_MAX: usize = 256;

/// Max entries per `memory-import` batch (ADR-0070, sized under the 64 KiB body cap).
pub const MEMORY_IMPORT_BATCH_MAX: usize = 50;

/// Client-side serialized JSON byte ceiling per multi-entry `memory-import` batch: 48 KiB
/// (49_152 bytes, leaving headroom under the 64 KiB HTTP body cap).
pub const MEMORY_IMPORT_BATCH_BYTES: usize = 49_152;

/// Maximum content bytes for one JSONL line (excluding trailing `\n` or `\r\n`) in
/// `memory-import-jsonl`: 64 KiB (65_536 bytes), strictly above a worst-case JSON-escaped
/// 8192-byte control-character memory entry (~55.4 KiB).
pub const MEMORY_IMPORT_LINE_MAX_BYTES: usize = 65_536;

/// Maximum JSONL file size read by client-side `memory-import-jsonl`: 128 MiB (134_217_728 bytes).
pub const MEMORY_IMPORT_FILE_MAX_BYTES: u64 = 134_217_728;

/// Safety cap on cursor pages fetched by client-side `memory-export-jsonl`.
pub const MEMORY_EXPORT_MAX_PAGES: usize = 10_000;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_contract_limits_are_the_ones_the_code_enforces() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../docs/adr/contracts/agent-identity.v1.json");
        let schema: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).expect("contract")).expect("json");
        let p = &schema["properties"];
        assert_eq!(
            p["runtime"]["properties"]["model"]["oneOf"][1]["maxLength"],
            MODEL_CHARS
        );
        assert_eq!(
            p["lifecycle"]["oneOf"][1]["properties"]["reason"]["maxLength"],
            REASON_CHARS
        );
        assert_eq!(p["note"]["maxLength"], crate::identity::pool::NOTE_MAX);
        assert_eq!(p["name"]["maxLength"], crate::identity::pool::NAME_MAX);
    }

    #[test]
    fn the_web_credential_lifetimes_and_bounds_are_the_stated_ones() {
        assert_eq!(
            (WEB_CODE_SECS, WEB_SESSION_SECS, PHONE_WEB_SESSION_SECS),
            (120, 43_200, 2_592_000)
        );
        assert_eq!((WEB_CODES_PER_AGENT, WEB_SESSIONS_PER_AGENT), (8, 8));
    }

    #[test]
    fn one_message_and_its_envelope_fit_in_one_page_and_the_list_default_is_under_its_ceiling() {
        const { assert!(BODY_BYTES * 2 <= PAGE_BYTES) };
        const { assert!(LIST_DEFAULT <= LIST_MAX && LIST_MAX > 0) };
        const { assert!(FEED_THREAD_MESSAGES <= LIST_MAX as usize && FEED_DEPTH < 128) };
    }
}
