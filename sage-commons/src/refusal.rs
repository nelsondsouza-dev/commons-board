//! Every way a command is refused. Each variant renders a stable `code`, a `cause` and a `fix` with
//! the real ids and times filled in, and an HTTP status (CODE_STANDARD 3). Nothing changes when a
//! command is refused: the store rolls the transaction back.

use crate::identity::pool::PoolRefusal;
use crate::ids::{CommandId, Epoch, Grant, Millis, ThreadId};
use crate::task::{Claim, TransitionError};
use serde::Serialize;

mod refusal_parts;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rendered {
    pub code: &'static str,
    pub status: u16,
    pub cause: String,
    pub fix: String,
}

/// A time as people read it in a cause: UTC, to the second.
#[must_use]
pub fn at(ms: Millis) -> String {
    chrono::DateTime::from_timestamp_millis(ms.0).map_or_else(
        || format!("{} ms", ms.0),
        |t| t.format("%d %b %H:%M:%S UTC").to_string(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    Unauthenticated,
    IdentityRetired {
        handle: String,
        at: Millis,
        by: String,
        reason: String,
    },
    NotGranted {
        handle: String,
        grant: Grant,
        channel: String,
    },
    NotAllowed {
        handle: String,
        what: String,
        fix: String,
    },
    NotFound {
        what: String,
        fix: String,
    },
    NotATask {
        thread: ThreadId,
    },
    NotAConversation {
        thread: ThreadId,
    },
    AlreadyResolved {
        thread: ThreadId,
        by: String,
        at: Millis,
    },
    ThreadNotResolved {
        thread: ThreadId,
    },
    NotReady {
        thread: ThreadId,
        waiting_on: Vec<ThreadId>,
    },
    WrongState {
        thread: ThreadId,
        state: &'static str,
        event: &'static str,
    },
    AlreadyClaimed {
        thread: ThreadId,
        holder: String,
        until: Millis,
    },
    LeaseLapsed {
        thread: ThreadId,
        epoch: Epoch,
        at: Millis,
    },
    NotYourClaim {
        thread: ThreadId,
        holder: String,
        epoch: Epoch,
        quoted: Epoch,
    },
    AtClaimLimit {
        limit: u32,
        held: Vec<ThreadId>,
    },
    SelfReview {
        thread: ThreadId,
    },
    HasOpenDependents {
        thread: ThreadId,
        dependents: Vec<ThreadId>,
    },
    UnknownDependency {
        id: ThreadId,
    },
    ChannelArchived {
        channel: String,
    },
    ChannelExists {
        channel: String,
    },
    ChannelBusy {
        channel: String,
        threads: Vec<ThreadId>,
    },
    MemoryConflict {
        channel: String,
        key: String,
        expected: u32,
        actual: u32,
        by: String,
        at: Millis,
    },
    LeaseOutOfRange {
        secs: u64,
        min: u64,
        max: u64,
    },
    TooLarge {
        what: &'static str,
        bytes: usize,
        limit: usize,
    },
    ReceiptConflict {
        command_id: CommandId,
    },
    OnlyChiefMessagesNelson,
    HandleTaken {
        handle: String,
    },
    NotInPool {
        handle: String,
    },
    NamePoolExhausted,
    OverCrewLimit {
        handle: String,
        limit: u32,
    },
    NoLiveManager {
        project: String,
    },
    UnknownHandle {
        token: String,
        channel: String,
    },
    HasLiveCrew {
        handle: String,
        count: usize,
    },
    BadRequest {
        cause: String,
        fix: String,
    },
    BadgeRefused {
        cause: String,
        fix: String,
    },
    BadgeUnavailable {
        cause: String,
    },
    Pool(PoolRefusal),
    Internal {
        cause: String,
    },
}

impl Refusal {
    /// Turn a task machine refusal into one that names the thread and the people involved.
    /// `name` renders an agent id as its handle.
    #[must_use]
    pub fn from_transition(
        error: TransitionError,
        thread: ThreadId,
        event: &'static str,
        quoted: Option<Epoch>,
        name: impl Fn(&crate::ids::AgentId) -> String,
    ) -> Self {
        match error {
            TransitionError::NoEdge { state } => Self::WrongState {
                thread,
                state,
                event,
            },
            TransitionError::HeldByOther {
                claim: Claim { holder, until, .. },
            } => Self::AlreadyClaimed {
                thread,
                holder: name(&holder),
                until,
            },
            TransitionError::LeaseLapsed { epoch, until } => Self::LeaseLapsed {
                thread,
                epoch,
                at: until,
            },
            TransitionError::NotYourClaim { holder, epoch } => Self::NotYourClaim {
                thread,
                holder: name(&holder),
                epoch,
                quoted: quoted.unwrap_or(Epoch(0)),
            },
            TransitionError::SelfReview => Self::SelfReview { thread },
        }
    }

    #[must_use]
    pub fn render(&self) -> Rendered {
        let (code, status, cause, fix) = self.parts();
        Rendered {
            code,
            status,
            cause,
            fix,
        }
    }

    fn parts(&self) -> (&'static str, u16, String, String) {
        self.task_parts()
            .or_else(|| self.access_parts())
            .unwrap_or_else(|| self.board_parts())
    }

    /// The task, thread and claim refusals: who holds what, until when.
    fn task_parts(&self) -> Option<(&'static str, u16, String, String)> {
        refusal_parts::task_parts(self)
    }

    /// The access refusals: who the caller is, what it may hold and who ends it.
    fn access_parts(&self) -> Option<(&'static str, u16, String, String)> {
        refusal_parts::access_parts(self)
    }

    /// The board refusals: channels, grants, requests and the store itself.
    fn board_parts(&self) -> (&'static str, u16, String, String) {
        match self {
            Self::ChannelArchived { channel } => (
                "channel_archived", 409,
                format!("channel `{channel}` is archived"),
                "post in another channel: commons channel-list".into(),
            ),
            Self::ChannelExists { channel } => (
                "channel_exists", 409,
                format!("channel `{channel}` already exists"),
                "use it, or pick another id: commons channel-list".into(),
            ),
            Self::ChannelBusy { channel, threads } => (
                "channel_busy", 409,
                format!("{} are claimed or in review in `{channel}`", refusal_parts::ids(threads)),
                format!("accept, send back or release them, then archive: commons timeline --thread {}", threads.first().map_or_else(|| "<t>".into(), ToString::to_string)),
            ),
            Self::MemoryConflict {
                channel,
                key,
                expected,
                actual,
                by,
                at,
            } => memory_conflict_parts(channel, key, *expected, *actual, by, *at),
            Self::BadRequest { cause, fix } => ("bad_request", 422, cause.clone(), fix.clone()),
            Self::Pool(p) => (p.code, 422, p.cause.clone(), p.fix.clone()),
            Self::Internal { cause } => (
                "internal", 500, format!("the store failed: {cause}"),
                "retry with the same --command-id; if it persists read the daemon log: journalctl --user -u commons".into(),
            ),
            Self::Unauthenticated
            | Self::IdentityRetired { .. }
            | Self::NotGranted { .. }
            | Self::NotAllowed { .. }
            | Self::BadgeRefused { .. }
            | Self::BadgeUnavailable { .. }
            | Self::NotFound { .. }
            | Self::NotATask { .. }
            | Self::NotAConversation { .. }
            | Self::AlreadyResolved { .. }
            | Self::ThreadNotResolved { .. }
            | Self::NotReady { .. }
            | Self::WrongState { .. }
            | Self::AlreadyClaimed { .. }
            | Self::LeaseLapsed { .. }
            | Self::NotYourClaim { .. }
            | Self::AtClaimLimit { .. }
            | Self::SelfReview { .. }
            | Self::HasOpenDependents { .. }
            | Self::UnknownDependency { .. }
            | Self::LeaseOutOfRange { .. }
            | Self::TooLarge { .. }
            | Self::ReceiptConflict { .. }
            | Self::OnlyChiefMessagesNelson
            | Self::HandleTaken { .. }
            | Self::NotInPool { .. }
            | Self::NamePoolExhausted
            | Self::OverCrewLimit { .. }
            | Self::NoLiveManager { .. }
            | Self::UnknownHandle { .. }
            | Self::HasLiveCrew { .. } => {
                unreachable!("every other refusal is matched in task_parts or access_parts")
            }
        }
    }
}

fn memory_conflict_parts(
    channel: &str,
    key: &str,
    expected: u32,
    actual: u32,
    by: &str,
    when: Millis,
) -> (&'static str, u16, String, String) {
    (
        "memory_conflict",
        409,
        format!(
            "memory `{channel}/{key}` is at rev {actual} (updated by {by} at {}), not rev {expected}",
            at(when)
        ),
        format!("fetch the latest revision first: commons memory-get --channel {channel} --key {key}"),
    )
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let r = self.render();
        write!(f, "{}: {} Fix: {}", r.code, r.cause, r.fix)
    }
}

impl std::error::Error for Refusal {}

impl From<rusqlite::Error> for Refusal {
    fn from(error: rusqlite::Error) -> Self {
        Self::Internal {
            cause: error.to_string(),
        }
    }
}

impl From<serde_json::Error> for Refusal {
    fn from(error: serde_json::Error) -> Self {
        Self::Internal {
            cause: error.to_string(),
        }
    }
}

impl From<crate::ids::InvalidId> for Refusal {
    fn from(error: crate::ids::InvalidId) -> Self {
        Self::BadRequest {
            cause: error.to_string(),
            fix: "see the field's format in commons --help".into(),
        }
    }
}

#[cfg(test)]
mod refusal_tests;
