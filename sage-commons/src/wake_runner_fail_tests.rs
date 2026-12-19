//! Failure excerpt, credential staging, and executable resolution tests for the wake runner.

use super::tests::{cfg, claim, headless, Home, ENV_LOCK};
use super::Client;
use super::{prepare_profile, run_claude, settle};
use crate::ids::Slug;
use axum::routing::post;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex as StdMutex};

#[tokio::test]
async fn failed_harness_includes_exit_elapsed_and_scrubbed_stderr_and_settle_forwards_detail() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::create_dir_all(dir.path().join("tokens")).expect("tokens");
    std::fs::write(dir.path().join("tokens/tycho"), "top-secret-tok-123\n").expect("tok");

    let script = dir.path().join("claude-126");
    let fake_commons = dir.path().join("commons-bin");
    sage_testkit::write_executable(&script, "#!/bin/sh\necho permission denied >&2\nexit 126\n")
        .expect("script");
    sage_testkit::write_executable(&fake_commons, "#!/bin/sh\nexit 0\n").expect("commons");
    let mut run_cfg = cfg(&script, dir.path());
    run_cfg.commons = fake_commons;
    let why = run_claude(&run_cfg, &headless(dir.path(), None), "tycho", &claim())
        .await
        .expect_err("exit 126");
    assert!(
        why.contains("126") && why.contains("permission denied"),
        "{why}"
    );
    assert!(why.contains("after "), "{why}");

    let leaky = dir.path().join("claude-leak");
    sage_testkit::write_executable(
        &leaky,
        "#!/bin/sh\necho leak top-secret-tok-123 >&2\nexit 1\n",
    )
    .expect("leaky");
    let leaked_err = run_claude(
        &cfg(&leaky, dir.path()),
        &headless(dir.path(), None),
        "tycho",
        &claim(),
    )
    .await
    .expect_err("exit 1");
    assert!(!leaked_err.contains("top-secret-tok-123"), "{leaked_err}");
    assert!(leaked_err.contains("[redacted stderr]"), "{leaked_err}");

    let boundary = dir.path().join("claude-boundary-leak");
    let pad = "a".repeat(250);
    let body = format!("#!/bin/sh\nprintf 'top-secret-tok-123 %s' '{pad}' >&2\nexit 1\n");
    sage_testkit::write_executable(&boundary, &body).expect("boundary");
    let boundary_err = run_claude(
        &cfg(&boundary, dir.path()),
        &headless(dir.path(), None),
        "tycho",
        &claim(),
    )
    .await
    .expect_err("boundary secret");
    assert!(boundary_err.contains("[redacted stderr]"), "{boundary_err}");

    let seen: Arc<StdMutex<Option<Value>>> = Arc::default();
    let sink = Arc::clone(&seen);
    let app = axum::Router::new().route(
        "/api/commons/v1/ops/wake-fail",
        post(move |axum::Json(body): axum::Json<Value>| {
            let sink = Arc::clone(&sink);
            async move {
                *sink.lock().expect("lock") = Some(body);
                axum::Json(json!({"ok": {"state": "retrying"}}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    let out = settle(
        &Client::new(&base, None),
        &cfg(&script, dir.path()),
        "tycho",
        &json!(1),
        &json!(1),
        Err(why.clone()),
    )
    .await;
    assert_eq!(out["result"], "failed");
    assert_eq!(out["ended"], "retrying");
    let posted = seen.lock().expect("lock").clone().expect("wake-fail body");
    assert_eq!(posted["cause"], "run_failed");
    assert_eq!(
        posted["detail"].as_str(),
        Some(why.chars().take(240).collect::<String>().as_str())
    );

    let json_err_script = dir.path().join("claude-exit1-json");
    sage_testkit::write_executable(
        &json_err_script,
        "#!/bin/sh\nprintf '%s' '{\"is_error\":true,\"result\":\"Not logged in\"}'\nexit 1\n",
    )
    .expect("json script");
    let json_why = run_claude(
        &cfg(&json_err_script, dir.path()),
        &headless(dir.path(), None),
        "tycho",
        &claim(),
    )
    .await
    .expect_err("exit 1");
    assert!(
        json_why.contains("exit status: 1") && json_why.contains("Not logged in"),
        "{json_why}"
    );
}

#[test]
fn prepare_profile_none_copies_regular_credentials_only_and_skips_symlinks() {
    let _lock = ENV_LOCK.lock().expect("env lock");
    let _home = Home(std::env::var_os("HOME"));
    let dir = tempfile::tempdir().expect("dir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(home.join(".claude")).expect("dot claude");
    std::fs::write(home.join(".claude/.credentials.json"), "{\"tok\":\"a\"}").expect("creds");
    std::fs::write(home.join(".claude/history.jsonl"), "skip-me").expect("hist");
    std::env::set_var("HOME", &home);
    let s1 = crate::wake_confine::ScratchHome::create().expect("s1");
    assert!(prepare_profile(s1.path(), None).expect("prep").is_none());
    assert_eq!(
        std::fs::read_to_string(s1.path().join(".claude/.credentials.json")).expect("copied"),
        "{\"tok\":\"a\"}"
    );
    assert!(!s1.path().join(".claude/history.jsonl").exists());
    let named = home.join(".claude-profiles/personal");
    std::fs::create_dir_all(&named).expect("named");
    std::fs::write(named.join(".credentials.json"), "{\"tok\":\"p\"}").expect("pcreds");
    std::fs::write(named.join("history.jsonl"), "huge-history").expect("phist");
    let p_slug = Slug::new("personal").expect("slug");
    let p_dir = prepare_profile(s1.path(), Some(&p_slug))
        .expect("prep p")
        .expect("dir");
    assert_eq!(
        std::fs::read_to_string(p_dir.join(".credentials.json")).expect("pcopied"),
        "{\"tok\":\"p\"}"
    );
    assert!(!p_dir.join("history.jsonl").exists());

    let s3 = crate::wake_confine::ScratchHome::create().expect("s3");
    std::fs::write(s3.path().join(".claude"), "not-a-dir").expect("block");
    let err = prepare_profile(s3.path(), None).expect_err("default creds fail");
    assert!(
        err.contains("cannot prepare default wake credentials"),
        "{err}"
    );

    #[cfg(unix)]
    {
        std::fs::remove_file(home.join(".claude/.credentials.json")).expect("rm");
        std::os::unix::fs::symlink(
            home.join(".claude/history.jsonl"),
            home.join(".claude/.credentials.json"),
        )
        .expect("sym");
        let s2 = crate::wake_confine::ScratchHome::create().expect("s2");
        assert!(prepare_profile(s2.path(), None)
            .expect("prep sym")
            .is_none());
        assert!(!s2.path().join(".claude/.credentials.json").exists());
    }
    std::env::remove_var("HOME");
    assert!(prepare_profile(s1.path(), None).expect("no home").is_none());
}
