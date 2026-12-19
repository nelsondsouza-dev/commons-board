//! The badge check against a real loopback HTTP server: allowed, suspended or retired, refused,
//! unreachable, and the HTTP server's fail-closed wiring. No test reaches the network.

use super::*;
use crate::identity::Limits;
use crate::ids::Millis;
use crate::ops::mint::bootstrap_owner;
use crate::server::{router as commons_router, App};
use crate::store::Store;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::json;
use std::sync::{Arc, Mutex};

/// The one lock for tests that touch the process environment.
static ENV_LOCK: Mutex<()> = Mutex::new(());

const PRESENTED: &str = "s3cr3t-badge-session-value";

async fn serve(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let handle = tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    (base, handle)
}

fn badge_body(life: &str, session_life: &str) -> serde_json::Value {
    json!({
        "ok": true,
        "result": {
            "badge": {"id": "b-1", "handle": "tycho", "life": life},
            "session": {"id": "s-1", "life": session_life},
            "doors": []
        }
    })
}

#[tokio::test]
async fn an_active_badge_and_live_session_are_accepted() {
    let badge = Router::new().route(
        CHECK_PATH,
        post(|| async { Json(badge_body("active", "live")) }),
    );
    let (base, _handle) = serve(badge).await;
    let proof = BadgeCheck::new(&base)
        .expect("client")
        .check(PRESENTED)
        .await
        .expect("allowed");
    assert_eq!(proof.handle, "tycho");
    assert_eq!(proof.badge, "b-1");
    assert_eq!(proof.session, "s-1");
}

#[tokio::test]
async fn a_suspended_or_retired_badge_is_refused_even_with_http_200() {
    for life in ["suspended", "retired"] {
        let badge = Router::new().route(
            CHECK_PATH,
            post(move || async move { Json(badge_body(life, "live")) }),
        );
        let (base, _handle) = serve(badge).await;
        let err = BadgeCheck::new(&base)
            .expect("client")
            .check(PRESENTED)
            .await
            .expect_err("suspended or retired");
        match err {
            BadgeCheckError::Refused { code, cause, .. } => {
                assert_eq!(code, "badge_not_active");
                assert!(cause.contains(life), "{cause}");
            }
            other => panic!("wrong refusal: {other}"),
        }
    }
}

#[tokio::test]
async fn a_revoked_session_is_refused_and_the_secret_is_scrubbed_from_the_refusal() {
    let badge = Router::new().route(
        CHECK_PATH,
        post(|| async {
            (
                StatusCode::FORBIDDEN,
                Json(json!({
                    "ok": false,
                    "refusal": {
                        "code": "session_revoked",
                        "cause": format!("the session {PRESENTED} was revoked"),
                        "fix": "open a new session with your launcher"
                    }
                })),
            )
        }),
    );
    let (base, _handle) = serve(badge).await;
    let err = BadgeCheck::new(&base)
        .expect("client")
        .check(PRESENTED)
        .await
        .expect_err("revoked");
    match &err {
        BadgeCheckError::Refused { code, cause, fix } => {
            assert_eq!(code, "session_revoked");
            assert!(!cause.contains(PRESENTED), "{cause}");
            assert!(!fix.contains(PRESENTED), "{fix}");
            assert!(cause.contains("[redacted]"), "{cause}");
        }
        other => panic!("wrong refusal: {other}"),
    }
    assert!(!err.to_string().contains(PRESENTED), "{err}");
}

#[tokio::test]
async fn an_unreachable_office_fails_closed_without_the_secret() {
    let err = BadgeCheck::new("http://127.0.0.1:1")
        .expect("loopback URL")
        .check(PRESENTED)
        .await
        .expect_err("unreachable");
    assert!(matches!(err, BadgeCheckError::Unreachable(_)), "{err}");
    assert!(!err.to_string().contains(PRESENTED), "{err}");
}

#[test]
fn only_https_or_loopback_http_is_a_usable_badge_url() {
    for good in [
        "https://badge.example.com",
        "https://badge.example.com/service/",
        "http://127.0.0.1:1234",
        "http://localhost:1234",
        "http://[::1]:1234",
    ] {
        assert!(validate_badge_url(good).is_ok(), "{good}");
    }
    for bad in [
        "",
        "not a url",
        "http://badge.example.com",
        "ftp://badge.example.com",
        "https://user:s3cr3t@badge.example.com",
        "https://badge.example.com/?token=x",
        "https://badge.example.com/#fragment",
    ] {
        let err = validate_badge_url(bad).expect_err(bad);
        let msg = err.to_string();
        assert!(!msg.contains("s3cr3t"), "{err}");
        assert!(!msg.contains("token=x"), "{err}");
    }
    assert_eq!(
        validate_badge_url("https://badge.example.com/").expect("url"),
        "https://badge.example.com"
    );
}

#[test]
fn the_environment_names_the_badge_office_and_a_blank_value_fails_closed() {
    let _lock = ENV_LOCK.lock().expect("env lock");
    let old = std::env::var_os(ENV_BADGE_URL);
    std::env::remove_var(ENV_BADGE_URL);
    assert!(BadgeCheck::from_env().expect("unset").is_none());
    for blank in ["", "  "] {
        std::env::set_var(ENV_BADGE_URL, blank);
        assert!(
            matches!(
                BadgeCheck::from_env().expect_err("blank"),
                BadgeCheckError::InvalidUrl(_)
            ),
            "blank value `{blank}` must fail closed"
        );
    }
    std::env::set_var(ENV_BADGE_URL, "http://127.0.0.1:1");
    assert!(BadgeCheck::from_env().expect("loopback").is_some());
    std::env::set_var(ENV_BADGE_URL, "http://badge.example.com");
    assert!(BadgeCheck::from_env().is_err());
    match old {
        Some(value) => std::env::set_var(ENV_BADGE_URL, value),
        None => std::env::remove_var(ENV_BADGE_URL),
    }
}

#[test]
fn required_without_a_badge_url_fails_closed_and_blank_always_fails_closed() {
    for raw in [None, Some(""), Some("  ")] {
        let err = BadgeCheck::resolve_badge_check(raw, true).expect_err("required");
        assert!(matches!(err, BadgeCheckError::MissingRequired), "{err}");
    }
    assert!(BadgeCheck::resolve_badge_check(None, false)
        .expect("unset optional")
        .is_none());
    for blank in ["", "  "] {
        let err = BadgeCheck::resolve_badge_check(Some(blank), false).expect_err("blank optional");
        assert!(matches!(err, BadgeCheckError::InvalidUrl(_)), "{err}");
    }
    let configured = BadgeCheck::resolve_badge_check(Some("http://127.0.0.1:1"), true)
        .expect("configured")
        .expect("a check");
    assert_eq!(configured.base_url(), "http://127.0.0.1:1");
    assert!(BadgeCheck::resolve_badge_check(Some("http://badge.example.com"), false).is_err());
}

#[test]
fn truthy_spellings_mean_required_and_everything_else_does_not() {
    for raw in ["1", "true", "TRUE", "Yes", " yes "] {
        assert!(truthy(raw), "{raw}");
    }
    for raw in ["0", "false", "no", "", "2", "required"] {
        assert!(!truthy(raw), "{raw}");
    }
}

#[test]
fn the_required_environment_variable_gates_startup_without_breaking_offline_from_env() {
    let _lock = ENV_LOCK.lock().expect("env lock");
    let old_url = std::env::var_os(ENV_BADGE_URL);
    let old_required = std::env::var_os(ENV_BADGE_REQUIRED);
    std::env::remove_var(ENV_BADGE_URL);
    std::env::set_var(ENV_BADGE_REQUIRED, "true");
    let err = BadgeCheck::required_from_env().expect_err("required but unset");
    assert!(matches!(err, BadgeCheckError::MissingRequired), "{err}");
    assert!(BadgeCheck::from_env()
        .expect("from_env stays offline")
        .is_none());
    std::env::set_var(ENV_BADGE_REQUIRED, "false");
    assert!(BadgeCheck::required_from_env()
        .expect("not required")
        .is_none());
    std::env::set_var(ENV_BADGE_REQUIRED, "yes");
    std::env::set_var(ENV_BADGE_URL, "http://127.0.0.1:1");
    assert!(BadgeCheck::required_from_env()
        .expect("configured")
        .is_some());
    match old_required {
        Some(value) => std::env::set_var(ENV_BADGE_REQUIRED, value),
        None => std::env::remove_var(ENV_BADGE_REQUIRED),
    }
    match old_url {
        Some(value) => std::env::set_var(ENV_BADGE_URL, value),
        None => std::env::remove_var(ENV_BADGE_URL),
    }
}

async fn local_board(
    badge: Option<BadgeCheck>,
) -> (
    String,
    String,
    tempfile::TempDir,
    tokio::task::JoinHandle<()>,
) {
    let cache = std::path::PathBuf::from(std::env::var("HOME").expect("HOME"))
        .join(".cache/sage-commons-tests");
    std::fs::create_dir_all(&cache).expect("create test cache");
    let dir = tempfile::tempdir_in(cache).expect("scratch");
    let store = Store::open(&dir.path().join("commons.db")).expect("store");
    let (_, owner) = bootstrap_owner(
        &store,
        Millis(1_700_000_000_000),
        Limits {
            max_claims: 4,
            crew_limit: 8,
        },
    )
    .expect("owner");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let mut app = App::new(store, dir.path().join("tokens"), addr);
    if let Some(badge) = badge {
        app = app.with_badge_check(badge);
    }
    let router = commons_router(Arc::new(app));
    let handle = tokio::spawn(async move { axum::serve(listener, router).await.expect("serve") });
    (format!("http://{addr}"), owner, dir, handle)
}

#[tokio::test]
async fn the_board_without_a_badge_url_keeps_working_offline() {
    let (base, owner, _dir, _handle) = local_board(None).await;
    let response = reqwest::Client::new()
        .get(format!("{base}/api/commons/v1/ops"))
        .bearer_auth(&owner)
        .send()
        .await
        .expect("send");
    assert_eq!(response.status(), 200);
}

#[tokio::test]
async fn a_locally_valid_token_loses_access_when_the_badge_is_suspended() {
    let badge = Router::new().route(
        CHECK_PATH,
        post(|| async { Json(badge_body("suspended", "live")) }),
    );
    let (badge_base, _badge_handle) = serve(badge).await;
    let checker = BadgeCheck::new(&badge_base).expect("badge client");
    let (base, owner, _dir, _handle) = local_board(Some(checker)).await;
    let response = reqwest::Client::new()
        .get(format!("{base}/api/commons/v1/ops"))
        .bearer_auth(&owner)
        .send()
        .await
        .expect("send");
    assert_eq!(response.status(), 403, "a suspended badge must lose access");
    let body: serde_json::Value = response.json().await.expect("json");
    assert_eq!(body["refused"]["code"], "badge_refused", "{body}");
    assert!(
        !body.to_string().contains(&owner),
        "the token leaked: {body}"
    );
}

#[tokio::test]
async fn full_badge_proof_fields_and_web_session_flag_are_parsed() {
    let badge = Router::new().route(
        CHECK_PATH,
        post(|| async {
            Json(json!({
                "ok": true,
                "result": {
                    "badge": {
                        "id": "01945000-0000-7000-8000-000000000001",
                        "handle": "curie",
                        "kind": "worker",
                        "project": "sage",
                        "manager": "01945000-0000-7000-8000-000000000002",
                        "name": "Marie Curie",
                        "note": "Runs builds",
                        "runtime": {"harness": "claude-code", "model": "opus"},
                        "life": "active"
                    },
                    "session": {"id": "s-web", "via": "passkey", "life": "live"},
                    "doors": [
                        {
                            "badge": "01945000-0000-7000-8000-000000000001",
                            "service": "commons",
                            "scope": {"kind": "channel", "slug": "sage"},
                            "right": "post",
                            "max_live": 2
                        }
                    ]
                }
            }))
        }),
    );
    let (base, _handle) = serve(badge).await;
    let proof = BadgeCheck::new(&base)
        .expect("client")
        .check(PRESENTED)
        .await
        .expect("allowed");
    assert_eq!(proof.kind, "worker");
    assert_eq!(proof.project.as_deref(), Some("sage"));
    assert_eq!(
        proof.manager.as_deref(),
        Some("01945000-0000-7000-8000-000000000002")
    );
    assert_eq!(proof.name, "Marie Curie");
    assert_eq!(proof.note, "Runs builds");
    assert_eq!(proof.harness, "claude-code");
    assert_eq!(proof.model.as_deref(), Some("opus"));
    assert!(proof.web_session);
    assert_eq!(proof.doors.len(), 1);
    assert_eq!(proof.doors[0].service, "commons");
    assert_eq!(proof.doors[0].right, "post");
    assert_eq!(proof.doors[0].max_live, Some(2));
}
