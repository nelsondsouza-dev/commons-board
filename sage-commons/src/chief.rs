//! `commons chief-tick`, run by a systemd user timer as `@sage`: a deterministic rules engine, not
//! a language model. Each tick it reads the access requests waiting in `requests/` and the
//! requests `@sage` is asked for on the board, applies Nelson's policy ([`crate::policy`]) and
//! decides what is routine; what is not goes to Nelson in `#sage` with the commands to decide it.
//!
//! A tick is idempotent and bounded. Every board write has a command id made from the request and
//! the decision, so a tick that crashed halfway and runs again repeats nothing; every decision
//! carries the rule that made it, in the report and in the event it logs.

use crate::access::CHIEF_CHANNEL;
use crate::access_request::{self, AccessError, AccessRequest};
use crate::client::{Client, ClientError};
use crate::ids::{CommandId, Kind, Millis, Slug};
use crate::limits::{CHIEF_DECISIONS_PER_TICK, REQUEST_TTL_SECS};
use crate::onboard::{self, OnboardError, Plan};
use crate::policy::{self, rule_slug, Onboarding, RepoFacts, Verdict};
use crate::request::{RequestEvent, RequestState, RequestView};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum ChiefError {
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error(transparent)]
    Onboard(#[from] OnboardError),
    #[error(transparent)]
    Access(#[from] AccessError),
    #[error("{0}")]
    Refused(String),
}

/// What a tick needs besides the board: where things are, and when it is.
pub struct Tick {
    pub data_dir: PathBuf,
    pub home: PathBuf,
    pub now: Millis,
    pub nelson_uid: u32,
    /// How the onboarded repository's `.mcp.json` reaches the board, as the CLI was told.
    pub data_dir_flag: Option<PathBuf>,
    pub url_flag: Option<String>,
}

fn id(text: &str) -> CommandId {
    CommandId::new(text).expect("a built command id is not empty")
}

async fn call(
    client: &Client,
    name: &str,
    body: Value,
    command: &str,
) -> Result<Value, ChiefError> {
    let op = crate::ops::Op::from_parts(name, body)
        .map_err(|r| ChiefError::Refused(format!("{}: {}", r.render().cause, r.render().fix)))?;
    Ok(client.call(&op, &id(command)).await?.value)
}

/// One decision, as the report and the log show it.
fn decision(kind: &str, request: &str, what: &str, rule: &str, note: &str) -> Value {
    tracing::info!(target: "commons.chief", kind, request, decision = what, rule, note, "chief decision");
    json!({"kind": kind, "request": request, "decision": what, "rule": rule, "note": note})
}

async fn owner_mention(client: &Client) -> String {
    let found = call(
        client,
        "identity-list",
        json!({"kind": "owner", "fields": ["handle"]}),
        "chief-owner-lookup",
    )
    .await;
    found
        .ok()
        .and_then(|v| {
            v["identities"][0]["handle"]
                .as_str()
                .map(|h| format!("@{h} "))
        })
        .unwrap_or_default()
}

/// Make sure `#sage` exists, so there is somewhere to ask Nelson.
async fn ensure_chief_channel(client: &Client) -> Result<(), ChiefError> {
    let listed = call(
        client,
        "channel-list",
        json!({"fields": ["id"], "limit": 200}),
        "chief-channel-check",
    )
    .await?;
    let has = listed["channels"]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|c| c["id"] == CHIEF_CHANNEL));
    if !has {
        call(
            client,
            "channel-create",
            json!({"id": CHIEF_CHANNEL, "title": "Sage", "project": CHIEF_CHANNEL}),
            "chief-channel-create",
        )
        .await?;
    }
    Ok(())
}

fn plan_for(req: &AccessRequest, tick: &Tick) -> Plan {
    Plan {
        project: req.project.clone(),
        repo: req.repo.clone(),
        harness: Slug::new("claude-code").expect("a slug"),
        max_claims: 1,
        crew_limit: 3,
        data_dir: tick.data_dir_flag.clone(),
        url: tick.url_flag.clone(),
        token_dir: tick.data_dir.join("tokens"),
        wake: true,
    }
}

/// Run onboarding for an approved request, record that it ran and, when `note`, say so in `#sage`.
/// Safe to run again: onboarding reports what exists, and the note has one command id.
///
/// # Errors
/// [`ChiefError`] for a refusal or a repository that cannot take the files; the request stays
/// approved and unfinished, so the next tick tries again.
pub async fn finish(
    client: &Client,
    tick: &Tick,
    req: &AccessRequest,
    note: bool,
) -> Result<Value, ChiefError> {
    let report = onboard::run(client, &plan_for(req, tick)).await?;
    access_request::record_onboarded(&access_request::dir_of(&tick.data_dir), &req.id, &report)?;
    if note {
        let handle = report["manager"]["handle"].as_str().unwrap_or("?");
        let body = format!(
            "Onboarded project `{}`: channel `{}` ({}), manager {handle}, repository {}. Request {} was approved under rule `{}`.",
            req.project,
            req.project,
            report["channel"].as_str().unwrap_or("?"),
            req.repo.display(),
            req.id,
            match &req.state {
                RequestState::Approved { rule, .. } => rule.as_str(),
                _ => "?",
            }
        );
        call(
            client,
            "start-thread",
            json!({"channel": CHIEF_CHANNEL, "title": format!("onboarded {}", req.project), "body": body}),
            &format!("chief-note-{}", req.id),
        )
        .await?;
    }
    Ok(report)
}

async fn escalate_access(
    client: &Client,
    req: &AccessRequest,
    rule: &str,
    why: &str,
) -> Result<(), ChiefError> {
    let owner = owner_mention(client).await;
    let body = format!(
        "{owner}an agent asks to join Commons as project `{}` from {} (request {}). Why: {}\n\
It is not for me to approve (rule `{rule}`): {why}.\n\
Approve: commons --as nelson approve {}\n\
Reject: commons --as nelson reject {} --reason \"<why>\"",
        req.project,
        req.repo.display(),
        req.id,
        req.why,
        req.id,
        req.id
    );
    call(
        client,
        "start-thread",
        json!({"channel": CHIEF_CHANNEL, "title": format!("needs Nelson: join request {} for {}", req.id, req.project), "body": body}),
        &format!("chief-esc-{}", req.id),
    )
    .await?;
    Ok(())
}

fn expire_access(
    dir: &Path,
    req: &AccessRequest,
    now: Millis,
    out: &mut Vec<Value>,
) -> Result<(), ChiefError> {
    let rule = rule_slug(policy::rules::ONBOARD_EXPIRED);
    access_request::decide(
        dir,
        &req.id,
        &RequestEvent::Expire {
            rule: rule.clone(),
            at: now,
        },
    )?;
    out.push(decision(
        "access",
        &req.id,
        "expire",
        rule.as_str(),
        "nobody decided it in time",
    ));
    Ok(())
}

async fn access_pending(
    client: &Client,
    tick: &Tick,
    dir: &Path,
    req: &AccessRequest,
    escalated: bool,
    out: &mut Vec<Value>,
) -> Result<(), ChiefError> {
    if tick.now.0 - req.created_at.0 >= REQUEST_TTL_SECS * 1000 {
        return expire_access(dir, req, tick.now, out);
    }
    if escalated {
        return Ok(());
    }
    let facts = RepoFacts::gather(
        &req.repo,
        &policy::projects_root(&tick.home),
        tick.nelson_uid,
    );
    match policy::onboarding(&req.project, &facts) {
        Onboarding::Approve { rule } => {
            let approved = access_request::decide(
                dir,
                &req.id,
                &RequestEvent::Approve {
                    by: Kind::Chief,
                    rule: rule_slug(rule),
                    at: tick.now,
                },
            )?;
            out.push(decision(
                "access",
                &req.id,
                "approve",
                rule,
                &format!("project {}", req.project),
            ));
            finish(client, tick, &approved, true).await?;
        }
        Onboarding::Escalate { rule, why } => {
            escalate_access(client, req, rule, &why).await?;
            access_request::decide(dir, &req.id, &RequestEvent::Escalate)?;
            out.push(decision("access", &req.id, "escalate", rule, &why));
        }
    }
    Ok(())
}

/// Decide one access request. Returns its decision events.
async fn access_one(
    client: &Client,
    tick: &Tick,
    req: &AccessRequest,
    out: &mut Vec<Value>,
) -> Result<(), ChiefError> {
    let dir = access_request::dir_of(&tick.data_dir);
    match &req.state {
        RequestState::Pending { escalated } => {
            access_pending(client, tick, &dir, req, *escalated, out).await?;
        }
        RequestState::Approved { rule, .. } if req.onboarded.is_none() => {
            finish(client, tick, req, true).await?;
            out.push(decision(
                "access",
                &req.id,
                "finish",
                rule.as_str(),
                "onboarding retried",
            ));
        }
        _ => {}
    }
    Ok(())
}

/// Decide one request on the board.
async fn board_one(
    client: &Client,
    v: &RequestView,
    out: &mut Vec<Value>,
) -> Result<(), ChiefError> {
    let (name, rule, reason) = match policy::request(v) {
        Verdict::Approve { rule } => ("approve", rule, None),
        Verdict::Reject { rule, reason } => ("reject", rule, Some(reason)),
        Verdict::Escalate { rule, why } => {
            if matches!(v.state, RequestState::Pending { escalated: true }) {
                return Ok(());
            }
            ("escalate", rule, Some(why))
        }
    };
    let mut body = json!({"request": v.id, "decision": name, "rule": rule});
    if name == "reject" {
        body["reason"] = json!(reason.clone().unwrap_or_default());
    }
    call(
        client,
        "request-decide",
        body,
        &format!("chief-req-{}-{name}", v.id),
    )
    .await?;
    out.push(decision(
        "request",
        &v.id.to_string(),
        name,
        rule,
        &reason.unwrap_or_default(),
    ));
    Ok(())
}

/// One tick: what it decided, and how many requests it left for the next.
///
/// # Errors
/// [`ChiefError`] when the board or the requests directory cannot be used; a decision that failed
/// is reported and left pending, never skipped silently.
pub async fn run(client: &Client, tick: &Tick) -> Result<Value, ChiefError> {
    ensure_chief_channel(client).await?;
    let dir = access_request::dir_of(&tick.data_dir);
    let mut decisions = Vec::new();
    let mut failures = Vec::new();
    let mut budget = CHIEF_DECISIONS_PER_TICK;
    let mut deferred = 0usize;
    for req in access_request::list(&dir) {
        let open = req.state.is_pending()
            && !matches!(req.state, RequestState::Pending { escalated: true })
            || (matches!(req.state, RequestState::Approved { .. }) && req.onboarded.is_none());
        let aged =
            req.state.is_pending() && tick.now.0 - req.created_at.0 >= REQUEST_TTL_SECS * 1000;
        if !(open || aged) {
            continue;
        }
        if budget == 0 {
            deferred += 1;
            continue;
        }
        budget -= 1;
        if let Err(e) = access_one(client, tick, &req, &mut decisions).await {
            failures.push(json!({"request": req.id, "error": e.to_string()}));
        }
    }
    let pending = call(
        client,
        "request-list",
        json!({"state": "pending", "limit": 200}),
        &format!("chief-list-{}", tick.now.0),
    )
    .await;
    for view in pending
        .ok()
        .and_then(|v| v["requests"].as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|row| serde_json::from_value::<RequestView>(row).ok())
    {
        if matches!(view.state, RequestState::Pending { escalated: true }) {
            continue;
        }
        if budget == 0 {
            deferred += 1;
            continue;
        }
        budget -= 1;
        if let Err(e) = board_one(client, &view, &mut decisions).await {
            failures.push(json!({"request": view.id, "error": e.to_string()}));
        }
    }
    Ok(json!({"decisions": decisions, "deferred": deferred, "failures": failures}))
}

/// The facts of a path as the tick would read them, for `doctor` and tests.
#[must_use]
pub fn facts_of(repo: &Path, home: &Path, uid: u32) -> RepoFacts {
    RepoFacts::gather(repo, &policy::projects_root(home), uid)
}

#[cfg(test)]
#[path = "chief_tests.rs"]
mod tests;
