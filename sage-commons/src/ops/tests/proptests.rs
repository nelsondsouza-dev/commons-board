//! Property test over random command sequences: the invariants of `Commons.tla` hold in the real
//! store after every command, whichever commands are refused.

use super::kit::World;
use proptest::prelude::*;
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Debug, Clone)]
enum Step {
    Create {
        deps: Vec<usize>,
    },
    Claim {
        agent: usize,
        task: usize,
        secs: u64,
    },
    Renew {
        agent: usize,
        task: usize,
        epoch: u32,
    },
    Release {
        agent: usize,
        task: usize,
        epoch: u32,
    },
    Complete {
        agent: usize,
        task: usize,
        epoch: u32,
    },
    Accept {
        reviewer: usize,
        task: usize,
    },
    SendBack {
        reviewer: usize,
        task: usize,
    },
    Cancel {
        task: usize,
    },
    Advance {
        secs: i64,
    },
    Retire {
        agent: usize,
    },
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => proptest::collection::vec(0..6_usize, 0..3).prop_map(|deps| Step::Create { deps }),
        6 => (0..3_usize, 0..6_usize, prop_oneof![Just(60_u64), Just(120)]).prop_map(|(agent, task, secs)| Step::Claim { agent, task, secs }),
        2 => (0..3_usize, 0..6_usize, 0..4_u32).prop_map(|(agent, task, epoch)| Step::Renew { agent, task, epoch }),
        2 => (0..3_usize, 0..6_usize, 0..4_u32).prop_map(|(agent, task, epoch)| Step::Release { agent, task, epoch }),
        4 => (0..3_usize, 0..6_usize, 0..4_u32).prop_map(|(agent, task, epoch)| Step::Complete { agent, task, epoch }),
        4 => (0..2_usize, 0..6_usize).prop_map(|(reviewer, task)| Step::Accept { reviewer, task }),
        2 => (0..2_usize, 0..6_usize).prop_map(|(reviewer, task)| Step::SendBack { reviewer, task }),
        1 => (0..6_usize).prop_map(|task| Step::Cancel { task }),
        3 => (1..200_i64).prop_map(|secs| Step::Advance { secs }),
        1 => (1..3_usize).prop_map(|agent| Step::Retire { agent }),
    ]
}

struct Run {
    w: World,
    claimants: Vec<(String, String)>,
    reviewers: Vec<String>,
    tasks: Vec<String>,
}

impl Run {
    fn new() -> Self {
        let w = World::new();
        let claimants = vec![
            (w.manager.clone(), w.manager_handle.clone()),
            (w.member.clone(), w.member_handle.clone()),
            (w.kit.owner.clone(), "nelson".to_owned()),
        ];
        let reviewers = vec![w.chief.clone(), w.kit.owner.clone()];
        Self {
            w,
            claimants,
            reviewers,
            tasks: Vec::new(),
        }
    }

    fn task(&self, i: usize) -> Option<&String> {
        (!self.tasks.is_empty()).then(|| &self.tasks[i % self.tasks.len()])
    }

    fn apply(&mut self, s: &Step) {
        let k = &self.w.kit;
        match s {
            Step::Create { deps } => {
                let deps: Vec<&String> = deps.iter().filter_map(|d| self.task(*d)).collect();
                if let Ok(a) = k.call(
                    &self.w.chief,
                    "create-task",
                    json!({"channel": "sage", "title": "p", "depends_on": deps}),
                ) {
                    self.tasks
                        .push(a.value["thread"].as_str().expect("thread").to_owned());
                }
            }
            Step::Claim { agent, task, secs } => {
                if let Some(t) = self.task(*task) {
                    let _ = k.call(
                        &self.claimants[*agent].0,
                        "claim",
                        json!({"thread": t, "lease_secs": secs}),
                    );
                }
            }
            Step::Renew { agent, task, epoch } => {
                if let Some(t) = self.task(*task) {
                    let _ = k.call(
                        &self.claimants[*agent].0,
                        "renew",
                        json!({"thread": t, "epoch": epoch, "lease_secs": 60}),
                    );
                }
            }
            Step::Release { agent, task, epoch } => {
                if let Some(t) = self.task(*task) {
                    let _ = k.call(
                        &self.claimants[*agent].0,
                        "release",
                        json!({"thread": t, "epoch": epoch}),
                    );
                }
            }
            Step::Complete { agent, task, epoch } => {
                if let Some(t) = self.task(*task) {
                    let _ = k.call(
                        &self.claimants[*agent].0,
                        "complete",
                        json!({"thread": t, "epoch": epoch, "note": "n"}),
                    );
                }
            }
            Step::Accept { reviewer, task } => {
                if let Some(t) = self.task(*task) {
                    let _ = k.call(&self.reviewers[*reviewer], "accept", json!({"thread": t}));
                }
            }
            Step::SendBack { reviewer, task } => {
                if let Some(t) = self.task(*task) {
                    let _ = k.call(
                        &self.reviewers[*reviewer],
                        "send-back",
                        json!({"thread": t, "finding": "f"}),
                    );
                }
            }
            Step::Cancel { task } => {
                if let Some(t) = self.task(*task) {
                    let _ = k.call(&self.w.chief, "cancel", json!({"thread": t, "reason": "r"}));
                }
            }
            Step::Advance { secs } => k.advance_secs(*secs),
            Step::Retire { agent } => {
                let _ = k.call(
                    &self.w.chief,
                    "identity-retire",
                    json!({"handle": self.claimants[*agent].1, "reason": "r"}),
                );
            }
        }
    }
}

/// A task as the invariants read it: id, status, holder, lease end, state.
type TaskRow = (i64, String, Option<String>, Option<i64>, Value);

#[derive(Default)]
struct Seen {
    epochs: HashMap<i64, u64>,
    terminal: HashMap<i64, String>,
}

/// The epoch a state carries; done and cancelled tasks carry none.
fn epoch_of(state: &Value) -> Option<u64> {
    state["epoch"]
        .as_u64()
        .or_else(|| state["last_epoch"].as_u64())
}

/// The invariants of `Commons.tla`, read from the rows.
fn check(run: &Run, seen: &mut Seen) -> Result<(), TestCaseError> {
    let now = run.w.kit.now().0;
    run.w.kit.store.with(|inner| {
        let conn = &inner.conn;
        let mut tasks = conn.prepare("SELECT id, status, holder, until_ms, state FROM threads WHERE kind = 'task'").expect("prepare");
        let rows: Vec<TaskRow> = tasks
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, serde_json::from_str(&r.get::<_, String>(4)?).expect("state json"))))
            .expect("query")
            .map(|r| r.expect("row"))
            .collect();
        let status: HashMap<i64, String> = rows.iter().map(|r| (r.0, r.1.clone())).collect();
        let mut live: HashMap<String, usize> = HashMap::new();
        for (id, st, holder, until, state) in &rows {
            // TypeOK: a holder is set exactly when the task is claimed.
            prop_assert_eq!(holder.is_some(), st == "claimed", "holder iff claimed (t-{})", id);
            if let (Some(h), Some(u)) = (holder, until) {
                if *u > now {
                    *live.entry(h.clone()).or_default() += 1;
                }
            }
            // FreshEpochPerClaim, monotone: an epoch never goes down.
            if let Some(e) = epoch_of(state) {
                let prev = seen.epochs.insert(*id, e).unwrap_or(0);
                prop_assert!(e >= prev, "epoch of t-{id} went from {prev} to {e}");
            }
            // TerminalAbsorbs.
            if let Some(old) = seen.terminal.get(id) {
                prop_assert_eq!(old, st, "terminal t-{} changed", id);
            }
            if st == "done" || st == "cancelled" {
                seen.terminal.insert(*id, st.clone());
            }
            let deps: Vec<i64> = conn.prepare("SELECT depends_on FROM deps WHERE task = ?1").expect("prepare").query_map([id], |r| r.get(0)).expect("query").map(|r| r.expect("row")).collect();
            let all_done = deps.iter().all(|d| status.get(d).is_some_and(|s| s == "done"));
            match st.as_str() {
                // DepsDoneBeforeWork.
                "ready" | "claimed" | "review" | "done" => prop_assert!(all_done, "t-{id} is {st} before its dependencies are done"),
                // NoLostWakeup and NoStrandedDependent.
                "blocked" => {
                    prop_assert!(!all_done, "t-{id} is blocked with every dependency done");
                    prop_assert!(deps.iter().all(|d| status.get(d).is_some_and(|s| s != "cancelled")), "t-{id} waits on a cancelled task");
                }
                _ => {}
            }
        }
        // ClaimLimitHolds.
        let limits: HashMap<String, i64> = conn
            .prepare("SELECT id, max_claims FROM agents").expect("prepare")
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?))).expect("query").map(|r| r.expect("row")).collect();
        for (agent, n) in live {
            prop_assert!(i64::try_from(n).expect("small") <= limits[&agent], "{agent} holds {n} live claims over its limit");
        }
        // RevokedHoldsNoLiveClaim.
        let revoked_holding: i64 = conn
            .query_row("SELECT COUNT(*) FROM threads t JOIN agents a ON a.id = t.holder WHERE t.status = 'claimed' AND a.status = 'retired'", [], |r| r.get(0))
            .expect("count");
        prop_assert_eq!(revoked_holding, 0, "a retired identity holds a claim");
        Ok(())
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn proptest_the_models_invariants_hold_after_every_random_command(steps in proptest::collection::vec(step(), 1..45)) {
        let mut run = Run::new();
        let mut seen = Seen::default();
        for s in &steps {
            run.apply(s);
            check(&run, &mut seen)?;
        }
    }
}
