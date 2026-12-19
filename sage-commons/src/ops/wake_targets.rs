//! Wake target listing and configuration operations (`wake-list`, `identity-set-wake`).

use super::super::ctx::Ctx;
use super::super::inputs::{IdentitySetWakeIn, WakeListIn, WakeSwitch};
use super::super::list::{page, Query};
use super::bad;
use crate::ids::{Handle, Kind};
use crate::refusal::Refusal;
use crate::store::{agents, wakes};
use crate::wake::{Harness, WakeTarget, DEFAULT_WAKE_MODEL};
use serde_json::{json, Value};

pub fn wake_list(ctx: &mut Ctx<'_>, i: &WakeListIn) -> Result<Value, Refusal> {
    if !crate::access::administers(ctx.who.kind) {
        return Err(Refusal::NotAllowed {
            handle: ctx.handle(),
            what: "list the wake targets".into(),
            fix: "ask the owner or the chief".into(),
        });
    }
    let mut rows = Vec::new();
    for r in wakes::targets(ctx.tx)? {
        let who = agents::require(ctx.tx, &r.agent)?;
        if !who.lifecycle.is_live() {
            continue;
        }
        rows.push((
            who.handle.as_str().to_owned(),
            json!({
                "handle": who.handle, "kind": who.kind, "project": who.project,
                "enabled": r.enabled, "target": wakes::shown(&r),
                "waiting": wakes::waiting(ctx.tx, &r.agent)?,
            }),
        ));
    }
    page(
        &Query {
            limit: i.limit,
            fields: &i.fields,
            after: i.after.as_ref().map(ToString::to_string),
        },
        "targets",
        &rows,
    )
}

/// The target an `identity-set-wake --wake on` names: the harness, its model and data class.
fn build_target(i: &IdentitySetWakeIn, handle: &Handle) -> Result<WakeTarget, Refusal> {
    let data_class = i.data_class.unwrap_or_default();
    let model = i.model.clone();
    let need_repo = || {
        i.repo.clone().ok_or_else(|| {
            bad(
                format!("waking {handle} needs the repository its harness starts in"),
                "pass it: --repo /path/to/repo",
            )
        })
    };
    Ok(match i.harness.unwrap_or(Harness::ClaudeCode) {
        Harness::ClaudeCode => WakeTarget::ClaudeHeadless {
            repo: need_repo()?,
            model: model.unwrap_or_else(|| DEFAULT_WAKE_MODEL.to_owned()),
            profile: i.profile.clone(),
            data_class,
        },
        Harness::Local => WakeTarget::Local {
            model: model.ok_or_else(|| {
                bad(
                    "a local wake needs the model its server runs",
                    "pass it: --model <name>",
                )
            })?,
            endpoint: i.endpoint.clone().ok_or_else(|| {
                bad(
                    "a local wake needs its server's address",
                    "pass it: --endpoint http://127.0.0.1:8080/v1",
                )
            })?,
            data_class,
        },
        Harness::Codex => WakeTarget::Codex {
            repo: need_repo()?,
            model: model
                .ok_or_else(|| bad("a codex wake needs a model", "pass it: --model <name>"))?,
            data_class,
        },
        Harness::Opencode => WakeTarget::Opencode {
            repo: need_repo()?,
            model: model
                .ok_or_else(|| bad("an opencode wake needs a model", "pass it: --model <name>"))?,
            data_class,
        },
    })
}

pub fn set_wake(ctx: &mut Ctx<'_>, i: &IdentitySetWakeIn) -> Result<Value, Refusal> {
    if !crate::access::administers(ctx.who.kind) {
        return Err(Refusal::NotAllowed {
            handle: ctx.handle(),
            what: format!("change whether {} is woken", i.handle),
            fix: "ask the owner or the chief".into(),
        });
    }
    let who = agents::live_by_handle(ctx.tx, &i.handle)?.ok_or_else(|| Refusal::NotFound {
        what: format!("a live identity {}", i.handle),
        fix: "commons identity-list --state active".into(),
    })?;
    let existing = wakes::target_of(ctx.tx, &who.id)?;
    let target = match (i.wake, existing) {
        (WakeSwitch::Off, None) => return Ok(json!({"handle": i.handle, "wake": "off"})),
        (WakeSwitch::Off, Some(r)) => r.target,
        // The chief's own target is its chat lane (served by the gateway); given a repository it is woken
        // like any agent, headless in that repository.
        (WakeSwitch::On, _) if who.kind == Kind::Chief && i.repo.is_none() => WakeTarget::SageLane,
        (WakeSwitch::On, _) => build_target(i, &who.handle)?,
    };
    if i.wake == WakeSwitch::On {
        target.check().map_err(|e| bad(e.cause, e.fix))?;
    }
    wakes::set_target(
        ctx.tx,
        &who.id,
        i.wake == WakeSwitch::On,
        &target,
        &ctx.who.id,
        ctx.now,
    )?;
    Ok(
        json!({"handle": i.handle, "wake": if i.wake == WakeSwitch::On { "on" } else { "off" }, "target": target}),
    )
}
