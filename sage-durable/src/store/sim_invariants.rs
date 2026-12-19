//! The invariants `Sim::check` asserts after every operation: counts that must agree, and the
//! step log folded back through the machines' pure `next`.

use super::*;

impl Sim {
    pub(crate) fn check(&mut self) {
        let c = self.w.store.conn();
        let one = |sql: &str| -> i64 { c.query_row(sql, [], |r| r.get(0)).expect(sql) };
        assert_eq!(
            one("SELECT COUNT(*) FROM (SELECT project_id FROM managers WHERE status = 'active' GROUP BY project_id HAVING COUNT(*) > 1)"),
            0,
            "two live managers for one project"
        );
        assert_eq!(
            one("SELECT COUNT(*) FROM managers m JOIN projects p ON p.id = m.project_id WHERE m.status = 'active' AND p.status != 'active'"),
            0,
            "a live manager under a project that is not active"
        );
        assert_eq!(
            one("SELECT COUNT(*) FROM effects e JOIN tasks t ON t.id = e.task_id
                 WHERE e.status IN ('pending', 'claimed') AND e.kind != '\"interrupt\"' AND t.status IN ('completed', 'failed', 'aborted')"),
            0,
            "an open run_step of an ended task"
        );
        assert_eq!(
            one(
                "SELECT COUNT(*) FROM tasks c JOIN tasks p ON p.id = c.parent_id
                 WHERE c.status NOT IN ('completed', 'failed', 'aborted')
                 AND p.status IN ('completed', 'failed', 'aborted')"
            ),
            0,
            "a live task under an ended owner"
        );
        assert_eq!(
            one("SELECT COUNT(*) FROM effects e WHERE NOT EXISTS (SELECT 1 FROM steps s WHERE s.seq = e.intent_seq
                 AND s.machine = 'task' AND s.entity = CAST(e.task_id AS TEXT)
                 AND (s.to_state LIKE '%\"running\"%' OR s.event LIKE '%abort%' OR s.event LIKE '%fail%'))
                 OR EXISTS (SELECT 1 FROM steps s WHERE s.machine = 'effect' AND s.entity = CAST(e.id AS TEXT)
                 AND s.from_state IS NULL AND s.seq < e.intent_seq)",
            ),
            0,
            "an effect without a committed intent before it"
        );
        assert_eq!(
            one("SELECT COUNT(*) FROM tasks t JOIN effects e ON e.task_id = t.id
                 WHERE json_extract(t.state, '$.reason.reason') = 'refused' AND e.kind = '\"run_step\"'
                 AND (e.status != 'done' OR EXISTS (SELECT 1 FROM steps s
                      WHERE s.machine = 'effect' AND s.entity = CAST(e.id AS TEXT)
                      AND s.seq > (SELECT MAX(f.seq) FROM steps f WHERE f.machine = 'task'
                                   AND f.entity = CAST(t.id AS TEXT) AND f.event LIKE '%refused%')))"),
            0,
            "a refused result was retried instead of failing its task"
        );
        assert!(
            one("SELECT COALESCE(MAX(n), 0) FROM (SELECT COUNT(*) n FROM steps WHERE machine = 'task' GROUP BY entity)")
                <= super::super::tasks::MAX_TASK_STEPS,
            "a task log passed its bound"
        );
        self.fold_log();
    }

    /// Folds the step log through `next` for every entity: each step starts where the last one
    /// ended, each accepted event reproduces its recorded state, the last state is the stored
    /// one, and a terminal state never changes.
    fn fold_log(&mut self) {
        let c = self.w.store.conn();
        let mut stmt = c
            .prepare("SELECT machine, entity, event, from_state, to_state FROM steps ORDER BY seq")
            .expect("prepare");
        let rows: Vec<(String, String, String, Option<String>, String)> = stmt
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .expect("query")
            .map(|r| r.expect("row"))
            .collect();
        let mut last: HashMap<(String, String), String> = HashMap::new();
        for (machine, entity, event, from, to) in rows {
            let key = (machine.clone(), entity.clone());
            assert_eq!(
                last.get(&key).cloned(),
                from,
                "{machine} {entity}: the step does not continue the previous one"
            );
            if let Some(from) = &from {
                assert!(
                    replays(&machine, from, &event, &to),
                    "{machine} {entity}: {from} --{event}--> {to}"
                );
            }
            last.insert(key, to);
        }
        let table = |m: &str| match m {
            "project" => "SELECT id, state FROM projects",
            "manager" => "SELECT CAST(id AS TEXT), state FROM managers",
            "task" => "SELECT CAST(id AS TEXT), state FROM tasks",
            _ => "SELECT CAST(id AS TEXT), state FROM effects",
        };
        for machine in ["project", "manager", "task", "effect"] {
            let mut stmt = c.prepare(table(machine)).expect("prepare");
            let stored: Vec<(String, String)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .expect("query")
                .map(|r| r.expect("row"))
                .collect();
            for (entity, state) in stored {
                let key = (machine.to_owned(), entity);
                assert_eq!(
                    last.get(&key),
                    Some(&state),
                    "{key:?} log and state disagree"
                );
                if is_terminal(machine, &state) {
                    let kept = self
                        .terminal
                        .entry(key.clone())
                        .or_insert_with(|| state.clone());
                    assert_eq!(*kept, state, "{key:?} left a terminal state");
                }
            }
        }
    }
}

fn is_terminal(machine: &str, state: &str) -> bool {
    match machine {
        "project" => {
            serde_json::from_str::<ProjectState>(state).is_ok_and(|s| s == ProjectState::Archived)
        }
        "manager" => {
            serde_json::from_str::<ManagerState>(state).is_ok_and(|s| s != ManagerState::Active)
        }
        "task" => serde_json::from_str::<TaskState>(state).is_ok_and(|s| s.is_terminal()),
        _ => serde_json::from_str::<EffectState>(state).is_ok_and(|s| {
            matches!(
                s,
                EffectState::Done | EffectState::Exhausted | EffectState::Cancelled
            )
        }),
    }
}

/// Whether the machine's pure `next` maps `from` and `event` to `to`.
fn replays(machine: &str, from: &str, event: &str, to: &str) -> bool {
    fn parse<T: serde::de::DeserializeOwned>(s: &str) -> T {
        serde_json::from_str(s).expect("logged value decodes")
    }
    match machine {
        "project" => project::next(parse(from), parse(event)) == Ok(parse(to)),
        "manager" => manager::next(parse(from), parse(event)) == Ok(parse(to)),
        "task" => task::next(&parse(from), &parse::<TaskEvent>(event)) == Ok(parse(to)),
        _ => effect::next(&parse(from), &parse::<EffectEvent>(event)) == Ok(parse(to)),
    }
}
