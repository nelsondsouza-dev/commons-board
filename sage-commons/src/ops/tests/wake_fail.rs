//! An attempt that ends without a reply says so at once (`wake-fail`, `Wake.tla` `Fail`): the
//! mention is closed or put back within one tick, never left for the ten-minute claim to lapse.
//! Real flows through `run`, real SQLite.

use super::kit::World;
use crate::limits::{WAKE_CLAIM_SECS, WAKE_MAX_ATTEMPTS, WAKE_TICK_SECS};
use serde_json::{json, Value};

fn awake() -> World {
    let w = World::new();
    let repo = w.kit.dir.path().to_str().expect("path").to_owned();
    w.kit.ok(
        &w.chief,
        "identity-set-wake",
        json!({"handle": w.manager_handle, "wake": "on", "repo": repo}),
    );
    w
}

fn mention(w: &World, text: &str) -> Value {
    w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": text, "body": format!("@{} {text}", w.manager_handle)}),
    )
}

fn next(w: &World) -> Value {
    w.kit.ok(&w.manager, "wake-next", json!({}))
}

fn bodies(w: &World, thread: &Value) -> Vec<String> {
    w.kit.ok(
        &w.chief,
        "timeline",
        json!({"thread": thread, "limit": 200}),
    )["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .map(|m| m["body"].as_str().unwrap_or("").to_owned())
        .collect()
}

#[test]
fn a_cause_no_retry_changes_ends_the_wake_at_once_with_a_note_and_nothing_waits() {
    let w = awake();
    let t = mention(&w, "say hello to nelson");
    let claim = next(&w);
    let ended = w.kit.ok(
        &w.manager,
        "wake-fail",
        json!({"mention": claim["mention"], "attempt": claim["attempt"], "cause": "reply_refused",
               "detail": "only_chief_messages_nelson: only the chief of staff mentions @nelson"}),
    );
    assert_eq!(ended["state"], "failed");
    // no second attempt, now or after the claim would have lapsed
    assert!(next(&w)["none"].is_string());
    w.kit.advance_secs(WAKE_CLAIM_SECS);
    assert!(next(&w)["none"].is_string());
    let note = bodies(&w, &t["thread"]).pop().expect("a note");
    assert!(
        note.contains("only_chief_messages_nelson") && note.contains("wake-reply-refused"),
        "{note}"
    );
    let listed = w.kit.ok(&w.chief, "wake-list", json!({}));
    assert_eq!(listed["targets"][0]["waiting"], 0, "{listed}");
    // a second report of the same attempt is refused: the wake is closed
    let again = w.kit.refused(
        &w.manager,
        "wake-fail",
        json!({"mention": claim["mention"], "attempt": 1, "cause": "run_failed"}),
    );
    assert!(again.cause.contains("already failed"), "{again:?}");
}

#[test]
fn a_run_that_failed_is_put_back_for_the_next_tick_not_the_claim_lapse_and_gives_up_last() {
    let w = awake();
    let t = mention(&w, "build is red");
    let tick = WAKE_TICK_SECS;
    for attempt in 1..WAKE_MAX_ATTEMPTS {
        let claim = next(&w);
        assert_eq!(claim["attempt"], json!(attempt), "{claim}");
        let out = w.kit.ok(
            &w.manager,
            "wake-fail",
            json!({"mention": claim["mention"], "attempt": attempt, "cause": "run_failed"}),
        );
        assert_eq!(out["state"], "retrying");
        // the mention still waits, but it is held through its backoff
        w.kit.advance_secs(i64::from(attempt) * tick - 1);
        assert!(
            next(&w).get("attempt").is_none(),
            "held through the backoff"
        );
        w.kit.advance_secs(1);
    }
    assert!(
        WAKE_CLAIM_SECS > i64::from(WAKE_MAX_ATTEMPTS) * tick,
        "retries beat the lapse"
    );
    let last = next(&w);
    assert_eq!(last["attempt"], json!(WAKE_MAX_ATTEMPTS));
    let out = w.kit.ok(
        &w.manager,
        "wake-fail",
        json!({"mention": last["mention"], "attempt": WAKE_MAX_ATTEMPTS, "cause": "run_failed",
               "detail": "claude exited with exit status: 126 after 0.4s (permission denied)"}),
    );
    assert_eq!(out["state"], "skipped");
    let note = bodies(&w, &t["thread"]).pop().expect("note");
    assert!(
        note.contains("wake-gave-up")
            && note.contains("exit status: 126 after 0.4s (permission denied)"),
        "{note}"
    );
    assert!(next(&w)["none"].is_string());
}

#[test]
fn a_retrying_mention_does_not_hold_up_the_mentions_behind_it() {
    let w = awake();
    mention(&w, "first");
    mention(&w, "second");
    let first = next(&w);
    w.kit.ok(
        &w.manager,
        "wake-fail",
        json!({"mention": first["mention"], "attempt": 1, "cause": "run_failed"}),
    );
    let second = next(&w);
    assert!(
        second["attempt"].is_number() && second["mention"] != first["mention"],
        "{second}"
    );
}

#[test]
fn only_the_attempt_that_holds_the_claim_can_end_it() {
    let w = awake();
    mention(&w, "stale");
    let first = next(&w);
    w.kit.advance_secs(WAKE_CLAIM_SECS);
    let second = next(&w);
    assert_eq!(second["attempt"], json!(2));
    let stale = w.kit.refused(
        &w.manager,
        "wake-fail",
        json!({"mention": first["mention"], "attempt": 1, "cause": "run_failed"}),
    );
    assert!(stale.cause.contains("taken over by attempt 2"), "{stale:?}");
    // the member of the project cannot end the manager's wake
    let other = w.kit.refused(
        &w.member,
        "wake-fail",
        json!({"mention": first["mention"], "attempt": 2, "cause": "reply_held"}),
    );
    assert_eq!(other.code, "not_found");
}
