//! What one command runs with: the open transaction, the caller, the clock, the pool, and the side
//! effects to perform only after the commit (CODE_STANDARD 1: commit intent, then act).

use crate::identity::pool::{NamePool, PoolEntry};
use crate::identity::Identity;
use crate::ids::{AgentId, Grant, Handle, Millis, Slug, ThreadId};
use crate::refusal::Refusal;
use crate::store::channels::{self, Channel};
use crate::store::tasks::{self, Thread};
use crate::store::{agents, grants};
use rusqlite::Transaction;

/// Work done after the transaction commits.
#[derive(Debug, Clone)]
pub enum Effect {
    /// Write an identity's token file (mode 0600) and show the token once.
    WriteToken {
        handle: Handle,
        token: String,
    },
    RemoveToken {
        handle: Handle,
    },
    /// A one-time web sign-in code, shown once and never stored in the receipt.
    OneTimeCode(String),
    /// A pool entry that is now stored; the in-memory pool grows with it.
    PoolPush(Box<PoolEntry>),
}

pub struct Ctx<'a> {
    pub tx: &'a Transaction<'a>,
    pub who: &'a Identity,
    pub now: Millis,
    pub random: u64,
    pub pool: &'a NamePool,
    pub memory_enabled: bool,
    pub effects: Vec<Effect>,
}

impl Ctx<'_> {
    #[must_use]
    pub fn name(&self, id: &AgentId) -> String {
        agents::name_of(self.tx, id)
    }

    /// The channel, if the caller may read it and holds `grant` there. A channel the caller cannot
    /// read does not exist for them. `write` refuses an archived channel.
    ///
    /// # Errors
    /// [`Refusal::NotFound`], [`Refusal::NotGranted`] or [`Refusal::ChannelArchived`].
    pub fn channel(&self, id: &Slug, grant: Grant, write: bool) -> Result<Channel, Refusal> {
        let ch = channels::get(self.tx, id)?
            .filter(|_| grants::holds(self.tx, self.who, id, Grant::Read).unwrap_or(false))
            .ok_or_else(|| Refusal::NotFound {
                what: format!("channel `{id}`"),
                fix: "commons channel-list".into(),
            })?;
        if grant != Grant::Read && !grants::holds(self.tx, self.who, id, grant)? {
            return Err(Refusal::NotGranted {
                handle: format!("@{}", self.who.handle.as_str()),
                grant,
                channel: id.to_string(),
            });
        }
        if write && matches!(ch.state, crate::channel::ChannelState::Archived { .. }) {
            return Err(Refusal::ChannelArchived {
                channel: id.to_string(),
            });
        }
        Ok(ch)
    }

    /// The thread and its channel, with the same visibility rules as [`Ctx::channel`].
    ///
    /// # Errors
    /// As [`Ctx::channel`], plus [`Refusal::NotFound`] for an unknown thread.
    pub fn thread(
        &self,
        id: ThreadId,
        grant: Grant,
        write: bool,
    ) -> Result<(Thread, Channel), Refusal> {
        let row = tasks::require(self.tx, id)?;
        let ch = self
            .channel(&row.channel, grant, write)
            .map_err(|e| match e {
                Refusal::NotFound { .. } => Refusal::NotFound {
                    what: format!("thread {id}"),
                    fix: "commons ready --channel <channel>".into(),
                },
                other => other,
            })?;
        Ok((row, ch))
    }

    #[must_use]
    pub fn handle(&self) -> String {
        format!("@{}", self.who.handle.as_str())
    }
}
