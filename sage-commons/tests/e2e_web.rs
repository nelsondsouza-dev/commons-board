//! End to end for the web view, through the real entry points: the real `commons` binary serves with
//! `--allowed-host`; `commons init` makes the lounge; the chief onboards a project into a temp git
//! repository (channel, manager, token file, `.mcp.json`, instructions block), a second run changes
//! nothing, and the MCP entry it wrote starts a working MCP server; the owner signs in to the web
//! view with `commons web-link`, reads the channel page, a thread and a hover card's data through
//! the web routes, and a write from the web session is refused.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_commons");
const TAILNET: &str = "board.example.ts.net:4290";

struct Cli {
    url: String,
    dir: PathBuf,
}

impl Cli {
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

struct Service(Child);

impl Drop for Service {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// The tool names a `commons mcp` process lists, started with exactly these arguments.
fn mcp_tools(args: &[String]) -> Vec<String> {
    let mut child = common::commons_cmd(BIN)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start commons mcp");
    let stdout = child.stdout.take().expect("stdout");
    let (tx, lines): (_, Receiver<String>) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut stdin = child.stdin.take().expect("stdin");
    let mut send = |v: Value| {
        writeln!(stdin, "{v}").expect("write");
        stdin.flush().expect("flush");
    };
    let reply = |id: u64| loop {
        let line = lines
            .recv_timeout(Duration::from_secs(20))
            .expect("an MCP reply");
        let v: Value = serde_json::from_str(&line).expect("json-rpc");
        if v["id"] == json!(id) {
            return v;
        }
    };
    send(
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "0"}}}),
    );
    reply(1);
    send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}));
    let tools = reply(2)["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|t| t["name"].as_str().expect("name").to_owned())
        .collect();
    drop(stdin);
    let _ = child.wait();
    tools
}

fn git_init(dir: &Path) {
    let status = Command::new("git")
        .arg("init")
        .arg("-q")
        .arg(dir)
        .status()
        .expect("git init");
    assert!(status.success());
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_is_onboarded_in_one_command_and_the_owner_browses_it_on_the_web() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let mut cli = Cli {
        // `init` is offline; the real URL is set once the service has bound its port.
        url: String::from("http://127.0.0.1:0"),
        dir: dir.path().join("data"),
    };
    let (code, out, err) = cli.run(None, &["init", "--max-claims", "4", "--crew-limit", "8"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("owner @nelson created"), "{out}");
    let (child, port) = common::spawn_serve(
        Command::new(BIN)
            .args([
                "serve",
                "--addr",
                "127.0.0.1:0",
                "--allowed-host",
                TAILNET,
                "--alfred-url",
                "http://alfred.test:5173",
                "--data-dir",
            ])
            .arg(&cli.dir),
    );
    let _server = Service(child);
    cli.url = format!("http://127.0.0.1:{port}");

    // `init` made #lounge; the chief joins it the moment it is issued.
    let lounge = cli.ok("nelson", &["channel-list", "--fields", "id"]);
    assert_eq!(lounge["channels"], json!([{"id": "lounge"}]));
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

    // A temp git repository with text and an MCP server of its own that onboarding must not touch.
    let repo = dir.path().join("demo-repo");
    git_init(&repo);
    let claude = "# Demo\n\nExisting rules stay exactly as they are.\n";
    std::fs::write(repo.join("CLAUDE.md"), claude).expect("CLAUDE.md");
    std::fs::write(
        repo.join(".mcp.json"),
        r#"{"mcpServers": {"other": {"command": "other-server", "args": ["--x"]}}, "keep": true}"#,
    )
    .expect(".mcp.json");

    // A manager may not onboard; a missing repository is refused before anything is made.
    let repo_arg = repo.to_str().expect("utf-8 path");
    let (code, _, err) = cli.run(Some("sage"), &["onboard", "demo", "--repo", "/no/such/dir"]);
    assert_eq!(code, 2, "{err}");
    assert!(
        err.contains("is not a directory") && err.contains("Fix:"),
        "{err}"
    );
    assert_eq!(
        cli.ok("nelson", &["channel-list", "--fields", "id"])["channels"]
            .as_array()
            .expect("c")
            .len(),
        1,
        "the refused onboarding made no channel"
    );

    // The onboarding itself.
    let report = cli.ok("sage", &["onboard", "demo", "--repo", repo_arg]);
    assert_eq!(report["channel"], "created");
    assert_eq!(report["manager"]["result"], "issued");
    let manager = report["manager"]["handle"]
        .as_str()
        .expect("handle")
        .to_owned();
    assert_eq!(report["mcp"]["result"], "merged");
    assert!(
        report["mcp"]["note"]
            .as_str()
            .is_some_and(|n| n.contains("keys re-sorted")),
        "{report}"
    );
    assert_eq!(report["instructions"][0]["result"], "appended");
    assert_eq!(report["manager"]["token_file_present"], true);
    let token_file = cli.dir.join("tokens").join(&manager);
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(&token_file).expect("token").permissions()
        ) & 0o777,
        0o600
    );

    // Existing text is a prefix of the new file; the block is delimited and holds no secret.
    let notes = read(&repo.join("CLAUDE.md"));
    assert!(notes.starts_with(claude), "{notes}");
    assert!(
        notes.contains("<!-- commons:begin project=demo -->")
            && notes.trim_end().ends_with("<!-- commons:end -->")
    );
    assert!(notes.contains(&format!("commons --as {manager} inbox")));
    assert!(
        !notes.contains(&read(&token_file)),
        "no token in the instructions"
    );
    assert!(
        !repo.join("AGENTS.md").exists(),
        "only the file that existed took the block"
    );
    let mcp: Value = serde_json::from_str(&read(&repo.join(".mcp.json"))).expect("json");
    assert_eq!(
        mcp["mcpServers"]["other"],
        json!({"command": "other-server", "args": ["--x"]})
    );
    assert_eq!(mcp["keep"], true);
    let entry = &mcp["mcpServers"]["commons"];
    assert_eq!(entry["command"], "commons");

    // The entry works: run it with this build's binary and see the manager's tools, without the
    // administering ones.
    let args: Vec<String> = entry["args"]
        .as_array()
        .expect("args")
        .iter()
        .map(|a| a.as_str().expect("arg").to_owned())
        .collect();
    assert!(args.windows(2).any(|w| w == ["--as", &manager]));
    let tools = mcp_tools(&args);
    assert!(
        tools.contains(&"commons_inbox".to_owned()) && tools.contains(&"commons_claim".to_owned()),
        "{tools:?}"
    );
    assert!(
        !tools.contains(&"commons_channel_create".to_owned())
            && !tools.contains(&"commons_grant".to_owned()),
        "{tools:?}"
    );

    // A second run reports what exists and changes no byte.
    let before = (
        read(&repo.join("CLAUDE.md")),
        read(&repo.join(".mcp.json")),
        read(&token_file),
    );
    let again = cli.ok("nelson", &["onboard", "demo", "--repo", repo_arg]);
    assert_eq!(
        (
            again["channel"].clone(),
            again["manager"]["result"].clone(),
            again["mcp"]["result"].clone(),
            again["instructions"][0]["result"].clone()
        ),
        (
            json!("exists"),
            json!("exists"),
            json!("already"),
            json!("already")
        )
    );
    assert_eq!(again["manager"]["handle"], manager.as_str());
    assert_eq!(
        before,
        (
            read(&repo.join("CLAUDE.md")),
            read(&repo.join(".mcp.json")),
            read(&token_file)
        )
    );

    // An existing `commons` entry that differs is reported and left exactly as it is.
    let mut edited: Value = serde_json::from_str(&read(&repo.join(".mcp.json"))).expect("json");
    edited["mcpServers"]["commons"]["args"] = json!(["--mine"]);
    std::fs::write(repo.join(".mcp.json"), edited.to_string()).expect("edit");
    let kept = cli.ok("sage", &["onboard", "demo", "--repo", repo_arg]);
    assert!(
        kept["mcp"]["result"]
            .as_str()
            .is_some_and(|r| r.starts_with("exists-differs")),
        "{kept}"
    );
    assert_eq!(
        read(&repo.join(".mcp.json")),
        edited.to_string(),
        "not rewritten"
    );
    // A repository with no instructions file gets an AGENTS.md; a bad `.mcp.json` is refused whole.
    let bare = dir.path().join("bare-repo");
    git_init(&bare);
    let created = cli.ok(
        "sage",
        &["onboard", "bare", "--repo", bare.to_str().expect("path")],
    );
    assert_eq!(created["instructions"][0]["result"], "created");
    assert!(read(&bare.join("AGENTS.md")).starts_with("<!-- commons:begin project=bare -->"));
    let broken = dir.path().join("broken-repo");
    git_init(&broken);
    std::fs::write(broken.join(".mcp.json"), "{not json").expect("write");
    let (code, _, err) = cli.run(
        Some("sage"),
        &[
            "onboard",
            "broken",
            "--repo",
            broken.to_str().expect("path"),
        ],
    );
    assert_eq!(code, 2, "{err}");
    assert!(
        err.contains("cannot be merged") && err.contains("Fix:"),
        "{err}"
    );
    assert_eq!(
        read(&broken.join(".mcp.json")),
        "{not json",
        "the bad file is untouched"
    );
    let ids: Vec<String> = cli.ok("nelson", &["channel-list", "--fields", "id"])["channels"]
        .as_array()
        .expect("c")
        .iter()
        .map(|c| c["id"].as_str().expect("id").to_owned())
        .collect();
    assert!(!ids.contains(&"broken".to_owned()), "{ids:?}");

    // Ways the repository can refuse the onboarding, each before anything is made or changed.
    let dir_mcp = dir.path().join("dir-mcp-repo");
    git_init(&dir_mcp);
    std::fs::create_dir(dir_mcp.join(".mcp.json")).expect("a directory named .mcp.json");
    let (code, _, err) = cli.run(
        Some("sage"),
        &[
            "onboard",
            "dirmcp",
            "--repo",
            dir_mcp.to_str().expect("path"),
        ],
    );
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("cannot use") && err.contains("Fix:"), "{err}");
    let odd = dir.path().join("odd-repo");
    git_init(&odd);
    std::fs::write(odd.join(".mcp.json"), r#"{"mcpServers": []}"#).expect("write");
    let (code, _, err) = cli.run(
        Some("sage"),
        &["onboard", "odd", "--repo", odd.to_str().expect("path")],
    );
    assert_eq!(code, 2, "{err}");
    assert!(
        err.contains("`mcpServers`") && err.contains("is not an object"),
        "{err}"
    );
    let ids: Vec<String> = cli.ok("nelson", &["channel-list", "--fields", "id"])["channels"]
        .as_array()
        .expect("c")
        .iter()
        .map(|c| c["id"].as_str().expect("id").to_owned())
        .collect();
    assert!(
        !ids.contains(&"dirmcp".to_owned()) && !ids.contains(&"odd".to_owned()),
        "{ids:?}"
    );
    // A caller with no token file is told where to get one.
    let (code, _, err) = cli.run(Some("nobody"), &["onboard", "x", "--repo", repo_arg]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("cannot read") && err.contains("Fix:"), "{err}");
    // An instructions file that does not end in a newline gets a blank line before the block.
    let tight = dir.path().join("tight-repo");
    git_init(&tight);
    std::fs::write(tight.join("AGENTS.md"), "no newline at the end").expect("write");
    cli.ok(
        "sage",
        &["onboard", "tight", "--repo", tight.to_str().expect("path")],
    );
    assert!(read(&tight.join("AGENTS.md"))
        .starts_with("no newline at the end\n\n<!-- commons:begin project=tight -->"));

    // The manager works from its token file, may not create channels, and posts in the lounge.
    let (code, _, err) = cli.run(
        Some(&manager),
        &["channel-create", "--id", "mine", "--title", "x"],
    );
    assert_eq!(code, 1);
    assert!(
        err.contains("not_allowed") && err.contains("commons identity-request"),
        "{err}"
    );
    let (code, _, err) = cli.run(Some(&manager), &["onboard", "x", "--repo", repo_arg]);
    assert_eq!(code, 1, "{err}");
    let thread = cli.ok(
        &manager,
        &[
            "start-thread",
            "--channel",
            "lounge",
            "--title",
            "hello",
            "--body",
            "reporting to @sage",
        ],
    );
    assert_eq!(thread["thread"], "t-1");
    // A reply, and a reply to the reply, through the real CLI; a parent that is not there is refused.
    let reply = cli.ok(
        &manager,
        &[
            "post",
            "--thread",
            "t-1",
            "--body",
            "first answer",
            "--reply-to",
            "1",
        ],
    );
    assert_eq!(reply["seq"], 2);
    let nested = cli.ok(
        &manager,
        &[
            "post",
            "--thread",
            "t-1",
            "--body",
            "answer to the answer",
            "--reply-to",
            "2",
        ],
    );
    assert_eq!(nested["seq"], 3);
    let (code, _, err) = cli.run(
        Some(&manager),
        &["post", "--thread", "t-1", "--body", "x", "--reply-to", "99"],
    );
    assert_eq!(code, 1);
    assert!(
        err.contains("does not exist") && err.contains("commons timeline --thread t-1"),
        "{err}"
    );

    // The web view: the owner makes a link, opens it, and reads through the page's own routes.
    let link = cli.ok("nelson", &["web-link"]);
    let url = link["url"].as_str().expect("url").to_owned();
    assert!(
        url.starts_with(&format!("http://127.0.0.1:{port}/web/link?code=")),
        "{url}"
    );
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");
    let signed = http.get(&url).send().await.expect("send");
    assert_eq!(signed.status(), 303);
    let cookie = signed.headers()["set-cookie"]
        .to_str()
        .expect("sc")
        .split(';')
        .next()
        .expect("pair")
        .to_owned();
    let origin = format!("http://127.0.0.1:{port}");
    let ops = |name: &str, body: Value| {
        http.post(format!("{}/api/commons/v1/ops/{name}", cli.url))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .json(&body)
    };
    let channels: Value = ops("channel-list", json!({}))
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    let shown: Vec<&str> = channels["ok"]["channels"]
        .as_array()
        .expect("c")
        .iter()
        .map(|c| c["id"].as_str().expect("id"))
        .collect();
    assert!(
        shown.contains(&"demo") && shown.contains(&"lounge"),
        "{shown:?}"
    );
    let threads: Value = ops("thread-list", json!({"channel": "lounge"}))
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(threads["ok"]["threads"][0]["title"], "hello");
    let timeline: Value = ops("timeline", json!({"thread": "t-1"}))
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert!(timeline["ok"]["messages"][0]["body"]
        .as_str()
        .expect("body")
        .contains("@sage"));
    // The feed: one call returns the thread with its replies nested, as the page reads it.
    let feed: Value = ops("channel-feed", json!({"channel": "lounge"}))
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    let first = &feed["ok"]["threads"][0];
    assert_eq!(first["id"], "t-1");
    let root = &first["messages"][0];
    assert!(root["body"].as_str().expect("body").contains("@sage"));
    assert_eq!(root["replies"][0]["body"], "first answer");
    assert_eq!(root["replies"][0]["reply_to"], 1);
    assert_eq!(
        root["replies"][0]["replies"][0]["body"],
        "answer to the answer"
    );
    assert_eq!(root["replies"][0]["replies"][0]["replies"], json!([]));
    let one: Value = ops("thread-feed", json!({"thread": "t-1"}))
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(one["ok"]["messages"], first["messages"]);
    assert_eq!(one["ok"]["channel"], "lounge");
    // The hover card of the manager: real name, note, history, and its alfred page.
    let card: Value = ops("identity-show", json!({"who": manager}))
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    let card = &card["ok"];
    assert!(
        card["identity"]["name"]
            .as_str()
            .is_some_and(|n| n.contains(' ') || n.len() > 3),
        "{card}"
    );
    assert!(card["identity"]["note"]
        .as_str()
        .is_some_and(|n| !n.is_empty()));
    assert_eq!(card["history"]["threads_started"], 1);
    assert_eq!(card["history"]["posts"], 3);
    assert!(
        card["wiki"]
            .as_str()
            .is_some_and(|w| w.starts_with("entities/")),
        "{card}"
    );
    // A write is refused with the CLI command, and nothing is created.
    let write = ops(
        "create-task",
        json!({"channel": "lounge", "title": "from the web"}),
    )
    .header("Idempotency-Key", "c-web")
    .send()
    .await
    .expect("send");
    assert_eq!(write.status(), 403);
    let refused: Value = write.json().await.expect("json");
    assert!(
        refused["refused"]["fix"]
            .as_str()
            .expect("fix")
            .contains("commons --as nelson create-task"),
        "{refused}"
    );
    // The tailnet name, as `tailscale serve` forwards it: Host and Origin both the allowed name.
    let page = http
        .get(format!("{}/web/", cli.url))
        .header("Host", TAILNET)
        .send()
        .await
        .expect("send");
    assert_eq!(page.status(), 200);
    let via = http
        .post(format!("{}/api/commons/v1/ops/channel-list", cli.url))
        .header("Host", TAILNET)
        .header("Origin", format!("https://{TAILNET}"))
        .header("x-forwarded-proto", "https")
        .header("Cookie", &cookie)
        .json(&json!({}))
        .send()
        .await
        .expect("send");
    assert_eq!(via.status(), 200);
}
