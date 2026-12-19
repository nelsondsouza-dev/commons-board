//! The effect outbox: intents committed with their transitions, leased claims, and recovery.

use super::{fence, json, log_created, log_step, parse, tasks, Ctx, Receipt, Store};
use crate::effect::{self, EffectEvent, EffectKind, EffectState};
use crate::error::{Machine, StoreError, TransitionError};
use crate::ids::{CommandId, EffectId, LeaseOwner, Millis, StepSeq, TaskId};
use crate::task::{FailReason, Park, TaskEvent, TaskState};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// A claimed effect. Only this owner, attempt and fence token can finish it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub effect: EffectId,
    pub task: TaskId,
    pub kind: EffectKind,
    pub owner: LeaseOwner,
    pub attempt: u32,
    /// High-entropy token generated for this claim; stale attempts and
    /// forged claims are refused even if owner and attempt match.
    pub fence: String,
}

/// What a worker's step ended with, applied to the task as the claim finishes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum StepResult {
    /// The task runs another step from this checkpoint.
    Continue {
        checkpoint: serde_json::Value,
    },
    Complete,
    Sleep {
        park: Park,
    },
    Wait,
    Fail {
        message: String,
    },
}

/// How an executor finishes a claim; the variant must match the effect's kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "finish", rename_all = "snake_case")]
pub enum Finish {
    Step { result: StepResult },
    Interrupted,
}

#[derive(Serialize)]
#[serde(tag = "command", rename_all = "snake_case")]
struct FinishRequest<'a> {
    effect: EffectId,
    owner: &'a LeaseOwner,
    attempt: u32,
    finish: &'a Finish,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectView {
    pub task: TaskId,
    pub kind: EffectKind,
    pub intent: StepSeq,
    pub state: EffectState,
}

fn load(c: &Connection, id: EffectId) -> Result<EffectView, StoreError> {
    let row: Option<(i64, String, i64, String)> = c
        .prepare_cached("SELECT task_id, kind, intent_seq, state FROM effects WHERE id = ?1")?
        .query_row([id.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()?;
    let (task, kind, intent, state) = row.ok_or(StoreError::UnknownEffect(id))?;
    Ok(EffectView {
        task: TaskId(task),
        kind: parse(&kind)?,
        intent: StepSeq(intent),
        state: parse(&state)?,
    })
}

/// Records an effect intent authorised by the task step `intent`.
pub(crate) fn insert(
    c: &Connection,
    ctx: &Ctx<'_>,
    task: TaskId,
    kind: EffectKind,
    intent: StepSeq,
) -> Result<(), StoreError> {
    let state = EffectState::Pending { attempts: 0 };
    c.prepare_cached(
        "INSERT INTO effects (task_id, kind, intent_seq, state) VALUES (?1, ?2, ?3, ?4)",
    )?
    .execute(params![task.0, json(&kind)?, intent.0, json(&state)?])?;
    let id = c.last_insert_rowid();
    log_created(c, ctx, Machine::Effect, &id.to_string(), &state)?;
    Ok(())
}

pub(crate) fn open_for_task(c: &Connection, task: TaskId) -> Result<Vec<EffectId>, StoreError> {
    let mut stmt = c.prepare_cached(
        "SELECT id FROM effects WHERE task_id = ?1 AND status IN ('pending', 'claimed') ORDER BY id",
    )?;
    let rows = stmt.query_map([task.0], |r| r.get(0).map(EffectId))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Applies an effect event. An exhausted `run_step` fails its task.
pub(crate) fn apply(
    c: &Connection,
    ctx: &Ctx<'_>,
    id: EffectId,
    event: &EffectEvent,
) -> Result<EffectState, StoreError> {
    let row = load(c, id)?;
    let to = effect::next(&row.state, event)?;
    c.prepare_cached("UPDATE effects SET state = ?2 WHERE id = ?1")?
        .execute(params![id.0, json(&to)?])?;
    log_step(
        c,
        ctx,
        Machine::Effect,
        &id.0.to_string(),
        event,
        Some(&row.state),
        &to,
    )?;
    if to.claimed_attempt().is_none() {
        // A fence authorises exactly one claimed attempt. Retiring it with
        // the claim makes a replayed finish after release impossible.
        fence::clear(c, id)?;
    }
    if to == EffectState::Exhausted && row.kind == EffectKind::RunStep {
        let reason = FailReason::Exhausted;
        tasks::apply(c, ctx, row.task, TaskEvent::Fail { reason })?;
    }
    Ok(to)
}

impl Store {
    /// Boot recovery: every claimed effect is released, to pending or, at the attempt limit,
    /// exhausted. Exhausting a `run_step` fails its task, which cancels the open effects of the
    /// task and its descendants, so each round re-reads the next claimed effect instead of
    /// releasing a list taken up front: a cancelled effect has nothing left to release.
    pub(crate) fn recover(&mut self, now: Millis) -> Result<(), StoreError> {
        self.converge(now, |c, ctx| {
            while let Some(id) = c
                .prepare_cached("SELECT MIN(id) FROM effects WHERE status = 'claimed'")?
                .query_row([], |r| r.get::<_, Option<i64>>(0))?
            {
                apply(c, ctx, EffectId(id), &EffectEvent::Release)?;
            }
            Ok(())
        })
    }

    /// Claims the oldest claimable effect for `lease` from `now`. A claim whose lease has ended
    /// is released first, which may exhaust it. While a project is not active, none of its
    /// `run_step` effects is claimable (work already claimed still finishes); its `interrupt`
    /// effects stay claimable, because they only stop work.
    ///
    /// # Errors
    /// Only storage errors.
    pub fn claim_effect(
        &mut self,
        owner: &LeaseOwner,
        now: Millis,
        lease: Millis,
    ) -> Result<Option<Claim>, StoreError> {
        self.converge(now, |c, ctx| loop {
            let next: Option<i64> = c
                .prepare_cached(
                    "SELECT e.id FROM effects e
                     JOIN tasks t ON t.id = e.task_id JOIN projects p ON p.id = t.project_id
                     WHERE (e.status = 'pending' AND (p.status = 'active' OR e.kind = ?2))
                     OR (e.status = 'claimed' AND e.lease_until <= ?1) ORDER BY e.id LIMIT 1",
                )?
                .query_row(params![now.0, json(&EffectKind::Interrupt)?], |r| r.get(0))
                .optional()?;
            let Some(id) = next.map(EffectId) else {
                return Ok(None);
            };
            let row = load(c, id)?;
            if let EffectState::Claimed { .. } = row.state {
                apply(c, ctx, id, &EffectEvent::Release)?;
                continue;
            }
            let claim = EffectEvent::Claim {
                owner: owner.clone(),
                now,
                lease,
            };
            let claimed = apply(c, ctx, id, &claim)?;
            let attempt = claimed.claimed_attempt().ok_or(TransitionError::Illegal {
                machine: Machine::Effect,
                state: claimed.name(),
                event: claim.name(),
            })?;
            let token = fence::new_token()?;
            fence::remember(c, id, &token)?;
            return Ok(Some(Claim {
                effect: id,
                task: row.task,
                kind: row.kind,
                owner: owner.clone(),
                attempt,
                fence: token,
            }));
        })
    }

    /// Finishes a claim. A `run_step` finishes with the step's result, which is applied to the
    /// task in the same transaction; the task's resulting state is returned. A result the store
    /// refuses deterministically (see [`crate::error::Refusal`]) finishes the claim and fails the task with
    /// [`FailReason::Refused`] in that same transaction, so it is never retried.
    ///
    /// # Errors
    /// [`StoreError::WrongEffectKind`] when `finish` is not for the effect's kind,
    /// [`StoreError::Transition`] when the claim is stale, and storage errors, which roll the
    /// whole finish back and leave the claim to be retried.
    pub fn finish_effect(
        &mut self,
        cmd: &CommandId,
        claim: &Claim,
        finish: &Finish,
        now: Millis,
    ) -> Result<Receipt<Option<TaskState>>, StoreError> {
        let request = FinishRequest {
            effect: claim.effect,
            owner: &claim.owner,
            attempt: claim.attempt,
            finish,
        };
        self.command(cmd, now, &request, |c, ctx| {
            let row = load(c, claim.effect)?;
            fence::verify(c, claim.effect, claim.attempt, &claim.fence)?;
            let result = match (row.kind, finish) {
                (EffectKind::RunStep, Finish::Step { result }) => Some(result),
                (EffectKind::Interrupt, Finish::Interrupted) => None,
                _ => return Err(StoreError::WrongEffectKind(claim.effect)),
            };
            let event = EffectEvent::Finish {
                owner: claim.owner.clone(),
                attempt: claim.attempt,
            };
            apply(c, ctx, claim.effect, &event)?;
            let Some(result) = result else {
                return Ok(None);
            };
            let event = match result.clone() {
                StepResult::Continue { checkpoint } => TaskEvent::Continue { checkpoint },
                StepResult::Complete => TaskEvent::Complete,
                StepResult::Sleep { park } => TaskEvent::Sleep { park },
                StepResult::Wait => TaskEvent::Wait,
                StepResult::Fail { message } => TaskEvent::Fail {
                    reason: FailReason::Reported { message },
                },
            };
            match tasks::apply(c, ctx, row.task, event) {
                Ok(state) => Ok(Some(state)),
                // A refusal is deterministic: rerunning the step cannot change it, so the task
                // fails now. `tasks::apply` raises refusals before it writes anything. Any other
                // error is transient and rolls the whole finish back.
                Err(err) => {
                    let Some(refusal) = err.refusal() else {
                        return Err(err);
                    };
                    let reason = FailReason::Refused { refusal };
                    tasks::apply(c, ctx, row.task, TaskEvent::Fail { reason }).map(Some)
                }
            }
        })
    }

    /// # Errors
    /// [`StoreError::UnknownEffect`] for an id the store never issued.
    pub fn effect(&self, id: EffectId) -> Result<EffectView, StoreError> {
        load(&self.conn, id)
    }
}
