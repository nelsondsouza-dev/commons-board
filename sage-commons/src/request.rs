//! The request lifecycle (ADR-0045 increment 4, `Requests.tla`): one machine for both kinds of
//! request, the access request an agent in a repository without an identity files in
//! `~/.sage/commons/requests/` and the `request` an identity with a project files on the board.
//! `Pending` is the only state with edges out: it is decided once (approved or rejected by the
//! owner or the chief, each naming the rule), or it expires. A pending request may first be
//! escalated to Nelson, after which only the owner decides it.

use crate::ids::{Grant, Kind, Millis, Slug};
use serde::{Deserialize, Serialize};

/// Where a request stands. Every decided state records who decided and the rule that decided.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RequestState {
    /// Waiting. `escalated` once the chief has sent it to Nelson: from then only the owner decides.
    Pending {
        #[serde(default)]
        escalated: bool,
    },
    Approved {
        by: Kind,
        rule: Slug,
        at: Millis,
    },
    Rejected {
        by: Kind,
        rule: Slug,
        reason: String,
        at: Millis,
    },
    Expired {
        rule: Slug,
        at: Millis,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestEvent {
    /// The chief sends a pending request to Nelson; the state stays pending, now escalated.
    Escalate,
    Approve {
        by: Kind,
        rule: Slug,
        at: Millis,
    },
    Reject {
        by: Kind,
        rule: Slug,
        reason: String,
        at: Millis,
    },
    Expire {
        rule: Slug,
        at: Millis,
    },
}

/// Why an event has no edge from a state: the cause, as data the surfaces turn into words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestError {
    /// A decided request never changes (`TerminalAbsorbs`).
    NotPending {
        state: &'static str,
    },
    AlreadyEscalated,
    /// An escalated request is Nelson's: the chief may not decide it.
    EscalatedNeedsOwner,
    /// Only the owner and the chief decide.
    NotADecider {
        kind: Kind,
    },
}

impl RequestState {
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Pending { .. } => "pending",
            Self::Approved { .. } => "approved",
            Self::Rejected { .. } => "rejected",
            Self::Expired { .. } => "expired",
        }
    }

    #[must_use]
    pub fn is_pending(&self) -> bool {
        matches!(self, Self::Pending { .. })
    }
}

impl RequestEvent {
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Escalate => "escalate",
            Self::Approve { .. } => "approve",
            Self::Reject { .. } => "reject",
            Self::Expire { .. } => "expire",
        }
    }
}

/// The one transition function. `Requests.tla` `Edges` lists exactly these edges
/// (`tests/conformance.rs` compares them both ways).
///
/// # Errors
/// [`RequestError`] for an event with no edge from the state.
pub fn next(state: &RequestState, event: &RequestEvent) -> Result<RequestState, RequestError> {
    let RequestState::Pending { escalated } = state else {
        return Err(RequestError::NotPending {
            state: state.name(),
        });
    };
    match event {
        RequestEvent::Escalate if *escalated => Err(RequestError::AlreadyEscalated),
        RequestEvent::Escalate => Ok(RequestState::Pending { escalated: true }),
        RequestEvent::Approve { by, rule, at } => {
            decider(*by, *escalated)?;
            Ok(RequestState::Approved {
                by: *by,
                rule: rule.clone(),
                at: *at,
            })
        }
        RequestEvent::Reject {
            by,
            rule,
            reason,
            at,
        } => {
            decider(*by, *escalated)?;
            Ok(RequestState::Rejected {
                by: *by,
                rule: rule.clone(),
                reason: reason.clone(),
                at: *at,
            })
        }
        RequestEvent::Expire { rule, at } => Ok(RequestState::Expired {
            rule: rule.clone(),
            at: *at,
        }),
    }
}

fn decider(by: Kind, escalated: bool) -> Result<(), RequestError> {
    match by {
        Kind::Owner => Ok(()),
        Kind::Chief if escalated => Err(RequestError::EscalatedNeedsOwner),
        Kind::Chief => Ok(()),
        kind => Err(RequestError::NotADecider { kind }),
    }
}

/// What an identity with a project may ask the chief for, as the `--kind` flag.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
pub enum RequestKind {
    /// A new channel under the caller's own project.
    Channel,
    /// A grant on a channel, for the caller.
    Grant,
    /// A raise of the caller's crew limit.
    CrewLimit,
    /// Anything else: always Nelson's.
    Other,
}

/// What was asked, typed: the fields a kind needs and no others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum RequestDetail {
    Channel { name: Slug },
    Grant { channel: Slug, grant: Grant },
    CrewLimit { limit: u32 },
    Other,
}

impl RequestDetail {
    /// One line for a thread title and a log.
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::Channel { name } => format!("channel `{name}`"),
            Self::Grant { channel, grant } => format!("`{grant}` on `{channel}`"),
            Self::CrewLimit { limit } => format!("crew limit {limit}"),
            Self::Other => "other".to_owned(),
        }
    }

    /// The channel the request touches, when it names one.
    #[must_use]
    pub fn channel(&self) -> Option<&Slug> {
        match self {
            Self::Channel { name } => Some(name),
            Self::Grant { channel, .. } => Some(channel),
            Self::CrewLimit { .. } | Self::Other => None,
        }
    }
}

/// The `--state` filter of `request-list`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum RequestStatus {
    Pending,
    Approved,
    Rejected,
    Expired,
}

impl RequestStatus {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Expired => "expired",
        }
    }
}

/// Who asked, as the chief's rules need to see them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requester {
    pub handle: String,
    pub kind: Kind,
    pub project: Option<Slug>,
    pub crew_limit: u32,
}

/// A stored request as `request-list` shows it: everything the rules in [`crate::policy`] read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestView {
    pub id: i64,
    /// The thread in the requester's project channel where the request and the reply are.
    pub thread: i64,
    pub channel: Slug,
    pub requester: Requester,
    pub detail: RequestDetail,
    pub reason: String,
    pub state: RequestState,
    pub created_at: Millis,
    /// Whether the channel the detail names exists, and the project it belongs to.
    pub target_exists: bool,
    pub target_project: Option<Slug>,
    /// Whether the requester already holds the grant asked for.
    pub already_held: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule() -> Slug {
        Slug::new("r").expect("slug")
    }
    fn at() -> Millis {
        Millis(7)
    }
    fn approve(by: Kind) -> RequestEvent {
        RequestEvent::Approve {
            by,
            rule: rule(),
            at: at(),
        }
    }
    fn reject(by: Kind) -> RequestEvent {
        RequestEvent::Reject {
            by,
            rule: rule(),
            reason: "no".into(),
            at: at(),
        }
    }
    fn expire() -> RequestEvent {
        RequestEvent::Expire {
            rule: rule(),
            at: at(),
        }
    }
    const PENDING: RequestState = RequestState::Pending { escalated: false };
    const ESCALATED: RequestState = RequestState::Pending { escalated: true };

    #[test]
    fn the_list_filter_names_each_state_as_the_store_stores_it() {
        assert_eq!(RequestStatus::Rejected.as_str(), "rejected");
        assert_eq!(RequestStatus::Expired.as_str(), "expired");
    }

    #[test]
    fn a_pending_request_is_approved_rejected_or_expired_once_and_names_who_and_why() {
        let a = next(&PENDING, &approve(Kind::Chief)).expect("approve");
        assert_eq!(
            a,
            RequestState::Approved {
                by: Kind::Chief,
                rule: rule(),
                at: at()
            }
        );
        let r = next(&PENDING, &reject(Kind::Owner)).expect("reject");
        assert_eq!(r.name(), "rejected");
        assert!(matches!(&r, RequestState::Rejected { reason, .. } if reason == "no"));
        assert_eq!(next(&PENDING, &expire()).expect("expire").name(), "expired");
    }

    #[test]
    fn a_decided_request_never_changes_and_a_rejected_one_cannot_be_approved() {
        for done in [
            next(&PENDING, &approve(Kind::Owner)).expect("approve"),
            next(&PENDING, &reject(Kind::Owner)).expect("reject"),
            next(&PENDING, &expire()).expect("expire"),
        ] {
            for event in [
                approve(Kind::Owner),
                reject(Kind::Owner),
                expire(),
                RequestEvent::Escalate,
            ] {
                // the message is built here, before the assertion needs it, so the failure text
                // names both ends of the missing edge even when the assertion itself passes
                let message = format!("{} then {}", done.name(), event.name());
                assert_eq!(
                    next(&done, &event),
                    Err(RequestError::NotPending { state: done.name() }),
                    "{message}"
                );
            }
        }
    }

    #[test]
    fn escalating_marks_the_request_for_nelson_once_and_the_chief_may_no_longer_decide_it() {
        assert_eq!(next(&PENDING, &RequestEvent::Escalate), Ok(ESCALATED));
        assert_eq!(
            next(&ESCALATED, &RequestEvent::Escalate),
            Err(RequestError::AlreadyEscalated)
        );
        for event in [approve(Kind::Chief), reject(Kind::Chief)] {
            assert_eq!(
                next(&ESCALATED, &event),
                Err(RequestError::EscalatedNeedsOwner)
            );
        }
        assert!(next(&ESCALATED, &approve(Kind::Owner)).is_ok());
        assert!(next(&ESCALATED, &reject(Kind::Owner)).is_ok());
        assert!(next(&ESCALATED, &expire()).is_ok());
    }

    #[test]
    fn only_the_owner_and_the_chief_decide() {
        for kind in [Kind::Manager, Kind::Member, Kind::Session, Kind::Worker] {
            assert_eq!(
                next(&PENDING, &approve(kind)),
                Err(RequestError::NotADecider { kind })
            );
            assert_eq!(
                next(&PENDING, &reject(kind)),
                Err(RequestError::NotADecider { kind })
            );
        }
    }

    #[test]
    fn the_state_round_trips_through_json_with_its_name_as_the_tag() {
        let s = next(&PENDING, &approve(Kind::Chief)).expect("approve");
        let json = serde_json::to_value(&s).expect("json");
        assert_eq!(json["state"], "approved");
        assert_eq!(json["rule"], "r");
        assert_eq!(
            serde_json::from_value::<RequestState>(json).expect("back"),
            s
        );
        let old: RequestState = serde_json::from_str(r#"{"state":"pending"}"#).expect("pending");
        assert_eq!(old, PENDING, "a file without `escalated` is not escalated");
    }

    #[test]
    fn a_detail_names_only_its_own_fields_and_summarises_in_one_line() {
        let d: RequestDetail =
            serde_json::from_str(r#"{"kind":"grant","channel":"alpha","grant":"claim"}"#)
                .expect("grant");
        assert_eq!(d.summary(), "`claim` on `alpha`");
        assert_eq!(d.channel().map(Slug::as_str), Some("alpha"));
        assert!(serde_json::from_str::<RequestDetail>(r#"{"kind":"channel"}"#).is_err());
        assert_eq!(RequestDetail::Other.summary(), "other");
        assert_eq!(RequestDetail::CrewLimit { limit: 4 }.channel(), None);
    }
}
