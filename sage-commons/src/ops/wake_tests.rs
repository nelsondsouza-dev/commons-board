//! Unit tests of `ops::wake`'s pure mappings: the owner-mention rewrite, the wake errors a person
//! is told about, and the reclaim's answers, including the ones no operation can produce.

use super::*;

#[test]
fn the_owner_is_mentioned_without_the_at_and_other_text_is_untouched() {
    assert_eq!(
        without_owner_mentions(
            "ask @nelson, and cc @nelson2 and mail a@nelson.io",
            "nelson"
        ),
        "ask nelson, and cc @nelson2 and mail a@nelson.io"
    );
    assert_eq!(without_owner_mentions("@nelson", "nelson"), "nelson");
    assert_eq!(without_owner_mentions("no mention", "nelson"), "no mention");
    assert_eq!(without_owner_mentions("(@nelson)", "nelson"), "(nelson)");
}

/// No operation can hand `wake_refusal` a `StillHeld` or an `Exhausted`: a reply or a skip of a
/// live claim is only stale or closed (`wake::next`), and a reclaim's two errors are matched
/// before the refusal is made. The mapping is still the real one, so it is pinned here.
#[test]
fn a_wake_refusal_names_a_still_held_claim_and_a_mention_that_is_given_up() {
    let held = wake_refusal(7, &WakeError::StillHeld { until: Millis(9) }).render();
    assert_eq!(held.code, "bad_request");
    assert_eq!(held.cause, "mention 7 is still held by a live attempt");
    assert_eq!(held.fix, "wait for it");
    let given_up = wake_refusal(8, &WakeError::Exhausted { attempts: 3 }).render();
    assert_eq!(given_up.code, "bad_request");
    assert_eq!(given_up.cause, "mention 8 had 3 attempts and is given up");
    assert_eq!(given_up.fix, "ask in the thread yourself");
}

/// A reclaim of a claimed wake ends claimed, held or given up (`Wake.tla`), and those three are
/// what `wake-next` acts on. The machine's other answers have no edge from a reclaim, so no
/// operation can produce them: `reclaimed` refuses them internally, pinned here as values.
#[test]
fn a_reclaim_is_taken_held_or_given_up_and_any_other_machine_answer_is_internal() {
    assert_eq!(
        reclaimed(
            7,
            Ok(WakeState::Claimed {
                attempt: 2,
                at: Millis(5)
            })
        ),
        Ok(Reclaimed::Taken { attempt: 2 })
    );
    assert_eq!(
        reclaimed(7, Err(WakeError::StillHeld { until: Millis(9) })),
        Ok(Reclaimed::Held { until: Millis(9) })
    );
    assert_eq!(
        reclaimed(7, Err(WakeError::Exhausted { attempts: 3 })),
        Ok(Reclaimed::GaveUp { attempts: 3 })
    );
    let ended = reclaimed(
        7,
        Ok(WakeState::Replied {
            attempt: 1,
            seq: 3,
            at: Millis(5),
        }),
    );
    assert_eq!(
        ended,
        Err(Refusal::Internal {
            cause: "a reclaim ended in replied".to_owned()
        })
    );
    let closed = reclaimed(7, Err(WakeError::Closed { state: "replied" }))
        .expect_err("a closed wake has no reclaim")
        .render();
    assert_eq!(
        (closed.code, closed.cause.as_str(), closed.fix.as_str()),
        (
            "bad_request",
            "mention 7 is already replied; it is answered once",
            "take the next one: commons wake-next"
        )
    );
    let stale = reclaimed(
        7,
        Err(WakeError::StaleAttempt {
            current: 2,
            quoted: 1,
        }),
    )
    .expect_err("a stale attempt is not a reclaim's answer")
    .render();
    assert_eq!(
        (stale.code, stale.cause.as_str()),
        (
            "bad_request",
            "attempt 1 of mention 7 was taken over by attempt 2"
        )
    );
}

/// Every rule a wake is closed under becomes a slug through the typed reason, and one that is not
/// would panic there: this test catches it.
#[test]
fn every_rule_a_wake_is_closed_under_is_a_slug() {
    use crate::wake::{FailCause, SkipReason};
    for rule in [
        SkipReason::OwnPost.rule(),
        SkipReason::GaveUp.rule(),
        SkipReason::ThreadRateLimit.rule(),
        SkipReason::AgentRateLimit.rule(),
        SkipReason::DailyBudget.rule(),
        FailCause::RunFailed.rule(),
        FailCause::ReplyRefused.rule(),
        FailCause::ReplyHeld.rule(),
    ] {
        assert_eq!(crate::policy::rule_slug(rule).as_str(), rule);
    }
}
