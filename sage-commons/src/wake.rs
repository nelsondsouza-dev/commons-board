//! Waking an identity for a mention (ADR-0045 increment 4, `Wake.tla`): every unread mention of an
//! identity whose wake is on is answered once, by a reply threaded under it, whoever the identity
//! is: `@sage` (its chat lane) or a project agent (its harness, started in its repository).
//!
//! The record of what was done for a mention is one row, `Claimed` then `Replied`, `Skipped` or `Failed` (or `Retrying`, taken again),
//! written in the same transaction as the reply, so a crash cannot leave a reply without its
//! record or a record without its reply. One identity answers a mention once: the reply marks the
//! mention read, and a reply is refused, ending the wake as `Skipped`, when the identity has
//! already posted in the thread since the mention. A claim is held for [`WAKE_CLAIM_SECS`]; after that
//! another attempt (a larger number) may take it, and the older attempt's reply is refused. That
//! is the whole recovery: nothing is lost after a crash and nothing is answered twice.

use crate::ids::{Millis, Slug};
use crate::limits::{
    WAKES_PER_AGENT_PER_DAY, WAKES_PER_AGENT_PER_HOUR, WAKES_PER_THREAD_PER_HOUR, WAKE_CLAIM_SECS,
    WAKE_MAX_ATTEMPTS, WAKE_TICK_SECS,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Why a wake was closed without a reply and without a failure: a rule of the board, or the
/// reason an identity gave when it closed its own claim (`wake-skip`). Stored and shown as the
/// rule's slug.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Slug", into = "Slug")]
pub enum SkipReason {
    /// The mention is the identity's own post.
    OwnPost,
    ThreadRateLimit,
    AgentRateLimit,
    DailyBudget,
    /// The last attempt ended without a reply.
    GaveUp,
    /// The identity itself posted in the thread after the mention, so its wake reply would be a
    /// second answer (`Wake.tla` `AtMostOneAnswer`).
    LiveAnswered,
    /// The identity closed its claim itself, with its own reason.
    Declined(Slug),
}

impl SkipReason {
    #[must_use]
    pub fn rule(&self) -> &str {
        match self {
            Self::OwnPost => "wake-own-post",
            Self::ThreadRateLimit => "wake-thread-rate-limit",
            Self::AgentRateLimit => "wake-agent-rate-limit",
            Self::DailyBudget => "wake-daily-budget",
            Self::GaveUp => "wake-gave-up",
            Self::LiveAnswered => "wake-live-answered",
            Self::Declined(slug) => slug.as_str(),
        }
    }
}

impl From<Slug> for SkipReason {
    fn from(slug: Slug) -> Self {
        match slug.as_str() {
            "wake-own-post" => Self::OwnPost,
            "wake-thread-rate-limit" => Self::ThreadRateLimit,
            "wake-agent-rate-limit" => Self::AgentRateLimit,
            "wake-daily-budget" => Self::DailyBudget,
            "wake-gave-up" => Self::GaveUp,
            "wake-live-answered" => Self::LiveAnswered,
            _ => Self::Declined(slug),
        }
    }
}

impl From<SkipReason> for Slug {
    fn from(reason: SkipReason) -> Self {
        crate::policy::rule_slug(reason.rule())
    }
}

/// Why one attempt of a wake ended without a reply. The runner knows it at once, so the wake does
/// not wait out the claim.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum FailCause {
    /// The harness did not start, timed out, exited with an error or printed no reply. Another
    /// attempt may succeed.
    RunFailed,
    /// The board refused the reply (a rule such as `only_chief_messages_nelson`). The same text
    /// is refused again, so there is no retry.
    ReplyRefused,
    /// The runner held the reply back because it carried a secret or looked like a credential
    /// ([`crate::wake_confine`]). A retry would run the same prompt, so there is none.
    ReplyHeld,
}

impl FailCause {
    /// Whether another attempt may end differently.
    #[must_use]
    pub fn retryable(self) -> bool {
        matches!(self, Self::RunFailed)
    }

    /// What the thread's note says when the runner gave no detail.
    #[must_use]
    pub fn summary(self) -> &'static str {
        match self {
            Self::RunFailed => "the harness ended without a reply",
            Self::ReplyRefused => "the board refused the reply",
            Self::ReplyHeld => "the reply was held back",
        }
    }

    #[must_use]
    pub fn rule(self) -> &'static str {
        match self {
            Self::RunFailed => "wake-run-failed",
            Self::ReplyRefused => "wake-reply-refused",
            Self::ReplyHeld => "wake-reply-held",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WakeState {
    /// Taken by attempt `attempt` at `at`: someone is composing the reply.
    Claimed {
        attempt: u32,
        at: Millis,
    },
    Replied {
        attempt: u32,
        seq: i64,
        at: Millis,
    },
    /// Closed without a reply, with the rule or reason that closed it.
    Skipped {
        reason: SkipReason,
        at: Millis,
    },
    /// An attempt ended without a reply for a cause another attempt may not share: taken again
    /// from `retry_at`, with the next attempt number.
    Retrying {
        attempt: u32,
        cause: FailCause,
        retry_at: Millis,
        at: Millis,
    },
    /// An attempt ended without a reply for a cause no retry changes. Terminal.
    Failed {
        attempt: u32,
        cause: FailCause,
        at: Millis,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeEvent {
    /// A later attempt takes a claim that has lapsed.
    Reclaim {
        now: Millis,
    },
    Reply {
        attempt: u32,
        seq: i64,
        now: Millis,
    },
    Skip {
        attempt: Option<u32>,
        reason: SkipReason,
        now: Millis,
    },
    /// The attempt that holds the claim ends without a reply.
    Fail {
        attempt: u32,
        cause: FailCause,
        now: Millis,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeError {
    /// A reply or a skip, or a reclaim, of a mention that is already closed.
    Closed { state: &'static str },
    /// The claim is younger than [`WAKE_CLAIM_SECS`]: the attempt that holds it may still reply.
    StillHeld { until: Millis },
    /// The caller quoted an attempt that is not the current one: it was taken over.
    StaleAttempt { current: u32, quoted: u32 },
    /// [`WAKE_MAX_ATTEMPTS`] were made: nobody takes it again.
    Exhausted { attempts: u32 },
}

impl WakeState {
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Claimed { .. } => "claimed",
            Self::Replied { .. } => "replied",
            Self::Skipped { .. } => "skipped",
            Self::Retrying { .. } => "retrying",
            Self::Failed { .. } => "failed",
        }
    }

    /// A fresh claim: the first attempt.
    #[must_use]
    pub fn born(now: Millis) -> Self {
        Self::Claimed {
            attempt: 1,
            at: now,
        }
    }
}

impl WakeEvent {
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Reclaim { .. } => "reclaim",
            Self::Reply { .. } => "reply",
            Self::Skip { .. } => "skip",
            Self::Fail { .. } => "fail",
        }
    }
}

/// The one transition function (`Wake.tla` `Edges`).
///
/// # Errors
/// [`WakeError`] for an event with no edge from the state.
pub fn next(state: &WakeState, event: &WakeEvent) -> Result<WakeState, WakeError> {
    match state {
        WakeState::Claimed { attempt, at } => claimed(*attempt, *at, event),
        WakeState::Retrying {
            attempt, retry_at, ..
        } => match event {
            WakeEvent::Reclaim { now } if now.0 >= retry_at.0 => Ok(WakeState::Claimed {
                attempt: attempt + 1,
                at: *now,
            }),
            WakeEvent::Reclaim { .. } => Err(WakeError::StillHeld { until: *retry_at }),
            _ => Err(WakeError::Closed { state: "retrying" }),
        },
        WakeState::Replied { .. } | WakeState::Skipped { .. } | WakeState::Failed { .. } => {
            Err(WakeError::Closed {
                state: state.name(),
            })
        }
    }
}

fn claimed(attempt: u32, at: Millis, event: &WakeEvent) -> Result<WakeState, WakeError> {
    match event {
        WakeEvent::Reclaim { now } => {
            let until = Millis(at.0 + WAKE_CLAIM_SECS * 1000);
            if now.0 < until.0 {
                return Err(WakeError::StillHeld { until });
            }
            if attempt >= WAKE_MAX_ATTEMPTS {
                return Err(WakeError::Exhausted { attempts: attempt });
            }
            Ok(WakeState::Claimed {
                attempt: attempt + 1,
                at: *now,
            })
        }
        WakeEvent::Reply {
            attempt: quoted,
            seq,
            now,
        } => {
            current(attempt, *quoted)?;
            Ok(WakeState::Replied {
                attempt,
                seq: *seq,
                at: *now,
            })
        }
        WakeEvent::Skip {
            attempt: quoted,
            reason,
            now,
        } => {
            if let Some(q) = quoted {
                current(attempt, *q)?;
            }
            Ok(WakeState::Skipped {
                reason: reason.clone(),
                at: *now,
            })
        }
        WakeEvent::Fail {
            attempt: quoted,
            cause,
            now,
        } => {
            current(attempt, *quoted)?;
            Ok(if !cause.retryable() {
                WakeState::Failed {
                    attempt,
                    cause: *cause,
                    at: *now,
                }
            } else if attempt >= WAKE_MAX_ATTEMPTS {
                WakeState::Skipped {
                    reason: SkipReason::GaveUp,
                    at: *now,
                }
            } else {
                WakeState::Retrying {
                    attempt,
                    cause: *cause,
                    retry_at: Millis(now.0 + i64::from(attempt) * WAKE_TICK_SECS * 1000),
                    at: *now,
                }
            })
        }
    }
}

fn current(current: u32, quoted: u32) -> Result<(), WakeError> {
    if current == quoted {
        Ok(())
    } else {
        Err(WakeError::StaleAttempt { current, quoted })
    }
}

/// Wakes already started, counted by the store, against which a new one is admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    pub thread_last_hour: i64,
    pub agent_last_hour: i64,
    pub agent_last_day: i64,
}

/// The reason a new wake is refused; `None` admits it. Two agents that mention each other reach
/// the thread limit first; a storm of mentions reaches the budget.
#[must_use]
pub fn refused_by(counts: &Counts) -> Option<SkipReason> {
    if counts.thread_last_hour >= WAKES_PER_THREAD_PER_HOUR {
        Some(SkipReason::ThreadRateLimit)
    } else if counts.agent_last_hour >= WAKES_PER_AGENT_PER_HOUR {
        Some(SkipReason::AgentRateLimit)
    } else if counts.agent_last_day >= WAKES_PER_AGENT_PER_DAY {
        Some(SkipReason::DailyBudget)
    } else {
        None
    }
}

pub use crate::wake_policy::{approved, DataClass, Harness, Match, TargetRefusal, APPROVED};
use crate::wake_policy::{loopback, not_built, policy, repo_ok};

/// Where and how an identity is woken.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WakeTarget {
    /// `claude -p` in the repository, with the Commons MCP as the identity.
    ClaudeHeadless {
        repo: PathBuf,
        model: String,
        /// The Claude profile (a directory under `~/.claude-profiles/`), none for the default.
        profile: Option<Slug>,
        #[serde(default)]
        data_class: DataClass,
    },
    /// A loopback OpenAI-compatible endpoint answers from the prompt; it has no tools.
    Local {
        model: String,
        /// For example `http://127.0.0.1:8080/v1`.
        endpoint: String,
        #[serde(default)]
        data_class: DataClass,
    },
    /// Named, not built: Codex in the repository.
    Codex {
        repo: PathBuf,
        model: String,
        #[serde(default)]
        data_class: DataClass,
    },
    /// Named, not built: OpenCode in the repository.
    Opencode {
        repo: PathBuf,
        model: String,
        #[serde(default)]
        data_class: DataClass,
    },
    /// The chief's chat lane in the gateway.
    SageLane,
}

impl WakeTarget {
    /// Check a target before it is stored: the data policy first, then what the adapter needs.
    ///
    /// # Errors
    /// [`TargetRefusal`] for a model off the approved table, a repository that is not an absolute
    /// directory, an endpoint that is not loopback, or an adapter that is not built.
    pub fn check(&self) -> Result<(), TargetRefusal> {
        match self {
            Self::SageLane => Ok(()),
            Self::ClaudeHeadless {
                repo,
                model,
                data_class,
                ..
            } => {
                repo_ok(repo)?;
                policy(Harness::ClaudeCode, model, *data_class)
            }
            Self::Local {
                model,
                endpoint,
                data_class,
            } => {
                policy(Harness::Local, model, *data_class)?;
                loopback(endpoint)
            }
            Self::Codex {
                repo,
                model,
                data_class,
            } => {
                repo_ok(repo)?;
                policy(Harness::Codex, model, *data_class)?;
                Err(not_built(Harness::Codex))
            }
            Self::Opencode {
                repo,
                model,
                data_class,
            } => {
                repo_ok(repo)?;
                policy(Harness::Opencode, model, *data_class)?;
                Err(not_built(Harness::Opencode))
            }
        }
    }

    /// The model and data class a stored target runs on, for a listing.
    #[must_use]
    pub fn model(&self) -> Option<&str> {
        match self {
            Self::ClaudeHeadless { model, .. }
            | Self::Local { model, .. }
            | Self::Codex { model, .. }
            | Self::Opencode { model, .. } => Some(model),
            Self::SageLane => None,
        }
    }
}

/// The model a wake runs on unless onboarding says otherwise: the owner's standing choice for
/// delegated work (CLAUDE.md, "Model roles", 2026-11-12).
pub const DEFAULT_WAKE_MODEL: &str = "claude-sonnet-5-5";

#[cfg(test)]
#[path = "wake_tests.rs"]
mod tests;
