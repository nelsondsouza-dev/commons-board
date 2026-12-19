//! End to end for the chief's tick (`commons --as sage chief-tick`), through the real binary on a
//! test port with a temp `HOME`: what expires, what is retried after a failed onboarding, what is
//! sent to Nelson and how it names him, the exact reason a refused request carries, and the
//! budget of one tick (twenty decisions, the rest deferred; only requests the chief may still act
//! on spend it).

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_commons");

/// `REQUEST_TTL_SECS` in milliseconds: how long a pending request waits before it expires.
const TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// One day in milliseconds, for a request that is neither fresh nor expiring.
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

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

    /// One `commons` command with the world's HOME and URL: exit code, stdout, stderr.
    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let out = common::commons_cmd(BIN)
            .args(args)
            .current_dir(&self.home)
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

    fn ok(&self, args: &[&str]) -> Value {
        let (code, out, err) = self.run(args);
        assert_eq!(code, 0, "commons {args:?} failed: {err}");
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("not json ({e}): {out}"))
    }

    fn refused(&self, args: &[&str]) -> String {
        let (code, _, err) = self.run(args);
        assert_eq!(code, 1, "commons {args:?} should be refused: {err}");
        err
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
    let world = World {
        home,
        url,
        _server: server,
        _root: root,
    };
    // the owner issues the chief, whose token file the timer uses
    world.ok(&[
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
    world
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

/// A repository of the owner, a direct child of the projects directory: one the chief's own rules
/// approve.
fn own_repo(w: &World, name: &str) -> PathBuf {
    let at = w.home.join("Documents").join("projects").join(name);
    git_repo(&at, &format!("https://github.com/example-org/{name}.git"));
    at
}

/// A repository outside the projects directory: one the chief sends to the owner.
fn outside_repo(w: &World, name: &str) -> PathBuf {
    let at = w.home.join("elsewhere").join(name);
    git_repo(&at, &format!("https://github.com/example-org/{name}.git"));
    at
}

/// Ask for the repository to join as `name` (the project slug is the repository's name).
fn ask(w: &World, name: &str, repo: &Path) -> String {
    let asked = w.ok(&[
        "request-access",
        "--project",
        name,
        "--repo",
        repo.to_str().expect("repo path"),
        "--why",
        &format!("{name} needs the board"),
    ]);
    asked["request"].as_str().expect("request id").to_owned()
}

/// Make a request look `older_ms` older than the clock said when it was filed, as the tick would
/// see it a day (or a week) later.
fn backdate(w: &World, id: &str, older_ms: i64) {
    let file = w.data().join("requests").join(format!("{id}.json"));
    let mut req: Value =
        serde_json::from_str(&std::fs::read_to_string(&file).expect("request file"))
            .expect("request json");
    let created = req["created_at"].as_i64().expect("created_at");
    req["created_at"] = json!(created - older_ms);
    std::fs::write(&file, serde_json::to_string_pretty(&req).expect("json")).expect("rewrite");
}

/// The state of a stored access request, as its file holds it.
fn state_of(w: &World, id: &str) -> Value {
    let file = w.data().join("requests").join(format!("{id}.json"));
    let req: Value = serde_json::from_str(&std::fs::read_to_string(&file).expect("request file"))
        .expect("request json");
    req["state"].clone()
}

/// The decisions of a tick, as `(request, kind, decision, rule, note)`.
fn decisions_of(tick: &Value) -> Vec<(String, String, String, String, String)> {
    tick["decisions"]
        .as_array()
        .expect("decisions")
        .iter()
        .map(|d| {
            (
                d["request"].as_str().unwrap_or_default().to_owned(),
                d["kind"].as_str().unwrap_or_default().to_owned(),
                d["decision"].as_str().unwrap_or_default().to_owned(),
                d["rule"].as_str().unwrap_or_default().to_owned(),
                d["note"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

/// The decisions one request got, as `(kind, decision, rule, note)`.
fn decisions_for(tick: &Value, id: &str) -> Vec<(String, String, String, String)> {
    decisions_of(tick)
        .into_iter()
        .filter(|d| d.0 == id)
        .map(|(_, kind, decision, rule, note)| (kind, decision, rule, note))
        .collect()
}

fn texts(thread: &Value) -> Vec<String> {
    thread["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter_map(|m| m["body"].as_str().map(str::to_owned))
        .collect()
}

/// Issue a member of `project` and return its handle (the token file the CLI finds itself).
fn member_of(w: &World, project: &str) -> String {
    let v = w.ok(&[
        "--as",
        "sage",
        "identity-issue",
        "--kind",
        "member",
        "--project",
        project,
        "--harness",
        "alfred",
        "--max-claims",
        "1",
        "--crew-limit",
        "0",
    ]);
    v["identity"]["handle"].as_str().expect("handle").to_owned()
}

#[test]
fn a_pending_access_request_nobody_decided_in_a_week_expires_and_one_inside_the_week_does_not() {
    let w = start();
    let late = own_repo(&w, "expiry-late");
    let within = own_repo(&w, "expiry-in-week");
    let late_id = ask(&w, "expiry-late", &late);
    let within_id = ask(&w, "expiry-in-week", &within);
    // a minute past the week, and a minute inside it
    backdate(&w, &late_id, TTL_MS + 60_000);
    backdate(&w, &within_id, TTL_MS - 60_000);

    let tick = w.ok(&["--as", "sage", "chief-tick"]);
    assert_eq!(tick["failures"], json!([]), "{tick}");
    assert_eq!(
        decisions_for(&tick, &late_id),
        vec![(
            "access".into(),
            "expire".into(),
            "onboard-expired".into(),
            "nobody decided it in time".into()
        )],
        "{tick}"
    );
    assert_eq!(
        state_of(&w, &late_id)["state"],
        json!("expired"),
        "the expired request never changes again"
    );
    // the one still inside the week is onboarded instead: nothing was expired early
    assert_eq!(
        decisions_for(&tick, &within_id),
        vec![(
            "access".into(),
            "approve".into(),
            "onboard-own-repo".into(),
            "project expiry-in-week".into()
        )],
        "{tick}"
    );
    assert_eq!(state_of(&w, &within_id)["state"], json!("approved"));
}

#[test]
fn an_approved_request_that_onboarding_did_not_finish_is_finished_by_the_next_tick() {
    let w = start();
    let alpha = own_repo(&w, "retry");
    let id = ask(&w, "retry", &alpha);
    // the owner approves; onboarding fails on a `.mcp.json` it cannot merge, and the request
    // stays approved and unfinished
    std::fs::write(alpha.join(".mcp.json"), "not json").expect("break the mcp file");
    let err = w.refused(&["--as", "nelson", "approve", &id]);
    assert!(err.contains("is not a JSON object"), "{err}");
    assert_eq!(state_of(&w, &id)["state"], json!("approved"), "{err}");

    // the tick retries what the owner left: onboarding runs, and the report says so
    std::fs::write(alpha.join(".mcp.json"), "{}").expect("repair the mcp file");
    let tick = w.ok(&["--as", "sage", "chief-tick"]);
    assert_eq!(tick["failures"], json!([]), "{tick}");
    assert_eq!(
        decisions_for(&tick, &id),
        vec![(
            "access".into(),
            "finish".into(),
            "owner".into(),
            "onboarding retried".into()
        )],
        "{tick}"
    );
    let mcp: Value =
        serde_json::from_str(&std::fs::read_to_string(alpha.join(".mcp.json")).expect("mcp file"))
            .expect("mcp json");
    assert!(
        mcp["mcpServers"]["commons"].is_object(),
        "the repository took the MCP entry: {mcp}"
    );
    assert!(
        std::fs::read_to_string(alpha.join("AGENTS.md"))
            .expect("agents")
            .contains("<!-- commons:begin project=retry -->"),
        "the repository took the instructions"
    );
}

#[test]
fn an_escalated_join_request_asks_nelson_by_name_with_the_commands_to_decide() {
    let w = start();
    let beta = outside_repo(&w, "beta");
    let id = ask(&w, "beta", &beta);

    let tick = w.ok(&["--as", "sage", "chief-tick"]);
    assert_eq!(tick["failures"], json!([]), "{tick}");
    assert_eq!(
        decisions_for(&tick, &id),
        vec![(
            "access".into(),
            "escalate".into(),
            "onboard-outside-projects-dir".into(),
            "the repository is not directly under ~/Documents/projects".into()
        )],
        "{tick}"
    );

    let threads = w.ok(&["--as", "sage", "thread-list", "--channel", "sage"]);
    let esc = threads["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .find(|t| t["title"].as_str().is_some_and(|x| x.contains(&id)))
        .expect("the thread that asks Nelson");
    let body = texts(&w.ok(&[
        "--as",
        "sage",
        "timeline",
        "--thread",
        esc["id"].as_str().expect("thread id"),
    ]));
    assert!(
        body[0].starts_with("@nelson an agent asks to join Commons as project `beta` from "),
        "the owner is named at the top: {body:?}"
    );
    assert!(
        body[0].contains(&format!("commons --as nelson approve {id}")),
        "the command to decide it is there: {body:?}"
    );
}

#[test]
fn an_escalated_request_nobody_decided_in_a_week_expires_anyway() {
    let w = start();
    let beta = outside_repo(&w, "latebeta");
    let id = ask(&w, "latebeta", &beta);
    w.ok(&["--as", "sage", "chief-tick"]);
    assert_eq!(state_of(&w, &id)["state"], json!("pending"));

    // a week with no answer, even from Nelson: the tick ends the wait
    backdate(&w, &id, TTL_MS + 60_000);
    let tick = w.ok(&["--as", "sage", "chief-tick"]);
    assert_eq!(tick["failures"], json!([]), "{tick}");
    assert_eq!(
        decisions_for(&tick, &id),
        vec![(
            "access".into(),
            "expire".into(),
            "onboard-expired".into(),
            "nobody decided it in time".into()
        )],
        "{tick}"
    );
    assert_eq!(state_of(&w, &id)["state"], json!("expired"));
}

#[test]
fn the_chief_rejects_a_board_request_with_the_exact_reason_its_rule_gave() {
    let w = start();
    let alpha = own_repo(&w, "rejects");
    ask(&w, "rejects", &alpha);
    w.ok(&["--as", "sage", "chief-tick"]);
    let member = member_of(&w, "rejects");
    // a member may never hold `manage`, on its own project's channel: refused, not the owner's
    let asked = w.ok(&[
        "--as",
        &member,
        "request",
        "--kind",
        "grant",
        "--channel",
        "rejects",
        "--grant",
        "manage",
        "--reason",
        "I want to manage",
    ]);
    let req = asked["request"].as_i64().expect("request id").to_string();

    let tick = w.ok(&["--as", "sage", "chief-tick"]);
    assert_eq!(tick["failures"], json!([]), "{tick}");
    assert_eq!(
        decisions_for(&tick, &req),
        vec![(
            "request".into(),
            "reject".into(),
            "req-over-ceiling".into(),
            "a member may never hold `manage`".into()
        )],
        "{tick}"
    );
    let reply = texts(&w.ok(&[
        "--as",
        "sage",
        "timeline",
        "--thread",
        asked["thread"].as_str().expect("thread"),
    ]));
    assert!(
        reply.last().expect("reply").contains(
            "rejected by chief under rule `req-over-ceiling`: a member may never hold `manage`"
        ),
        "{reply:?}"
    );
}

#[test]
fn the_chief_decides_twenty_access_requests_in_one_tick_and_defers_the_rest() {
    let w = start();
    let mut ids = Vec::new();
    for n in 1..=21 {
        let name = format!("queue{n:02}");
        let repo = own_repo(&w, &name);
        ids.push(ask(&w, &name, &repo));
    }

    let tick = w.ok(&["--as", "sage", "chief-tick"]);
    assert_eq!(tick["deferred"], json!(1), "{tick}");
    assert_eq!(tick["failures"], json!([]), "{tick}");
    let ds = decisions_of(&tick);
    assert_eq!(ds.len(), 20, "{ds:?}");
    assert!(
        ds.iter()
            .all(|d| d.2 == "approve" && d.3 == "onboard-own-repo"),
        "{ds:?}"
    );
}

#[test]
fn the_chief_decides_twenty_board_requests_in_one_tick_and_defers_the_rest() {
    let w = start();
    let alpha = own_repo(&w, "budget");
    ask(&w, "budget", &alpha);
    w.ok(&["--as", "sage", "chief-tick"]);
    let members: Vec<String> = (0..5).map(|_| member_of(&w, "budget")).collect();
    for n in 1..=21 {
        let who = &members[((n - 1) / 5) as usize];
        w.ok(&[
            "--as",
            who,
            "request",
            "--kind",
            "channel",
            "--channel",
            &format!("budget-{n}"),
            "--reason",
            "a place for the work",
        ]);
    }

    let tick = w.ok(&["--as", "sage", "chief-tick"]);
    assert_eq!(tick["deferred"], json!(1), "{tick}");
    assert_eq!(tick["failures"], json!([]), "{tick}");
    let ds = decisions_of(&tick);
    assert_eq!(ds.len(), 20, "{ds:?}");
    assert!(
        ds.iter()
            .all(|d| d.2 == "approve" && d.3 == "req-channel-own-project"),
        "{ds:?}"
    );
}

#[test]
fn only_requests_the_chief_may_still_act_on_spend_the_tick() {
    let w = start();
    // one already onboarded, one waiting for Nelson, and (below) one Nelson rejected
    let alpha = own_repo(&w, "settled");
    let alpha_id = ask(&w, "settled", &alpha);
    let wander = outside_repo(&w, "wanderer");
    let wander_id = ask(&w, "wanderer", &wander);
    let first = w.ok(&["--as", "sage", "chief-tick"]);
    assert_eq!(first["failures"], json!([]), "{first}");
    assert_eq!(
        decisions_for(&first, &alpha_id),
        vec![(
            "access".into(),
            "approve".into(),
            "onboard-own-repo".into(),
            "project settled".into()
        )],
        "{first}"
    );
    assert_eq!(
        decisions_for(&first, &wander_id),
        vec![(
            "access".into(),
            "escalate".into(),
            "onboard-outside-projects-dir".into(),
            "the repository is not directly under ~/Documents/projects".into()
        )],
        "{first}"
    );
    // the escalated one is a day old: inside the week, so not expired and not the chief's
    backdate(&w, &wander_id, DAY_MS);
    let gone = own_repo(&w, "declined");
    let gone_id = ask(&w, "declined", &gone);
    w.ok(&[
        "--as",
        "nelson",
        "reject",
        &gone_id,
        "--reason",
        "not one of my projects",
    ]);
    // twenty fresh ones, exactly the tick's budget
    let fresh: Vec<String> = (1..=20)
        .map(|n| {
            let name = format!("queue{n:02}");
            let repo = own_repo(&w, &name);
            ask(&w, &name, &repo)
        })
        .collect();

    let tick = w.ok(&["--as", "sage", "chief-tick"]);
    assert_eq!(tick["deferred"], json!(0), "{tick}");
    assert_eq!(tick["failures"], json!([]), "{tick}");
    let ds = decisions_of(&tick);
    assert_eq!(ds.len(), 20, "{ds:?}");
    let mut decided: Vec<String> = ds.iter().map(|d| d.0.clone()).collect();
    decided.sort();
    let mut want = fresh.clone();
    want.sort();
    assert_eq!(
        decided, want,
        "the tick spent itself only on the fresh ones"
    );
    // and the three it left alone did not change
    assert_eq!(state_of(&w, &alpha_id)["state"], json!("approved"));
    let wander_state = state_of(&w, &wander_id);
    assert_eq!(
        (
            wander_state["state"].clone(),
            wander_state["escalated"].clone()
        ),
        (json!("pending"), json!(true)),
        "a request with Nelson stays out of the tick"
    );
    assert_eq!(state_of(&w, &gone_id)["state"], json!("rejected"));
}
