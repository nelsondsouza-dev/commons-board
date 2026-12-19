//! The task and identity machines have exactly the edges of the TLA+ models (`verify-commons`):
//! the model's `Edges` tables are read from the committed `.tla` files and compared with the Rust
//! `next` functions, in both directions. If this fails, one of the two moved without the other.

use sage_commons::identity::{self, Life, LifeEvent};
use sage_commons::ids::{AgentId, Epoch, Millis};
use sage_commons::task::{self, Claim, TaskEvent, TaskState};
use std::collections::BTreeSet;
use std::num::NonZeroU32;

type Edge = (String, String, String);

fn model(file: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../.agents/skills/verify-commons/model")
        .join(file);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

/// The triples of the `Edges == { <<"a", "e", "b">>, ... }` table of a model.
fn edges_of(tla: &str) -> BTreeSet<Edge> {
    let body = tla
        .split("Edges == {")
        .nth(1)
        .expect("the model has an Edges table")
        .split('}')
        .next()
        .expect("the table ends");
    body.split("<<")
        .skip(1)
        .map(|row| {
            let cells: Vec<String> = row
                .split(">>")
                .next()
                .expect("row")
                .split(',')
                .map(|c| c.trim().trim_matches('"').to_owned())
                .collect();
            assert_eq!(cells.len(), 3, "an edge is <<from, event, to>>: {row}");
            (cells[0].clone(), cells[1].clone(), cells[2].clone())
        })
        .collect()
}

fn a() -> AgentId {
    AgentId::mint()
}

#[test]
fn the_task_machine_has_exactly_the_edges_of_commons_tla() {
    let (alice, bob) = (a(), a());
    let now = Millis(1_000);
    let live = |holder| {
        TaskState::Claimed(Claim {
            holder,
            epoch: Epoch(1),
            until: Millis(5_000),
        })
    };
    let lapsed = |holder| {
        TaskState::Claimed(Claim {
            holder,
            epoch: Epoch(1),
            until: Millis(1_000),
        })
    };
    let states = vec![
        TaskState::Blocked {
            waiting: NonZeroU32::new(1).expect("1"),
        },
        TaskState::Blocked {
            waiting: NonZeroU32::new(2).expect("2"),
        },
        TaskState::Ready {
            last_epoch: Epoch(0),
        },
        TaskState::Ready {
            last_epoch: Epoch(2),
        },
        live(alice),
        lapsed(alice),
        TaskState::Review {
            submitter: alice,
            epoch: Epoch(1),
        },
        TaskState::Done { accepted_by: bob },
        TaskState::Cancelled { by: bob },
    ];
    let lease = Millis(60_000);
    let mut events = vec![
        TaskEvent::DepDone,
        TaskEvent::Expire,
        TaskEvent::Revoke { holder: alice },
        TaskEvent::Revoke { holder: bob },
    ];
    for by in [alice, bob] {
        events.push(TaskEvent::Claim { by, lease });
        events.push(TaskEvent::Cancel { by });
        for epoch in [Epoch(1), Epoch(2)] {
            events.push(TaskEvent::Renew { by, epoch, lease });
            events.push(TaskEvent::Release { by, epoch });
            events.push(TaskEvent::Submit { by, epoch });
        }
        for owner in [false, true] {
            events.push(TaskEvent::Accept { by, owner });
            events.push(TaskEvent::SendBack { by, owner });
        }
    }
    let mut rust = BTreeSet::new();
    for state in &states {
        for event in &events {
            if let Ok(to) = task::next(state, event, now) {
                // A blocked task that still waits on another dependency stays blocked: the model
                // counts no dependencies, it readies a task when all of them are done.
                if state.name() == "blocked" && to.name() == "blocked" {
                    continue;
                }
                rust.insert((
                    state.name().to_owned(),
                    event.name().to_owned(),
                    to.name().to_owned(),
                ));
            }
        }
    }
    let spec = edges_of(&model("Commons.tla"));
    assert_eq!(
        rust,
        spec,
        "only in Rust: {:?}; only in the model: {:?}",
        rust.difference(&spec).collect::<Vec<_>>(),
        spec.difference(&rust).collect::<Vec<_>>()
    );
}

#[test]
fn terminal_states_have_no_edges_and_an_unlisted_event_is_an_error_not_a_no_op() {
    let now = Millis(0);
    let who = a();
    for terminal in [
        TaskState::Done { accepted_by: who },
        TaskState::Cancelled { by: who },
    ] {
        for event in [
            TaskEvent::DepDone,
            TaskEvent::Cancel { by: who },
            TaskEvent::Expire,
            TaskEvent::Accept {
                by: who,
                owner: true,
            },
        ] {
            assert!(
                task::next(&terminal, &event, now).is_err(),
                "{} {}",
                terminal.name(),
                event.name()
            );
        }
    }
    assert!(task::next(
        &TaskState::Ready {
            last_epoch: Epoch(0)
        },
        &TaskEvent::Expire,
        now
    )
    .is_err());
}

#[test]
fn the_identity_machine_has_exactly_the_edges_of_identity_tla() {
    let (by, now) = (a(), Millis(10));
    let mut rust = BTreeSet::new();
    // The birth: an identity is issued in `Issued`.
    rust.insert((
        "none".to_owned(),
        "issue".to_owned(),
        Life::Issued { at: now }.name().to_owned(),
    ));
    let states = [
        Life::Issued { at: now },
        Life::Active { at: now },
        Life::Retired {
            at: now,
            by,
            reason: "done".into(),
        },
    ];
    let events = [
        LifeEvent::FirstUse { at: now },
        LifeEvent::ReissueToken,
        LifeEvent::Retire {
            at: now,
            by,
            reason: "done".into(),
            live_crew: 0,
        },
    ];
    for state in &states {
        for event in &events {
            if let Ok(to) = identity::next(state, event) {
                rust.insert((
                    state.name().to_owned(),
                    event.name().to_owned(),
                    to.name().to_owned(),
                ));
            }
        }
    }
    let spec = edges_of(&model("Identity.tla"));
    assert_eq!(
        rust,
        spec,
        "only in Rust: {:?}; only in the model: {:?}",
        rust.difference(&spec).collect::<Vec<_>>(),
        spec.difference(&rust).collect::<Vec<_>>()
    );
}

#[test]
fn the_edge_reader_reads_every_row_of_a_table() {
    let table =
        edges_of("Edges == {\n    <<\"a\", \"go\", \"b\">>,\n    <<\"b\", \"stop\", \"c\">>\n}\n");
    assert_eq!(table.len(), 2);
    assert!(table.contains(&("a".to_owned(), "go".to_owned(), "b".to_owned())));
}

#[test]
fn every_valid_example_of_the_identity_contract_is_a_typed_identity_and_round_trips() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../docs/adr/contracts/agent-identity.examples.v1.json");
    let examples: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("examples")).expect("json");
    let valid = examples["valid"].as_object().expect("valid examples");
    assert!(!valid.is_empty());
    for (name, doc) in valid {
        let typed: sage_commons::identity::Identity = serde_json::from_value(doc.clone())
            .unwrap_or_else(|e| panic!("example {name} is not an Identity: {e}"));
        assert_eq!(
            &serde_json::to_value(&typed).expect("json"),
            doc,
            "example {name} does not round-trip"
        );
    }
    // The invalid examples that break a format the types own (an id, a handle, a slug) do not parse.
    let mut refused = 0;
    for case in examples["invalid"].as_array().expect("invalid examples") {
        let why = case["why"].as_str().unwrap_or_default();
        let mut doc = valid[case["base"].as_str().expect("base")].clone();
        for (path, value) in case["set"].as_object().expect("set") {
            let mut cursor = &mut doc;
            let parts: Vec<&str> = path.split('.').collect();
            for part in &parts[..parts.len() - 1] {
                cursor = match part.parse::<usize>() {
                    Ok(i) => &mut cursor[i],
                    Err(_) => &mut cursor[*part],
                };
            }
            let last = parts[parts.len() - 1];
            if value == &json_delete() {
                cursor.as_object_mut().map(|m| m.remove(last));
            } else {
                match last.parse::<usize>() {
                    Ok(i) => cursor[i] = value.clone(),
                    Err(_) => cursor[last] = value.clone(),
                }
            }
        }
        if serde_json::from_value::<sage_commons::identity::Identity>(doc).is_err() {
            refused += 1;
        } else {
            assert!(!why.is_empty());
        }
    }
    assert!(
        refused >= 10,
        "the types alone refuse {refused} of the invalid examples; the schema refuses the rest"
    );
}

fn json_delete() -> serde_json::Value {
    serde_json::json!({"__delete__": true})
}

#[test]
fn the_request_machine_has_exactly_the_edges_of_requests_tla() {
    use sage_commons::ids::{Kind, Slug};
    use sage_commons::request::{next, RequestEvent, RequestState};
    let rule = Slug::new("r").expect("slug");
    let at = Millis(1);
    let states = [
        RequestState::Pending { escalated: false },
        RequestState::Pending { escalated: true },
        RequestState::Approved {
            by: Kind::Owner,
            rule: rule.clone(),
            at,
        },
        RequestState::Rejected {
            by: Kind::Owner,
            rule: rule.clone(),
            reason: "x".into(),
            at,
        },
        RequestState::Expired {
            rule: rule.clone(),
            at,
        },
    ];
    let mut events = vec![
        RequestEvent::Escalate,
        RequestEvent::Expire {
            rule: rule.clone(),
            at,
        },
    ];
    for by in [Kind::Owner, Kind::Chief] {
        events.push(RequestEvent::Approve {
            by,
            rule: rule.clone(),
            at,
        });
        events.push(RequestEvent::Reject {
            by,
            rule: rule.clone(),
            reason: "x".into(),
            at,
        });
    }
    let mut rust = BTreeSet::new();
    for state in &states {
        for event in &events {
            if let Ok(to) = next(state, event) {
                rust.insert((
                    state.name().to_owned(),
                    event.name().to_owned(),
                    to.name().to_owned(),
                ));
            }
        }
    }
    let spec = edges_of(&model("Requests.tla"));
    assert_eq!(
        rust,
        spec,
        "only in Rust: {:?}; only in the model: {:?}",
        rust.difference(&spec).collect::<Vec<_>>(),
        spec.difference(&rust).collect::<Vec<_>>()
    );
}

#[test]
fn the_wake_machine_has_exactly_the_edges_of_wake_tla() {
    use sage_commons::ids::Slug;
    use sage_commons::limits::{WAKE_CLAIM_SECS, WAKE_MAX_ATTEMPTS, WAKE_TICK_SECS};
    use sage_commons::wake::{next, FailCause, SkipReason, WakeEvent, WakeState};
    let reason = SkipReason::Declined(Slug::new("r").expect("slug"));
    let born = Millis(1_000);
    let later = Millis(1_000 + (WAKE_CLAIM_SECS + WAKE_TICK_SECS) * 1000);
    let states = [
        WakeState::Claimed {
            attempt: 1,
            at: born,
        },
        WakeState::Claimed {
            attempt: WAKE_MAX_ATTEMPTS,
            at: born,
        },
        WakeState::Replied {
            attempt: 1,
            seq: 1,
            at: born,
        },
        WakeState::Skipped {
            reason: reason.clone(),
            at: born,
        },
        WakeState::Retrying {
            attempt: 1,
            cause: FailCause::RunFailed,
            retry_at: born,
            at: born,
        },
        WakeState::Failed {
            attempt: 1,
            cause: FailCause::ReplyRefused,
            at: born,
        },
    ];
    let mut events = vec![
        WakeEvent::Reclaim { now: later },
        WakeEvent::Reply {
            attempt: 1,
            seq: 2,
            now: later,
        },
        WakeEvent::Skip {
            attempt: Some(1),
            reason: reason.clone(),
            now: later,
        },
        WakeEvent::Skip {
            attempt: None,
            reason,
            now: later,
        },
    ];
    for attempt in [1, WAKE_MAX_ATTEMPTS] {
        for cause in [
            FailCause::RunFailed,
            FailCause::ReplyRefused,
            FailCause::ReplyHeld,
        ] {
            events.push(WakeEvent::Fail {
                attempt,
                cause,
                now: later,
            });
        }
    }
    let mut rust = BTreeSet::new();
    for state in &states {
        for event in &events {
            if let Ok(to) = next(state, event) {
                rust.insert((
                    state.name().to_owned(),
                    event.name().to_owned(),
                    to.name().to_owned(),
                ));
            }
        }
    }
    let spec = edges_of(&model("Wake.tla"));
    assert_eq!(
        rust,
        spec,
        "only in Rust: {:?}; only in the model: {:?}",
        rust.difference(&spec).collect::<Vec<_>>(),
        spec.difference(&rust).collect::<Vec<_>>()
    );
}
