use super::*;

fn retire(live_crew: usize) -> LifeEvent {
    LifeEvent::Retire {
        at: Millis(9),
        by: AgentId::mint(),
        reason: "run ended".into(),
        live_crew,
    }
}

#[test]
fn each_legal_edge_lands_where_the_model_says() {
    let issued = Life::Issued { at: Millis(1) };
    let active = Life::Active { at: Millis(2) };
    assert_eq!(
        next(&issued, &LifeEvent::FirstUse { at: Millis(2) }),
        Ok(active.clone())
    );
    assert_eq!(next(&issued, &LifeEvent::ReissueToken), Ok(issued.clone()));
    for from in [&issued, &active] {
        let to = next(from, &retire(0)).expect("retire");
        assert_eq!(to.name(), "retired");
        assert!(!to.is_live());
    }
    assert!(issued.is_live() && active.is_live());
}

#[test]
fn illegal_edges_are_errors_and_retired_has_none() {
    let active = Life::Active { at: Millis(2) };
    let retired = Life::Retired {
        at: Millis(3),
        by: AgentId::mint(),
        reason: "x".into(),
    };
    for (state, event) in [
        (&active, LifeEvent::FirstUse { at: Millis(5) }),
        (&active, LifeEvent::ReissueToken),
        (&retired, LifeEvent::FirstUse { at: Millis(5) }),
        (&retired, LifeEvent::ReissueToken),
        (&retired, retire(0)),
    ] {
        assert_eq!(
            next(state, &event),
            Err(LifeError::NoEdge {
                state: state.name()
            }),
            "{} {}",
            state.name(),
            event.name()
        );
    }
}

#[test]
fn retire_is_refused_while_live_crew_remains() {
    for from in [
        Life::Issued { at: Millis(1) },
        Life::Active { at: Millis(1) },
    ] {
        assert_eq!(
            next(&from, &retire(2)),
            Err(LifeError::HasLiveCrew { count: 2 })
        );
    }
}

#[test]
fn the_lifecycle_json_is_the_contract_shape() {
    let json = serde_json::to_value(Life::Issued { at: Millis(7) }).expect("json");
    assert_eq!(json, serde_json::json!({"state": "issued", "at": 7}));
    let by = AgentId::mint();
    let retired = Life::Retired {
        at: Millis(8),
        by,
        reason: "done".into(),
    };
    let json = serde_json::to_value(&retired).expect("json");
    assert_eq!(json["state"], "retired");
    assert_eq!(json["reason"], "done");
    assert_eq!(serde_json::from_value::<Life>(json).ok(), Some(retired));
}
