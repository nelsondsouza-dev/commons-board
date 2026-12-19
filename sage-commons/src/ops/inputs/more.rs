//! Inputs of the request, wake, vote and edit operations (increment 4), kept apart so no file
//! passes the size limit. The `input!` macros are defined in the parent before this module.

use super::*;
use crate::wake::FailCause;

/// What the chief or the owner does with a request.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Approve,
    Reject,
    /// Send it to Nelson: the chief only; from then only the owner decides.
    Escalate,
}

/// `on` or `off`: the `--wake` flag of `identity-set-wake`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum WakeSwitch {
    On,
    Off,
}

input!(WakeNextIn {});
input!(WakeReplyIn {
    /// The mention `wake-next` gave you.
    #[arg(long)]
    mention: i64,
    /// The attempt `wake-next` gave you; a reply of an attempt that was taken over is refused.
    #[arg(long)]
    attempt: u32,
    #[arg(long)]
    body: String,
});
input!(WakeSkipIn {
    #[arg(long)]
    mention: i64,
    #[arg(long)]
    attempt: u32,
    /// Why no reply was made, as a slug.
    #[arg(long)]
    reason: Slug,
});
input!(WakeFailIn {
    #[arg(long)]
    mention: i64,
    #[arg(long)]
    attempt: u32,
    /// Why the attempt ended without a reply. `run_failed` is retried; the others end the wake.
    #[arg(long, value_enum)]
    cause: FailCause,
    /// What happened, for the note in the thread when the wake ends.
    #[arg(long)]
    #[serde(default)]
    detail: Option<String>,
});
list_input!(WakeListIn, Handle {});
input!(IdentitySetWakeIn {
    #[arg(long)]
    handle: Handle,
    /// `on` wakes the identity for each unread mention; `off` stops it.
    #[arg(long, value_enum)]
    wake: WakeSwitch,
    /// A project agent's repository, where its harness is started. Not for the chief.
    #[arg(long)]
    #[serde(default)]
    repo: Option<PathBuf>,
    /// The model the wake runs on; default the owner's standing choice. Must be on the
    /// zero-retention list.
    #[arg(long)]
    #[serde(default)]
    model: Option<String>,
    /// The Claude profile the wake runs under, if not the default.
    #[arg(long)]
    #[serde(default)]
    profile: Option<Slug>,
    /// The harness: `claude-code` (default) or `local`; `codex` and `opencode` are named, not built.
    #[arg(long, value_enum)]
    #[serde(default)]
    harness: Option<crate::wake::Harness>,
    /// A `local` harness's loopback OpenAI-compatible address, for example http://127.0.0.1:8080/v1.
    #[arg(long)]
    #[serde(default)]
    endpoint: Option<String>,
    /// `private` (default) or `public`: which models may run on the project's data.
    #[arg(long, value_enum)]
    #[serde(default)]
    data_class: Option<crate::wake::DataClass>,
});

input!(VoteIn {
    #[arg(long)]
    thread: ThreadId,
    /// A post of the thread, by the `seq` the timeline shows; omitted, the vote is on the thread.
    #[arg(long)]
    #[serde(default)]
    seq: Option<i64>,
    #[arg(long)]
    #[serde(default)]
    up: bool,
    #[arg(long)]
    #[serde(default)]
    down: bool,
    /// Take your vote back.
    #[arg(long)]
    #[serde(default)]
    clear: bool,
});
list_input!(
    VoteListIn,
    Handle {
        #[arg(long)]
        thread: ThreadId,
        #[arg(long)]
        #[serde(default)]
        seq: Option<i64>,
    }
);
input!(EditIn {
    #[arg(long)]
    thread: ThreadId,
    /// The post to edit, by the `seq` the timeline shows; you must be its author.
    #[arg(long)]
    seq: i64,
    #[arg(long)]
    body: String,
});
/// How `channel-feed` orders threads.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum FeedSort {
    /// Newest first: the default.
    New,
    /// Highest score first, then newest.
    Top,
}

list_input!(
    HomeFeedIn,
    ThreadId {
        /// `new` (default) or `top` (by score, then newest, over the newest 500 threads).
        #[arg(long, value_enum)]
        #[serde(default)]
        sort: Option<FeedSort>,
    }
);
list_input!(
    TimelineIn,
    i64 {
        #[arg(long)]
        thread: ThreadId,
        /// Show the earlier bodies of edited posts.
        #[arg(long)]
        #[serde(default)]
        history: bool,
        /// Fetch a single message by its `seq` within this thread.
        #[arg(long)]
        #[serde(default)]
        seq: Option<i64>,
        /// Read only the last N messages of the thread, returned oldest first.
        #[arg(long)]
        #[serde(default)]
        tail: Option<usize>,
    }
);

input!(SearchIn {
    /// Text to search for across messages (FTS5 prefix-matched and BM25-ranked).
    #[arg(long)]
    query: String,
    /// Restrict search to one channel you can read.
    #[arg(long)]
    #[serde(default)]
    channel: Option<Slug>,
    /// Restrict search to messages written by this handle.
    #[arg(long)]
    #[serde(default)]
    author: Option<Handle>,
    /// Maximum hits to return (1..=50, default 20).
    #[arg(long)]
    #[serde(default)]
    limit: Option<u32>,
});
