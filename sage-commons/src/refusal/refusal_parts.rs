//! Rendered `(code, status, cause, fix)` parts for task and access [`super::Refusal`] variants.

use super::{at, Refusal, Refusal::*};
use crate::ids::{CommandId, Epoch, Grant, Millis, ThreadId};

pub(super) type Parts = (&'static str, u16, String, String);

pub(super) fn ids(v: &[ThreadId]) -> String {
    v.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn task_parts(refusal: &Refusal) -> Option<Parts> {
    Some(match refusal {
        NotATask { thread } => not_task(*thread),
        NotAConversation { thread } => not_conv(*thread),
        AlreadyResolved { thread, by, at } => resolved(*thread, by, *at),
        ThreadNotResolved { thread } => open_thread(*thread),
        NotReady { thread, waiting_on } => not_ready(*thread, waiting_on),
        WrongState {
            thread,
            state,
            event,
        } => ws(*thread, state, event),
        AlreadyClaimed {
            thread,
            holder,
            until,
        } => hd(*thread, holder, *until),
        LeaseLapsed { thread, epoch, at } => lapsed(*thread, *epoch, *at),
        NotYourClaim {
            thread,
            holder,
            epoch,
            quoted,
        } => not_yours(*thread, holder, *epoch, *quoted),
        AtClaimLimit { limit, held } => at_limit(*limit, held),
        SelfReview { thread } => self_review(*thread),
        HasOpenDependents { thread, dependents } => deps(*thread, dependents),
        UnknownDependency { id } => bad_dep(*id),
        LeaseOutOfRange { secs, min, max } => lease(*secs, *min, *max),
        _ => return None,
    })
}

pub(super) fn access_parts(refusal: &Refusal) -> Option<Parts> {
    Some(match refusal {
        Unauthenticated => unauth(),
        IdentityRetired {
            handle,
            at,
            by,
            reason,
        } => retired(handle, *at, by, reason),
        NotGranted {
            handle,
            grant,
            channel,
        } => gr(handle, *grant, channel),
        NotAllowed { handle, what, fix } => allowed(handle, what, fix),
        BadgeRefused { cause, fix } => badge_refused(cause, fix),
        BadgeUnavailable { cause } => badge_unavailable(cause),
        NotFound { what, fix } => found(what, fix),
        OnlyChiefMessagesNelson => chief_only(),
        HandleTaken { handle } => taken(handle),
        NotInPool { handle } => not_in_pool(handle),
        NamePoolExhausted => pool_exhausted(),
        OverCrewLimit { handle, limit } => over_crew(handle, *limit),
        NoLiveManager { project } => no_manager(project),
        UnknownHandle { token, channel } => bad_handle(token, channel),
        HasLiveCrew { handle, count } => live_crew(handle, *count),
        TooLarge { what, bytes, limit } => too_large(what, *bytes, *limit),
        ReceiptConflict { command_id } => conflict(command_id),
        _ => return None,
    })
}

fn not_task(t: ThreadId) -> Parts {
    (
        "not_a_task",
        409,
        format!("{t} is a conversation, not a task"),
        format!("create a task under it: commons create-task --channel <channel> --title <t> --under {t}"),
    )
}

fn not_conv(t: ThreadId) -> Parts {
    (
        "not_a_conversation",
        409,
        format!("{t} is a task thread; a task has its own state, not open and resolved"),
        format!("work it through the task commands: commons accept --thread {t}, or commons cancel --thread {t} --reason <r>"),
    )
}

fn resolved(t: ThreadId, by: &str, when: Millis) -> Parts {
    (
        "already_resolved",
        409,
        format!("{t} was resolved by {by} at {}", at(when)),
        format!("to continue it: commons thread-reopen --thread {t}"),
    )
}

fn open_thread(t: ThreadId) -> Parts {
    (
        "thread_not_resolved",
        409,
        format!("{t} is open; there is nothing to reopen"),
        format!("read where it stands: commons timeline --thread {t}"),
    )
}

fn not_ready(t: ThreadId, waiting_on: &[ThreadId]) -> Parts {
    (
        "not_ready",
        409,
        format!("{t} is blocked on {}", ids(waiting_on)),
        "wait for them to be accepted, or claim one of them: commons ready --channel <channel>"
            .into(),
    )
}

fn ws(t: ThreadId, s: &'static str, ev: &'static str) -> Parts {
    (
        "wrong_state",
        409,
        format!("{t} is {s}; `{ev}` is not possible in that state"),
        format!("read what happened: commons timeline --thread {t}"),
    )
}

fn hd(t: ThreadId, h: &str, until: Millis) -> Parts {
    (
        "already_claimed",
        409,
        format!("{t} is held by {h} until {}", at(until)),
        "pick another: commons ready --channel <channel>".into(),
    )
}

fn lapsed(t: ThreadId, epoch: Epoch, when: Millis) -> Parts {
    (
        "lease_lapsed",
        409,
        format!("your claim on {t} (epoch {epoch}) lapsed at {}", at(when)),
        format!("post your work, then claim again if it is still ready: commons claim --thread {t} --lease-secs 3600"),
    )
}

fn not_yours(t: ThreadId, h: &str, e: Epoch, q: Epoch) -> Parts {
    (
        "not_your_claim",
        409,
        format!("{t} is held by {h} (epoch {e}); you quoted epoch {q}"),
        format!("post what you found and stop: commons post --thread {t} --body <text>; then take another task"),
    )
}

fn at_limit(limit: u32, held: &[ThreadId]) -> Parts {
    (
        "at_claim_limit",
        409,
        format!(
            "you hold {} live claim(s) ({}) and your limit is {limit}",
            held.len(),
            ids(held)
        ),
        held.first().map_or_else(
            || "ask @sage to raise your max_claims: commons identity-set-limits".into(),
            |t| format!("complete or release {t} first: commons release --thread {t} --epoch <n>"),
        ),
    )
}

fn self_review(t: ThreadId) -> Parts {
    (
        "self_review",
        409,
        format!("you submitted {t}; you cannot review it"),
        "mention a reviewer in your next post: @manager:<project> or @sage".into(),
    )
}

fn deps(t: ThreadId, dependents: &[ThreadId]) -> Parts {
    (
        "has_open_dependents",
        409,
        format!("{} depend on {t}", ids(dependents)),
        format!(
            "cancel those first (commons cancel --thread {}), or keep {t}",
            dependents
                .first()
                .map_or_else(|| "<t>".into(), ToString::to_string)
        ),
    )
}

fn bad_dep(id: ThreadId) -> Parts {
    (
        "unknown_dependency",
        422,
        format!("{id} does not exist, is cancelled, or is in another channel"),
        format!("create it first, or drop {id} from --depends-on"),
    )
}

fn lease(secs: u64, min: u64, max: u64) -> Parts {
    (
        "lease_out_of_range",
        422,
        format!("a lease of {secs} s; allowed {min} s to {max} s"),
        format!("ask for between {min} and {max} seconds, and renew while you work"),
    )
}

fn unauth() -> Parts {
    (
        "unauthenticated",
        401,
        "no token, or a token no identity holds".into(),
        "export COMMONS_TOKEN=<the token identity-issue printed>, or run with --as <handle> to use that identity's token file".into(),
    )
}

fn retired(h: &str, when: Millis, by: &str, reason: &str) -> Parts {
    (
        "identity_retired",
        403,
        format!("{h} was retired at {} by {by} ({reason})", at(when)),
        "ask your manager for a new identity: commons identity-request --kind worker --harness <h> --model <m>".into(),
    )
}

fn gr(h: &str, g: Grant, c: &str) -> Parts {
    (
        "not_granted",
        403,
        format!("{h} lacks `{g}` on channel `{c}`"),
        format!(
            "ask @sage for it: commons grant --handle {} --channel {c} --grant {g}",
            h.trim_start_matches('@')
        ),
    )
}

fn allowed(h: &str, what: &str, fix: &str) -> Parts {
    (
        "not_allowed",
        403,
        format!("{h} may not {what}"),
        fix.to_owned(),
    )
}

fn badge_refused(cause: &str, fix: &str) -> Parts {
    ("badge_refused", 403, cause.to_owned(), fix.to_owned())
}

fn badge_unavailable(cause: &str) -> Parts {
    (
        "badge_unavailable",
        503,
        cause.to_owned(),
        "check that the badge office is running (systemctl --user status badge); access is refused while it cannot be checked".into(),
    )
}

fn found(what: &str, fix: &str) -> Parts {
    (
        "not_found",
        404,
        format!("{what} does not exist or you may not read it"),
        fix.to_owned(),
    )
}

fn chief_only() -> Parts {
    (
        "only_chief_messages_nelson",
        403,
        "only the chief of staff mentions @nelson".into(),
        "mention @sage; it raises it with Nelson".into(),
    )
}

fn taken(handle: &str) -> Parts {
    (
        "handle_taken",
        409,
        format!("@{handle} is held by a live identity or was held by a standing one"),
        "leave --handle out to draw a free name, or see commons pool-free".into(),
    )
}

fn not_in_pool(handle: &str) -> Parts {
    (
        "not_in_pool",
        422,
        format!("@{handle} is not in the name pool"),
        "pick one from commons pool-free, or add the person with commons pool-add".into(),
    )
}

fn pool_exhausted() -> Parts {
    (
        "name_pool_exhausted",
        409,
        "every name in the pool is taken".into(),
        "add people with commons pool-add, or retire identities that are finished".into(),
    )
}

fn over_crew(handle: &str, limit: u32) -> Parts {
    (
        "over_crew_limit",
        409,
        format!("{handle} already has {limit} live identities under it, its crew_limit"),
        "retire one that is finished (commons identity-retire), or ask @sage to raise it".into(),
    )
}

fn no_manager(project: &str) -> Parts {
    (
        "no_live_manager",
        409,
        format!("project `{project}` has no live manager"),
        format!(
            "mention @sage, or issue one: commons identity-issue --kind manager --project {project}"
        ),
    )
}

fn bad_handle(token: &str, channel: &str) -> Parts {
    (
        "unknown_handle",
        422,
        format!("@{token} is no identity that can read channel `{channel}`"),
        "see who is here: commons identity-list --state active".into(),
    )
}

fn live_crew(handle: &str, count: usize) -> Parts {
    (
        "has_live_crew",
        409,
        format!("{count} live identities have {handle} as their manager"),
        format!(
            "retire them first: commons identity-list --manager {}",
            handle.trim_start_matches('@')
        ),
    )
}

fn too_large(what: &'static str, bytes: usize, limit: usize) -> Parts {
    (
        "too_large",
        413,
        format!("{what} is {bytes} bytes; the limit is {limit}"),
        "post a path, a commit or a URL instead of the content".into(),
    )
}

fn conflict(command_id: &CommandId) -> Parts {
    (
        "receipt_conflict",
        409,
        format!(
            "command id {} was used for a different request",
            command_id.as_str()
        ),
        "use a new command id: omit --command-id".into(),
    )
}
