//! The TLA+ model checked by `.agents/skills/verify-durable-core` lists each machine's edges.
//! These tests fail when a table in the model and the machine's `next` differ: update the
//! table, then rerun `check.sh`.

use crate::effect::{self, EffectEvent, EffectState, MAX_ATTEMPTS};
use crate::ids::{LeaseOwner, Millis, SignalKey};
use crate::manager::{self, ManagerEvent, ManagerState};
use crate::project::{self, ProjectEvent, ProjectState};
use crate::signal::{self, SlotEvent, SlotState};
use crate::task::{self, FailReason, Park, TaskEvent, TaskState, Wake};
use serde_json::json;
use std::collections::BTreeSet;

type Edge = [String; 3];

/// The `<<from, event, to>>` tuples of the model's `name == { ... }` table.
fn modeled(name: &str) -> BTreeSet<Edge> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../.agents/skills/verify-durable-core/model/DurableCore.tla"
    );
    let model = std::fs::read_to_string(path).expect("the TLA+ model is in the repo");
    let table = model
        .split(&format!("\n{name} == {{"))
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .unwrap_or_else(|| panic!("the model has a {name} table"));
    table
        .split("<<")
        .skip(1)
        .map(|tuple| {
            let words: Vec<String> = tuple
                .split(">>")
                .next()
                .expect("a closed tuple")
                .split(',')
                .map(|w| w.trim().trim_matches('"').to_owned())
                .collect();
            words.try_into().expect("an edge has three parts")
        })
        .collect()
}

fn edge(from: &str, event: &str, to: &str) -> Edge {
    [from.to_owned(), event.to_owned(), to.to_owned()]
}

#[test]
fn the_model_has_the_task_machines_edges() {
    let key = SignalKey::new("k").expect("key");
    let sleeping = |park: Park| TaskState::Sleeping { park };
    let states = [
        TaskState::Pending,
        TaskState::Running,
        sleeping(Park::Until { until: Millis(5) }),
        sleeping(Park::Signal { key: key.clone() }),
        TaskState::Waiting,
        TaskState::Completed,
        TaskState::Failed {
            reason: FailReason::StepLimit,
        },
        TaskState::Aborted,
    ];
    let events = [
        TaskEvent::Start,
        TaskEvent::Continue {
            checkpoint: json!(1),
        },
        TaskEvent::Sleep {
            park: Park::Until { until: Millis(5) },
        },
        TaskEvent::Wait,
        TaskEvent::Wake {
            wake: Wake::Due { now: Millis(9) },
        },
        TaskEvent::Wake {
            wake: Wake::Signal { key: key.clone() },
        },
        TaskEvent::ChildrenSettled,
        TaskEvent::Complete,
        TaskEvent::Fail {
            reason: FailReason::Exhausted,
        },
        TaskEvent::Abort,
    ];
    let mut coded = BTreeSet::new();
    for from in &states {
        for event in &events {
            if let Ok(to) = task::next(from, event) {
                coded.insert(edge(from.name(), event.name(), to.name()));
            }
        }
    }
    assert_eq!(modeled("TaskEdges"), coded);
}

#[test]
fn the_model_has_the_effect_machines_edges() {
    let owner = LeaseOwner::new("w").expect("owner");
    let claimed = |attempt| EffectState::Claimed {
        owner: owner.clone(),
        attempt,
        until: Millis(9),
    };
    let states = [
        EffectState::Pending { attempts: 0 },
        claimed(1),
        claimed(MAX_ATTEMPTS),
        EffectState::Done,
        EffectState::Exhausted,
        EffectState::Cancelled,
    ];
    let events = |attempt| {
        [
            EffectEvent::Claim {
                owner: owner.clone(),
                now: Millis(1),
                lease: Millis(5),
            },
            EffectEvent::Finish {
                owner: owner.clone(),
                attempt,
            },
            EffectEvent::Release,
            EffectEvent::Cancel,
        ]
    };
    let mut coded = BTreeSet::new();
    for from in &states {
        let attempt = from.claimed_attempt().unwrap_or(0);
        for event in &events(attempt) {
            if let Ok(to) = effect::next(from, event) {
                let name = match (event, &to) {
                    (EffectEvent::Release, EffectState::Exhausted) => "release_at_limit",
                    _ => event.name(),
                };
                coded.insert(edge(from.name(), name, to.name()));
            }
        }
    }
    assert_eq!(modeled("EffectEdges"), coded);
}

#[test]
fn the_model_has_the_project_and_manager_machines_edges() {
    let mut projects = BTreeSet::new();
    for from in [
        ProjectState::Active,
        ProjectState::Paused,
        ProjectState::Archived,
    ] {
        for event in [
            ProjectEvent::Pause,
            ProjectEvent::Resume,
            ProjectEvent::Archive,
        ] {
            if let Ok(to) = project::next(from, event) {
                projects.insert(edge(from.name(), event.name(), to.name()));
            }
        }
    }
    assert_eq!(modeled("ProjectEdges"), projects);
    let mut managers = BTreeSet::new();
    for from in [
        ManagerState::Active,
        ManagerState::Released,
        ManagerState::Stopped,
    ] {
        for event in [ManagerEvent::Release, ManagerEvent::Stop] {
            if let Ok(to) = manager::next(from, event) {
                managers.insert(edge(from.name(), event.name(), to.name()));
            }
        }
    }
    assert_eq!(modeled("ManagerEdges"), managers);
}

#[test]
fn the_model_has_the_signal_machines_edges() {
    let states = [
        SlotState::Absent,
        SlotState::Held { value: json!(1) },
        SlotState::Consumed { value: json!(1) },
        SlotState::Expired,
    ];
    let events = [
        SlotEvent::Deliver { value: json!(2) },
        SlotEvent::Consume,
        SlotEvent::Expire,
    ];
    let mut coded = BTreeSet::new();
    for from in &states {
        for event in &events {
            if let Ok(to) = signal::next(from, event) {
                coded.insert(edge(from.name(), event.name(), to.name()));
            }
        }
    }
    assert_eq!(modeled("SlotEdges"), coded);
}
