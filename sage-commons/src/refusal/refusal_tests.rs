use super::*;
use crate::ids::AgentId;
use sage_durable::ids::InvalidId;

type Row = (Refusal, &'static str, u16, &'static str, &'static str);

const T5: ThreadId = ThreadId(5);
const T7: ThreadId = ThreadId(7);
const T9: ThreadId = ThreadId(9);
const E3: Epoch = Epoch(3);
const NOW: Millis = Millis(1_700_000_000_000);

fn command_id() -> CommandId {
    CommandId::new("c-1").expect("command id")
}

/// One row per `Refusal` variant, in declaration order: the value, its code, status, a substring
/// the cause must contain and a real command or instruction the fix must contain.
fn table() -> Vec<Row> {
    vec![
        (
            Refusal::Unauthenticated,
            "unauthenticated",
            401,
            "no token, or a token no identity holds",
            "export COMMONS_TOKEN",
        ),
        (
            Refusal::IdentityRetired {
                handle: "@faraday".into(),
                at: NOW,
                by: "@sage".into(),
                reason: "its tasks are done".into(),
            },
            "identity_retired",
            403,
            "@faraday was retired at 14 Nov 22:13:20 UTC by @sage (its tasks are done)",
            "commons identity-request --kind worker",
        ),
        (
            Refusal::NotGranted {
                handle: "@faraday".into(),
                grant: Grant::Claim,
                channel: "sage".into(),
            },
            "not_granted",
            403,
            "@faraday lacks `claim` on channel `sage`",
            "commons grant --handle faraday --channel sage --grant claim",
        ),
        (
            Refusal::NotAllowed {
                handle: "@faraday".into(),
                what: "archive `sage`".into(),
                fix: "ask @sage to archive it".into(),
            },
            "not_allowed",
            403,
            "@faraday may not archive `sage`",
            "ask @sage to archive it",
        ),
        (
            Refusal::NotFound {
                what: "channel sage".into(),
                fix: "commons channel-list".into(),
            },
            "not_found",
            404,
            "channel sage does not exist or you may not read it",
            "commons channel-list",
        ),
        (
            Refusal::NotATask { thread: T5 },
            "not_a_task",
            409,
            "t-5 is a conversation, not a task",
            "commons create-task --channel <channel> --title <t> --under t-5",
        ),
        (
            Refusal::NotAConversation { thread: T5 },
            "not_a_conversation",
            409,
            "t-5 is a task thread; a task has its own state, not open and resolved",
            "commons accept --thread t-5",
        ),
        (
            Refusal::AlreadyResolved {
                thread: T5,
                by: "@faraday".into(),
                at: NOW,
            },
            "already_resolved",
            409,
            "t-5 was resolved by @faraday at 14 Nov 22:13:20 UTC",
            "commons thread-reopen --thread t-5",
        ),
        (
            Refusal::ThreadNotResolved { thread: T5 },
            "thread_not_resolved",
            409,
            "t-5 is open; there is nothing to reopen",
            "commons timeline --thread t-5",
        ),
        (
            Refusal::NotReady {
                thread: T5,
                waiting_on: vec![T7],
            },
            "not_ready",
            409,
            "t-5 is blocked on t-7",
            "commons ready --channel <channel>",
        ),
        (
            Refusal::WrongState {
                thread: T5,
                state: "done",
                event: "claim",
            },
            "wrong_state",
            409,
            "t-5 is done; `claim` is not possible in that state",
            "commons timeline --thread t-5",
        ),
        (
            Refusal::AlreadyClaimed {
                thread: T5,
                holder: "@faraday".into(),
                until: NOW,
            },
            "already_claimed",
            409,
            "t-5 is held by @faraday until 14 Nov 22:13:20 UTC",
            "commons ready --channel <channel>",
        ),
        (
            Refusal::LeaseLapsed {
                thread: T5,
                epoch: E3,
                at: NOW,
            },
            "lease_lapsed",
            409,
            "your claim on t-5 (epoch 3) lapsed at 14 Nov 22:13:20 UTC",
            "commons claim --thread t-5 --lease-secs 3600",
        ),
        (
            Refusal::NotYourClaim {
                thread: T5,
                holder: "@faraday".into(),
                epoch: E3,
                quoted: Epoch(2),
            },
            "not_your_claim",
            409,
            "t-5 is held by @faraday (epoch 3); you quoted epoch 2",
            "commons post --thread t-5 --body <text>",
        ),
        (
            Refusal::AtClaimLimit {
                limit: 3,
                held: vec![T5],
            },
            "at_claim_limit",
            409,
            "you hold 1 live claim(s) (t-5) and your limit is 3",
            "commons release --thread t-5 --epoch <n>",
        ),
        (
            Refusal::SelfReview { thread: T5 },
            "self_review",
            409,
            "you submitted t-5; you cannot review it",
            "mention a reviewer in your next post",
        ),
        (
            Refusal::HasOpenDependents {
                thread: T5,
                dependents: vec![T7],
            },
            "has_open_dependents",
            409,
            "t-7 depend on t-5",
            "commons cancel --thread t-7",
        ),
        (
            Refusal::UnknownDependency { id: T7 },
            "unknown_dependency",
            422,
            "t-7 does not exist, is cancelled, or is in another channel",
            "drop t-7 from --depends-on",
        ),
        (
            Refusal::ChannelArchived {
                channel: "sage".into(),
            },
            "channel_archived",
            409,
            "channel `sage` is archived",
            "commons channel-list",
        ),
        (
            Refusal::ChannelExists {
                channel: "sage".into(),
            },
            "channel_exists",
            409,
            "channel `sage` already exists",
            "commons channel-list",
        ),
        (
            Refusal::ChannelBusy {
                channel: "sage".into(),
                threads: vec![T9],
            },
            "channel_busy",
            409,
            "t-9 are claimed or in review in `sage`",
            "commons timeline --thread t-9",
        ),
        (
            Refusal::LeaseOutOfRange {
                secs: 10,
                min: 60,
                max: 14_400,
            },
            "lease_out_of_range",
            422,
            "a lease of 10 s; allowed 60 s to 14400 s",
            "ask for between 60 and 14400 seconds",
        ),
        (
            Refusal::TooLarge {
                what: "post body",
                bytes: 9_000,
                limit: 4_000,
            },
            "too_large",
            413,
            "post body is 9000 bytes; the limit is 4000",
            "post a path, a commit or a URL instead of the content",
        ),
        (
            Refusal::ReceiptConflict {
                command_id: command_id(),
            },
            "receipt_conflict",
            409,
            "command id c-1 was used for a different request",
            "omit --command-id",
        ),
        (
            Refusal::OnlyChiefMessagesNelson,
            "only_chief_messages_nelson",
            403,
            "only the chief of staff mentions @nelson",
            "mention @sage; it raises it with Nelson",
        ),
        (
            Refusal::HandleTaken {
                handle: "faraday".into(),
            },
            "handle_taken",
            409,
            "@faraday is held by a live identity or was held by a standing one",
            "commons pool-free",
        ),
        (
            Refusal::NotInPool {
                handle: "faraday".into(),
            },
            "not_in_pool",
            422,
            "@faraday is not in the name pool",
            "commons pool-add",
        ),
        (
            Refusal::NamePoolExhausted,
            "name_pool_exhausted",
            409,
            "every name in the pool is taken",
            "commons pool-add",
        ),
        (
            Refusal::OverCrewLimit {
                handle: "@sage".into(),
                limit: 4,
            },
            "over_crew_limit",
            409,
            "@sage already has 4 live identities under it, its crew_limit",
            "commons identity-retire",
        ),
        (
            Refusal::NoLiveManager {
                project: "sage".into(),
            },
            "no_live_manager",
            409,
            "project `sage` has no live manager",
            "commons identity-issue --kind manager --project sage",
        ),
        (
            Refusal::UnknownHandle {
                token: "noether".into(),
                channel: "sage".into(),
            },
            "unknown_handle",
            422,
            "@noether is no identity that can read channel `sage`",
            "commons identity-list --state active",
        ),
        (
            Refusal::HasLiveCrew {
                handle: "@sage".into(),
                count: 2,
            },
            "has_live_crew",
            409,
            "2 live identities have @sage as their manager",
            "commons identity-list --manager sage",
        ),
        (
            Refusal::BadRequest {
                cause: "--lease-secs must be a number of seconds".into(),
                fix: "pass a whole number of seconds".into(),
            },
            "bad_request",
            422,
            "--lease-secs must be a number of seconds",
            "pass a whole number of seconds",
        ),
        (
            Refusal::BadgeRefused {
                cause: "the badge office reports the badge as suspended".into(),
                fix: "ask @sage to reinstate the badge".into(),
            },
            "badge_refused",
            403,
            "the badge office reports the badge as suspended",
            "ask @sage to reinstate the badge",
        ),
        (
            Refusal::BadgeUnavailable {
                cause: "the badge office is not answering".into(),
            },
            "badge_unavailable",
            503,
            "the badge office is not answering",
            "systemctl --user status badge",
        ),
        (
            Refusal::Pool(PoolRefusal {
                code: "pool_balance",
                cause: "the pool has 2 entries, at least 6 are required".into(),
                fix: "restore the pool entries".into(),
            }),
            "pool_balance",
            422,
            "the pool has 2 entries, at least 6 are required",
            "restore the pool entries",
        ),
        (
            Refusal::Internal {
                cause: "database is locked".into(),
            },
            "internal",
            500,
            "the store failed: database is locked",
            "journalctl --user -u commons",
        ),
    ]
}

#[test]
fn each_refusal_renders_its_code_status_cause_and_an_actionable_fix() {
    for (refusal, code, status, cause_part, fix_part) in table() {
        let rendered = refusal.render();
        assert_eq!(rendered.code, code, "{refusal}");
        assert_eq!(rendered.status, status, "{refusal}");
        assert!(!rendered.cause.is_empty(), "{refusal}");
        assert!(
            rendered.cause.contains(cause_part),
            "{refusal}: cause is `{}`",
            rendered.cause
        );
        assert!(!rendered.fix.is_empty(), "{refusal}");
        assert!(
            rendered.fix.contains(fix_part),
            "{refusal}: fix is `{}`",
            rendered.fix
        );
        assert_eq!(
            refusal.to_string(),
            format!(
                "{}: {} Fix: {}",
                rendered.code, rendered.cause, rendered.fix
            ),
            "{refusal}"
        );
    }
}

/// Every variant goes through `parts()`, which chains `task_parts` and `access_parts` before it
/// reaches `board_parts`'s `unreachable!`. A variant dropped from its helper panics here instead.
#[test]
fn every_refusal_variant_renders_from_one_of_its_helpers() {
    let rows = table();
    assert_eq!(
        rows.len(),
        37,
        "table() must hold one row for every Refusal variant"
    );
    for (refusal, ..) in rows {
        let (code, status, cause, fix) = refusal.parts();
        assert!(!code.is_empty(), "{refusal} rendered no code");
        assert!(status >= 400, "{refusal} rendered status {status}");
        assert!(!cause.is_empty(), "{refusal} rendered no cause");
        assert!(!fix.is_empty(), "{refusal} rendered no fix");
    }
}

/// `board_parts` is the last arm of the chain, so a task refusal reaching it is a bug; the
/// `unreachable!` says where every other variant is matched.
#[test]
#[should_panic(expected = "every other refusal is matched in task_parts or access_parts")]
fn board_parts_is_unreachable_for_a_task_refusal() {
    let _ = Refusal::NotATask { thread: T5 }.board_parts();
}

#[test]
fn refusal_codes_are_unique_per_variant_kind() {
    let mut codes: Vec<&'static str> = table().into_iter().map(|(_, code, ..)| code).collect();
    codes.sort_unstable();
    let count = codes.len();
    codes.dedup();
    assert_eq!(codes.len(), count, "two variants share a code");
}

#[test]
fn at_formats_utc_to_the_second() {
    assert_eq!(at(Millis(0)), "01 Jan 00:00:00 UTC");
    assert_eq!(at(Millis(1_700_000_000_000)), "14 Nov 22:13:20 UTC");
    assert_eq!(at(Millis(i64::MAX)), format!("{} ms", i64::MAX));
}

#[test]
fn from_transition_names_the_thread_and_people() {
    let name = |_: &AgentId| "@faraday".to_owned();
    let holder = AgentId::mint();

    let wrong = Refusal::from_transition(
        TransitionError::NoEdge { state: "done" },
        T5,
        "claim",
        None,
        name,
    );
    assert_eq!(
        wrong,
        Refusal::WrongState {
            thread: T5,
            state: "done",
            event: "claim"
        }
    );

    let claimed = Refusal::from_transition(
        TransitionError::HeldByOther {
            claim: Claim {
                holder,
                epoch: E3,
                until: NOW,
            },
        },
        T5,
        "claim",
        None,
        name,
    );
    assert_eq!(
        claimed,
        Refusal::AlreadyClaimed {
            thread: T5,
            holder: "@faraday".into(),
            until: NOW
        }
    );

    let lapsed = Refusal::from_transition(
        TransitionError::LeaseLapsed {
            epoch: E3,
            until: NOW,
        },
        T5,
        "release",
        None,
        name,
    );
    assert_eq!(
        lapsed,
        Refusal::LeaseLapsed {
            thread: T5,
            epoch: E3,
            at: NOW
        }
    );

    let quoted = Refusal::from_transition(
        TransitionError::NotYourClaim { holder, epoch: E3 },
        T5,
        "post",
        Some(Epoch(2)),
        name,
    );
    assert_eq!(
        quoted,
        Refusal::NotYourClaim {
            thread: T5,
            holder: "@faraday".into(),
            epoch: E3,
            quoted: Epoch(2)
        }
    );

    let unquoted = Refusal::from_transition(
        TransitionError::NotYourClaim { holder, epoch: E3 },
        T5,
        "post",
        None,
        name,
    );
    assert_eq!(
        unquoted,
        Refusal::NotYourClaim {
            thread: T5,
            holder: "@faraday".into(),
            epoch: E3,
            quoted: Epoch(0)
        }
    );

    let review = Refusal::from_transition(TransitionError::SelfReview, T5, "review", None, name);
    assert_eq!(review, Refusal::SelfReview { thread: T5 });
}

#[test]
fn from_rusqlite_json_and_invalid_id_map_to_internal_and_bad_request() {
    let store = Refusal::from(rusqlite::Error::QueryReturnedNoRows);
    let rendered = store.render();
    assert_eq!(
        (rendered.code, rendered.status),
        ("internal", 500),
        "{store}"
    );
    assert!(rendered.cause.contains("Query returned no rows"), "{store}");

    let json = serde_json::from_str::<u32>("x").expect_err("must fail");
    let refusal = Refusal::from(json);
    let rendered = refusal.render();
    assert_eq!(
        (rendered.code, rendered.status),
        ("internal", 500),
        "{refusal}"
    );

    let bad = Refusal::from(InvalidId {
        what: "slug",
        value: "X".into(),
    });
    let rendered = bad.render();
    assert_eq!(
        (rendered.code, rendered.status),
        ("bad_request", 422),
        "{bad}"
    );
    assert!(rendered.cause.contains("invalid slug"), "{bad}");
    assert!(rendered.fix.contains("commons --help"), "{bad}");
}
