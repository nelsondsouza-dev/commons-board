//! The doctor's report (`commons doctor`) through real flows: the access request states read back
//! from the real request files that a submit and a decide wrote, a token the real HTTP board
//! refuses, and the plain-text rendering of every line it can print. No mocks: a real store on a
//! temp dir, real operation calls, real files.

use sage_commons::access_request;
use sage_commons::doctor::{self, AccessReport, IdentityReport, Input, Onboarded, Report};
use sage_commons::ids::{Handle, Kind, Millis, Slug};
use sage_commons::request::RequestEvent;
use sage_commons::server::{router, App};
use sage_commons::store::Store;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch")
}

fn repo(under: &Path, name: &str) -> PathBuf {
    let r = under.join(name);
    std::fs::create_dir_all(r.join(".git")).expect("repo");
    r
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn input(start: &Path, data: &Path) -> Input {
    Input {
        start: start.to_path_buf(),
        data_dir: Some(data.to_path_buf()),
        home: None,
        url: Some("http://127.0.0.1:1".into()),
        handle: None,
        token: None,
        timeout: Duration::from_millis(300),
    }
}

/// The states a fresh submit never shows, reached by real decisions on the real request files:
/// pending and escalated to Nelson, approved with onboarding still to run, and expired.
#[test]
fn the_doctor_words_each_access_request_state_from_the_real_request_files() {
    let tmp = scratch();
    let data = tmp.path().join(".sage/commons");
    let dir = access_request::dir_of(&data);
    let rule = Slug::new("asked").expect("rule");
    let submit = |name: &str| {
        let repo = repo(tmp.path(), name);
        let (req, _) = access_request::submit(
            &dir,
            &Slug::new(name).expect("project"),
            &repo,
            "the work here needs the board",
            Millis(1),
        )
        .expect("submit");
        (repo, req.id)
    };
    let (escalated, id) = submit("alpha");
    access_request::decide(&dir, &id, &RequestEvent::Escalate).expect("escalate");
    let (approved, id) = submit("beta");
    access_request::decide(
        &dir,
        &id,
        &RequestEvent::Approve {
            by: Kind::Owner,
            rule: rule.clone(),
            at: Millis(2),
        },
    )
    .expect("approve");
    let (expired, id) = submit("gamma");
    access_request::decide(
        &dir,
        &id,
        &RequestEvent::Expire {
            rule: rule.clone(),
            at: Millis(2),
        },
    )
    .expect("expire");

    let rt = runtime();
    let a = rt
        .block_on(doctor::run(&input(&escalated, &data)))
        .access_request
        .expect("the escalated request");
    assert_eq!(
        (a.state.as_str(), a.detail.as_deref()),
        ("pending", Some("sent to Nelson")),
        "{a:?}"
    );
    let b = rt
        .block_on(doctor::run(&input(&approved, &data)))
        .access_request
        .expect("the approved request");
    assert_eq!(
        (b.state.as_str(), b.detail.as_deref()),
        ("approved", Some("rule asked; onboarding not finished yet")),
        "{b:?}"
    );
    let c = rt
        .block_on(doctor::run(&input(&expired, &data)))
        .access_request
        .expect("the expired request");
    assert_eq!(
        (c.state.as_str(), c.detail.as_deref()),
        ("expired", Some("nobody decided it in time")),
        "{c:?}"
    );
}

/// A real board on a loopback port: the doctor talks HTTP to it exactly as the CLI does.
async fn live_board() -> (String, tempfile::TempDir) {
    let dir = scratch();
    let store = Store::open(&dir.path().join("commons.db")).expect("open the store");
    sage_commons::ops::mint::bootstrap_owner(
        &store,
        Millis(1_700_000_000_000),
        sage_commons::identity::Limits {
            max_claims: 4,
            crew_limit: 8,
        },
    )
    .expect("bootstrap the owner");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = Arc::new(App::new(store, dir.path().join("tokens"), addr));
    tokio::spawn(async move {
        axum::serve(listener, router(app)).await.expect("serve");
    });
    (format!("http://{addr}"), dir)
}

#[test]
fn a_token_the_board_refuses_is_reported_as_rejected_with_its_cause_and_fix() {
    let rt = runtime();
    let (base, dir) = rt.block_on(live_board());
    let input = Input {
        start: repo(dir.path(), "repo"),
        data_dir: Some(dir.path().to_path_buf()),
        home: None,
        url: Some(base),
        handle: Some(Handle::new("tycho").expect("handle")),
        token: Some("not-a-token".to_owned()),
        timeout: Duration::from_secs(5),
    };
    let report = rt.block_on(doctor::run(&input));
    let identity = report.identity.expect("the identity report");
    assert_eq!(identity.status, "rejected", "{identity:?}");
    let detail = identity.detail.as_deref().expect("the refusal's words");
    assert!(
        detail.starts_with("unauthenticated: ") && detail.contains(" Fix: "),
        "{detail}"
    );
    assert!(
        report.next.contains("refused this token"),
        "{}",
        report.next
    );
}

fn report(identity: Option<IdentityReport>, access: Option<AccessReport>) -> Report {
    Report {
        repo: Some("/r".into()),
        project: Some("alpha".into()),
        onboarded: Onboarded::default(),
        identity,
        access_request: access,
        next: "commons doctor".into(),
    }
}

#[test]
fn the_text_shows_what_the_identity_can_do_and_what_the_request_waits_for() {
    let r = report(
        Some(IdentityReport {
            handle: "tycho".into(),
            token_file: "/t".into(),
            token_file_present: true,
            status: "accepted",
            detail: Some("token checked".into()),
            kind: Some("manager".into()),
            can_post_in: vec!["sage".into(), "lounge".into()],
            common_rooms: vec!["lounge".into()],
            unread: Some(3),
        }),
        Some(AccessReport {
            id: "ar-1".into(),
            project: "alpha".into(),
            state: "pending".into(),
            detail: Some("sent to Nelson".into()),
        }),
    );
    let text = doctor::render_text(&r);
    for line in [
        "identity    @tycho (manager), token file /t present",
        "token       accepted: token checked",
        "can post in sage, lounge",
        "open forums #lounge",
        "unread      3",
        "request     ar-1 for project alpha: pending (sent to Nelson)",
    ] {
        assert!(
            text.lines().any(|l| l == line),
            "expected `{line}` in:\n{text}"
        );
    }
}

#[test]
fn the_text_says_dash_or_missing_for_everything_the_identity_does_not_have() {
    let r = report(
        Some(IdentityReport {
            handle: "tycho".into(),
            token_file: "/t".into(),
            token_file_present: false,
            status: "no-token",
            detail: None,
            kind: None,
            can_post_in: Vec::new(),
            common_rooms: Vec::new(),
            unread: None,
        }),
        Some(AccessReport {
            id: "ar-1".into(),
            project: "alpha".into(),
            state: "pending".into(),
            detail: None,
        }),
    );
    let text = doctor::render_text(&r);
    for line in [
        "identity    @tycho (?), token file /t missing",
        "token       no-token",
        "can post in -",
        "open forums -",
        "unread      -",
        "request     ar-1 for project alpha: pending",
    ] {
        assert!(
            text.lines().any(|l| l == line),
            "expected `{line}` in:\n{text}"
        );
    }
}
