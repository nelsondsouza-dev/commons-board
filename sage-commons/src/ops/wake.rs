//! Waking an identity for a mention (`wake.rs`, `Wake.tla`). The identity itself calls
//! `wake-next` to take its oldest unread mention, composes a reply however its harness does, and
//! calls `wake-reply`; the reply and the record that it was made are one transaction. The limits and the loop guard are enforced here, so every wake target (the chief's
//! chat lane, a project agent's headless harness) gets them. Marking a mention read is the reader's
//! (`mark-read`) and never changes a wake record; the one wake step that reads is the reply, which
//! marks its own mention read so a live session that starts later does not answer it again.

use super::ctx::Ctx;
use super::inputs::{WakeFailIn, WakeNextIn, WakeReplyIn, WakeSkipIn};
use super::talk::{append_post, bounded};
use crate::access::CHIEF_CHANNEL;
use crate::ids::{Grant, Kind, Millis, ThreadId};
use crate::limits::{BODY_BYTES, WAKE_SCAN, WAKE_TAIL_BYTES, WAKE_TAIL_MESSAGES};
use crate::refusal::Refusal;
use crate::store::wakes::{self, Candidate};
use crate::store::{agents, channels, mentions, messages, tasks};
use crate::wake::{self, SkipReason, WakeError, WakeEvent, WakeState};
use serde_json::{json, Value};

#[path = "wake_targets.rs"]
mod wake_targets;
pub use wake_targets::{set_wake, wake_list};

pub(super) fn bad(cause: impl Into<String>, fix: impl Into<String>) -> Refusal {
    Refusal::BadRequest {
        cause: cause.into(),
        fix: fix.into(),
    }
}

fn wake_refusal(mention: i64, e: &WakeError) -> Refusal {
    match e {
        WakeError::Closed { state } => bad(
            format!("mention {mention} is already {state}; it is answered once"),
            "take the next one: commons wake-next",
        ),
        WakeError::StillHeld { .. } => bad(
            format!("mention {mention} is still held by a live attempt"),
            "wait for it",
        ),
        WakeError::StaleAttempt { current, quoted } => bad(
            format!("attempt {quoted} of mention {mention} was taken over by attempt {current}"),
            "drop this reply; the newer attempt answers it",
        ),
        WakeError::Exhausted { attempts } => bad(
            format!("mention {mention} had {attempts} attempts and is given up"),
            "ask in the thread yourself",
        ),
    }
}

/// `@owner` in a body, without the `@`, so the chief's reply outside its own channel does not
/// notify Nelson ("`@nelson` only in `#sage`").
#[must_use]
pub fn without_owner_mentions(body: &str, owner: &str) -> String {
    let needle = format!("@{owner}");
    let mut out = String::with_capacity(body.len());
    let mut last = 0;
    for (i, _) in body.match_indices(&needle) {
        let after = body[i + needle.len()..].chars().next();
        let is_word = after.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == ':');
        let inside = i > 0 && body.as_bytes()[i - 1].is_ascii_alphanumeric();
        if is_word || inside {
            continue;
        }
        out.push_str(&body[last..i]);
        out.push_str(owner);
        last = i + needle.len();
    }
    out.push_str(&body[last..]);
    out
}

fn cut(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

fn cut_post(text: &str, limit: usize, thread: ThreadId, seq: i64) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let total = text.len();
    let after = seq.saturating_sub(1);
    let make_suffix = |shown: usize| {
        format!(
            "\n... [truncated: {shown}/{total} bytes; full post: commons_timeline(thread=\"{thread}\", after={after})]"
        )
    };
    let mut end = limit.saturating_sub(make_suffix(limit).len());
    loop {
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let suffix = make_suffix(end);
        if end + suffix.len() <= limit {
            return format!("{}{suffix}", &text[..end]);
        }
        if end == 0 {
            return cut(&suffix, limit);
        }
        end -= 1;
    }
}

/// What a reclaim of a live claim comes to (`Wake.tla` `Edges`): the mention retaken by a later
/// attempt, the claim still held by its attempt, or the give-up after the last one. Those are the
/// only answers [`wake::next`] can give a reclaim of a claimed wake; any other state or error is a
/// bug in the machine, and [`reclaimed`] refuses it internally instead of acting on it.
#[derive(Debug, PartialEq, Eq)]
enum Reclaimed {
    Taken { attempt: u32 },
    Held { until: Millis },
    GaveUp { attempts: u32 },
}

/// The outcome of reclaiming `mention`'s live claim. Pure, so the answers no reclaim can give are
/// tested as plain values.
fn reclaimed(mention: i64, answer: Result<WakeState, WakeError>) -> Result<Reclaimed, Refusal> {
    match answer {
        Ok(WakeState::Claimed { attempt, .. }) => Ok(Reclaimed::Taken { attempt }),
        Ok(other) => Err(Refusal::Internal {
            cause: format!("a reclaim ended in {}", other.name()),
        }),
        Err(WakeError::StillHeld { until }) => Ok(Reclaimed::Held { until }),
        Err(WakeError::Exhausted { attempts }) => Ok(Reclaimed::GaveUp { attempts }),
        Err(e) => Err(wake_refusal(mention, &e)),
    }
}

/// Close a mention without a reply, in this transaction, and say why in the thread when a person
/// should know. The mention itself is left as it is: whether it was read is the reader's.
fn close(
    ctx: &Ctx<'_>,
    c: &Candidate,
    reason: SkipReason,
    said: Option<&str>,
) -> Result<(), Refusal> {
    let rule = reason.rule().to_owned();
    wakes::insert(
        ctx.tx,
        c.mention,
        &ctx.who.id,
        c.thread,
        c.message,
        &WakeState::Skipped {
            reason,
            at: ctx.now,
        },
        ctx.now,
    )?;
    if let Some(text) = said {
        let body = format!("wake skipped for {}: {text} (rule `{rule}`)", ctx.handle());
        let event = json!({"event": "wake_skipped", "rule": rule});
        messages::append(
            ctx.tx,
            c.thread,
            &ctx.who.id,
            &body,
            Some(&event),
            &[],
            ctx.now,
        )?;
    }
    Ok(())
}

fn claim_payload(ctx: &Ctx<'_>, c: &Candidate, attempt: u32) -> Result<Value, Refusal> {
    let thread = tasks::require(ctx.tx, c.thread)?;
    let project = channels::get(ctx.tx, &thread.channel)?.and_then(|ch| ch.project);
    let tail: Vec<Value> = wakes::tail(ctx.tx, c.thread, WAKE_TAIL_MESSAGES)?
        .into_iter()
        .map(|(seq, author, body, at)| {
            json!({
                "seq": seq,
                "from": ctx.name(&author),
                "body": cut_post(&body, WAKE_TAIL_BYTES, c.thread, seq),
                "at": at.0,
            })
        })
        .collect();
    Ok(json!({
        "mention": c.mention,
        "attempt": attempt,
        "thread": c.thread,
        "channel": thread.channel,
        "project": project,
        "title": thread.title,
        "message": {
            "seq": c.message,
            "from": ctx.name(&c.author),
            "body": cut_post(&c.body, BODY_BYTES, c.thread, c.message),
            "at": c.at.0,
        },
        "tail": tail,
    }))
}

fn apply_wake(
    tx: &rusqlite::Transaction<'_>,
    mention: i64,
    event: &WakeEvent,
) -> Result<WakeState, Refusal> {
    wakes::apply(tx, mention, event)?.map_err(|e| wake_refusal(mention, &e))
}

fn try_reclaim(ctx: &Ctx<'_>, c: &Candidate, state: &WakeState) -> Result<Option<Value>, Refusal> {
    let answer = wakes::apply(ctx.tx, c.mention, &WakeEvent::Reclaim { now: ctx.now })?;
    match reclaimed(c.mention, answer)? {
        Reclaimed::Taken { attempt } => Ok(Some(claim_payload(ctx, c, attempt)?)),
        // a failed attempt waiting out its backoff holds nothing: the mentions behind it go on
        Reclaimed::Held { .. } if matches!(state, WakeState::Retrying { .. }) => Ok(None),
        Reclaimed::Held { until } => Ok(Some(
            json!({"none": "an attempt of yours still holds mention", "mention": c.mention, "held_until": until.0}),
        )),
        Reclaimed::GaveUp { attempts } => {
            // the claim is closed in place: the wake gave up after its attempts
            apply_wake(
                ctx.tx,
                c.mention,
                &WakeEvent::Skip {
                    attempt: None,
                    reason: SkipReason::GaveUp,
                    now: ctx.now,
                },
            )?;
            let body = format!(
                "wake gave up on this mention after {attempts} attempts (rule `wake-gave-up`)"
            );
            messages::append(
                ctx.tx,
                c.thread,
                &ctx.who.id,
                &body,
                Some(&json!({"event": "wake_skipped", "rule": "wake-gave-up"})),
                &[],
                ctx.now,
            )?;
            Ok(None)
        }
    }
}

fn try_claim_fresh(ctx: &Ctx<'_>, c: &Candidate) -> Result<Option<Value>, Refusal> {
    if c.author == ctx.who.id {
        close(ctx, c, SkipReason::OwnPost, None)?;
        return Ok(None);
    }
    if wakes::own_post_since(ctx.tx, &ctx.who.id, c.thread, c.message)?.is_some() {
        // its own session already answered: close it without a run
        close(ctx, c, SkipReason::LiveAnswered, None)?;
        return Ok(None);
    }
    let counts = wakes::counts(ctx.tx, &ctx.who.id, c.thread, ctx.now)?;
    if let Some(rule) = wake::refused_by(&counts) {
        let said = match rule {
            SkipReason::ThreadRateLimit => {
                "this thread has used its turns for the hour, so two agents cannot loop"
            }
            SkipReason::AgentRateLimit => "its turns for the hour are used",
            _ => "its budget for the day is used",
        };
        close(ctx, c, rule, Some(said))?;
        return Ok(None);
    }
    let claim = WakeState::born(ctx.now);
    wakes::insert(
        ctx.tx,
        c.mention,
        &ctx.who.id,
        c.thread,
        c.message,
        &claim,
        ctx.now,
    )?;
    Ok(Some(claim_payload(ctx, c, 1)?))
}

pub fn wake_next(ctx: &mut Ctx<'_>, _i: &WakeNextIn) -> Result<Value, Refusal> {
    match wakes::target_of(ctx.tx, &ctx.who.id)? {
        Some(r) if r.enabled => {}
        _ => {
            return Err(Refusal::NotAllowed {
                handle: ctx.handle(),
                what: "be woken: wake is off for it".into(),
                fix: "the owner or the chief turns it on: commons identity-set-wake --handle <h> --wake on --repo <path>".into(),
            })
        }
    }
    for c in wakes::candidates(ctx.tx, &ctx.who.id, WAKE_SCAN)? {
        let state = wakes::get(ctx.tx, c.mention)?.map(|w| w.state);
        if let Some(st @ (WakeState::Claimed { .. } | WakeState::Retrying { .. })) = &state {
            if let Some(reply) = try_reclaim(ctx, &c, st)? {
                return Ok(reply);
            }
            continue;
        }
        if state.is_none() {
            // The scan offers a mention with no wake record or a live claim only (`wakes::OWED`),
            // so a record in any other state is a closed mention: nothing is owed for it, and the
            // loop leaves it, its read state included, as it is.
            if let Some(reply) = try_claim_fresh(ctx, &c)? {
                return Ok(reply);
            }
        }
    }
    Ok(json!({"none": "nothing is waiting for you"}))
}

pub fn wake_reply(ctx: &mut Ctx<'_>, i: &WakeReplyIn) -> Result<Value, Refusal> {
    let w = wakes::get(ctx.tx, i.mention)?
        .filter(|w| w.target == ctx.who.id)
        .ok_or_else(|| Refusal::NotFound {
            what: format!("a wake of yours for mention {}", i.mention),
            fix: "take one: commons wake-next".into(),
        })?;
    bounded("the reply", &i.body, BODY_BYTES)?;
    let (thread, channel) = ctx.thread(w.thread, Grant::Post, true)?;
    // The identity's own session may have answered since the claim: a second answer is never
    // posted, and the wake ends skipped in this transaction (an error would roll the record back).
    if matches!(w.state, WakeState::Claimed { attempt, .. } if attempt == i.attempt) {
        if let Some(answer) = wakes::own_post_since(ctx.tx, &ctx.who.id, w.thread, w.message)? {
            skip(ctx, i.mention, i.attempt, SkipReason::LiveAnswered)?;
            return Ok(json!({
                "mention": i.mention, "state": "skipped", "reason": SkipReason::LiveAnswered.rule(),
                "thread": thread.id, "answered_at": answer,
            }));
        }
    }
    let owner = agents::live_of_kind(ctx.tx, Kind::Owner)?;
    let body = match owner {
        Some(o) if ctx.who.kind == Kind::Chief && channel.id.as_str() != CHIEF_CHANNEL => {
            without_owner_mentions(&i.body, o.handle.as_str())
        }
        _ => i.body.clone(),
    };
    let seq = append_post(ctx, &channel, thread.id, &body, Some(w.message))?;
    apply_wake(
        ctx.tx,
        i.mention,
        &WakeEvent::Reply {
            attempt: i.attempt,
            seq,
            now: ctx.now,
        },
    )?;
    mentions::mark(ctx.tx, &ctx.who.id, mentions::Mark::One(i.mention))?;
    Ok(
        json!({"mention": i.mention, "state": "replied", "thread": thread.id, "seq": seq, "reply_to": w.message}),
    )
}

pub fn wake_skip(ctx: &mut Ctx<'_>, i: &WakeSkipIn) -> Result<Value, Refusal> {
    wakes::get(ctx.tx, i.mention)?
        .filter(|w| w.target == ctx.who.id)
        .ok_or_else(|| Refusal::NotFound {
            what: format!("a wake of yours for mention {}", i.mention),
            fix: "take one: commons wake-next".into(),
        })?;
    skip(
        ctx,
        i.mention,
        i.attempt,
        SkipReason::from(i.reason.clone()),
    )?;
    Ok(json!({"mention": i.mention, "state": "skipped", "reason": i.reason}))
}

/// End the claim of `attempt` as skipped for `reason`.
fn skip(ctx: &Ctx<'_>, mention: i64, attempt: u32, reason: SkipReason) -> Result<(), Refusal> {
    apply_wake(
        ctx.tx,
        mention,
        &WakeEvent::Skip {
            attempt: Some(attempt),
            reason,
            now: ctx.now,
        },
    )?;
    Ok(())
}

/// The attempt that holds the claim ends without a reply, and says why (`Wake.tla` `Fail`). A cause
/// another attempt may not share ends the wake at once as failed, with a note for the thread; a
/// cause a retry may change puts the mention back, to be taken on the next tick after a backoff,
/// until the last attempt, which gives up. Nobody waits out the claim.
pub fn wake_fail(ctx: &mut Ctx<'_>, i: &WakeFailIn) -> Result<Value, Refusal> {
    let w = wakes::get(ctx.tx, i.mention)?
        .filter(|w| w.target == ctx.who.id)
        .ok_or_else(|| Refusal::NotFound {
            what: format!("a wake of yours for mention {}", i.mention),
            fix: "take one: commons wake-next".into(),
        })?;
    let after = apply_wake(
        ctx.tx,
        i.mention,
        &WakeEvent::Fail {
            attempt: i.attempt,
            cause: i.cause,
            now: ctx.now,
        },
    )?;
    let (rule, event) = match &after {
        WakeState::Failed { cause, .. } => (cause.rule(), "wake_failed"),
        WakeState::Skipped { .. } => (SkipReason::GaveUp.rule(), "wake_skipped"),
        _ => return Ok(json!({"mention": i.mention, "state": after.name(), "cause": i.cause})),
    };
    let detail = cut(i.detail.as_deref().unwrap_or(i.cause.summary()), BODY_BYTES);
    let body = format!("wake ended for {}: {detail} (rule `{rule}`)", ctx.handle());
    messages::append(
        ctx.tx,
        w.thread,
        &ctx.who.id,
        &body,
        Some(&json!({"event": event, "rule": rule})),
        &[],
        ctx.now,
    )?;
    Ok(json!({"mention": i.mention, "state": after.name(), "cause": i.cause}))
}

#[cfg(test)]
#[path = "wake_tests.rs"]
mod tests;
