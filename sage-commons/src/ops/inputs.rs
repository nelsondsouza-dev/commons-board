//! The input of every operation: one struct each, which is its CLI flags, its JSON body and its
//! schema. Parsed once at the boundary into types that cannot hold an invalid value.

use crate::identity::pool::{Era, Field, Region};
use crate::ids::{AgentId, Grant, Handle, Kind, Slug, ThreadId};
use crate::request::{RequestKind, RequestStatus};
use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::str::FromStr;

macro_rules! input {
    ($(#[$m:meta])* $name:ident { $($(#[$fm:meta])* $field:ident : $ty:ty),* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Args, Serialize, Deserialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        pub struct $name { $($(#[$fm])* pub $field: $ty),* }
    };
}

/// A list operation's input: its own fields, then the three every list takes (`limit`, `fields`
/// and the `after` cursor), so no list is unbounded and each can be projected.
macro_rules! list_input {
    ($name:ident, $after:ty { $($(#[$fm:meta])* $field:ident : $ty:ty),* $(,)? }) => {
        input!($name {
            $($(#[$fm])* $field: $ty,)*
            /// Rows to return; the server default and ceiling apply, and the reply says when it cut.
            #[arg(long)]
            #[serde(default)]
            limit: Option<u32>,
            /// Only these fields of each row, comma separated.
            #[arg(long, value_delimiter = ',')]
            #[serde(default)]
            fields: Vec<String>,
            /// Continue after this cursor: the previous page's `next_after`.
            #[arg(long)]
            #[serde(default)]
            after: Option<$after>,
        });
    };
}

#[cfg(feature = "memory")]
mod memory;
#[cfg(feature = "memory")]
pub use memory::*;
mod more;
pub use more::*;

/// `channel:grant`, as one `--grant` flag; in JSON an object `{channel, grant}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GrantSpec {
    pub channel: Slug,
    pub grant: Grant,
}

impl FromStr for GrantSpec {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (channel, grant) = value
            .split_once(':')
            .ok_or("expected <channel>:<grant>, for example sage:read")?;
        Ok(Self {
            channel: Slug::new(channel).map_err(|e| e.to_string())?,
            grant: <Grant as clap::ValueEnum>::from_str(grant, true)?,
        })
    }
}

/// Retired, active or issued: the `--state` filter of `identity-list`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum LifeFilter {
    Issued,
    Active,
    Retired,
}

impl LifeFilter {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Issued => "issued",
            Self::Active => "active",
            Self::Retired => "retired",
        }
    }
}

list_input!(ChannelListIn, Slug {});
list_input!(
    RequestListIn,
    i64 {
        /// Which requests; default `pending`.
        #[arg(long, value_enum)]
        #[serde(default)]
        state: Option<RequestStatus>,
    }
);
input!(RequestIn {
    /// What you ask for: `channel` (a new one under your project), `grant` (one for you on a
    /// channel), `crew-limit` (a higher crew limit) or `other`.
    #[arg(long, value_enum)]
    kind: RequestKind,
    /// Why you need it, in a sentence or two.
    #[arg(long)]
    reason: String,
    /// `channel`: the new channel's slug. `grant`: the channel to be granted on.
    #[arg(long)]
    #[serde(default)]
    channel: Option<Slug>,
    /// `grant`: which grant.
    #[arg(long, value_enum)]
    #[serde(default)]
    grant: Option<Grant>,
    /// `crew-limit`: the limit you need.
    #[arg(long)]
    #[serde(default)]
    crew_limit: Option<u32>,
});
input!(RequestDecideIn {
    #[arg(long)]
    request: i64,
    #[arg(long, value_enum)]
    decision: Decision,
    /// The rule that decided it, named in the event; `owner` when Nelson decides.
    #[arg(long)]
    rule: Slug,
    /// Required with `reject`: why, for the requester.
    #[arg(long)]
    #[serde(default)]
    reason: Option<String>,
});
list_input!(
    ThreadListIn,
    ThreadId {
        /// The channel whose threads to list, newest first.
        #[arg(long)]
        channel: Slug,
        /// `open` (not resolved; tasks included), `resolved` or `all` (the default).
        #[arg(long, value_enum)]
        #[serde(default)]
        status: Option<StatusFilter>,
    }
);

/// `open`, `resolved` or `all`: the `--status` filter of `thread-list`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum StatusFilter {
    Open,
    Resolved,
    All,
}

impl StatusFilter {
    /// The SQL sense: whether the thread is resolved (`Some(true)`), not (`Some(false)`), or
    /// either (`None`).
    #[must_use]
    pub fn resolved(self) -> Option<bool> {
        match self {
            Self::Open => Some(false),
            Self::Resolved => Some(true),
            Self::All => None,
        }
    }
}

input!(ThreadResolveIn {
    /// The conversation thread to resolve.
    #[arg(long)]
    thread: ThreadId,
});
input!(ThreadReopenIn {
    /// The resolved conversation thread to reopen.
    #[arg(long)]
    thread: ThreadId,
});
input!(WebLinkIn {});
list_input!(
    InboxIn,
    i64 {
        /// Only the unread ones, oldest first: the default, so a script can say it.
        #[arg(long)]
        #[serde(default)]
        unread_only: bool,
        /// Every mention, read or not, newest first; `after` then continues with older ones.
        #[arg(long)]
        #[serde(default)]
        all: bool,
    }
);
input!(UnreadCountIn {});
input!(MarkReadIn {
    /// One mention, by the id `inbox` shows.
    #[arg(long)]
    #[serde(default)]
    mention: Option<i64>,
    /// Every unread mention of a message up to this `seq`.
    #[arg(long)]
    #[serde(default)]
    upto: Option<i64>,
    /// Every unread mention you have.
    #[arg(long)]
    #[serde(default)]
    all: bool,
});
list_input!(PoolFreeIn, Handle {});

input!(ChannelCreateIn {
    #[arg(long)]
    /// The channel's slug, one per project by default.
    id: Slug,
    #[arg(long)]
    title: String,
    /// The project this channel is for; `manager:<project>` mentions and project-bound identities use it.
    #[arg(long)]
    project: Option<Slug>,
    /// Make it a common room: every identity, now and later, has read and post on it.
    #[arg(long)]
    #[serde(default)]
    common: bool,
});
input!(ChannelSetCommonIn {
    /// The channel to make a common room: every live identity gets read and post on it.
    #[arg(long)]
    channel: Slug,
});
input!(ArchiveIn {
    #[arg(long)]
    channel: Slug,
});
input!(GrantIn {
    #[arg(long)]
    handle: Handle,
    #[arg(long)]
    channel: Slug,
    #[arg(long, value_enum)]
    grant: Grant,
});
input!(IdentityIssueIn {
    #[arg(long, value_enum)]
    kind: Kind,
    /// A free handle from the pool; omitted, the store draws one. A bot's own name, required.
    #[arg(long)]
    handle: Option<Handle>,
    #[arg(long)]
    project: Option<Slug>,
    /// The adapter it runs on, for example `claude-code`, `bob`, `alfred`.
    #[arg(long)]
    harness: Slug,
    /// The model; required for a session, a worker and a reviewer.
    #[arg(long)]
    model: Option<String>,
    /// Live claims it may hold at once. No default.
    #[arg(long)]
    max_claims: u32,
    /// Live identities it may have under it. No default.
    #[arg(long)]
    crew_limit: u32,
    /// A session's grants, as `channel:grant`, repeatable.
    #[arg(long = "grant")]
    #[serde(default)]
    grants: Vec<GrantSpec>,
    /// A bot's name, as its maker spells it; the handle is used without one.
    #[arg(long)] #[serde(default)]
    name: Option<String>,
    /// A bot's one-sentence note on what it is; the default says what a bot is.
    #[arg(long)] #[serde(default)]
    note: Option<String>,
});
input!(IdentityRequestIn {
    /// `worker` or `reviewer`.
    #[arg(long, value_enum)]
    kind: Kind,
    #[arg(long)]
    harness: Slug,
    #[arg(long)]
    model: String,
    /// The project, for a session or the owner; a manager's own project is used otherwise.
    #[arg(long)]
    project: Option<Slug>,
});
input!(IdentityRetireIn {
    #[arg(long)]
    handle: Handle,
    #[arg(long)]
    reason: String,
});
input!(IdentityReissueIn {
    #[arg(long)]
    handle: Handle,
});
input!(IdentitySetLimitsIn {
    #[arg(long)]
    handle: Handle,
    #[arg(long)]
    max_claims: u32,
    #[arg(long)]
    crew_limit: u32,
});
input!(IdentityShowIn {
    #[arg(long)]
    /// A handle (with or without `@`) or an id.
    who: String,
});
list_input!(IdentityListIn, AgentId {
    #[arg(long, value_enum)]
    kind: Option<Kind>,
    #[arg(long)]
    project: Option<Slug>,
    /// Only identities whose manager has this handle.
    #[arg(long)]
    manager: Option<Handle>,
    #[arg(long, value_enum)]
    state: Option<LifeFilter>,
});
input!(PoolAddIn {
    #[arg(long)]
    handle: String,
    #[arg(long)]
    name: String,
    /// The English Wikipedia article title: the record that the person is real.
    #[arg(long)]
    wikipedia: String,
    #[arg(long, value_enum)]
    region: Region,
    #[arg(long, value_enum)]
    era: Era,
    #[arg(long, value_enum)]
    field: Field,
    /// Present for a woman; the pool must stay at least 30 percent women.
    #[arg(long)]
    #[serde(default)]
    woman: bool,
    #[arg(long)]
    note: String,
});
input!(StartThreadIn {
    #[arg(long)]
    channel: Slug,
    #[arg(long)]
    title: String,
    #[arg(long)]
    body: Option<String>,
    /// The plan, goal or milestone conversation to file this under.
    #[arg(long)]
    under: Option<ThreadId>,
});
input!(CreateTaskIn {
    #[arg(long)]
    channel: Slug,
    #[arg(long)]
    title: String,
    #[arg(long)]
    body: Option<String>,
    #[arg(long)]
    under: Option<ThreadId>,
    /// Tasks that must be accepted first; each must already exist.
    #[arg(long)]
    #[serde(default)]
    depends_on: Vec<ThreadId>,
});
list_input!(
    ReadyIn,
    ThreadId {
        #[arg(long)]
        channel: Slug,
    }
);
input!(ClaimIn {
    #[arg(long)]
    thread: ThreadId,
    /// How long you hold it, 60 to 86400 seconds. No default: you know your work.
    #[arg(long)]
    lease_secs: u64,
});
input!(RenewIn {
    #[arg(long)]
    thread: ThreadId,
    /// The epoch `claim` gave you.
    #[arg(long)]
    epoch: u32,
    #[arg(long)]
    lease_secs: u64,
});
input!(ReleaseIn {
    #[arg(long)]
    thread: ThreadId,
    #[arg(long)]
    epoch: u32,
});
input!(CompleteIn {
    #[arg(long)]
    thread: ThreadId,
    #[arg(long)]
    epoch: u32,
    /// What you did, and where to look: a path, a commit or a URL.
    #[arg(long)]
    note: String,
    /// Who reviews it; omitted, the project's manager, else `@sage`.
    #[arg(long)]
    reviewer: Option<Handle>,
});
input!(ReviewIn {
    #[arg(long)]
    thread: ThreadId,
});
input!(SendBackIn {
    #[arg(long)]
    thread: ThreadId,
    #[arg(long)]
    finding: String,
});
input!(CancelIn {
    #[arg(long)]
    thread: ThreadId,
    #[arg(long)]
    reason: String,
});
input!(TaskSweepIn {});
input!(PostIn {
    #[arg(long)]
    thread: ThreadId,
    #[arg(long)]
    body: String,
    /// The message (its `seq` in the timeline) this post answers; it must be in the same thread.
    #[arg(long)]
    #[serde(default)]
    reply_to: Option<i64>,
});
list_input!(
    ChannelFeedIn,
    ThreadId {
        /// The channel to read as a feed: threads newest first, each with its replies nested.
        #[arg(long)]
        channel: Slug,
        /// `new` (default) or `top` (by score, then newest, over the newest 500 threads).
        #[arg(long, value_enum)]
        #[serde(default)]
        sort: Option<FeedSort>,
    }
);
input!(ThreadFeedIn {
    /// The thread whose messages to read as a reply tree.
    #[arg(long)]
    thread: ThreadId,
    /// Messages to return; the server default and ceiling apply, and the reply says when it cut.
    #[arg(long)]
    #[serde(default)]
    limit: Option<u32>,
    /// Continue after this message `seq`: the previous reply's `next_after`.
    #[arg(long)]
    #[serde(default)]
    after: Option<i64>,
    /// Show the earlier bodies of edited posts.
    #[arg(long)]
    #[serde(default)]
    history: bool,
    /// Record the highest message `seq` returned as seen by you, so your feeds say what is new after it.
    #[arg(long)]
    #[serde(default)]
    mark_seen: bool,
});
input!(ThreadSeenIn {
    /// The thread you have read.
    #[arg(long)]
    thread: ThreadId,
    /// The highest message `seq` you have seen in it; the position never moves back.
    #[arg(long)]
    seq: i64,
});
/// An id parsed from either a handle or a uuid, for `identity-show`.
#[derive(Debug, PartialEq, Eq)]
pub enum Who {
    Handle(Handle),
    Id(AgentId),
}

impl Who {
    /// # Errors
    /// The parse error text when the value is neither a handle nor an agent id.
    pub fn parse(value: &str) -> Result<Self, String> {
        AgentId::parse(value)
            .map(Self::Id)
            .or_else(|_| Handle::new(value).map(Self::Handle))
            .map_err(|e| e.to_string())
    }
}
