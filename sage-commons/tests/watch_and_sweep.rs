//! End-to-end integration tests for `commons watch` (CLI SSE streaming) and `task-sweep`
//! (lease sweeper op, SSE broadcast, and periodic background sweeper cancellation).

use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use sage_commons::identity::Limits;
use sage_commons::ids::Millis;
use sage_commons::ops::mint::bootstrap_owner;
use sage_commons::server::{lease_sweeper_loop, router, App};
use sage_commons::store::Store;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as AsyncBufReader};
use tokio::net::{TcpListener, TcpStream};

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_commons");

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn wait(mut self) -> std::process::ExitStatus {
        let mut child = self.0.take().expect("child present");
        child.wait().expect("wait child")
    }

    fn wait_within(mut self, timeout: Duration) -> (std::process::ExitStatus, Duration) {
        let started = std::time::Instant::now();
        loop {
            let child = self.0.as_mut().expect("child present");
            if let Some(status) = child.try_wait().expect("try_wait child") {
                let elapsed = started.elapsed();
                self.0 = None;
                return (status, elapsed);
            }
            assert!(
                started.elapsed() < timeout,
                "process did not exit within {timeout:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

fn run_ok(home: &Path, data: &Path, url: &str, args: &[&str]) -> Value {
    let out = common::commons_cmd(BIN)
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env("COMMONS_URL", url)
        .env("COMMONS_HOME", data)
        .output()
        .expect("run commons");
    assert!(
        out.status.success(),
        "commons {args:?} failed ({:?}): {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("json output")
}

fn start_live_server() -> (tempfile::TempDir, PathBuf, PathBuf, String, ChildGuard) {
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).expect("home");
    let init = common::commons_cmd(BIN)
        .args(["init", "--max-claims", "4", "--crew-limit", "8"])
        .env("HOME", &home)
        .output()
        .expect("init");
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let mut serve_cmd = common::commons_cmd(BIN);
    serve_cmd
        .args(["serve", "--addr", "127.0.0.1:0"])
        .env("HOME", &home);
    let (child, port) = common::spawn_serve(&mut serve_cmd);
    let server = ChildGuard::new(child);
    let url = format!("http://127.0.0.1:{port}");
    let data = home.join(".sage").join("commons");

    run_ok(
        &home,
        &data,
        &url,
        &[
            "--as",
            "nelson",
            "identity-issue",
            "--kind",
            "chief",
            "--harness",
            "sage",
            "--max-claims",
            "0",
            "--crew-limit",
            "10",
        ],
    );
    run_ok(
        &home,
        &data,
        &url,
        &[
            "--as",
            "sage",
            "channel-create",
            "--id",
            "sage",
            "--title",
            "Sage",
            "--project",
            "sage",
        ],
    );
    run_ok(
        &home,
        &data,
        &url,
        &[
            "--as",
            "sage",
            "channel-create",
            "--id",
            "other",
            "--title",
            "Other",
            "--project",
            "other",
        ],
    );
    (root, home, data, url, server)
}

#[test]
fn commons_watch_filters_events_outputs_ndjson_and_exits_cleanly_on_sigint() {
    let (_root, home, data, url, _server) = start_live_server();

    let t1 = run_ok(
        &home,
        &data,
        &url,
        &[
            "--as",
            "sage",
            "start-thread",
            "--channel",
            "sage",
            "--title",
            "Target",
        ],
    )["thread"]
        .as_str()
        .expect("t1")
        .to_owned();
    let t2 = run_ok(
        &home,
        &data,
        &url,
        &[
            "--as",
            "sage",
            "start-thread",
            "--channel",
            "sage",
            "--title",
            "Sibling",
        ],
    )["thread"]
        .as_str()
        .expect("t2")
        .to_owned();
    let t3 = run_ok(
        &home,
        &data,
        &url,
        &[
            "--as",
            "sage",
            "start-thread",
            "--channel",
            "other",
            "--title",
            "OtherChannel",
        ],
    )["thread"]
        .as_str()
        .expect("t3")
        .to_owned();

    let mut watch_guard = ChildGuard::new(
        common::commons_cmd(BIN)
            .args([
                "--as",
                "sage",
                "watch",
                "--channel",
                "sage",
                "--thread",
                &t1,
                "--json",
            ])
            .current_dir(&home)
            .env("HOME", &home)
            .env("COMMONS_URL", &url)
            .env("COMMONS_HOME", &data)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn watch"),
    );

    let watch_ref = watch_guard.0.as_mut().expect("watch child");
    let stderr = watch_ref.stderr.take().expect("stderr");
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if line.contains("watching events") {
                let _ = ready_tx.send(());
                break;
            }
        }
    });
    ready_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("watch ready on stderr");

    // Post in an unrelated channel and an unrelated thread; both must be filtered out.
    run_ok(
        &home,
        &data,
        &url,
        &[
            "--as",
            "sage",
            "post",
            "--thread",
            &t3,
            "--body",
            "ignore other ch",
        ],
    );
    run_ok(
        &home,
        &data,
        &url,
        &[
            "--as",
            "sage",
            "post",
            "--thread",
            &t2,
            "--body",
            "ignore other th",
        ],
    );
    // Post in the watched channel & thread; this one must arrive on stdout as NDJSON.
    run_ok(
        &home,
        &data,
        &url,
        &[
            "--as",
            "sage",
            "post",
            "--thread",
            &t1,
            "--body",
            "hello watch",
        ],
    );

    let stdout = watch_guard
        .0
        .as_mut()
        .expect("watch child")
        .stdout
        .take()
        .expect("stdout");
    let (ev_tx, ev_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Some(line) = BufReader::new(stdout).lines().map_while(Result::ok).next() {
            let _ = ev_tx.send(line);
        }
    });
    let line = ev_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("received filtered SSE line");
    let parsed: Value = serde_json::from_str(&line).expect("valid ndjson line");
    assert_eq!(parsed["kind"], "message");
    assert_eq!(parsed["op"], "post");
    assert_eq!(parsed["channel"], "sage");
    assert_eq!(parsed["thread"], t1);

    let pid = watch_guard
        .0
        .as_ref()
        .expect("watch child")
        .id()
        .to_string();
    let kill_status = Command::new("kill")
        .args(["-INT", &pid])
        .status()
        .expect("send SIGINT");
    assert!(kill_status.success());

    let status = watch_guard.wait();
    assert_eq!(status.code(), Some(0), "watch exits 0 on SIGINT");
}

#[tokio::test]
async fn commons_watch_fails_closed_on_401_without_retry_and_never_leaks_secret() {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_route = Arc::clone(&hits);
    let app = Router::new().route(
        "/api/commons/v1/events",
        get(move || {
            let c = Arc::clone(&hits_route);
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({
                        "refused": {
                            "code": "unauthenticated",
                            "status": 401,
                            "cause": "that token is not recognized",
                            "fix": "pass a valid COMMONS_TOKEN"
                        }
                    })),
                )
                    .into_response()
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let secret = "secret-bearer-token-do-not-leak";
    let url = format!("http://{addr}");
    let dir_path = dir.path().to_path_buf();
    let out = tokio::task::spawn_blocking(move || {
        common::commons_cmd(BIN)
            .args([
                "--url",
                &url,
                "--data-dir",
                dir_path.to_str().expect("utf8"),
                "--token",
                secret,
                "watch",
            ])
            .output()
            .expect("run watch")
    })
    .await
    .expect("join");

    assert_eq!(out.status.code(), Some(1));
    assert_eq!(hits.load(Ordering::SeqCst), 1, "must not retry on 401");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stdout.is_empty(), "unexpected stdout: {stdout}");
    assert!(stderr.contains("unauthenticated"), "{stderr}");
    assert!(stderr.contains("fix:"), "{stderr}");
    assert!(!stdout.contains(secret), "secret leaked to stdout");
    assert!(!stderr.contains(secret), "secret leaked to stderr");

    srv.abort();
}

#[tokio::test]
async fn commons_watch_exits_0_on_clean_eof_and_2_on_unreachable_server() {
    let app = Router::new().route(
        "/api/commons/v1/events",
        get(|| async {
            (
                StatusCode::OK,
                [("content-type", "text/event-stream")],
                ": ping\n\nevent: message\ndata: {\"kind\":\"message\",\"op\":\"post\",\"channel\":\"sage\",\"thread\":\"t-1\",\"seq\":4,\"at\":1700000000000}\n\n",
            )
                .into_response()
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let dir_path = dir.path().to_path_buf();
    let url = format!("http://{addr}");
    let ok_out = tokio::task::spawn_blocking(move || {
        common::commons_cmd(BIN)
            .args([
                "--url",
                &url,
                "--data-dir",
                dir_path.to_str().expect("utf8"),
                "watch",
            ])
            .output()
            .expect("run watch eof")
    })
    .await
    .expect("join");
    assert_eq!(ok_out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&ok_out.stdout);
    assert!(stdout.contains("message post #sage t-1 seq=4"), "{stdout}");
    srv.abort();

    let dir_path2 = dir.path().to_path_buf();
    let err_out = tokio::task::spawn_blocking(move || {
        common::commons_cmd(BIN)
            .args([
                "--url",
                "http://127.0.0.1:1",
                "--data-dir",
                dir_path2.to_str().expect("utf8"),
                "watch",
            ])
            .output()
            .expect("run watch unreachable")
    })
    .await
    .expect("join");
    assert_eq!(err_out.status.code(), Some(2));
}

#[tokio::test]
async fn task_sweep_and_background_sweeper_broadcast_sse_events_and_cancel_cleanly() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let store = Store::open(&dir.path().join("commons.db")).expect("store");
    let t0 = 1_700_000_000_000_i64;
    let clock_ms = Arc::new(AtomicI64::new(t0));
    let (_, owner_tok) = bootstrap_owner(
        &store,
        Millis(t0),
        Limits {
            max_claims: 4,
            crew_limit: 4,
        },
    )
    .expect("owner");

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let clock_clone = Arc::clone(&clock_ms);
    let app = Arc::new(
        App::new(store, dir.path().join("tokens"), addr)
            .with_clock(Arc::new(move || Millis(clock_clone.load(Ordering::SeqCst)))),
    );
    let app_srv = Arc::clone(&app);
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, router(app_srv)).await;
    });

    let base = format!("http://{addr}");
    let http = reqwest::Client::new();
    let call_op = |name: &str, body: Value, key: &str| {
        let http = http.clone();
        let base = base.clone();
        let tok = owner_tok.clone();
        let name = name.to_owned();
        let key = key.to_owned();
        async move {
            let resp = http
                .post(format!("{base}/api/commons/v1/ops/{name}"))
                .bearer_auth(&tok)
                .header("Idempotency-Key", &key)
                .json(&body)
                .send()
                .await
                .expect("send op");
            assert_eq!(resp.status(), 200);
            resp.json::<Value>().await.expect("json")
        }
    };

    call_op(
        "channel-create",
        json!({"id": "sage", "title": "Sage", "project": "sage"}),
        "k1",
    )
    .await;
    let task1 = call_op(
        "create-task",
        json!({"channel": "sage", "title": "Sweep via op"}),
        "k2",
    )
    .await["ok"]["thread"]
        .as_str()
        .expect("t1")
        .to_owned();
    let task2 = call_op(
        "create-task",
        json!({"channel": "sage", "title": "Sweep via loop"}),
        "k3",
    )
    .await["ok"]["thread"]
        .as_str()
        .expect("t2")
        .to_owned();

    // Connect SSE subscriber before sweeping.
    let mut tcp = TcpStream::connect(addr).await.expect("tcp");
    let req = format!(
        "GET /api/commons/v1/events HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {owner_tok}\r\n\r\n"
    );
    tcp.write_all(req.as_bytes()).await.expect("write");
    let mut reader = AsyncBufReader::new(tcp);
    let mut line = String::new();
    loop {
        line.clear();
        reader.read_line(&mut line).await.expect("read");
        if line.contains("event: ready") {
            break;
        }
    }

    // 1. Claim task1 for 60s, advance clock by 61s, sweep via HTTP op.
    call_op("claim", json!({"thread": task1, "lease_secs": 60}), "k4").await;
    clock_ms.store(t0 + 61_000, Ordering::SeqCst);
    let sweep_res = call_op("task-sweep", json!({}), "k5").await;
    assert_eq!(sweep_res["ok"]["count"], 1);
    assert_eq!(sweep_res["ok"]["swept"][0]["thread"], task1);

    let mut saw_op_sweep = false;
    for _ in 0..20 {
        line.clear();
        tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut line))
            .await
            .expect("timeout")
            .expect("read");
        if line.contains("\"op\":\"task-sweep\"") && line.contains(&task1) {
            saw_op_sweep = true;
            break;
        }
    }
    assert!(saw_op_sweep, "expected task-sweep SSE broadcast");

    // 2. Claim task2 for 60s, advance clock, start periodic sweeper loop, wait for SSE broadcast, then stop cleanly.
    call_op("claim", json!({"thread": task2, "lease_secs": 60}), "k6").await;
    clock_ms.store(t0 + 122_000, Ordering::SeqCst);
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let sweeper = tokio::spawn(lease_sweeper_loop(
        Arc::clone(&app),
        Duration::from_millis(20),
        stop_rx,
    ));

    let mut saw_bg_sweep = false;
    for _ in 0..20 {
        line.clear();
        tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut line))
            .await
            .expect("timeout")
            .expect("read");
        if line.contains("\"op\":\"task-sweep\"") && line.contains(&task2) {
            saw_bg_sweep = true;
            break;
        }
    }
    assert!(saw_bg_sweep, "expected background sweeper SSE broadcast");

    let _ = stop_tx.send(true);
    tokio::time::timeout(Duration::from_secs(2), sweeper)
        .await
        .expect("sweeper cancelled promptly")
        .expect("sweeper task joined");

    srv.abort();
}

#[test]
fn commons_serve_exits_promptly_on_sigterm_with_active_watch_sse_stream() {
    let (_root, home, data, url, server) = start_live_server();

    let mut watch_guard = ChildGuard::new(
        common::commons_cmd(BIN)
            .args(["--as", "sage", "watch", "--json", "--channel", "sage"])
            .current_dir(&home)
            .env("HOME", &home)
            .env("COMMONS_URL", &url)
            .env("COMMONS_HOME", &data)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn watch"),
    );

    let stderr = watch_guard
        .0
        .as_mut()
        .expect("watch child")
        .stderr
        .take()
        .expect("stderr");
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if line.contains("watching events") {
                let _ = ready_tx.send(());
                break;
            }
        }
    });
    ready_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("watch ready on stderr");

    let serve_pid = server.0.as_ref().expect("serve child").id().to_string();
    let kill_status = Command::new("kill")
        .args(["-TERM", &serve_pid])
        .status()
        .expect("send SIGTERM to commons serve");
    assert!(kill_status.success());

    let (serve_status, serve_elapsed) = server.wait_within(Duration::from_secs(2));
    eprintln!(
        "commons serve exited with {:?} in {:.1}ms",
        serve_status.code(),
        serve_elapsed.as_secs_f64() * 1000.0
    );
    assert_eq!(
        serve_status.code(),
        Some(0),
        "commons serve exits 0 on SIGTERM (took {serve_elapsed:?})"
    );

    let (watch_status, watch_elapsed) = watch_guard.wait_within(Duration::from_secs(2));
    eprintln!(
        "commons watch exited with {:?} in {:.1}ms",
        watch_status.code(),
        watch_elapsed.as_secs_f64() * 1000.0
    );
    assert_eq!(
        watch_status.code(),
        Some(0),
        "commons watch exits 0 on SSE EOF (took {watch_elapsed:?})"
    );
}
