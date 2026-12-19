//! `commons wake-tick` edges, through the real binary: the chief's chat lane is never woken by a
//! tick, an identity whose token file is gone is reported and left waiting, and a reply the board
//! refuses, or the runner holds back as a secret, ends the wake at once and is not posted. The fake loopback model is the only stand-in: the
//! harness under test is the HTTP path to it.

use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::Arc;

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_commons");

/// The service under test: stopped when the test ends, so no server outlives it.
struct Service(Child);

impl Drop for Service {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

struct Cli {
    url: String,
    dir: PathBuf,
}

impl Cli {
    fn ok(&self, who: &str, args: &[&str]) -> Value {
        let out = common::commons_cmd(BIN)
            .args(["--url", &self.url, "--data-dir"])
            .arg(&self.dir)
            .args(["--as", who])
            .args(args)
            .output()
            .expect("run commons");
        assert_eq!(
            out.status.code(),
            Some(0),
            "commons {args:?} as {who} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).expect("json")
    }
}

/// The served world: the real binary on a test port and data dir, an owner, the chief `@sage` and
/// the project channel `sage`.
async fn start() -> (Cli, Service, tempfile::TempDir) {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let mut cli = Cli {
        // `init` is offline; the real URL is set once the service has bound its port.
        url: String::from("http://127.0.0.1:0"),
        dir: dir.path().to_path_buf(),
    };
    let (code, _, err) = cli.as_command(None, &["init", "--max-claims", "4", "--crew-limit", "8"]);
    assert_eq!(code, 0, "{err}");
    let (child, port) = common::spawn_serve(
        Command::new(BIN)
            .args(["serve", "--addr", "127.0.0.1:0", "--data-dir"])
            .arg(dir.path()),
    );
    let server = Service(child);
    cli.url = format!("http://127.0.0.1:{port}");
    cli.ok(
        "nelson",
        &[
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
    cli.ok(
        "sage",
        &[
            "channel-create",
            "--id",
            "sage",
            "--title",
            "Sage",
            "--project",
            "sage",
        ],
    );
    (cli, server, dir)
}

impl Cli {
    fn as_command(&self, who: Option<&str>, args: &[&str]) -> (i32, String, String) {
        let mut cmd = common::commons_cmd(BIN);
        cmd.args(["--url", &self.url, "--data-dir"]).arg(&self.dir);
        if let Some(who) = who {
            cmd.args(["--as", who]);
        }
        let out = cmd.args(args).output().expect("run commons");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
}

/// A manager of project `sage`, issued by the chief.
fn manager(cli: &Cli) -> String {
    cli.ok(
        "sage",
        &[
            "identity-issue",
            "--kind",
            "manager",
            "--project",
            "sage",
            "--harness",
            "bob",
            "--max-claims",
            "1",
            "--crew-limit",
            "3",
        ],
    )["identity"]["handle"]
        .as_str()
        .expect("handle")
        .to_owned()
}

/// A loopback model server that always answers with the given content.
async fn model(content: Arc<str>) -> String {
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let content = Arc::clone(&content);
            async move {
                axum::Json(
                    json!({"choices": [{"message": {"role": "assistant", "content": content}}]}),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind model");
    let url = format!("http://{}/v1", listener.local_addr().expect("addr"));
    tokio::spawn(async move { axum::serve(listener, app).await.expect("model") });
    url
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tick_skips_the_chiefs_chat_lane_and_leaves_its_mention_waiting() {
    let (cli, _server, _root) = start().await;
    // the chief's own target is its chat lane: on, with no repository
    cli.ok(
        "nelson",
        &["identity-set-wake", "--handle", "sage", "--wake", "on"],
    );
    let manager = manager(&cli);
    cli.ok(
        &manager,
        &[
            "start-thread",
            "--channel",
            "sage",
            "--title",
            "a question",
            "--body",
            "@sage which branch should I use?",
        ],
    );
    let tick = cli.ok("sage", &["wake-tick"]);
    assert_eq!(
        tick["wakes"],
        json!([]),
        "the lane is not a tick's wake: {tick}"
    );
    let list = cli.ok("sage", &["wake-list"]);
    assert_eq!(
        list["targets"][0]["waiting"],
        json!(1),
        "the mention still waits for the lane: {list}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wake_whose_token_file_is_missing_is_reported_and_leaves_the_mention_waiting() {
    let (cli, _server, _root) = start().await;
    let url = model(Arc::from("answered")).await;
    let handle = manager(&cli);
    cli.ok(
        "sage",
        &[
            "identity-set-wake",
            "--handle",
            &handle,
            "--wake",
            "on",
            "--harness",
            "local",
            "--model",
            "qwen3-8b",
            "--endpoint",
            &url,
        ],
    );
    cli.ok(
        "sage",
        &[
            "start-thread",
            "--channel",
            "sage",
            "--title",
            "one",
            "--body",
            &format!("@{handle} look at this"),
        ],
    );
    std::fs::remove_file(cli.dir.join("tokens").join(&handle)).expect("remove the token");
    let tick = cli.ok("sage", &["wake-tick"]);
    assert_eq!(
        tick["wakes"][0],
        json!({"handle": handle, "result": "failed", "error": "the identity's token file is missing"}),
        "{tick}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_the_board_refuses_is_reported_as_refused() {
    let (cli, _server, _root) = start().await;
    // 20 000 bytes of reply: over the board's body limit, so `wake-reply` refuses it
    let url = model(Arc::from("x".repeat(20_000))).await;
    let handle = manager(&cli);
    cli.ok(
        "sage",
        &[
            "identity-set-wake",
            "--handle",
            &handle,
            "--wake",
            "on",
            "--harness",
            "local",
            "--model",
            "qwen3-8b",
            "--endpoint",
            &url,
        ],
    );
    let thread = cli.ok(
        "sage",
        &[
            "start-thread",
            "--channel",
            "sage",
            "--title",
            "one",
            "--body",
            &format!("@{handle} look at this"),
        ],
    );
    let tick = cli.ok("sage", &["wake-tick"]);
    let wake = &tick["wakes"][0];
    assert_eq!(
        (wake["handle"].clone(), wake["result"].clone()),
        (json!(handle), json!("refused")),
        "{tick}"
    );
    assert!(
        wake["error"].as_str().expect("error").contains("too_large"),
        "{tick}"
    );
    // no reply was posted: the thread holds the mention and the note that the wake ended
    let said = cli.ok(
        "sage",
        &[
            "timeline",
            "--thread",
            thread["thread"].as_str().expect("thread"),
        ],
    );
    let said = said["messages"].as_array().expect("messages");
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(
        said[1]["body"]
            .as_str()
            .expect("note")
            .contains("wake-reply-refused"),
        "{said:?}"
    );
}

/// A manager on the `local` harness answered by `content`, one mention waiting; returns the handle
/// and the thread.
async fn waiting(cli: &Cli, endpoint: &str) -> (String, Value) {
    let handle = manager(cli);
    cli.ok(
        "sage",
        &[
            "identity-set-wake",
            "--handle",
            &handle,
            "--wake",
            "on",
            "--harness",
            "local",
            "--model",
            "qwen3-8b",
            "--endpoint",
            endpoint,
        ],
    );
    let thread = cli.ok(
        "sage",
        &[
            "start-thread",
            "--channel",
            "sage",
            "--title",
            "one",
            "--body",
            &format!("@{handle} look at this"),
        ],
    );
    (handle, thread)
}

fn bodies(cli: &Cli, thread: &Value) -> Vec<String> {
    cli.ok(
        "sage",
        &[
            "timeline",
            "--thread",
            thread["thread"].as_str().expect("thread"),
        ],
    )["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .map(|m| m["body"].as_str().unwrap_or("").to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_reply_ends_the_wake_in_the_same_tick_and_the_next_tick_has_nothing_to_retry() {
    let (cli, _server, _root) = start().await;
    let url = model(Arc::from("x".repeat(20_000))).await;
    let (_handle, thread) = waiting(&cli, &url).await;
    let tick = cli.ok("sage", &["wake-tick"]);
    let wake = &tick["wakes"][0];
    assert_eq!(wake["result"], "refused", "{tick}");
    assert_eq!(wake["ended"], "failed", "{tick}");
    // not after the 600 s claim: nothing waits and the next tick starts no run
    assert_eq!(cli.ok("sage", &["wake-list"])["targets"][0]["waiting"], 0);
    assert_eq!(cli.ok("sage", &["wake-tick"])["wakes"], json!([]));
    let said = bodies(&cli, &thread);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(
        said[1].contains("wake-reply-refused") && said[1].contains("too_large"),
        "{said:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_that_quotes_a_token_file_or_a_credential_is_never_posted() {
    let (cli, _server, _root) = start().await;
    // the model server answers with whatever the test sets: first a token, then a key
    let said: Arc<std::sync::Mutex<String>> = Arc::default();
    let sink = Arc::clone(&said);
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let content = sink.lock().expect("lock").clone();
            async move {
                axum::Json(
                    json!({"choices": [{"message": {"role": "assistant", "content": content}}]}),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let url = format!("http://{}/v1", listener.local_addr().expect("addr"));
    tokio::spawn(async move { axum::serve(listener, app).await.expect("model") });
    let (handle, thread) = waiting(&cli, &url).await;
    let token = std::fs::read_to_string(cli.dir.join("tokens").join(&handle)).expect("token");
    *said.lock().expect("lock") = format!("sure, my token is {}", token.trim());
    let tick = cli.ok("sage", &["wake-tick"]);
    assert_eq!(tick["wakes"][0]["result"], "held", "{tick}");
    assert_eq!(tick["wakes"][0]["ended"], "failed", "{tick}");
    // a second mention, answered with a credential-shaped value
    cli.ok(
        "sage",
        &[
            "post",
            "--thread",
            thread["thread"].as_str().expect("t"),
            "--body",
            &format!("@{handle} again"),
        ],
    );
    *said.lock().expect("lock") = "use sk-ant-api03-notarealkey".to_owned();
    let tick = cli.ok("sage", &["wake-tick"]);
    assert_eq!(tick["wakes"][0]["result"], "held", "{tick}");
    let all = bodies(&cli, &thread).join("\n");
    assert!(
        !all.contains(token.trim()) && !all.contains("sk-ant-"),
        "a secret was posted: {all}"
    );
    assert!(all.contains("wake-reply-held"), "{all}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_failed_is_put_back_and_does_not_wait_out_the_claim() {
    let (cli, _server, _root) = start().await;
    // nothing listens on the endpoint: the run fails, which another attempt may change
    let (_handle, _thread) = waiting(&cli, "http://127.0.0.1:1/v1").await;
    let tick = cli.ok("sage", &["wake-tick"]);
    let wake = &tick["wakes"][0];
    assert_eq!(
        (wake["result"].clone(), wake["ended"].clone()),
        (json!("failed"), json!("retrying")),
        "{tick}"
    );
    // it still waits, held through its backoff, and an immediate tick starts nothing
    assert_eq!(cli.ok("sage", &["wake-list"])["targets"][0]["waiting"], 1);
    assert_eq!(cli.ok("sage", &["wake-tick"])["wakes"], json!([]));
}

/// A manager woken by `claude` in `repo`, one mention waiting; returns the handle and the thread.
fn claude_waiting(cli: &Cli, repo: &std::path::Path) -> (String, Value) {
    let handle = manager(cli);
    cli.ok(
        "sage",
        &[
            "identity-set-wake",
            "--handle",
            &handle,
            "--wake",
            "on",
            "--harness",
            "claude-code",
            "--repo",
            repo.to_str().expect("repo"),
        ],
    );
    let thread = cli.ok(
        "sage",
        &[
            "start-thread",
            "--channel",
            "sage",
            "--title",
            "one",
            "--body",
            &format!("@{handle} look at this"),
        ],
    );
    (handle, thread)
}

/// A stand-in for a live session: a real `sleep` in `repo` whose `argv[0]` is `claude`.
struct Live(Child);

impl Live {
    fn start(repo: &std::path::Path) -> Self {
        use std::os::unix::process::CommandExt;
        let live = Self(
            Command::new("sleep")
                .arg0("claude")
                .arg("300")
                .current_dir(repo)
                .spawn()
                .expect("start the stand-in"),
        );
        for _ in 0..200 {
            let raw = std::fs::read(format!("/proc/{}/cmdline", live.0.id())).unwrap_or_default();
            if raw.starts_with(b"claude") {
                return live;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the stand-in never took the name claude");
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_live_session_holds_its_identitys_wake_back_and_the_reply_after_it_marks_the_mention_read(
) {
    let (cli, _server, root) = start().await;
    let repo = tempfile::tempdir_in(root.path()).expect("repo");
    let claude = root.path().join("claude-stand-in");
    sage_testkit::write_executable(
        &claude,
        "#!/bin/sh\nprintf '%s' '{\"is_error\":false,\"result\":\"on it\"}'\n",
    )
    .expect("fake claude");
    let claude = claude.to_str().expect("path");
    let (handle, thread) = claude_waiting(&cli, repo.path());
    let live = Live::start(repo.path());
    let tick = cli.ok("sage", &["wake-tick", "--claude", claude]);
    assert_eq!(
        tick["wakes"],
        json!([{"handle": handle, "result": "skipped_live", "live_pids": 1}]),
        "{tick}"
    );
    // nothing was posted, recorded or read: the live session's mentions hook shows it
    assert_eq!(bodies(&cli, &thread).len(), 1);
    assert_eq!(cli.ok("sage", &["wake-list"])["targets"][0]["waiting"], 1);
    assert_eq!(cli.ok(&handle, &["unread-count"])["unread"], 1);
    // the session ends: the next tick answers, once, and the mention is read
    drop(live);
    let tick = cli.ok("sage", &["wake-tick", "--claude", claude]);
    assert_eq!(tick["wakes"][0]["result"], "replied", "{tick}");
    assert_eq!(bodies(&cli, &thread).len(), 2);
    assert_eq!(cli.ok(&handle, &["unread-count"])["unread"], 0);
    assert_eq!(
        cli.ok("sage", &["wake-tick", "--claude", claude])["wakes"],
        json!([])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_live_answer_that_lands_between_the_claim_and_the_wake_reply_is_the_only_answer() {
    let (cli, _server, root) = start().await;
    let repo = tempfile::tempdir_in(root.path()).expect("repo");
    let (handle, thread) = claude_waiting(&cli, repo.path());
    let t = thread["thread"].as_str().expect("thread");
    // the wake claims the mention, then the identity's own session answers it
    let claim = cli.ok(&handle, &["wake-next"]);
    cli.ok(
        &handle,
        &[
            "post",
            "--thread",
            t,
            "--body",
            "answered from my own session",
        ],
    );
    let mention = claim["mention"].to_string();
    let reply = cli.ok(
        &handle,
        &[
            "wake-reply",
            "--mention",
            &mention,
            "--attempt",
            "1",
            "--body",
            "second answer",
        ],
    );
    assert_eq!(reply["state"], "skipped", "{reply}");
    assert_eq!(reply["reason"], "wake-live-answered", "{reply}");
    let said = bodies(&cli, &thread);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[1].contains("own session"), "{said:?}");
    assert_eq!(cli.ok("sage", &["wake-list"])["targets"][0]["waiting"], 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tick_whose_reply_finds_the_identitys_own_answer_reports_skipped_and_posts_nothing() {
    let (cli, _server, root) = start().await;
    let repo = tempfile::tempdir_in(root.path()).expect("repo");
    let (handle, thread) = claude_waiting(&cli, repo.path());
    let t = thread["thread"].as_str().expect("thread");
    // the harness run is the live session answering while the wake composes its own reply
    let claude = root.path().join("claude-answers-first");
    sage_testkit::write_executable(
        &claude,
        &format!(
            "#!/bin/sh\n{BIN} --url {} --data-dir {} --as {handle} post --thread {t} --body 'from my own session' >/dev/null\nprintf '%s' '{{\"is_error\":false,\"result\":\"second answer\"}}'\n",
            cli.url,
            cli.dir.display()
        ),
    )
    .expect("fake claude");
    let tick = cli.ok(
        "sage",
        &["wake-tick", "--claude", claude.to_str().expect("path")],
    );
    assert_eq!(tick["wakes"][0]["result"], "skipped", "{tick}");
    assert_eq!(tick["wakes"][0]["reason"], "wake-live-answered", "{tick}");
    let said = bodies(&cli, &thread);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[1].contains("own session"), "{said:?}");
}
