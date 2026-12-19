//! End to end for the local commands (`doctor`, `chief-tick`, `wake-tick`, `approve`, `reject`),
//! through the real binary on a test port: the text report of `doctor` without `--json`, and every
//! refusal path of the four commands that run on this machine — no token file, a kind that may not
//! run the command, a `HOME` that cannot be read, and a request that does not exist or was
//! decided already.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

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

    /// One `commons` command with this world's board and data dir, but the `HOME` it is given:
    /// exit code, stdout, stderr. The data dir travels in `COMMONS_HOME`, so a broken `HOME`
    /// breaks exactly what the command reads from `HOME`.
    fn run(&self, args: &[&str], home: &Path) -> (i32, String, String) {
        let out = common::commons_cmd(BIN)
            .args(args)
            .current_dir(&self.home)
            .env("HOME", home)
            .env("COMMONS_URL", &self.url)
            .env("COMMONS_HOME", self.data())
            .output()
            .expect("run commons");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn ok(&self, args: &[&str]) -> Value {
        let (code, out, err) = self.run(args, &self.home);
        assert_eq!(code, 0, "commons {args:?} failed: {err}");
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("not json ({e}): {out}"))
    }
}

fn start() -> World {
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).expect("home");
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
    let w = World {
        home,
        url,
        _server: server,
        _root: root,
    };
    // the owner issues the chief, whose token file the timer uses, and a project with a member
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
    w.ok(&[
        "--as",
        "sage",
        "channel-create",
        "--id",
        "sage",
        "--title",
        "Sage",
        "--project",
        "sage",
    ]);
    w
}

/// A git repository for `request-access`.
fn git_repo(at: &Path) {
    std::fs::create_dir_all(at).expect("repo dir");
    let ok = Command::new("git")
        .args(["init", "-q"])
        .current_dir(at)
        .status()
        .expect("git")
        .success();
    assert!(ok, "git init");
}

const NOWHERE: &str = "/nonexistent-home-for-tests";

#[test]
fn doctor_prints_the_text_report_when_json_is_not_asked() {
    let w = start();
    let (code, out, err) = w.run(&["doctor"], &w.home);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("repository ") && out.contains("identity "),
        "the text report, not json: {out}"
    );
    assert!(
        out.contains("next") && !out.trim_start().starts_with('{'),
        "a text line per field, ending in the next command: {out}"
    );
}

#[test]
fn chief_tick_refuses_an_identity_whose_token_file_is_missing() {
    let w = start();
    let (code, _, err) = w.run(&["--as", "ghost", "chief-tick"], &w.home);
    assert_eq!(code, 2, "{err}");
    assert!(
        err.contains("tokens/ghost") && err.contains("Fix:"),
        "{err}"
    );
}

#[test]
fn chief_tick_runs_as_the_chief_only() {
    let w = start();
    let (code, _, err) = w.run(&["--as", "nelson", "chief-tick"], &w.home);
    assert_eq!(code, 1, "{err}");
    assert!(
        err.contains("chief-tick runs as the chief") && err.contains("owner"),
        "{err}"
    );
}

#[test]
fn chief_tick_needs_as_handle() {
    let w = start();
    let (code, _, err) = w.run(&["chief-tick"], &w.home);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("--as <handle>"), "{err}");
}

#[test]
fn chief_tick_reports_a_home_it_cannot_read() {
    let w = start();
    let (code, _, err) = w.run(&["--as", "sage", "chief-tick"], Path::new(NOWHERE));
    assert_eq!(code, 2, "{err}");
    assert!(
        err.contains("cannot read") && err.contains(NOWHERE),
        "{err}"
    );
}

#[test]
fn approve_refuses_an_identity_whose_token_file_is_missing_and_needs_as_handle() {
    let w = start();
    let (code, _, err) = w.run(&["--as", "ghost", "approve", "ar-0"], &w.home);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("tokens/ghost"), "{err}");
    let (code, _, err) = w.run(&["approve", "ar-0"], &w.home);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("--as <handle>"), "{err}");
}

#[test]
fn approve_of_an_unknown_request_is_refused() {
    let w = start();
    let (code, _, err) = w.run(&["--as", "nelson", "approve", "ar-000000000000"], &w.home);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("no access request"), "{err}");
}

#[test]
fn approve_of_a_real_request_reports_a_home_it_cannot_read() {
    let w = start();
    let repo = w.home.join("alpha");
    git_repo(&repo);
    let asked = w.ok(&[
        "request-access",
        "--project",
        "alpha",
        "--repo",
        repo.to_str().expect("repo path"),
        "--why",
        "alpha needs the board",
    ]);
    let id = asked["request"].as_str().expect("request id").to_owned();
    let (code, _, err) = w.run(&["--as", "nelson", "approve", &id], Path::new(NOWHERE));
    assert_eq!(code, 2, "{err}");
    assert!(
        err.contains("cannot read") && err.contains(NOWHERE),
        "{err}"
    );
}

#[test]
fn wake_tick_refuses_an_identity_whose_token_file_is_missing() {
    let w = start();
    let (code, _, err) = w.run(&["--as", "ghost", "wake-tick"], &w.home);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("tokens/ghost"), "{err}");
}

#[test]
fn wake_tick_runs_as_the_owner_or_the_chief_only() {
    let w = start();
    let v = w.ok(&[
        "--as",
        "sage",
        "identity-issue",
        "--kind",
        "member",
        "--project",
        "sage",
        "--harness",
        "alfred",
        "--max-claims",
        "1",
        "--crew-limit",
        "0",
    ]);
    let member = v["identity"]["handle"].as_str().expect("handle").to_owned();
    let (code, _, err) = w.run(&["--as", &member, "wake-tick"], &w.home);
    assert_eq!(code, 1, "{err}");
    assert!(
        err.contains("wake-tick runs as the owner or the chief") && err.contains("member"),
        "{err}"
    );
}

#[test]
fn wake_tick_needs_as_handle() {
    let w = start();
    let (code, _, err) = w.run(&["wake-tick"], &w.home);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("--as <handle>"), "{err}");
}

#[test]
fn reject_of_a_decided_request_is_refused_with_its_state() {
    let w = start();
    let repo = w.home.join("decided");
    git_repo(&repo);
    let asked = w.ok(&[
        "request-access",
        "--project",
        "decided",
        "--repo",
        repo.to_str().expect("repo path"),
        "--why",
        "decided needs the board",
    ]);
    let id = asked["request"].as_str().expect("request id").to_owned();
    let (code, _, err) = w.run(
        &["--as", "nelson", "reject", &id, "--reason", "not mine"],
        &w.home,
    );
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = w.run(
        &["--as", "nelson", "reject", &id, "--reason", "again"],
        &w.home,
    );
    assert_eq!(code, 1, "{err}");
    assert!(
        err.contains("already rejected") && err.contains("does not change"),
        "{err}"
    );
}
