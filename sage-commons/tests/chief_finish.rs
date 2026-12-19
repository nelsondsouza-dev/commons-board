//! The chief's library surface, driven in process against the real `commons` server: `finish`'s
//! report and note for a request that is not approved yet, and `facts_of`, the facts of a path as
//! a tick would read them.

use sage_commons::access_request;
use sage_commons::chief::{self, Tick};
use sage_commons::client::Client;
use sage_commons::ids::{fresh_command_id, Millis};
use sage_commons::ops::Op;
use serde_json::{json, Value};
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
    chief_token: String,
    _server: Service,
    _root: tempfile::TempDir,
}

impl World {
    fn data(&self) -> PathBuf {
        self.home.join(".sage").join("commons")
    }

    /// One `commons` command with the world's HOME and URL: exit code, stdout, stderr.
    fn run(&self, cwd: &Path, args: &[&str]) -> (i32, String, String) {
        let out = common::commons_cmd(BIN)
            .args(args)
            .current_dir(cwd)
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

    fn ok(&self, cwd: &Path, args: &[&str]) -> Value {
        let (code, out, err) = self.run(cwd, args);
        assert_eq!(code, 0, "commons {args:?} failed: {err}");
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("not json ({e}): {out}"))
    }

    fn client(&self) -> Client {
        Client::new(&self.url, Some(self.chief_token.clone()))
    }

    fn tick(&self) -> Tick {
        let nelson_uid = std::os::unix::fs::MetadataExt::uid(
            &std::fs::metadata(&self.home).expect("home metadata"),
        );
        Tick {
            data_dir: self.data(),
            home: self.home.clone(),
            now: Millis(0),
            nelson_uid,
            data_dir_flag: Some(self.data()),
            url_flag: Some(self.url.clone()),
        }
    }

    /// The timeline of one thread, through the chief's client.
    async fn texts(&self, thread: &str) -> Vec<String> {
        let op = Op::from_parts("timeline", json!({"thread": thread})).expect("op");
        let reply = self
            .client()
            .call(&op, &fresh_command_id())
            .await
            .expect("timeline");
        reply.value["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .filter_map(|m| m["body"].as_str().map(str::to_owned))
            .collect()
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
    let issued = world.ok(
        &world.home,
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

/// A repository of Nelson's, a direct child of the projects directory, asked in as `name`.
fn asked(w: &World, name: &str) -> String {
    let repo = w.home.join("Documents").join("projects").join(name);
    git_repo(
        &repo,
        &format!("https://github.com/dsouzadatalabs/{name}.git"),
    );
    let asked = w.ok(
        &w.home,
        &[
            "request-access",
            "--project",
            name,
            "--repo",
            repo.to_str().expect("repo path"),
            "--why",
            &format!("{name} needs the board"),
        ],
    );
    asked["request"].as_str().expect("request id").to_owned()
}

#[tokio::test]
async fn finishing_a_request_that_is_not_approved_yet_still_notes_it_with_the_rule_it_lacks() {
    let w = start();
    let id = asked(&w, "alpha");
    let dir = access_request::dir_of(&w.data());
    let req = access_request::get(&dir, &id).expect("the pending request");
    assert!(req.state.is_pending(), "{req:?}");
    // the board has somewhere to ask Nelson: the channel the tick itself makes sure of
    w.client()
        .call(
            &Op::from_parts(
                "channel-create",
                json!({"id": "sage", "title": "Sage", "project": "sage"}),
            )
            .expect("op"),
            &fresh_command_id(),
        )
        .await
        .expect("the chief's channel");

    let report = chief::finish(&w.client(), &w.tick(), &req, true)
        .await
        .expect("finish runs onboarding");
    assert_eq!(report["project"], json!("alpha"), "{report}");
    assert!(report["manager"]["handle"].is_string(), "{report}");

    // the note names the request and says the rule it was approved under; the request is not
    // approved, so the rules engine has no rule and the note says so
    let threads = w
        .client()
        .call(
            &Op::from_parts("thread-list", json!({"channel": "sage"})).expect("op"),
            &fresh_command_id(),
        )
        .await
        .expect("thread-list")
        .value;
    let thread = threads["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .find(|t| t["title"] == json!("onboarded alpha"))
        .expect("the note thread")["id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let said = w.texts(&thread).await;
    assert!(
        said[0].contains(&format!("Request {id} was approved under rule `?`.")),
        "{said:?}"
    );
    // and the request file records that onboarding ran
    assert!(
        access_request::get(&dir, &id)
            .expect("request")
            .onboarded
            .is_some(),
        "onboarding was recorded"
    );
}

/// The facts of a real checkout, read the way a tick reads them: the git config may hold a bare
/// git-config line and a fetch line inside the origin section, and the origin is still found.
#[test]
fn the_facts_of_a_path_are_what_a_tick_would_gather_from_the_real_repository() {
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let home = root.path().join("home");
    let repo = home.join("Documents").join("projects").join("gamma");
    git_repo(&repo, "https://github.com/dsouzadatalabs/gamma.git");
    std::fs::write(
        repo.join(".git").join("config"),
        "[core]\n\tbare = false\n[remote \"origin\"]\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n\tmirror\n\turl = git@github.com:dsouzadatalabs/gamma.git\n",
    )
    .expect("a real git config with a bare line");
    let uid = std::os::unix::fs::MetadataExt::uid(&std::fs::metadata(&home).expect("home"));
    let facts = chief::facts_of(&repo, &home, uid);
    assert_eq!(
        facts.origin.as_deref(),
        Some("git@github.com:dsouzadatalabs/gamma.git"),
        "{facts:?}"
    );
    assert_eq!(
        (
            facts.canonical,
            facts.direct_child_of_projects,
            facts.owned_by_nelson,
            facts.git_checkout
        ),
        (true, true, true, true),
        "{facts:?}"
    );
}
