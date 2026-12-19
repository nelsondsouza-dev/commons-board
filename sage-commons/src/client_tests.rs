use super::*;
use crate::cli::{badge_required_from_env, client_for_cli, credential_for, Cli};
use crate::doctor;
use crate::doctor_mentions;
use crate::identity::Limits;
use crate::ids::Millis;
use crate::ops::mint::bootstrap_owner;
use crate::server::{router, App};
use crate::store::Store;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::Parser;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn scratch_dir() -> tempfile::TempDir {
    let base = std::env::current_exe()
        .expect("exe")
        .ancestors()
        .nth(3)
        .expect("target")
        .join("sage-commons-scratch");
    std::fs::create_dir_all(&base).expect("scratch");
    tempfile::tempdir_in(base).expect("tempdir")
}

#[test]
fn collects_badge_fingerprint_schema_fields() {
    let env = |k: &str| match k {
        "CLAUDE_SESSION_ID" => Some("claude-sess-42".to_owned()),
        "HOSTNAME" => Some("devbox".to_owned()),
        "SAGE_PROCESS_START" => Some("998877".to_owned()),
        _ => None,
    };
    let fp = collect_fingerprint(&env, Path::new("/repo/sage"));
    let json = serde_json::to_value(&fp).expect("serialize");
    assert_eq!(json["harness"], "claude-code");
    assert_eq!(json["harness_session"], "claude-sess-42");
    assert_eq!(json["host"], "devbox");
    assert_eq!(json["cwd"], "/repo/sage");
    assert_eq!(json["pid"], std::process::id());
    assert_eq!(json["process_start"], "998877");
}

#[test]
fn handle_to_session_filename_maps_nelson_to_owner_and_rejects_traversal() {
    assert_eq!(
        badge_session_filename("nelson").expect("nelson"),
        "owner.session"
    );
    assert_eq!(
        badge_session_filename("brunel").expect("brunel"),
        "brunel.session"
    );
    assert_eq!(
        badge_session_filename("sage").expect("sage"),
        "sage.session"
    );
    assert_eq!(
        badge_session_filename("agent-1_a").expect("agent-1_a"),
        "agent-1_a.session"
    );

    let too_long = "a".repeat(33);
    for bad in [
        "",
        ".",
        "..",
        "../x",
        "a/b",
        "a\\b",
        "nelson\0x",
        "-lead",
        "Upper",
        "has space",
        &too_long,
    ] {
        let err = badge_session_filename(bad).expect_err(bad);
        assert!(err.contains("invalid handle"), "{bad}: {err}");
    }
}

#[test]
fn badge_sessions_dir_respects_env_sibling_and_isolated_data_dir() {
    let custom_badge = |k: &str| (k == "SAGE_BADGE_HOME").then(|| "/srv/badge".to_owned());
    assert_eq!(
        badge_sessions_dir(Path::new("/srv/anything"), true, &custom_badge),
        PathBuf::from("/srv/badge/sessions")
    );

    let sage_home = |k: &str| (k == "SAGE_HOME").then(|| "/srv/sage".to_owned());
    assert_eq!(
        badge_sessions_dir(Path::new("/srv/other"), false, &sage_home),
        PathBuf::from("/srv/sage/badge/sessions")
    );
    assert_eq!(
        badge_sessions_dir(Path::new("/srv/scratch"), true, &sage_home),
        PathBuf::from("/srv/scratch/badge/sessions")
    );

    let no_env = |_: &str| None;
    assert_eq!(
        badge_sessions_dir(Path::new("/home/u/.sage/commons"), false, &no_env),
        PathBuf::from("/home/u/.sage/badge/sessions")
    );
    assert_eq!(
        badge_sessions_dir(Path::new("/srv/isolated"), true, &no_env),
        PathBuf::from("/srv/isolated/badge/sessions")
    );
}

#[test]
fn resolve_handle_credential_prefers_session_over_token_and_redacts_debug() {
    let dir = scratch_dir();
    let sessions = dir.path().join("badge/sessions");
    let tokens = dir.path().join("commons/tokens");
    std::fs::create_dir_all(&sessions).expect("sessions");
    std::fs::create_dir_all(&tokens).expect("tokens");

    std::fs::write(sessions.join("owner.session"), "  sess-nelson-99\n").expect("owner session");
    std::fs::write(tokens.join("nelson"), "tok-nelson-11\n").expect("owner token");

    let sub = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(std::io::sink)
        .finish();
    let _trace_guard = tracing::subscriber::set_default(sub);

    let nelson = resolve_handle_credential(&sessions, &tokens, "nelson").expect("nelson");
    assert_eq!(nelson.kind, CredentialKind::BadgeSession);
    assert_eq!(nelson.secret, "sess-nelson-99");
    assert_eq!(nelson.path, Some(sessions.join("owner.session")));
    let debug = format!("{nelson:?}");
    assert!(!debug.contains("sess-nelson-99"), "{debug}");
    assert!(debug.contains("<redacted>"), "{debug}");

    std::fs::write(sessions.join("brunel.session"), "  \n").expect("empty session");
    std::fs::write(tokens.join("brunel"), "tok-brunel-22\n").expect("brunel token");
    let brunel = resolve_handle_credential(&sessions, &tokens, "brunel").expect("brunel");
    assert_eq!(brunel.kind, CredentialKind::Token);
    assert_eq!(brunel.secret, "tok-brunel-22");
    assert_eq!(brunel.path, Some(tokens.join("brunel")));

    std::fs::write(tokens.join("curie"), "   \n").expect("empty token");
    let empty_tok = resolve_handle_credential(&sessions, &tokens, "curie").expect_err("empty tok");
    assert!(empty_tok.contains("empty"), "{empty_tok}");

    let missing = resolve_handle_credential(&sessions, &tokens, "noether").expect_err("missing");
    assert!(missing.contains("tokens/noether"), "{missing}");
    assert!(resolve_handle_credential(&sessions, &tokens, "../evil").is_err());
}

#[tokio::test]
async fn client_never_retries_on_401_or_403() {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_get = Arc::clone(&hits);
    let hits_post = Arc::clone(&hits);
    let app = Router::new()
        .route(
            "/api/commons/v1/ops",
            get(move || {
                let c = Arc::clone(&hits_get);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({
                            "refused": {
                                "code": "unauthenticated",
                                "status": 401,
                                "cause": "bad credential",
                                "fix": "sign in"
                            }
                        })),
                    )
                }
            }),
        )
        .route(
            "/api/commons/v1/ops/{name}",
            post(move || {
                let c = Arc::clone(&hits_post);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::FORBIDDEN,
                        Json(json!({
                            "refused": {
                                "code": "badge_refused",
                                "status": 403,
                                "cause": "revoked",
                                "fix": "rejoin"
                            }
                        })),
                    )
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    let base = format!("http://{addr}");

    let client = Client::from_credential(
        &base,
        Some(ResolvedCredential {
            secret: "sess-secret".to_owned(),
            kind: CredentialKind::BadgeSession,
            path: None,
        }),
    );
    assert_eq!(client.credential_kind(), Some(CredentialKind::BadgeSession));

    let err1 = client.list_ops().await.expect_err("401");
    assert!(matches!(err1, ClientError::Refused(r) if r.code == "unauthenticated"));
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    let op = Op::from_parts("channel-list", json!({})).expect("op");
    let err2 = client
        .call(&op, &CommandId::new("c-no-retry").expect("id"))
        .await
        .expect_err("403");
    assert!(matches!(err2, ClientError::Refused(r) if r.code == "badge_refused"));
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn client_events_never_retries_on_401_or_403_and_streams_frames() {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_sse = Arc::clone(&hits);
    let app = Router::new().route(
        "/api/commons/v1/events",
        get(move |headers: axum::http::HeaderMap| {
            let c = Arc::clone(&hits_sse);
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst) + 1;
                assert!(headers.get("x-badge-fingerprint").is_some());
                if n == 1 {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({
                            "refused": {
                                "code": "unauthenticated",
                                "status": 401,
                                "cause": "bad credential",
                                "fix": "sign in"
                            }
                        })),
                    )
                        .into_response()
                } else {
                    (
                        StatusCode::FORBIDDEN,
                        Json(json!({
                            "refused": {
                                "code": "badge_refused",
                                "status": 403,
                                "cause": "revoked",
                                "fix": "rejoin"
                            }
                        })),
                    )
                        .into_response()
                }
            }
        }),
    );
    use axum::response::IntoResponse;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    let base = format!("http://{addr}");

    let client = Client::from_credential(
        &base,
        Some(ResolvedCredential {
            secret: "super-secret-bearer".to_owned(),
            kind: CredentialKind::BadgeSession,
            path: None,
        }),
    );

    let err1 = match client.events().await {
        Err(e) => e,
        Ok(_) => panic!("expected 401 refusal"),
    };
    assert!(matches!(&err1, ClientError::Refused(r) if r.code == "unauthenticated"));
    assert!(!err1.to_string().contains("super-secret-bearer"));
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    let err2 = match client.events().await {
        Err(e) => e,
        Ok(_) => panic!("expected 403 refusal"),
    };
    assert!(matches!(&err2, ClientError::Refused(r) if r.code == "badge_refused"));
    assert!(!err2.to_string().contains("super-secret-bearer"));
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[test]
fn cli_credential_precedence_and_badge_required_env() {
    let _lock = ENV_LOCK.lock().expect("env lock");
    let old_req = std::env::var_os(crate::badge_check::ENV_BADGE_REQUIRED);
    let old_badge_home = std::env::var_os("SAGE_BADGE_HOME");
    let old_commons_token = std::env::var_os("COMMONS_TOKEN");
    std::env::remove_var("SAGE_BADGE_HOME");
    std::env::remove_var("COMMONS_TOKEN");

    std::env::set_var(crate::badge_check::ENV_BADGE_REQUIRED, "1");
    assert!(badge_required_from_env());
    std::env::set_var(crate::badge_check::ENV_BADGE_REQUIRED, "0");
    assert!(!badge_required_from_env());

    let dir = scratch_dir();
    let commons_dir = dir.path().join(".sage/commons");
    let sessions_dir = dir.path().join(".sage/badge/sessions");
    std::fs::create_dir_all(commons_dir.join("tokens")).expect("tokens");
    std::fs::create_dir_all(&sessions_dir).expect("sessions");
    std::fs::write(sessions_dir.join("owner.session"), "sess-owner\n").expect("sess");
    std::fs::write(commons_dir.join("tokens/nelson"), "tok-owner\n").expect("tok");
    let explicit_sess = dir.path().join("explicit.session");
    std::fs::write(&explicit_sess, "sess-explicit\n").expect("explicit");

    // --as beats ambient COMMONS_TOKEN (and --session-file).
    std::env::set_var("COMMONS_TOKEN", "ambient-tok");
    let c_as_beats_env = Cli::try_parse_from([
        "commons",
        "--data-dir",
        commons_dir.to_str().expect("utf8"),
        "--as",
        "nelson",
        "channel-list",
    ])
    .expect("parse");
    let r_as = credential_for(&c_as_beats_env, &commons_dir)
        .expect("cred")
        .expect("some");
    assert_eq!(
        (r_as.kind, r_as.secret.as_str()),
        (CredentialKind::BadgeSession, "sess-owner")
    );
    let built = client_for_cli(&c_as_beats_env, &commons_dir).expect("client");
    assert_eq!(built.credential_kind(), Some(CredentialKind::BadgeSession));
    std::env::remove_var("COMMONS_TOKEN");

    let c_sess_file = Cli::try_parse_from([
        "commons",
        "--data-dir",
        commons_dir.to_str().expect("utf8"),
        "--session-file",
        explicit_sess.to_str().expect("utf8"),
        "channel-list",
    ])
    .expect("parse");
    let r_sf = credential_for(&c_sess_file, &commons_dir)
        .expect("cred")
        .expect("some");
    assert_eq!(
        (r_sf.kind, r_sf.secret.as_str()),
        (CredentialKind::BadgeSession, "sess-explicit")
    );

    let c_tok = Cli::try_parse_from([
        "commons",
        "--data-dir",
        commons_dir.to_str().expect("utf8"),
        "--token",
        "override-tok",
        "channel-list",
    ])
    .expect("parse");
    let r_tok = credential_for(&c_tok, &commons_dir)
        .expect("cred")
        .expect("some");
    assert_eq!(
        (r_tok.kind, r_tok.secret.as_str()),
        (CredentialKind::Token, "override-tok")
    );

    match old_req {
        Some(v) => std::env::set_var(crate::badge_check::ENV_BADGE_REQUIRED, v),
        None => std::env::remove_var(crate::badge_check::ENV_BADGE_REQUIRED),
    }
    match old_badge_home {
        Some(v) => std::env::set_var("SAGE_BADGE_HOME", v),
        None => std::env::remove_var("SAGE_BADGE_HOME"),
    }
    match old_commons_token {
        Some(v) => std::env::set_var("COMMONS_TOKEN", v),
        None => std::env::remove_var("COMMONS_TOKEN"),
    }
}

#[tokio::test]
async fn doctor_and_mentions_resolve_badge_session_and_show_kind() {
    let dir = scratch_dir();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).expect("git");
    let commons_dir = dir.path().join(".sage/commons");
    let sessions_dir = dir.path().join(".sage/badge/sessions");
    std::fs::create_dir_all(commons_dir.join("tokens")).expect("tokens");
    std::fs::create_dir_all(&sessions_dir).expect("sessions");

    let store = Store::open(&commons_dir.join("commons.db")).expect("store");
    let (owner, owner_tok) = bootstrap_owner(
        &store,
        Millis(1_700_000_000_000),
        Limits {
            max_claims: 2,
            crew_limit: 2,
        },
    )
    .expect("owner");
    crate::server::write_token(
        &commons_dir.join("tokens"),
        owner.handle.as_str(),
        &owner_tok,
    )
    .expect("token");
    std::fs::write(sessions_dir.join("owner.session"), "badge-owner-sess\n").expect("session");

    let badge_app = Router::new().route(
        "/api/badge/v1/ops/check",
        post(move || {
            let oid = owner.id.to_string();
            async move {
                Json(json!({
                    "ok": true,
                    "result": {
                        "badge": {"id": oid, "handle": "nelson", "kind": "owner", "name": "Nelson", "note": "owner", "runtime": {"harness": "claude-code"}, "life": "active"},
                        "session": {"id": "sess-1", "via": "launcher", "life": "live"},
                        "doors": []
                    }
                }))
            }
        }),
    );
    let badge_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind badge");
    let badge_url = format!("http://{}", badge_listener.local_addr().expect("addr"));
    tokio::spawn(async move {
        axum::serve(badge_listener, badge_app)
            .await
            .expect("serve badge")
    });

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind board");
    let addr = listener.local_addr().expect("addr");
    let app = Arc::new(
        App::new(store, commons_dir.join("tokens"), addr)
            .with_badge_check(crate::badge_check::BadgeCheck::new(&badge_url).expect("badge")),
    );
    tokio::spawn(async move { axum::serve(listener, router(app)).await.expect("serve") });
    let url = format!("http://{addr}");

    std::fs::write(
        repo.join(".mcp.json"),
        serde_json::to_string(&json!({
            "mcpServers": {
                "commons": {
                    "command": "commons",
                    "args": ["--url", url, "--as", "nelson", "mcp"]
                }
            }
        }))
        .expect("json"),
    )
    .expect("mcp json");

    let input = doctor::Input {
        start: repo.clone(),
        data_dir: None,
        home: Some(dir.path().to_path_buf()),
        url: Some(url.clone()),
        handle: None,
        token: None,
        timeout: Duration::from_secs(2),
    };
    let report = doctor::run(&input).await;
    let id_report = report.identity.as_ref().expect("identity");
    assert_eq!(id_report.status, "accepted");
    assert!(id_report.token_file.ends_with("owner.session"));
    let text = doctor::render_text(&report);
    assert!(
        text.contains("accepted") && text.contains("badge_session"),
        "{text}"
    );
    assert!(!text.contains("badge-owner-sess"), "{text}");

    assert!(doctor_mentions::mentions_hook(&input, "UserPromptSubmit")
        .await
        .is_none());

    std::fs::remove_file(sessions_dir.join("owner.session")).expect("remove session");
    let tok_report = doctor::run(&input).await;
    let tok_text = doctor::render_text(&tok_report);
    assert!(
        tok_text.contains("accepted") && tok_text.contains("credential  token"),
        "{tok_text}"
    );
    assert!(!tok_text.contains(&owner_tok), "{tok_text}");
}
