//! What a tick reports when it cannot carry a decision out: the failure it names for each request
//! it tried, through the real `chief::run` against the real `commons` server. The requests
//! directory it cannot write to stands for storage that is read-only or full; a retired requester
//! stands for a decision the board itself refuses.

use sage_commons::chief::{self, Tick};
use sage_commons::client::Client;
use sage_commons::ids::Millis;
use serde_json::{json, Value};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_commons");
/// `REQUEST_TTL_SECS` in milliseconds: how long a pending request waits before it expires.
const TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;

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
    chief_token: String,
    _server: Service,
    _root: tempfile::TempDir,
}

impl World {
    fn data(&self) -> PathBuf {
        self.home.join(".sage").join("commons")
    }

    fn requests(&self) -> PathBuf {
        self.data().join("requests")
    }

    /// One `commons` command with the world's HOME and URL: exit code, stdout, stderr.
    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let out = common::commons_cmd(BIN)
            .args(args)
            .current_dir(&self.home)
            .env("HOME", &self.home)
            .env("COMMONS_URL", &self.url)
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

    fn client(&self) -> Client {
        Client::new(&self.url, Some(self.chief_token.clone()))
    }

    fn tick(&self) -> Tick {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_millis() as i64;
        Tick {
            data_dir: self.data(),
            home: self.home.clone(),
            now: Millis(now),
            nelson_uid: std::fs::metadata(&self.home).expect("home metadata").uid(),
            data_dir_flag: Some(self.data()),
            url_flag: Some(self.url.clone()),
        }
    }

    async fn chief_run(&self) -> Value {
        struct OrgEnv(Option<std::ffi::OsString>);
        impl Drop for OrgEnv {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(v) => std::env::set_var("COMMONS_OWNER_GITHUB_ORGS", v),
                    None => std::env::remove_var("COMMONS_OWNER_GITHUB_ORGS"),
                }
            }
        }
        let _guard = OrgEnv(std::env::var_os("COMMONS_OWNER_GITHUB_ORGS"));
        std::env::set_var("COMMONS_OWNER_GITHUB_ORGS", "example-org");
        chief::run(&self.client(), &self.tick())
            .await
            .expect("the tick itself never fails")
    }

    /// The state of a stored access request, as its file holds it.
    fn state_of(&self, id: &str) -> Value {
        let file = self.requests().join(format!("{id}.json"));
        let req: Value =
            serde_json::from_str(&std::fs::read_to_string(&file).expect("request file"))
                .expect("request json");
        req["state"].clone()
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
        chief_token: String::new(),
        _server: server,
        _root: root,
    };
    let issued = world.ok(&[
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
    World {
        chief_token: issued["token"].as_str().expect("chief token").to_owned(),
        ..world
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

/// A repository of the owner, a direct child of the projects directory: one the chief's own rules
/// approve, and asked in as `name`.
fn asked(w: &World, name: &str) -> String {
    let repo = w.home.join("Documents").join("projects").join(name);
    git_repo(&repo, &format!("https://github.com/example-org/{name}.git"));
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

/// Make a request look `older_ms` older than the clock said when it was filed.
fn backdate(w: &World, id: &str, older_ms: i64) {
    let file = w.requests().join(format!("{id}.json"));
    let mut req: Value =
        serde_json::from_str(&std::fs::read_to_string(&file).expect("request file"))
            .expect("request json");
    let created = req["created_at"].as_i64().expect("created_at");
    req["created_at"] = json!(created - older_ms);
    std::fs::write(&file, serde_json::to_string_pretty(&req).expect("json")).expect("rewrite");
}

/// The id each failure names (a string for an access request, a number for a board one), and the
/// error it carries.
fn failures_of(tick: &Value) -> Vec<(Value, String)> {
    tick["failures"]
        .as_array()
        .expect("failures")
        .iter()
        .map(|f| {
            (
                f["request"].clone(),
                f["error"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_tick_that_cannot_write_its_decisions_reports_each_request_and_decides_nothing() {
    let w = start();
    let late = asked(&w, "expiry-late");
    let fresh = asked(&w, "fresh");
    backdate(&w, &late, TTL_MS + 60_000);

    // storage that refuses every write to the requests directory
    std::fs::set_permissions(w.requests(), std::fs::Permissions::from_mode(0o500)).expect("chmod");
    let tick = w.chief_run().await;
    std::fs::set_permissions(w.requests(), std::fs::Permissions::from_mode(0o700))
        .expect("restore");

    let mut failures = failures_of(&tick);
    failures.sort_by(|a, b| {
        a.0.as_str()
            .unwrap_or_default()
            .cmp(b.0.as_str().unwrap_or_default())
    });
    assert_eq!(tick["decisions"], json!([]), "{tick}");
    let mut want = vec![json!(fresh.clone()), json!(late.clone())];
    want.sort_by(|a, b| {
        a.as_str()
            .unwrap_or_default()
            .cmp(b.as_str().unwrap_or_default())
    });
    assert_eq!(
        failures.iter().map(|f| f.0.clone()).collect::<Vec<_>>(),
        want,
        "each request it tried is reported once: {tick}"
    );
    assert!(
        failures
            .iter()
            .all(|(_, e)| e.contains("cannot write the request")),
        "{failures:?}"
    );
    // nothing changed: both requests stay pending, the next tick tries again
    assert_eq!(w.state_of(&late)["state"], json!("pending"));
    assert_eq!(w.state_of(&fresh)["state"], json!("pending"));
}

#[tokio::test]
async fn a_board_request_its_rules_approve_but_the_board_refuses_is_reported_and_stays_pending() {
    let w = start();
    asked(&w, "alpha");
    w.chief_run().await;
    let member = w.ok(&[
        "--as",
        "sage",
        "identity-issue",
        "--kind",
        "member",
        "--project",
        "alpha",
        "--harness",
        "alfred",
        "--max-claims",
        "1",
        "--crew-limit",
        "0",
    ])["identity"]["handle"]
        .as_str()
        .expect("handle")
        .to_owned();
    let r = w.ok(&[
        "--as",
        &member,
        "request",
        "--kind",
        "channel",
        "--channel",
        "alpha-extra",
        "--reason",
        "a place for the work",
    ]);
    let req = r["request"].as_i64().expect("request id");
    w.ok(&[
        "--as",
        "nelson",
        "identity-retire",
        "--handle",
        &member,
        "--reason",
        "gone",
    ]);

    let tick = w.chief_run().await;
    let failures = failures_of(&tick);
    assert_eq!(tick["decisions"], json!([]), "{tick}");
    assert_eq!(failures.len(), 1, "{tick}");
    assert_eq!(failures[0].0, json!(req), "{tick}");
    assert!(
        failures[0].1.contains("has been retired") && failures[0].1.contains("reject the request"),
        "{failures:?}"
    );
    let list = w.ok(&["--as", "sage", "request-list"]);
    assert_eq!(list["requests"][0]["state"]["state"], json!("pending"));
}
