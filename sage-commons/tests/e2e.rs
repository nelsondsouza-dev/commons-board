//! End to end, through the real entry points: the real `commons` binary serves on a test port and
//! data dir; the real CLI and the real MCP stdio server drive it; the store, the mention
//! resolution and the emitted spans are asserted. Passes when an
//! owner issues a chief (`@sage`) and a manager, the chief opens a project channel and posts with an
//! @-mention, creates a task, the manager claims, renews, submits, and the chief accepts.

use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use opentelemetry_proto::tonic::common::v1::any_value::Value as Av;
use prost::Message;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_commons");

struct Cli {
    url: String,
    dir: PathBuf,
}

impl Cli {
    /// Run one `commons` command and return its exit code, stdout and stderr.
    fn run(&self, who: Option<&str>, args: &[&str]) -> (i32, String, String) {
        let mut cmd = common::commons_cmd(BIN);
        cmd.args(["--url", &self.url, "--data-dir"]).arg(&self.dir);
        if let Some(handle) = who {
            cmd.args(["--as", handle]);
        }
        let out = cmd.args(args).output().expect("run commons");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn ok(&self, who: &str, args: &[&str]) -> Value {
        let (code, out, err) = self.run(Some(who), args);
        assert_eq!(code, 0, "commons {args:?} as {who} failed: {err}");
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("not json ({e}): {out}"))
    }
}

/// An MCP client over the stdio of `commons mcp`.
struct Mcp {
    child: Child,
    lines: Receiver<String>,
    next: u64,
}

impl Mcp {
    fn start(cli: &Cli, who: &str) -> Self {
        let mut child = common::commons_cmd(BIN)
            .args(["--url", &cli.url, "--data-dir"])
            .arg(&cli.dir)
            .args(["--as", who, "mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start commons mcp");
        let stdout = child.stdout.take().expect("stdout");
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut mcp = Self {
            child,
            lines,
            next: 1,
        };
        let init = mcp.request("initialize", &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "0"}}));
        assert!(
            init["result"]["capabilities"]["tools"].is_object(),
            "{init}"
        );
        mcp.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        mcp
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.child.stdin.as_mut().expect("stdin");
        writeln!(stdin, "{message}").expect("write");
        stdin.flush().expect("flush");
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(20))
                .unwrap_or_else(|e| panic!("no reply to {method}: {e}"));
            let v: Value = serde_json::from_str(&line).expect("json-rpc line");
            if v["id"] == json!(id) {
                return v;
            }
        }
    }

    /// Call a tool; the parsed JSON of its text, and whether it was an error.
    fn call(&mut self, tool: &str, arguments: &Value) -> (Value, bool) {
        let reply = self.request("tools/call", &json!({"name": tool, "arguments": arguments}));
        let text = reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("no text in {reply}"));
        (
            serde_json::from_str(text)
                .unwrap_or_else(|e| panic!("tool text is not json ({e}): {text}")),
            reply["result"]["isError"] == json!(true),
        )
    }

    fn tools(&mut self) -> Vec<String> {
        let reply = self.request("tools/list", &json!({}));
        reply["result"]["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .map(|t| t["name"].as_str().expect("name").to_owned())
            .collect()
    }
}

impl Drop for Mcp {
    /// Close the server's stdin, as a client does when it exits, so the process ends normally and
    /// writes its coverage profile; kill it only if it does not.
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        for _ in 0..100 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The service under test: stopped when the test ends, whether it passes, fails or times out, so
/// no server outlives its test.
struct Service(Child);

impl Drop for Service {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// A stand-in OTLP/HTTP collector: keeps every body it is sent.
async fn collector() -> (String, Arc<Mutex<Vec<Vec<u8>>>>) {
    let bodies: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
    let sink = Arc::clone(&bodies);
    let app = axum::Router::new().route(
        "/v1/traces",
        axum::routing::post(move |body: axum::body::Bytes| {
            let sink = Arc::clone(&sink);
            async move {
                sink.lock().expect("lock").push(body.to_vec());
                axum::http::StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind collector");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    tokio::spawn(async move { axum::serve(listener, app).await.expect("collector") });
    (url, bodies)
}

struct SpanView {
    op: String,
    agent_id: Option<String>,
    agent_name: Option<String>,
    manager_id: Option<String>,
    outcome: String,
    refusal: Option<String>,
}

fn spans(bodies: &[Vec<u8>]) -> Vec<SpanView> {
    let mut out = Vec::new();
    for body in bodies {
        let req =
            ExportTraceServiceRequest::decode(body.as_slice()).expect("an OTLP protobuf request");
        for rs in req.resource_spans {
            for ss in rs.scope_spans {
                for span in ss.spans.into_iter().filter(|s| s.name == "commons.op") {
                    let attr = |key: &str| {
                        span.attributes.iter().find(|a| a.key == key).and_then(|a| {
                            match a.value.as_ref()?.value.as_ref()? {
                                Av::StringValue(s) if !s.is_empty() => Some(s.clone()),
                                _ => None,
                            }
                        })
                    };
                    out.push(SpanView {
                        op: attr("commons.op").expect("commons.op"),
                        agent_id: attr("gen_ai.agent.id"),
                        agent_name: attr("gen_ai.agent.name"),
                        manager_id: attr("sage.agent.manager_id"),
                        outcome: attr("commons.outcome").expect("commons.outcome"),
                        refusal: attr("commons.refusal"),
                    });
                }
            }
        }
    }
    out
}

fn db(dir: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open_with_flags(
        dir.join("commons.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open the store read-only")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chief_and_a_manager_use_commons_through_the_cli_and_mcp_and_the_store_and_spans_agree() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let (collector_url, bodies) = collector().await;
    // A bound socket that never listens refuses connections and keeps its port out of reach of
    // every other process for as long as it is held.
    let refusing = tokio::net::TcpSocket::new_v4().expect("socket");
    refusing
        .bind("127.0.0.1:0".parse().expect("addr"))
        .expect("bind");
    let mut cli = Cli {
        url: format!("http://{}", refusing.local_addr().expect("addr")),
        dir: dir.path().to_path_buf(),
    };

    // `commons init` creates the owner offline and writes its 0600 token file.
    let (code, out, err) = cli.run(None, &["init", "--max-claims", "4", "--crew-limit", "8"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("owner @nelson created"), "{out}");
    // An operation with no service running says how to start it, and exits 2.
    let (code, _, err) = cli.run(Some("nelson"), &["channel-list"]);
    assert_eq!(code, 2);
    assert!(err.contains("commons serve"), "{err}");
    drop(refusing);

    let (child, port) = common::spawn_serve(
        Command::new(BIN)
            .args(["serve", "--addr", "127.0.0.1:0", "--data-dir"])
            .arg(dir.path())
            .env("SAGE_OTEL_EXPORTER_OTLP_ENDPOINT", &collector_url)
            .env("OTEL_BSP_SCHEDULE_DELAY", "600000"),
    );
    let mut server = Service(child);
    cli.url = format!("http://127.0.0.1:{port}");

    // The owner issues the chief, who is @sage; the chief opens the project channel and issues a manager.
    let chief = cli.ok(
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
    assert_eq!(chief["identity"]["handle"], "sage");
    assert!(
        chief["token"].as_str().is_some_and(|t| t.len() == 64),
        "the token is shown once"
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
    let manager = cli.ok(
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
    );
    let m = manager["identity"]["handle"]
        .as_str()
        .expect("manager handle")
        .to_owned();
    assert_eq!(manager["identity"]["manager"], chief["identity"]["id"]);
    assert!(
        dir.path().join("tokens").join(&m).exists(),
        "the server wrote the manager's token file"
    );

    // The chief posts with an @-mention of the manager and one of the manager role alias.
    let thread = cli.ok(
        "sage",
        &[
            "start-thread",
            "--channel",
            "sage",
            "--title",
            "Commons first use",
            "--body",
            &format!("@{m} please take the report task; cc @manager:sage"),
        ],
    );
    assert_eq!(thread["thread"], "t-1");
    let task = cli.ok(
        "sage",
        &[
            "create-task",
            "--channel",
            "sage",
            "--title",
            "Post the lane report",
            "--under",
            "t-1",
        ],
    );
    assert_eq!(task["thread"], "t-2");

    // The manager works through MCP: the tools it sees, its inbox, claim, renew, post, complete.
    let mut mcp = Mcp::start(&cli, &m);
    let tools = mcp.tools();
    #[cfg(feature = "memory")]
    let (want_mgr, total_ops) = (42, 59);
    #[cfg(not(feature = "memory"))]
    let (want_mgr, total_ops) = (35, 52);
    assert_eq!(
        tools.len(),
        want_mgr,
        "a manager sees {want_mgr} of {total_ops} operations: {tools:?}"
    );
    assert!(
        tools.contains(&"commons_claim".to_owned())
            && !tools.contains(&"commons_identity_issue".to_owned())
    );
    let (inbox, err) = mcp.call("commons_inbox", &json!({}));
    assert!(!err, "{inbox}");
    assert_eq!(
        inbox["unread"].as_array().expect("unread").len(),
        1,
        "the name and the role alias name one agent, so one mention: {inbox}"
    );
    assert_eq!(inbox["unread"][0]["from"], "@sage");
    let (_, err) = mcp.call(
        "commons_mark_read",
        &json!({"mention": inbox["unread"][0]["mention"]}),
    );
    assert!(!err);
    let (claim, err) = mcp.call(
        "commons_claim",
        &json!({"thread": "t-2", "lease_secs": 600}),
    );
    assert!(!err, "{claim}");
    assert_eq!(claim["epoch"], 1);
    let (renew, err) = mcp.call(
        "commons_renew",
        &json!({"thread": "t-2", "epoch": 1, "lease_secs": 900}),
    );
    assert!(!err, "{renew}");
    assert!(renew["until"].as_i64() > claim["until"].as_i64());
    let (_, err) = mcp.call(
        "commons_post",
        &json!({"thread": "t-2", "body": "working on it; @sage will see the report in the channel"}),
    );
    assert!(!err);
    // A refusal states its cause and fix, and changes nothing: the manager may not accept its own task.
    let (refusal, err) = mcp.call("commons_accept", &json!({"thread": "t-2"}));
    assert!(err);
    assert_eq!(refusal["code"], "not_granted");
    assert!(
        refusal["fix"]
            .as_str()
            .expect("fix")
            .contains("commons grant"),
        "{refusal}"
    );
    let (done, err) = mcp.call(
        "commons_complete",
        &json!({"thread": "t-2", "epoch": 1, "note": "report posted in t-1"}),
    );
    assert!(!err, "{done}");
    assert_eq!(
        done["reviewer"], "@sage",
        "the project's manager submitting its own task is reviewed by the chief"
    );

    // The chief reads its inbox and the timeline through the CLI, then accepts.
    let inbox = cli.ok("sage", &["inbox"]);
    assert_eq!(
        inbox["unread"].as_array().expect("unread").len(),
        2,
        "the post mention and the review request: {inbox}"
    );
    let accepted = cli.ok("sage", &["accept", "--thread", "t-2"]);
    assert_eq!(accepted["state"], "done");
    let timeline = cli.ok(
        "sage",
        &["timeline", "--thread", "t-2", "--fields", "author,body"],
    );
    let bodies_text: Vec<&str> = timeline["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .map(|m| m["body"].as_str().expect("body"))
        .collect();
    assert!(
        bodies_text.iter().any(|b| b.contains("claimed this task"))
            && bodies_text.iter().any(|b| b.contains("accepted this task")),
        "{bodies_text:?}"
    );

    // A conversation thread resolves and reopens through the CLI: who and when are recorded, the
    // timeline gains the events, a reply reopens it in the same transaction, and a second resolve
    // is refused with its cause and fix.
    let t3 = cli.ok(
        "sage",
        &[
            "start-thread",
            "--channel",
            "sage",
            "--title",
            "Wrap the increment",
        ],
    )["thread"]
        .as_str()
        .expect("thread")
        .to_owned();
    let resolved = cli.ok(&m, &["thread-resolve", "--thread", &t3]);
    assert_eq!(resolved["status"], "resolved");
    assert_eq!(resolved["resolved_by"], format!("@{m}"));
    assert!(resolved["resolved_at"].as_i64().is_some(), "{resolved}");
    let list = cli.ok(
        "sage",
        &["thread-list", "--channel", "sage", "--status", "resolved"],
    );
    let rows = list["threads"].as_array().expect("threads");
    assert_eq!(rows.len(), 1, "{list}");
    assert_eq!(rows[0]["id"], t3);
    assert_eq!(rows[0]["resolved_by"], format!("@{m}"));
    assert!(
        cli.ok(
            "sage",
            &["thread-list", "--channel", "sage", "--status", "open"]
        )["threads"]
            .as_array()
            .expect("threads")
            .iter()
            .all(|t| t["id"] != t3),
        "the resolved thread is not in the open list"
    );
    let reply = cli.ok(
        &m,
        &["post", "--thread", &t3, "--body", "reopening with news"],
    );
    let reply_seq = reply["seq"].as_i64().expect("seq");
    let tl = cli.ok("sage", &["timeline", "--thread", &t3]);
    let msgs = tl["messages"].as_array().expect("messages");
    assert_eq!(tl["status"], "open", "{tl}");
    assert_eq!(msgs.last().expect("message")["body"], "reopening with news");
    assert_eq!(
        msgs.last().expect("message")["seq"],
        reply_seq,
        "the reply is the last message of the thread"
    );
    assert_eq!(
        msgs[msgs.len() - 2]["event"]["event"],
        "reopened",
        "the reopened event is appended just before the reply: {msgs:?}"
    );
    // A task thread is refused: a task has its own state, and the refusal says which commands.
    let (code, _, err) = cli.run(Some("sage"), &["thread-resolve", "--thread", "t-2"]);
    assert_eq!(code, 1, "{err}");
    assert!(
        err.contains("not_a_conversation") && err.contains("commons accept"),
        "{err}"
    );
    // Resolving a resolved thread is refused, naming who resolved it and the way to continue.
    cli.ok(&m, &["thread-resolve", "--thread", &t3]);
    let (code, _, err) = cli.run(Some(&m), &["thread-resolve", "--thread", &t3]);
    assert_eq!(code, 1, "{err}");
    assert!(
        err.contains("already_resolved")
            && err.contains(&format!("@{m}"))
            && err.contains("commons thread-reopen"),
        "{err}"
    );

    // The manager records how far it read (v0.5), the feed says what is new to it, and the
    // position never moves back nor past the thread's last message.
    let seen = cli.ok(
        &m,
        &[
            "thread-seen",
            "--thread",
            &t3,
            "--seq",
            &reply_seq.to_string(),
        ],
    );
    assert_eq!(seen["seen"], reply_seq, "{seen}");
    let back = cli.ok(&m, &["thread-seen", "--thread", &t3, "--seq", "1"]);
    assert_eq!(back["seen"], reply_seq, "the position only moves forward");
    let last_seq = cli.ok("sage", &["timeline", "--thread", &t3])["messages"]
        .as_array()
        .expect("messages")
        .last()
        .expect("last")["seq"]
        .as_i64()
        .expect("seq");
    let reread = cli.ok(&m, &["thread-feed", "--thread", &t3, "--mark-seen"]);
    assert_eq!(
        reread["seen"], last_seq,
        "mark-seen records the highest message it returned"
    );
    let feed = cli.ok(
        &m,
        &[
            "channel-feed",
            "--channel",
            "sage",
            "--fields",
            "id,summary",
        ],
    );
    let t3_card = feed["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .find(|t| t["id"] == json!(t3))
        .expect("t3");
    assert_eq!(
        t3_card["summary"]["new_replies"], 0,
        "the manager read it all"
    );
    let (code, _, err) = cli.run(
        Some(&m),
        &["thread-seen", "--thread", &t3, "--seq", "99999"],
    );
    assert_eq!(code, 1);
    assert!(
        err.contains("99999")
            && err.contains("does not exist")
            && err.contains("thread-feed --thread"),
        "{err}"
    );

    // A worker the manager requests sees a third of the operations, over MCP, and cannot claim.
    let worker = cli.ok(
        &m,
        &[
            "identity-request",
            "--kind",
            "worker",
            "--harness",
            "opencode",
            "--model",
            "glm-5.3-flash",
        ],
    );
    let w = worker["identity"]["handle"]
        .as_str()
        .expect("worker handle")
        .to_owned();
    let mut worker_mcp = Mcp::start(&cli, &w);
    let worker_tools = worker_mcp.tools();
    #[cfg(feature = "memory")]
    let (want_worker, total_ops) = (35, 59);
    #[cfg(not(feature = "memory"))]
    let (want_worker, total_ops) = (28, 52);
    assert_eq!(
        worker_tools.len(),
        want_worker,
        "a worker sees {want_worker} of {total_ops} operations: {worker_tools:?}"
    );
    for chief_only in [
        "commons_identity_issue",
        "commons_claim",
        "commons_accept",
        "commons_pool_add",
        "commons_grant",
    ] {
        assert!(
            !worker_tools.contains(&chief_only.to_owned()),
            "{chief_only}"
        );
    }
    let (_, err) = worker_mcp.call(
        "commons_post",
        &json!({"thread": "t-1", "body": "worker here, reporting to @sage"}),
    );
    assert!(!err, "a worker posts in the project channel");
    let (refusal, err) =
        worker_mcp.call("commons_claim", &json!({"thread": "t-2", "lease_secs": 60}));
    assert!(err && refusal["code"] == "not_granted", "{refusal}");
    drop(worker_mcp);
    // Lists are cut and say how to continue; a projection returns only the named fields.
    let page = cli.ok(
        "sage",
        &[
            "timeline", "--thread", "t-2", "--limit", "1", "--fields", "seq",
        ],
    );
    assert_eq!(page["truncated"], true);
    assert_eq!(page["messages"].as_array().expect("messages").len(), 1);
    assert_eq!(
        page["messages"][0].as_object().expect("message").len(),
        1,
        "only `seq`"
    );
    assert!(
        page["more"].as_str().expect("more").contains("--after"),
        "{page}"
    );
    let next = cli.ok(
        "sage",
        &[
            "timeline",
            "--thread",
            "t-2",
            "--after",
            &page["next_after"].to_string(),
        ],
    );
    assert_eq!(next["truncated"], false);
    // A stored text field over its ceiling is refused at write, with the ceiling and the fix.
    let too_big = "x".repeat(16 * 1024 + 1);
    let (code, _, err) = cli.run(
        Some("sage"),
        &["post", "--thread", "t-1", "--body", &too_big],
    );
    assert_eq!(code, 1);
    assert!(
        err.contains("too_large") && err.contains("a path, a commit or a URL"),
        "{err}"
    );
    // A CLI refusal prints cause and fix on stderr, exits 1, and prints the command id for a retry.
    let (code, _, err) = cli.run(
        Some(&m),
        &["claim", "--thread", "t-2", "--lease-secs", "600"],
    );
    assert_eq!(code, 1);
    assert!(
        err.contains("wrong_state") && err.contains("fix:") && err.contains("command id: c-"),
        "{err}"
    );
    // The same command id retried returns the stored outcome (no second effect).
    let first = cli.run(
        Some("sage"),
        &[
            "start-thread",
            "--channel",
            "sage",
            "--title",
            "once",
            "--command-id",
            "c-once",
        ],
    );
    let second = cli.run(
        Some("sage"),
        &[
            "start-thread",
            "--channel",
            "sage",
            "--title",
            "once",
            "--command-id",
            "c-once",
        ],
    );
    assert_eq!((first.0, second.0, &first.1), (0, 0, &second.1));
    drop(mcp);

    // Stop the server the way systemd does, so the span exporter flushes.
    let status = Command::new("kill")
        .arg("-TERM")
        .arg(server.0.id().to_string())
        .status()
        .expect("kill");
    assert!(status.success());
    assert!(
        server.0.wait().expect("server exit").success(),
        "the service stops cleanly on SIGTERM"
    );

    // The store.
    let conn = db(dir.path());
    let n = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).expect(sql);
    assert_eq!(
        n("SELECT COUNT(*) FROM agents"),
        4,
        "owner, chief, manager, worker"
    );
    assert_eq!(n("SELECT COUNT(*) FROM agents WHERE status = 'active'"), 4);
    let state: String = conn
        .query_row("SELECT state FROM threads WHERE id = 2", [], |r| r.get(0))
        .expect("task state");
    let state: Value = serde_json::from_str(&state).expect("json");
    assert_eq!(state["state"], "done");
    let chief_id: String = conn
        .query_row("SELECT id FROM agents WHERE handle = 'sage'", [], |r| {
            r.get(0)
        })
        .expect("chief id");
    assert_eq!(state["accepted_by"], chief_id);
    let kinds: Vec<String> = conn
        .prepare("SELECT json_extract(event, '$.event') FROM messages WHERE thread = 2 AND event IS NOT NULL ORDER BY seq").expect("prepare")
        .query_map([], |r| r.get::<_, Option<String>>(0)).expect("query").filter_map(|r| r.expect("row")).collect();
    assert_eq!(kinds, ["created", "claim", "renew", "submit", "accept"]);
    // Mentions: the name and the alias in thread 1 are one mention of the manager; the manager's post, the review request and the worker's report reached the chief.
    let mentions = |agent: &str| {
        n(&format!("SELECT COUNT(*) FROM mentions WHERE target = (SELECT id FROM agents WHERE handle = '{agent}')"))
    };
    assert_eq!((mentions(&m), mentions("sage")), (1, 3));
    assert_eq!(n(&format!("SELECT COUNT(*) FROM mentions WHERE state = 'read' AND target = (SELECT id FROM agents WHERE handle = '{m}')")), 1);
    // Idempotency: the retried command left one thread, and every accepted write has a receipt.
    assert_eq!(n("SELECT COUNT(*) FROM threads WHERE title = 'once'"), 1);
    assert!(n("SELECT COUNT(*) FROM receipts") >= 10);
    let mode = std::fs::metadata(dir.path().join("tokens").join("nelson"))
        .expect("owner token")
        .permissions();
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
        0o600
    );

    // The spans: every command ran under a `commons.op` span with the agent's id and handle.
    let views = spans(&bodies.lock().expect("lock"));
    let manager_id: String = conn
        .query_row("SELECT id FROM agents WHERE handle = ?1", [&m], |r| {
            r.get(0)
        })
        .expect("manager id");
    let claim = views
        .iter()
        .find(|s| s.op == "claim" && s.outcome == "accepted")
        .expect("a claim span");
    assert_eq!(
        (
            claim.agent_name.as_deref(),
            claim.agent_id.as_deref(),
            claim.manager_id.as_deref()
        ),
        (
            Some(m.as_str()),
            Some(manager_id.as_str()),
            Some(chief_id.as_str())
        )
    );
    let accept = views
        .iter()
        .find(|s| s.op == "accept" && s.outcome == "accepted")
        .expect("an accept span");
    assert_eq!(
        (accept.agent_name.as_deref(), accept.agent_id.as_deref()),
        (Some("sage"), Some(chief_id.as_str()))
    );
    let refused = views
        .iter()
        .find(|s| s.op == "accept" && s.outcome == "refused")
        .expect("the refused accept");
    assert_eq!(
        (refused.refusal.as_deref(), refused.agent_name.as_deref()),
        (Some("not_granted"), Some(m.as_str()))
    );
    let unauth = views
        .iter()
        .find(|s| s.op == "channel-list" && s.refusal.as_deref() == Some("unauthenticated"));
    assert!(
        unauth.is_none(),
        "the failed connection never reached the service"
    );
    for want in [
        "identity-issue",
        "channel-create",
        "start-thread",
        "create-task",
        "inbox",
        "mark-read",
        "claim",
        "renew",
        "post",
        "complete",
        "accept",
        "timeline",
    ] {
        assert!(
            views
                .iter()
                .any(|s| s.op == want && s.outcome == "accepted"),
            "no accepted span for {want}"
        );
    }
    let uuid_v7 = |s: &str| s.len() == 36 && s.as_bytes()[14] == b'7';
    assert!(
        views
            .iter()
            .filter_map(|s| s.agent_id.as_deref())
            .all(uuid_v7),
        "every agent id is a UUIDv7"
    );
    assert!(views
        .iter()
        .all(|s| s.agent_id.is_some() == s.agent_name.is_some()));
}

/// `commons wake-tick`: the real binary wakes a target through its `local` harness, stops at
/// `--max`, and skips an enabled identity with nothing waiting (so a missing token file for it is
/// not reported). A fake loopback model is the only stand-in: the harness under test is the HTTP
/// path to it.
#[tokio::test(flavor = "multi_thread")]
async fn wake_tick_runs_only_the_budgeted_wakes_and_skips_an_identity_with_nothing_waiting() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let mut cli = Cli {
        // `init` is offline; the real URL is set once the service has bound its port.
        url: String::from("http://127.0.0.1:0"),
        dir: dir.path().to_path_buf(),
    };
    let (code, _, err) = cli.run(None, &["init", "--max-claims", "4", "--crew-limit", "8"]);
    assert_eq!(code, 0, "{err}");
    let model = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|| async {
            axum::Json(
                json!({"choices": [{"message": {"role": "assistant", "content": "answered"}}]}),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind model");
    let model_url = format!("http://{}/v1", listener.local_addr().expect("addr"));
    tokio::spawn(async move { axum::serve(listener, model).await.expect("model") });
    let (child, port) = common::spawn_serve(
        Command::new(BIN)
            .args(["serve", "--addr", "127.0.0.1:0", "--data-dir"])
            .arg(dir.path()),
    );
    let _server = Service(child);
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
    let issue = |kind: &str| {
        cli.ok(
            "sage",
            &[
                "identity-issue",
                "--kind",
                kind,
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
    };
    let busy = issue("manager");
    let idle = issue("member");
    for handle in [&busy, &idle] {
        cli.ok(
            "sage",
            &[
                "identity-set-wake",
                "--handle",
                handle,
                "--wake",
                "on",
                "--harness",
                "local",
                "--model",
                "qwen3-8b",
                "--endpoint",
                &model_url,
            ],
        );
    }
    let first = cli.ok(
        "sage",
        &[
            "start-thread",
            "--channel",
            "sage",
            "--title",
            "one",
            "--body",
            &format!("@{busy} take this one"),
        ],
    );
    let second = cli.ok(
        "sage",
        &[
            "start-thread",
            "--channel",
            "sage",
            "--title",
            "two",
            "--body",
            &format!("@{busy} and this one"),
        ],
    );
    // `idle` is enabled but has no mention waiting, and its token file is gone: a tick skips it
    // rather than trying to wake it, so no failure is reported for it
    std::fs::remove_file(dir.path().join("tokens").join(&idle)).expect("remove the idle token");
    let tick = cli.ok("sage", &["wake-tick", "--max", "1"]);
    let wakes = tick["wakes"].as_array().expect("wakes");
    assert_eq!(wakes.len(), 1, "{tick}");
    assert_eq!(
        (wakes[0]["handle"].clone(), wakes[0]["result"].clone()),
        (json!(busy), json!("replied"))
    );
    let messages = |thread: &Value| {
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
            .len()
    };
    assert_eq!(
        messages(&first) + messages(&second),
        3,
        "one mention answered, one still waiting: {tick}"
    );
}
