//! Unit tests of the tick's per-request decisions, through the real `access_one` and
//! `board_one`: the arms `run` cannot reach, because it filters those requests out before it
//! calls them. The client points at a port with no listener, so any call it does make fails
//! loudly; the covered arms make none.

use super::*;
use crate::request::{RequestDetail, Requester};
use serde_json::json;

fn client() -> Client {
    Client::new("http://127.0.0.1:1", None)
}

fn tick() -> Tick {
    Tick {
        data_dir: PathBuf::from("/nowhere/commons"),
        home: PathBuf::from("/nowhere/home"),
        now: Millis(1_700_000_000_000),
        nelson_uid: 0,
        data_dir_flag: None,
        url_flag: None,
    }
}

fn slug(name: &str) -> Slug {
    Slug::new(name).expect("a rule and project name is a slug")
}

/// A pending request the chief already sent to Nelson, still inside its week.
fn escalated_request() -> AccessRequest {
    AccessRequest {
        id: "ar-0000000000ab".to_owned(),
        project: slug("beta"),
        repo: PathBuf::from("/nowhere/home/beta"),
        why: "beta needs the board".to_owned(),
        created_at: tick().now,
        updated_at: tick().now,
        state: RequestState::Pending { escalated: true },
        onboarded: None,
    }
}

#[tokio::test]
async fn an_escalated_access_request_still_inside_its_week_is_left_alone() {
    let mut out = Vec::new();
    access_one(&client(), &tick(), &escalated_request(), &mut out)
        .await
        .expect("an escalated request is not an error");
    assert!(
        out.is_empty(),
        "the tick decides nothing about a request that waits for Nelson: {out:?}"
    );
}

#[tokio::test]
async fn an_approved_access_request_onboarding_already_recorded_is_left_alone() {
    let req = AccessRequest {
        state: RequestState::Approved {
            by: Kind::Owner,
            rule: rule_slug("owner"),
            at: Millis(1),
        },
        onboarded: Some(json!({"channel": "beta"})),
        ..escalated_request()
    };
    let mut out = Vec::new();
    access_one(&client(), &tick(), &req, &mut out)
        .await
        .expect("a finished request is not an error");
    assert!(
        out.is_empty(),
        "onboarding is not retried for a request it already reported on: {out:?}"
    );
}

#[tokio::test]
async fn an_escalated_board_request_is_left_alone() {
    let view = RequestView {
        id: 7,
        thread: 1,
        channel: slug("alpha"),
        requester: Requester {
            handle: "nelson".to_owned(),
            kind: Kind::Owner,
            project: None,
            crew_limit: 8,
        },
        detail: RequestDetail::Other,
        reason: "something only Nelson may change".to_owned(),
        state: RequestState::Pending { escalated: true },
        created_at: Millis(1),
        target_exists: false,
        target_project: None,
        already_held: false,
    };
    let mut out = Vec::new();
    board_one(&client(), &view, &mut out)
        .await
        .expect("an escalated request is not an error");
    assert!(
        out.is_empty(),
        "the tick decides nothing about a request that waits for Nelson: {out:?}"
    );
}
