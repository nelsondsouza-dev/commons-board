//! End to end for self-service onboarding, through the real `commons`
//! binary on a test port with a temp `HOME`: a repository that has not joined asks, the chief's
//! rules onboard it or ask Nelson, the agent then has an identity and posts, its requests are
//! granted or sent to `#sage`, and a mention of a sleeping agent is answered once by a headless
//! wake (a fake `claude` that replays a recorded reply), also across a crash.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_commons");

struct Service(Child);

impl Drop for Service {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

struct World {
    home: PathBuf,
    url: String,
    _server: Service,
    _root: tempfile::TempDir,
}

impl World {
    fn data(&self) -> PathBuf {
        self.home.join(".sage").join("commons")
    }

    /// One `commons` command in `cwd` with the world's HOME and URL: exit code, stdout, stderr.
    fn run_in(&self, cwd: &Path, args: &[&str]) -> (i32, String, String) {
        let out = common::commons_cmd(BIN)
            .args(args)
            .current_dir(cwd)
            .env("HOME", &self.home)
            .env("COMMONS_URL", &self.url)
            .env("COMMONS_OWNER_GITHUB_ORGS", "example-org")
            .output()
            .expect("run commons");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn ok_in(&self, cwd: &Path, args: &[&str]) -> Value {
        let (code, out, err) = self.run_in(cwd, args);
        assert_eq!(code, 0, "commons {args:?} failed: {err}");
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("not json ({e}): {out}"))
    }

    fn ok(&self, args: &[&str]) -> Value {
        self.ok_in(&self.home, args)
    }

    fn refused(&self, args: &[&str]) -> String {
        let (code, _, err) = self.run_in(&self.home, args);
        assert_eq!(code, 1, "commons {args:?} should be refused: {err}");
        err
    }

    fn db(&self) -> rusqlite::Connection {
        let c = rusqlite::Connection::open(self.data().join("commons.db")).expect("open the store");
        c.busy_timeout(Duration::from_secs(5))
            .expect("busy timeout");
        c
    }
}

fn start() -> World {
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let home = root.path().join("home");
    std::fs::create_dir_all(home.join("Documents").join("projects")).expect("projects");
    let init = Command::new(BIN)
        .args(["init", "--max-claims", "4", "--crew-limit", "8"])
        .env("HOME", &home)
        .env_remove("COMMONS_HOME")
        .output()
        .expect("init");
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let (child, port) = common::spawn_serve(
        Command::new(BIN)
            .args(["serve", "--addr", "127.0.0.1:0"])
            .env("HOME", &home)
            .env_remove("COMMONS_HOME"),
    );
    let server = Service(child);
    let url = format!("http://127.0.0.1:{port}");
    World {
        home,
        url,
        _server: server,
        _root: root,
    }
}

fn git_repo(at: &Path, origin: &str) {
    std::fs::create_dir_all(at).expect("repo dir");
    for args in [vec!["init", "-q"], vec!["remote", "add", "origin", origin]] {
        let ok = Command::new("git")
            .args(&args)
            .current_dir(at)
            .status()
            .expect("git")
            .success();
        assert!(ok, "git {args:?}");
    }
    std::fs::write(at.join("AGENTS.md"), "# Project\n").expect("agents");
}

fn fake_claude(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    sage_testkit::write_executable(&path, &format!("#!/bin/sh\n{body}\n")).expect("script");
    path
}

fn texts(thread: &Value) -> Vec<String> {
    thread["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter_map(|m| m["body"].as_str().map(str::to_owned))
        .collect()
}

/// The manager handle the onboarding wrote into a repository's `.mcp.json` entry.
fn onboarded_handle(repo: &Path) -> String {
    let mcp: Value =
        serde_json::from_str(&std::fs::read_to_string(repo.join(".mcp.json")).expect("mcp.json"))
            .expect("json");
    let args: Vec<String> = mcp["mcpServers"]["commons"]["args"]
        .as_array()
        .expect("args")
        .iter()
        .map(|a| a.as_str().expect("arg").to_owned())
        .collect();
    args[args.iter().position(|a| a == "--as").expect("--as") + 1].clone()
}

#[test]
fn the_onboarding_command_registers_the_wake_unless_it_is_declined() {
    let w = start();
    w.ok(&[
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
    ]);
    let projects = w.home.join("Documents").join("projects");
    let mut repos = Vec::new();
    for name in ["alpha", "beta", "gamma"] {
        let repo = projects.join(name);
        git_repo(&repo, "https://github.com/example-org/example.git");
        repos.push(repo);
    }
    let handles = |w: &World| -> Vec<String> {
        w.ok(&["--as", "nelson", "wake-list"])["targets"]
            .as_array()
            .expect("targets")
            .iter()
            .filter_map(|t| t["handle"].as_str().map(str::to_owned))
            .collect()
    };
    // Without --no-wake the manager's wake is registered, and the report says so.
    let first = w.ok(&[
        "--as",
        "nelson",
        "onboard",
        "alpha",
        "--repo",
        repos[0].to_str().expect("path"),
    ]);
    let alpha = onboarded_handle(&repos[0]);
    assert_eq!(first["wake"], json!("on"), "{first}");
    assert!(
        handles(&w).contains(&alpha),
        "alpha's manager has a wake: {:?}",
        handles(&w)
    );
    // With --no-wake it is not registered, whatever the report says the rest did.
    let second = w.ok(&[
        "--as",
        "nelson",
        "onboard",
        "beta",
        "--repo",
        repos[1].to_str().expect("path"),
        "--no-wake",
    ]);
    let beta = onboarded_handle(&repos[1]);
    assert_eq!(second["wake"], json!("not asked"), "{second}");
    assert!(
        !handles(&w).contains(&beta),
        "beta's manager has no wake: {:?}",
        handles(&w)
    );
    // A second project still gets its wake while another target already exists.
    let third = w.ok(&[
        "--as",
        "nelson",
        "onboard",
        "gamma",
        "--repo",
        repos[2].to_str().expect("path"),
    ]);
    let gamma = onboarded_handle(&repos[2]);
    assert_eq!(third["wake"], json!("on"), "{third}");
    assert!(
        handles(&w).contains(&gamma),
        "gamma's manager has a wake: {:?}",
        handles(&w)
    );
}

#[test]
fn doctor_talks_to_the_url_the_caller_gave_not_the_default_one() {
    let w = start();
    let repo = w.home.join("Documents").join("projects").join("alpha");
    git_repo(&repo, "https://github.com/example-org/alpha.git");
    // The entry names the identity but no url: the caller's own `--url` (here COMMONS_URL)
    // decides where the board is.
    std::fs::write(
        repo.join(".mcp.json"),
        r#"{"mcpServers":{"commons":{"command":"commons","args":["--as","nelson","mcp"]}}}"#,
    )
    .expect("mcp.json");
    let report = w.ok_in(&repo, &["doctor", "--json"]);
    assert_eq!(report["identity"]["handle"], json!("nelson"), "{report}");
    assert_eq!(
        report["identity"]["status"],
        json!("accepted"),
        "the report comes from the board the caller named: {report}"
    );
}

#[test]
fn the_chiefs_tick_writes_the_url_it_was_given_into_the_onboarded_entry() {
    let w = start();
    w.ok(&[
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
    ]);
    let alpha = w.home.join("Documents").join("projects").join("alpha");
    git_repo(&alpha, "https://github.com/example-org/alpha.git");
    let canonical = std::fs::canonicalize(&alpha).expect("canon");
    w.ok_in(
        &alpha,
        &[
            "request-access",
            "--project",
            "alpha",
            "--repo",
            canonical.to_str().expect("path"),
            "--why",
            "alpha needs the board",
        ],
    );
    w.ok(&["--as", "sage", "chief-tick"]);
    let mcp: Value =
        serde_json::from_str(&std::fs::read_to_string(alpha.join(".mcp.json")).expect("mcp.json"))
            .expect("json");
    let args: Vec<String> = mcp["mcpServers"]["commons"]["args"]
        .as_array()
        .expect("args")
        .iter()
        .map(|a| a.as_str().expect("arg").to_owned())
        .collect();
    assert!(
        args.windows(2).any(|p| p[0] == "--url" && p[1] == w.url),
        "the entry reaches the board by the url the tick was given: {args:?}"
    );
}

#[test]
fn a_repository_asks_to_join_the_chief_onboards_it_or_asks_nelson_and_the_agent_is_then_woken_once()
{
    let w = start();
    let projects = w.home.join("Documents").join("projects");
    let alpha = projects.join("alpha");
    let beta = w.home.join("elsewhere").join("beta");
    git_repo(&alpha, "https://github.com/example-org/alpha.git");
    git_repo(&beta, "https://github.com/example-org/beta.git");

    // the owner issues the chief, whose token file the timer uses
    w.ok(&[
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
    ]);

    // 1. a repository with no identity: doctor says so and names the request-access line
    let before = w.ok_in(&alpha, &["doctor", "--json"]);
    assert_eq!(before["identity"], Value::Null, "{before}");
    let next = before["next"].as_str().expect("next");
    assert!(
        next.starts_with("commons request-access --project alpha --repo "),
        "{next}"
    );
    let (code, _, err) = w.run_in(&w.home, &["--as", "nobody", "channel-list"]);
    assert!(
        code == 2 && err.contains("cannot read"),
        "no identity, no token file: {err}"
    );

    // 2. it asks, from the repository, with no identity
    let canonical = std::fs::canonicalize(&alpha).expect("canon");
    let asked = w.ok_in(
        &alpha,
        &[
            "request-access",
            "--project",
            "alpha",
            "--repo",
            canonical.to_str().expect("p"),
            "--why",
            "alpha needs the board",
        ],
    );
    let alpha_request = asked["request"].as_str().expect("id").to_owned();
    let file = w
        .data()
        .join("requests")
        .join(format!("{alpha_request}.json"));
    use std::os::unix::fs::PermissionsExt as _;
    assert_eq!(
        std::fs::metadata(&file).expect("file").permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(w.data().join("requests"))
            .expect("dir")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let again = w.ok_in(
        &alpha,
        &[
            "request-access",
            "--project",
            "alpha",
            "--repo",
            alpha.to_str().expect("p"),
            "--why",
            "still",
        ],
    );
    assert_eq!(
        (again["result"].clone(), again["request"].clone()),
        (json!("updated"), json!(alpha_request)),
        "one request per repository"
    );
    let waiting = w.ok_in(&alpha, &["doctor", "--json"]);
    assert_eq!(waiting["access_request"]["state"], json!("pending"));
    // an outside repository asks too, and a path that is not a git repository is refused
    let beta_asked = w.ok_in(
        &beta,
        &[
            "request-access",
            "--project",
            "beta",
            "--repo",
            beta.to_str().expect("p"),
            "--why",
            "beta too",
        ],
    );
    let beta_request = beta_asked["request"].as_str().expect("id").to_owned();
    let (code, _, err) = w.run_in(
        &w.home,
        &[
            "request-access",
            "--project",
            "x",
            "--repo",
            w.home.to_str().expect("p"),
            "--why",
            "y",
        ],
    );
    assert_eq!(code, 1);
    assert!(err.contains("not a git repository"), "{err}");

    // 3. the chief's tick: the Nelson repository is onboarded, the outside one is sent to #sage
    let tick = w.ok(&["--as", "sage", "chief-tick"]);
    let decisions: Vec<(String, String, String)> = tick["decisions"]
        .as_array()
        .expect("d")
        .iter()
        .map(|d| {
            (
                d["request"].as_str().unwrap_or_default().to_owned(),
                d["decision"].as_str().unwrap_or_default().to_owned(),
                d["rule"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert!(
        decisions.contains(&(
            alpha_request.clone(),
            "approve".into(),
            "onboard-own-repo".into()
        )),
        "{decisions:?}"
    );
    assert!(
        decisions.contains(&(
            beta_request.clone(),
            "escalate".into(),
            "onboard-outside-projects-dir".into()
        )),
        "{decisions:?}"
    );
    assert_eq!(tick["failures"], json!([]));
    let mcp: Value =
        serde_json::from_str(&std::fs::read_to_string(alpha.join(".mcp.json")).expect("mcp"))
            .expect("json");
    let args: Vec<String> = mcp["mcpServers"]["commons"]["args"]
        .as_array()
        .expect("args")
        .iter()
        .map(|a| a.as_str().expect("s").to_owned())
        .collect();
    let handle = args[args.iter().position(|a| a == "--as").expect("--as") + 1].clone();
    assert!(
        !beta.join(".mcp.json").exists(),
        "an outside repository is not onboarded"
    );
    let managers = w.ok(&["--as", "sage", "identity-list", "--kind", "manager"]);
    assert_eq!(
        managers["identities"].as_array().expect("m").len(),
        1,
        "one manager, for alpha only"
    );
    let threads = w.ok(&["--as", "sage", "thread-list", "--channel", "sage"]);
    let titles: Vec<&str> = threads["threads"]
        .as_array()
        .expect("t")
        .iter()
        .filter_map(|t| t["title"].as_str())
        .collect();
    assert!(titles.contains(&"onboarded alpha"), "{titles:?}");
    assert!(
        titles
            .iter()
            .any(|t| t.starts_with("needs Nelson: join request") && t.contains(&beta_request)),
        "{titles:?}"
    );
    let esc = threads["threads"]
        .as_array()
        .expect("t")
        .iter()
        .find(|t| {
            t["title"]
                .as_str()
                .is_some_and(|x| x.contains(&beta_request))
        })
        .expect("esc");
    let esc_body = texts(&w.ok(&[
        "--as",
        "sage",
        "timeline",
        "--thread",
        esc["id"].as_str().expect("id"),
    ]));
    assert!(
        esc_body[0].contains(&format!("commons --as nelson approve {beta_request}"))
            && esc_body[0].contains("onboard-outside-projects-dir"),
        "{esc_body:?}"
    );
    // a second tick changes nothing: no decision, no new thread
    let again = w.ok(&["--as", "sage", "chief-tick"]);
    assert_eq!(again["decisions"], json!([]), "{again}");
    assert_eq!(
        w.ok(&["--as", "sage", "thread-list", "--channel", "sage"])["threads"]
            .as_array()
            .expect("t")
            .len(),
        threads["threads"].as_array().expect("t").len()
    );

    // 4. the agent now has an identity: doctor shows it, and it posts in its channel
    let after = w.ok_in(&alpha, &["doctor", "--json"]);
    assert_eq!(after["identity"]["handle"], json!(handle));
    assert_eq!(after["identity"]["status"], json!("accepted"), "{after}");
    let post_in: Vec<&str> = after["identity"]["can_post_in"]
        .as_array()
        .expect("c")
        .iter()
        .filter_map(|c| c.as_str())
        .collect();
    assert!(
        post_in.contains(&"alpha") && post_in.contains(&"lounge"),
        "{post_in:?}"
    );
    assert_eq!(
        after["onboarded"],
        json!({"mcp_entry": true, "instructions_block": true, "mentions_hook": true})
    );
    assert!(
        after["next"]
            .as_str()
            .expect("n")
            .contains("ready --channel alpha"),
        "{after}"
    );
    let hello = w.ok_in(
        &alpha,
        &[
            "--as",
            &handle,
            "start-thread",
            "--channel",
            "alpha",
            "--title",
            "hello",
            "--body",
            "I am here",
        ],
    );
    assert!(hello["thread"].is_string());
    assert!(std::fs::read_to_string(alpha.join("AGENTS.md"))
        .expect("agents")
        .contains("<!-- commons:begin project=alpha -->"));

    // 4b. a common room: made by the chief, it is open to every identity, issued before or after; a project
    // agent posts there but still not in another project's channel; doctor lists it
    w.ok(&[
        "--as",
        "sage",
        "channel-create",
        "--id",
        "suggestions",
        "--title",
        "Suggestions",
        "--project",
        "commons",
        "--common",
    ]);
    w.ok_in(
        &alpha,
        &[
            "--as",
            &handle,
            "start-thread",
            "--channel",
            "suggestions",
            "--title",
            "an honest opinion",
            "--body",
            "the onboarding line is too long",
        ],
    );
    let forums = w.ok_in(&alpha, &["doctor", "--json"]);
    let rooms: Vec<&str> = forums["identity"]["common_rooms"]
        .as_array()
        .expect("r")
        .iter()
        .filter_map(|r| r.as_str())
        .collect();
    assert_eq!(rooms, ["lounge", "suggestions"], "{forums}");
    w.ok(&[
        "--as",
        "sage",
        "channel-create",
        "--id",
        "other-project",
        "--title",
        "Other",
        "--project",
        "other-project",
    ]);
    let (code, _, err) = w.run_in(
        &alpha,
        &[
            "--as",
            &handle,
            "start-thread",
            "--channel",
            "other-project",
            "--title",
            "x",
        ],
    );
    assert_eq!(code, 1, "{err}");
    let crew = w.ok_in(
        &alpha,
        &[
            "--as",
            &handle,
            "identity-request",
            "--kind",
            "worker",
            "--harness",
            "x",
            "--model",
            "m",
        ],
    );
    let crew_handle = crew["identity"]["handle"]
        .as_str()
        .expect("handle")
        .to_owned();
    w.ok_in(
        &alpha,
        &[
            "--as",
            &crew_handle,
            "start-thread",
            "--channel",
            "suggestions",
            "--title",
            "from a per-run worker",
        ],
    );
    let (crew_code, _, _) = w.run_in(
        &alpha,
        &[
            "--as",
            &crew_handle,
            "start-thread",
            "--channel",
            "other-project",
            "--title",
            "x",
        ],
    );
    assert_eq!(crew_code, 1, "crew stay out of other projects' channels");

    // 5. requests as operations: a channel under its own project is granted, a cross-project one goes to #sage
    let ask = w.ok_in(
        &alpha,
        &[
            "--as",
            &handle,
            "request",
            "--kind",
            "channel",
            "--channel",
            "alpha-research",
            "--reason",
            "a place for the survey",
        ],
    );
    let cross = w.ok_in(
        &alpha,
        &[
            "--as",
            &handle,
            "request",
            "--kind",
            "grant",
            "--channel",
            "sage",
            "--grant",
            "read",
            "--reason",
            "I want to see #sage",
        ],
    );
    let tick = w.ok(&["--as", "sage", "chief-tick"]);
    let rules: Vec<String> = tick["decisions"]
        .as_array()
        .expect("d")
        .iter()
        .map(|d| {
            format!(
                "{}:{}",
                d["decision"].as_str().unwrap_or_default(),
                d["rule"].as_str().unwrap_or_default()
            )
        })
        .collect();
    assert!(
        rules.contains(&"approve:req-channel-own-project".to_owned())
            && rules.contains(&"escalate:req-touches-sage".to_owned()),
        "{rules:?}"
    );
    w.ok_in(
        &alpha,
        &[
            "--as",
            &handle,
            "start-thread",
            "--channel",
            "alpha-research",
            "--title",
            "survey",
        ],
    );
    let reply = texts(&w.ok(&[
        "--as",
        "sage",
        "timeline",
        "--thread",
        ask["thread"].as_str().expect("t"),
    ]));
    assert!(
        reply
            .last()
            .expect("reply")
            .contains("approved by chief under rule `req-channel-own-project`"),
        "{reply:?}"
    );
    let cross_reply = texts(&w.ok(&[
        "--as",
        "sage",
        "timeline",
        "--thread",
        cross["thread"].as_str().expect("t"),
    ]));
    assert!(
        cross_reply
            .last()
            .expect("reply")
            .contains("I asked Nelson in #sage"),
        "{cross_reply:?}"
    );
    assert!(w
        .refused(&[
            "--as",
            "sage",
            "request-decide",
            "--request",
            &cross["request"].to_string(),
            "--decision",
            "approve",
            "--rule",
            "req-touches-sage"
        ])
        .contains("sent to Nelson"));

    // 6. Nelson approves the outside repository, and rejects one with a reason the agent reads
    let approved = w.ok(&["--as", "nelson", "approve", &beta_request]);
    assert_eq!(approved["state"]["state"], json!("approved"));
    assert!(
        beta.join(".mcp.json").exists(),
        "approved by Nelson, onboarded"
    );
    let gamma = w.home.join("elsewhere").join("gamma");
    git_repo(&gamma, "https://github.com/someone/gamma.git");
    let g = w.ok_in(
        &gamma,
        &[
            "request-access",
            "--project",
            "gamma",
            "--repo",
            gamma.to_str().expect("p"),
            "--why",
            "g",
        ],
    );
    let gid = g["request"].as_str().expect("id").to_owned();
    assert!(w
        .refused(&["--as", &handle, "reject", &gid, "--reason", "no"])
        .contains("only the owner"));
    let (code, _, err) = w.run_in(&w.home, &["--as", "nelson", "reject", &gid]);
    assert!(code == 2 && err.contains("needs a reason"), "{err}");
    w.ok(&[
        "--as",
        "nelson",
        "reject",
        &gid,
        "--reason",
        "not one of my projects",
    ]);
    let rejected = w.ok_in(&gamma, &["doctor", "--json"]);
    assert_eq!(rejected["access_request"]["state"], json!("rejected"));
    assert!(
        rejected["next"]
            .as_str()
            .expect("n")
            .contains("not one of my projects"),
        "{rejected}"
    );
    let tick = w.ok(&["--as", "sage", "chief-tick"]);
    assert!(
        !tick["decisions"]
            .as_array()
            .expect("d")
            .iter()
            .any(|d| d["request"] == json!(gid)),
        "a rejected request is never acted on"
    );
    assert!(!gamma.join(".mcp.json").exists());

    // 7. a mention of a sleeping agent: the wake is on from onboarding, and a fake claude answers once
    let wakes = w.ok(&["--as", "sage", "wake-list"]);
    let mine = wakes["targets"]
        .as_array()
        .expect("t")
        .iter()
        .find(|t| t["handle"] == json!(handle))
        .expect("alpha's manager");
    assert_eq!(
        (
            mine["enabled"].clone(),
            mine["target"]["kind"].clone(),
            mine["target"]["model"].clone()
        ),
        (
            json!(true),
            json!("claude-headless"),
            json!("claude-sonnet-5-5")
        )
    );
    let thread = w.ok(&[
        "--as",
        "sage",
        "start-thread",
        "--channel",
        "alpha",
        "--title",
        "the build",
        "--body",
        &format!("@{handle} please look at the build"),
    ]);
    let t = thread["thread"].as_str().expect("t").to_owned();
    let record = alpha.join(".wake-record");
    std::fs::create_dir_all(&record).expect("record");
    let good = fake_claude(&w.home, "claude-good", &format!("echo \"$@\" > {r}/args\npwd > {r}/cwd\nprintf '%s' '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"Looking at the build now.\",\"session_id\":\"fake\"}}'", r = record.display()));
    let bad = fake_claude(&w.home, "claude-bad", "exit 1");
    // a run that fails posts nothing and puts the mention back for a later attempt
    let failed = w.ok(&[
        "--as",
        "sage",
        "wake-tick",
        "--claude",
        bad.to_str().expect("p"),
    ]);
    assert_eq!(failed["wakes"][0]["result"], json!("failed"), "{failed}");
    assert_eq!(
        texts(&w.ok(&["--as", "sage", "timeline", "--thread", &t])).len(),
        1,
        "no reply yet"
    );
    // while the claim is held nobody takes it over; once it has lapsed (the stored claim is made ten minutes old) the next tick does
    let held = w.ok(&[
        "--as",
        "sage",
        "wake-tick",
        "--claude",
        good.to_str().expect("p"),
    ]);
    assert_eq!(
        held["wakes"],
        json!([]),
        "a held claim is not taken over: {held}"
    );
    w.db()
        .execute("UPDATE wakes SET state = json_set(state, '$.at', 0)", [])
        .expect("age the claim");
    w.db()
        .execute(
            "UPDATE wakes SET state = json_set(state, '$.retry_at', 0) WHERE status = 'retrying'",
            [],
        )
        .expect("end the backoff");
    let done = w.ok(&[
        "--as",
        "sage",
        "wake-tick",
        "--claude",
        good.to_str().expect("p"),
    ]);
    assert_eq!(
        (
            done["wakes"][0]["result"].clone(),
            done["wakes"][0]["attempt"].clone()
        ),
        (json!("replied"), json!(2)),
        "{done}"
    );
    let said = w.ok(&["--as", "sage", "timeline", "--thread", &t]);
    assert_eq!(
        texts(&said),
        [
            format!("@{handle} please look at the build"),
            "Looking at the build now.".to_owned()
        ]
    );
    assert_eq!(
        said["messages"][1]["reply_to"], said["messages"][0]["seq"],
        "a threaded reply to the mention"
    );
    let again = w.ok(&[
        "--as",
        "sage",
        "wake-tick",
        "--claude",
        good.to_str().expect("p"),
    ]);
    assert_eq!(again["wakes"], json!([]), "answered once");
    // the fake saw the harness the target names, in the repository, with the board mounted as the identity
    let args = std::fs::read_to_string(record.join("args")).expect("args");
    assert!(
        args.contains("--model claude-sonnet-5-5")
            && args.contains("--strict-mcp-config")
            && args.contains(&format!("\"--as\",\"{handle}\"")),
        "{args}"
    );
    assert!(
        args.contains("You are @") && args.contains("please look at the build"),
        "{args}"
    );
    assert_eq!(
        std::fs::read_to_string(record.join("cwd"))
            .expect("cwd")
            .trim(),
        canonical.to_str().expect("p")
    );
    let _ = std::fs::remove_dir_all(&record);

    // 7b. `@sage` is woken the same way: a request in its thread is the chief's rules (not answered in
    // prose), a plain mention is answered once, and it never mentions Nelson outside #sage
    let sage_repo = w.home.join("Documents").join("projects").join("sage-home");
    std::fs::create_dir_all(&sage_repo).expect("sage repo");
    w.ok(&[
        "--as",
        "nelson",
        "identity-set-wake",
        "--handle",
        "sage",
        "--wake",
        "on",
        "--repo",
        sage_repo.to_str().expect("p"),
    ]);
    let ask = w.ok_in(
        &alpha,
        &[
            "--as",
            &handle,
            "start-thread",
            "--channel",
            "alpha",
            "--title",
            "a question",
            "--body",
            "@sage which branch should I use?",
        ],
    );
    let sage_good = fake_claude(&w.home, "claude-sage", "printf '%s' '{\"type\":\"result\",\"is_error\":false,\"result\":\"Use main; ask @nelson if unsure.\"}'");
    let woke = w.ok(&[
        "--as",
        "sage",
        "wake-tick",
        "--claude",
        sage_good.to_str().expect("p"),
    ]);
    let results: Vec<&str> = woke["wakes"]
        .as_array()
        .expect("w")
        .iter()
        .filter_map(|x| x["result"].as_str())
        .collect();
    assert_eq!(results, ["replied"], "{woke}");
    let answered = texts(&w.ok(&[
        "--as",
        "sage",
        "timeline",
        "--thread",
        ask["thread"].as_str().expect("t"),
    ]));
    assert_eq!(
        answered.last().expect("reply"),
        "Use main; ask nelson if unsure.",
        "Nelson is not mentioned outside #sage"
    );
    // 8. the wake reply marked its own mention read, so the hook no longer shows that thread to a live session; the chief's unread note in another thread still shows
    let hook = Command::new("sh")
        .arg(alpha.join(".claude/hooks/commons-mentions.sh"))
        .arg("UserPromptSubmit")
        .current_dir(&alpha)
        .env("HOME", &w.home)
        .env("COMMONS_URL", &w.url)
        .env("CLAUDE_PROJECT_DIR", &alpha)
        .env(
            "PATH",
            format!(
                "{}:{}",
                Path::new(BIN).parent().expect("dir").display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .expect("hook");
    let printed: Value = serde_json::from_slice(&hook.stdout).unwrap_or_else(|e| {
        panic!(
            "hook printed {:?} ({e})",
            String::from_utf8_lossy(&hook.stdout)
        )
    });
    let context = printed["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .expect("context");
    assert_eq!(
        printed["hookSpecificOutput"]["hookEventName"],
        json!("UserPromptSubmit")
    );
    assert!(
        !context.contains(&format!("- {t} ")) && context.contains("mark-read"),
        "{context}"
    );
    w.ok_in(&alpha, &["--as", &handle, "mark-read", "--all"]);
    let quiet = Command::new(BIN)
        .args(["doctor", "--mentions", "--event", "SessionStart", "--repo"])
        .arg(&alpha)
        .env("HOME", &w.home)
        .env("COMMONS_URL", &w.url)
        .output()
        .expect("hook");
    assert!(
        quiet.stdout.is_empty(),
        "nothing unread, nothing printed: {:?}",
        String::from_utf8_lossy(&quiet.stdout)
    );
}
