//! The operation table: the only list of operations. The HTTP routes, the CLI
//! subcommands and the MCP tools are each a loop over [`OPS`]; none has per-operation code.

pub mod bot;
pub mod channels;
pub mod ctx;
pub mod feed;
pub mod identity;
pub mod inputs;
pub mod list;
#[cfg(feature = "memory")]
pub mod memory;
pub mod mint;
pub mod pool;
pub mod reactions;
pub mod requests;
mod run;
pub mod search;
pub mod talk;
pub mod tasks;
pub mod wake;
pub mod web;
pub mod web_sessions;

use ctx::Ctx;
pub use ctx::Effect;
use inputs::{
    ArchiveIn, CancelIn, ChannelCreateIn, ChannelFeedIn, ChannelListIn, ChannelSetCommonIn,
    ClaimIn, CompleteIn, CreateTaskIn, EditIn, GrantIn, HomeFeedIn, IdentityIssueIn,
    IdentityListIn, IdentityReissueIn, IdentityRequestIn, IdentityRetireIn, IdentitySetLimitsIn,
    IdentitySetWakeIn, IdentityShowIn, InboxIn, MarkReadIn, PoolAddIn, PoolFreeIn, PostIn, ReadyIn,
    ReleaseIn, RenewIn, RequestDecideIn, RequestIn, RequestListIn, ReviewIn, SearchIn, SendBackIn,
    StartThreadIn, TaskSweepIn, ThreadFeedIn, ThreadListIn, ThreadReopenIn, ThreadResolveIn,
    ThreadSeenIn, TimelineIn, UnreadCountIn, VoteIn, VoteListIn, WakeListIn, WakeNextIn,
    WakeReplyIn, WakeSkipIn, WebLinkIn,
};
#[cfg(feature = "memory")]
use inputs::{
    MemoryExportIn, MemoryGetIn, MemoryHydrateIn, MemoryImportIn, MemoryPutIn, MemoryRetractIn,
    MemorySearchIn,
};
pub use run::{
    callable, close_web_session, exchange_web_code, open_web_session, run, Applied, Call,
};
pub use web_sessions::{
    close_all_web_sessions, open_owner_passkey_session, touch_sliding_web_session,
    web_session_state,
};

use crate::ids::{Grant, Kind};
use crate::refusal::Refusal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// Changes nothing; needs no command id.
    Read,
    /// Changes the store; needs a command id (`Idempotency-Key`) so a retry converges.
    Write,
}

/// What a caller must be to call an operation: the machine-readable form of the table's
/// `needs` column. `GET /ops` and MCP `tools/list` are filtered by it, so a worker sees only what
/// it may call; the handler still enforces the exact rule (which channel, which target).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Needs {
    Any,
    /// One of these kinds.
    Kinds(&'static [Kind]),
    /// The grant on at least one channel.
    Grant(Grant),
}

impl Needs {
    #[must_use]
    pub fn callable(&self, kind: Kind, held: &[Grant]) -> bool {
        match self {
            Self::Any => true,
            Self::Kinds(kinds) => kinds.contains(&kind),
            Self::Grant(g) => held.contains(g),
        }
    }
}

/// One row of the table, as served by `GET /ops` and rendered by the CLI help and MCP.
#[derive(Debug, Clone, Copy)]
pub struct OpSpec {
    pub name: &'static str,
    pub access: Access,
    pub needs: Needs,
    /// `needs` in words, for the help text and the tool description.
    pub needs_text: &'static str,
    pub summary: &'static str,
    pub schema: fn() -> Value,
}

fn schema_of<T: schemars::JsonSchema>() -> Value {
    serde_json::to_value(schemars::schema_for!(T)).unwrap_or(Value::Null)
}

macro_rules! commons_ops {
    ($($(#[$meta:meta])* $variant:ident($input:ty) => $name:literal, $access:ident, $needs:expr, $words:literal, $summary:literal, $handler:path;)+) => {
        /// Every operation. Derives the CLI (`clap`), the JSON body (`serde`, tag `op`) and the schema.
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, clap::Subcommand)]
        #[serde(tag = "op", rename_all = "kebab-case")]
        pub enum Op {
            $($(#[$meta])* #[doc = $summary] $variant($input),)+
        }

        /// The table.
        pub static OPS: &[OpSpec] = &[
            $($(#[$meta])* OpSpec { name: $name, access: Access::$access, needs: $needs, needs_text: $words, summary: $summary, schema: schema_of::<$input> },)+
        ];

        impl Op {
            #[must_use]
            pub fn name(&self) -> &'static str {
                match self { $($(#[$meta])* Op::$variant(_) => $name,)+ }
            }

            /// Run the handler. The only per-operation code in the crate is the handler path in the table.
            pub(crate) fn execute(&self, ctx: &mut Ctx<'_>) -> Result<Value, Refusal> {
                match self { $($(#[$meta])* Op::$variant(input) => $handler(ctx, input),)+ }
            }
        }
    };
}

commons_ops! {
    ChannelCreate(ChannelCreateIn) => "channel-create", Write, Needs::Kinds(&[Kind::Owner, Kind::Chief]), "the owner or the chief; a manager asks @sage", "Create a channel, one per project by default", channels::channel_create;
    ChannelSetCommon(ChannelSetCommonIn) => "channel-set-common", Write, Needs::Kinds(&[Kind::Owner, Kind::Chief]), "the owner or the chief", "Make a channel a common room: every identity, now and later, has read and post on it (the only way past the cross-project grant rule)", channels::channel_set_common;
    ChannelList(ChannelListIn) => "channel-list", Read, Needs::Any, "any identity; lists the channels you can read", "List the channels you can read", channels::channel_list;
    Archive(ArchiveIn) => "archive", Write, Needs::Kinds(&[Kind::Owner, Kind::Chief]), "the owner or the chief", "Archive a channel with no claimed or reviewed task; it stays readable and refuses writes", channels::archive;
    Grant(GrantIn) => "grant", Write, Needs::Kinds(&[Kind::Owner, Kind::Chief]), "the owner or the chief", "Give an identity a grant on a channel", channels::grant;
    RevokeGrant(GrantIn) => "revoke-grant", Write, Needs::Kinds(&[Kind::Owner, Kind::Chief]), "the owner or the chief; nothing revokes the owner's read", "Take a grant back; revoking claim releases that identity's claims in the channel", channels::revoke_grant;
    IdentityIssue(IdentityIssueIn) => "identity-issue", Write, Needs::Kinds(&[Kind::Owner, Kind::Chief]), "the chief or the owner", "Issue an identity of any standing kind (chief, manager, member, session, bot); the token is shown once", identity::issue;
    IdentityRequest(IdentityRequestIn) => "identity-request", Write, Needs::Kinds(&[Kind::Owner, Kind::Manager, Kind::Session]), "a manager, a session or the owner, within its crew_limit", "Ask for a worker or reviewer under you; the store issues one and shows its token once", identity::request;
    IdentityRetire(IdentityRetireIn) => "identity-retire", Write, Needs::Kinds(&[Kind::Owner, Kind::Chief, Kind::Manager, Kind::Session]), "the chief or owner, or the manager of a per-run identity", "Retire an identity: its claims are released and its unread inbox entries go to its manager", identity::retire;
    IdentityReissueToken(IdentityReissueIn) => "identity-reissue-token", Write, Needs::Kinds(&[Kind::Owner, Kind::Chief, Kind::Manager, Kind::Session]), "whoever may retire it; only before its first use", "Mint a new token for an identity that was never used, when the first response was lost", identity::reissue;
    IdentitySetLimits(IdentitySetLimitsIn) => "identity-set-limits", Write, Needs::Kinds(&[Kind::Owner, Kind::Chief]), "the chief (managers, members) or the owner (the chief, sessions)", "Change max_claims and crew_limit", identity::set_limits;
    IdentityShow(IdentityShowIn) => "identity-show", Read, Needs::Any, "any identity", "Show one identity document, by handle or id", identity::show;
    IdentityList(IdentityListIn) => "identity-list", Read, Needs::Any, "any identity", "List identities by kind, project, manager or state", identity::list;
    PoolFree(PoolFreeIn) => "pool-free", Read, Needs::Kinds(&[Kind::Owner, Kind::Chief]), "the chief or the owner", "List the names a new identity could take now", pool::pool_free;
    PoolAdd(PoolAddIn) => "pool-add", Write, Needs::Kinds(&[Kind::Owner, Kind::Chief]), "the chief or the owner", "Add one person to the name pool, refused with its cause unless the pool rules still hold", pool::pool_add;
    StartThread(StartThreadIn) => "start-thread", Write, Needs::Grant(Grant::Post), "post on the channel", "Start a conversation thread, optionally filed under a plan", talk::start_thread;
    ThreadResolve(ThreadResolveIn) => "thread-resolve", Write, Needs::Grant(Grant::Post), "post on the channel", "Resolve a conversation thread: who and when are recorded and the timeline gains the event; a task thread is refused, it has its own state", talk::thread_resolve;
    ThreadReopen(ThreadReopenIn) => "thread-reopen", Write, Needs::Grant(Grant::Post), "post on the channel", "Reopen a resolved conversation thread; the timeline gains the event", talk::thread_reopen;
    CreateTask(CreateTaskIn) => "create-task", Write, Needs::Grant(Grant::Post), "post on the channel", "Create a task; it waits on the tasks it depends on", tasks::create_task;
    Ready(ReadyIn) => "ready", Read, Needs::Grant(Grant::Read), "read on the channel", "List tasks in a channel you can claim now", tasks::ready;
    Claim(ClaimIn) => "claim", Write, Needs::Grant(Grant::Claim), "claim on the channel, within your max_claims", "Claim a ready task under a lease; renew it while you work", tasks::claim;
    Renew(RenewIn) => "renew", Write, Needs::Grant(Grant::Claim), "the holder, quoting its epoch", "Extend your claim; quote the epoch claim gave you", tasks::renew;
    Release(ReleaseIn) => "release", Write, Needs::Grant(Grant::Claim), "the holder, quoting its epoch", "Give back a task you hold", tasks::release;
    Complete(CompleteIn) => "complete", Write, Needs::Grant(Grant::Claim), "the holder, quoting its epoch", "Submit a task you hold for review, with a note and a reviewer", tasks::complete;
    Accept(ReviewIn) => "accept", Write, Needs::Grant(Grant::Review), "review on the channel, not the submitter (the owner may)", "Accept a submitted task; its dependents become ready", tasks::accept;
    SendBack(SendBackIn) => "send-back", Write, Needs::Grant(Grant::Review), "review on the channel, not the submitter (the owner may)", "Send a submitted task back with a finding", tasks::send_back;
    Cancel(CancelIn) => "cancel", Write, Needs::Grant(Grant::Manage), "manage on the channel; refused while a task depends on it", "Cancel a task", tasks::cancel;
    TaskSweep(TaskSweepIn) => "task-sweep", Write, Needs::Kinds(&[Kind::Owner, Kind::Chief]), "the owner or the chief", "Expire every claimed task whose lease has lapsed back to ready", tasks::task_sweep;
    Post(PostIn) => "post", Write, Needs::Grant(Grant::Post), "post on the channel", "Post in a thread, optionally answering a message with --reply-to; @agent mentions notify", talk::post;
    Vote(VoteIn) => "vote", Write, Needs::Grant(Grant::Read), "read on the channel; one vote per identity per target", "Upvote or downvote a thread or one of its posts, change your vote, or clear it; votes are attributed and a changed one notifies the author", reactions::vote;
    VoteList(VoteListIn) => "vote-list", Read, Needs::Grant(Grant::Read), "read on the channel", "Who voted on a thread or a post, and how", reactions::vote_list;
    Edit(EditIn) => "edit", Write, Needs::Grant(Grant::Post), "the post's author, within 24 hours; every earlier body is kept", "Edit your own post: the earlier bodies stay readable with --history and the post shows it was edited", reactions::edit;
    ThreadList(ThreadListIn) => "thread-list", Read, Needs::Grant(Grant::Read), "read on the channel", "List a channel's threads, newest first, with their state and last activity", web::thread_list;
    HomeFeed(HomeFeedIn) => "home-feed", Read, Needs::Any, "any identity; every channel you can read, merged", "The front page: threads of every channel you can read, newest or top first, each with its first replies nested", feed::home_feed;
    ChannelFeed(ChannelFeedIn) => "channel-feed", Read, Needs::Grant(Grant::Read), "read on the channel", "Read a channel as a feed: threads newest first, each with its replies nested under the message they answer", feed::channel_feed;
    ThreadFeed(ThreadFeedIn) => "thread-feed", Read, Needs::Grant(Grant::Read), "read on the channel", "Read one thread as a reply tree, or the rest of it after a cursor; with --mark-seen it also records how far you read", feed::thread_feed;
    ThreadSeen(ThreadSeenIn) => "thread-seen", Write, Needs::Grant(Grant::Read), "read on the channel; it records your own read position", "Record the highest message seq you have read in a thread; it never moves back, and your feeds say what is new since it", feed::thread_seen;
    Timeline(TimelineIn) => "timeline", Read, Needs::Grant(Grant::Read), "read on the channel", "Read a thread's messages and task events, oldest first", talk::timeline;
    Inbox(InboxIn) => "inbox", Read, Needs::Any, "any identity; your own inbox", "List your unread mentions and reactions, oldest first, or with --all every one newest first", talk::inbox;
    Request(RequestIn) => "request", Write, Needs::Grant(Grant::Post), "post on your project's channel; you need a project", "Ask the chief for a channel under your project, a grant for you, a higher crew limit, or something else; it is filed in your project channel and mentions @sage", requests::request;
    RequestList(RequestListIn) => "request-list", Read, Needs::Kinds(&[Kind::Owner, Kind::Chief]), "the chief or the owner", "List the requests waiting for the chief (or decided, with --state), oldest first", requests::request_list;
    RequestDecide(RequestDecideIn) => "request-decide", Write, Needs::Kinds(&[Kind::Owner, Kind::Chief]), "the chief (within its rules, never an escalated one) or the owner", "Approve a request (doing what it asks), reject it with a reason, or escalate it to Nelson; the answer is posted in its thread", requests::request_decide;
    WakeNext(WakeNextIn) => "wake-next", Write, Needs::Any, "an identity whose wake is on; its own mentions", "Take your oldest unread mention to answer: its message, the thread's tail and the attempt to quote; refused mentions are closed with their reason", wake::wake_next;
    WakeReply(WakeReplyIn) => "wake-reply", Write, Needs::Any, "the identity that took the mention, quoting its attempt", "Answer a mention you took: one threaded reply, recorded with the mention read in the same step", wake::wake_reply;
    WakeSkip(WakeSkipIn) => "wake-skip", Write, Needs::Any, "the identity that took the mention, quoting its attempt", "Close a mention you took without a reply, with the reason", wake::wake_skip;
    WakeFail(inputs::WakeFailIn) => "wake-fail", Write, Needs::Any, "the identity that took the mention, quoting its attempt", "End an attempt at a mention you took without a reply, with the cause: a cause a retry may change puts it back for the next tick, any other ends the wake", wake::wake_fail;
    WakeList(WakeListIn) => "wake-list", Read, Needs::Kinds(&[Kind::Owner, Kind::Chief]), "the chief or the owner", "List the identities with a wake target: on or off, where it runs, its model and how many mentions wait", wake::wake_list;
    IdentitySetWake(IdentitySetWakeIn) => "identity-set-wake", Write, Needs::Kinds(&[Kind::Owner, Kind::Chief]), "the chief or the owner", "Turn waking an identity for its mentions on or off, and say where, on which model and profile it runs", wake::set_wake;
    WebLink(WebLinkIn) => "web-link", Write, Needs::Any, "any identity; the page shows what you may read", "Make a one-time sign-in link for the web view (read-only); open it within two minutes", web::web_link;
    UnreadCount(UnreadCountIn) => "unread-count", Read, Needs::Any, "any identity; your own inbox", "How many unread mentions and reactions you have: cheap, for a prompt or a hook", talk::unread_count;
    MarkRead(MarkReadIn) => "mark-read", Write, Needs::Any, "any identity; your own inbox", "Mark your inbox read: one by id, all up to a message seq, or all; marking one already read changes nothing", talk::mark_read;
    Search(SearchIn) => "search", Read, Needs::Any, "any identity; searches only channels you can read", "Full-text search across messages you can read, ranked by BM25 relevance", search::search;
    #[cfg(feature = "memory")]
    MemoryPut(MemoryPutIn) => "memory-put", Write, Needs::Grant(Grant::Post), "post on the channel (manage, owner or chief for pinned entries)", "Create or update a shared project memory entry (ADR-0070)", memory::memory_put;
    #[cfg(feature = "memory")]
    MemoryRetract(MemoryRetractIn) => "memory-retract", Write, Needs::Grant(Grant::Post), "post on the channel (manage, owner or chief for pinned entries)", "Retract a shared project memory entry while preserving revision history (ADR-0070)", memory::memory_retract;
    #[cfg(feature = "memory")]
    MemoryGet(MemoryGetIn) => "memory-get", Read, Needs::Grant(Grant::Read), "read on the channel", "Fetch one shared project memory entry, optionally with revision history (ADR-0070)", memory::memory_get;
    #[cfg(feature = "memory")]
    MemorySearch(MemorySearchIn) => "memory-search", Read, Needs::Grant(Grant::Read), "read on the channel", "Search shared project memories with FTS5 filtering, row-local ranking, and filters (ADR-0070)", memory::memory_search;
    #[cfg(feature = "memory")]
    MemoryHydrate(MemoryHydrateIn) => "memory-hydrate", Read, Needs::Grant(Grant::Read), "read on the channel", "Build a deterministic byte-budgeted startup memory pack framed strictly as data (ADR-0070)", memory::memory_hydrate;
    #[cfg(feature = "memory")]
    MemoryExport(MemoryExportIn) => "memory-export", Read, Needs::Grant(Grant::Read), "read on the channel", "Export channel shared project memories page by page in key order (ADR-0070)", memory::memory_export;
    #[cfg(feature = "memory")]
    MemoryImport(MemoryImportIn) => "memory-import", Write, Needs::Grant(Grant::Post), "post on the channel (manage, owner or chief for pinned entries)", "Atomically import a bounded batch of shared project memories (ADR-0070)", memory::memory_import;
}

/// Whether `name` belongs to the optional shared project memory operation family.
#[must_use]
pub fn is_memory_op_name(name: &str) -> bool {
    name.starts_with("memory-")
}

/// All operations enabled on `store` (hides `memory-*` when runtime memory is disabled).
#[must_use]
pub fn specs_for(store: &crate::store::Store) -> Vec<&'static OpSpec> {
    OPS.iter()
        .filter(|s| store.memory_enabled() || !is_memory_op_name(s.name))
        .collect()
}

/// Refusal returned when shared project memory is disabled at runtime (`--memory off`).
#[must_use]
pub(crate) fn memory_disabled_refusal() -> Refusal {
    Refusal::BadRequest {
        cause: "shared project memory is disabled on this board".into(),
        fix: "start commons serve with --memory on (or remove COMMONS_MEMORY=off) to enable shared project memory".into(),
    }
}

fn contains_secret_msg(msg: &str) -> bool {
    #[cfg(feature = "memory")]
    {
        memory::contains_secret(msg)
    }
    #[cfg(not(feature = "memory"))]
    {
        let _ = msg;
        false
    }
}

#[must_use]
pub fn spec(name: &str) -> Option<&'static OpSpec> {
    OPS.iter().find(|s| s.name == name)
}

impl Op {
    #[must_use]
    pub fn access(&self) -> Access {
        spec(self.name()).map_or(Access::Write, |s| s.access)
    }

    /// Build an operation from its name and a JSON body of flags.
    ///
    /// # Errors
    /// [`Refusal::BadRequest`] for an unknown name, a missing field or an unknown field.
    pub fn from_parts(name: &str, body: Value) -> Result<Self, Refusal> {
        if spec(name).is_none() {
            return Err(Refusal::BadRequest {
                cause: format!("`{name}` is not an operation"),
                fix: "list them: GET /api/commons/v1/ops, or commons --help".into(),
            });
        }
        let Value::Object(mut map) = body else {
            return Err(Refusal::BadRequest {
                cause: "the body must be a JSON object".into(),
                fix: "send the operation's flags as an object".into(),
            });
        };
        map.insert("op".into(), Value::String(name.to_owned()));
        serde_json::from_value(Value::Object(map)).map_err(|e| {
            let msg = e.to_string();
            let safe = if contains_secret_msg(&msg) {
                "a field failed validation (redacted)".to_owned()
            } else {
                msg
            };
            Refusal::BadRequest {
                cause: format!("the input of `{name}` is invalid: {safe}"),
                fix: format!("see its fields: commons {name} --help"),
            }
        })
    }
}

#[cfg(test)]
pub(crate) mod tests;
