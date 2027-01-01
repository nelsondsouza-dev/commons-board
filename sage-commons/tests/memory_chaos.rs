//! Real-binary `SIGKILL` chaos durability and client-side JSONL roundtrip tests (`ADR-0070` Slice 3).
#![cfg(feature = "memory")]

use serde_json::{json, Value};
use std::os::unix::fs::symlink;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_commons");

struct ServeGuard {
    child: Option<Child>,
    url: String,
    dir: PathBuf,
    _tmp: tempfile::TempDir,
}

fn start_child(dir: &Path) -> (Child, String) {
    let mut cmd = common::commons_cmd(BIN);
    cmd.args(["--data-dir"])
        .arg(dir)
        .args(["serve", "--addr", "127.0.0.1:0"])
        .env_remove("COMMONS_TOKEN")
        .env_remove("SAGE_BADGE_URL")
        .env_remove("SAGE_BADGE_REQUIRED")
        .stdout(Stdio::null());
    let (child, port) = common::spawn_serve(&mut cmd);
    (child, format!("http://127.0.0.1:{port}"))
}

impl ServeGuard {
    fn start_existing(dir: PathBuf, tmp: tempfile::TempDir) -> Self {
        let (child, url) = start_child(&dir);
        Self {
            child: Some(child),
            url,
            dir,
            _tmp: tmp,
        }
    }

    fn fresh() -> (Self, String) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace")
            .join("target")
            .join("sage-commons-scratch");
        std::fs::create_dir_all(&root).expect("create scratch root");
        let tmp = tempfile::tempdir_in(&root).expect("tempdir");
        let dir = tmp.path().join("commons");
        let init = common::commons_cmd(BIN)
            .args(["--data-dir"])
            .arg(&dir)
            .args(["init", "--max-claims", "4", "--crew-limit", "8"])
            .env_remove("COMMONS_TOKEN")
            .output()
            .expect("commons init");
        assert!(
            init.status.success(),
            "init failed: {}",
            String::from_utf8_lossy(&init.stderr)
        );
        let owner = std::fs::read_to_string(dir.join("tokens").join("nelson"))
            .expect("owner token")
            .trim()
            .to_owned();
        (Self::start_existing(dir, tmp), owner)
    }

    fn restart(&mut self) {
        let (child, url) = start_child(&self.dir);
        self.child = Some(child);
        self.url = url;
    }

    fn sigkill_and_restart(&mut self) {
        let mut child = self.child.take().expect("running child");
        child.kill().expect("SIGKILL");
        let status = child.wait().expect("wait SIGKILL");
        assert_eq!(status.signal(), Some(9), "expected SIGKILL, got {status:?}");
        self.restart();
    }

    fn run_raw(url: &str, dir: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
        common::commons_cmd(BIN)
            .args(["--url", url, "--data-dir"])
            .arg(dir)
            .args(args)
            .env_remove("COMMONS_TOKEN")
            .env_remove("SAGE_BADGE_URL")
            .env_remove("SAGE_BADGE_REQUIRED")
            .output()
    }

    fn cli(&self, who: &str, args: &[&str], cmd_id: Option<&str>) -> (i32, String, String) {
        let mut full = vec!["--as", who];
        if let Some(id) = cmd_id {
            full.extend(["--command-id", id]);
        }
        full.extend_from_slice(args);
        let out = Self::run_raw(&self.url, &self.dir, &full).expect("run commons cli");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn ok(&self, who: &str, args: &[&str]) -> Value {
        let (code, out, err) = self.cli(who, args, None);
        assert_eq!(code, 0, "commons {args:?} failed ({code}): {err}\n{out}");
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("not json ({e}): {out}"))
    }

    fn create_ch(&self, who: &str, id: &str) {
        self.ok(
            who,
            &[
                "channel-create",
                "--id",
                id,
                "--title",
                id,
                "--project",
                "sage",
            ],
        );
    }

    fn import_args(ch: &str, items: Vec<Value>) -> Vec<String> {
        let mut args = vec!["memory-import".into(), "--channel".into(), ch.into()];
        for item in items {
            args.push("--entry".into());
            args.push(item.to_string());
        }
        args
    }
}

impl Drop for ServeGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn sigkill_after_acked_puts_and_imports_preserves_every_entry_and_fts5() {
    let (mut srv, _owner) = ServeGuard::fresh();
    let chief = srv.ok(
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
    let ch_handle = chief["identity"]["handle"]
        .as_str()
        .expect("chief handle")
        .to_owned();
    srv.create_ch(&ch_handle, "chaos");
    for i in 0..20 {
        let key = format!("put-{i:02}");
        let title = format!("Put {i} chaosneedle");
        srv.ok(
            &ch_handle,
            &[
                "memory-put",
                "--channel",
                "chaos",
                "--key",
                &key,
                "--kind",
                "fact",
                "--title",
                &title,
                "--body",
                "durable write",
            ],
        );
    }
    let items: Vec<Value> = (0..25)
        .map(|i| json!({"schema_version": 1, "key": format!("imp-{i:02}"), "kind": "learning", "title": format!("Imp {i} chaosneedle"), "body": "durable batch import"}))
        .collect();
    let imp_args = ServeGuard::import_args("chaos", items);
    let imp_refs: Vec<&str> = imp_args.iter().map(String::as_str).collect();
    let (ic, iout, ierr) = srv.cli(&ch_handle, &imp_refs, Some("chaos-imp-1"));
    assert_eq!(ic, 0, "import failed: {ierr}");
    assert_eq!(
        serde_json::from_str::<Value>(&iout).expect("imp json")["created"],
        json!(25)
    );

    srv.sigkill_and_restart();
    let conn = rusqlite::Connection::open(srv.dir.join("commons.db")).expect("open db");
    let check: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .expect("integrity_check");
    assert_eq!(check, "ok");
    drop(conn);

    let exp = srv.ok(&ch_handle, &["memory-export", "--channel", "chaos"]);
    assert_eq!(exp["entries"].as_array().expect("entries").len(), 45);
    let srch = srv.ok(
        &ch_handle,
        &[
            "memory-search",
            "--channel",
            "chaos",
            "--query",
            "chaosneedle",
            "--limit",
            "50",
        ],
    );
    assert_eq!(srch["memories"].as_array().expect("mems").len(), 45);
    let hyd = srv.ok(&ch_handle, &["memory-hydrate", "--channel", "chaos"]);
    assert!(hyd["included_count"].as_u64().expect("inc") > 0);
    // Replay exact command_id after SIGKILL restart.
    let (rc, rout, rerr) = srv.cli(&ch_handle, &imp_refs, Some("chaos-imp-1"));
    assert_eq!(rc, 0, "replay failed: {rerr}");
    assert_eq!(
        serde_json::from_str::<Value>(&rout).expect("json")["created"],
        json!(25)
    );
    // Fresh command_id re-import is content-idempotent (0 created, 25 unchanged).
    let reimp = srv.ok(&ch_handle, &imp_refs);
    assert_eq!(
        (reimp["created"].clone(), reimp["unchanged"].clone()),
        (json!(0), json!(25))
    );
}

#[test]
fn sigkill_mid_write_storm_loses_zero_acked_writes_and_recovers_cleanly() {
    let (mut srv, _owner) = ServeGuard::fresh();
    srv.create_ch("nelson", "storm");
    let url = srv.url.clone();
    let dir = srv.dir.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let acked = Arc::new(Mutex::new(Vec::<String>::new()));
    let inflight = Arc::new(Mutex::new(None::<(String, String)>));
    let w_stop = Arc::clone(&stop);
    let w_acked = Arc::clone(&acked);
    let w_inflight = Arc::clone(&inflight);
    let w_url = url.clone();
    let w_dir = dir.clone();
    let writer = std::thread::spawn(move || {
        let mut i = 0u32;
        while !w_stop.load(Ordering::Relaxed) {
            let key = format!("sw-{i:04}");
            let cid = format!("sw-cmd-{i:04}");
            *w_inflight.lock().expect("lock") = Some((key.clone(), cid.clone()));
            let args = [
                "--as",
                "nelson",
                "--command-id",
                &cid,
                "memory-put",
                "--channel",
                "storm",
                "--key",
                &key,
                "--kind",
                "fact",
                "--title",
                "stormneedle",
                "--body",
                "concurrent write",
            ];
            if ServeGuard::run_raw(&w_url, &w_dir, &args).is_ok_and(|o| o.status.success()) {
                w_acked.lock().expect("lock").push(key);
            } else {
                break;
            }
            i += 1;
        }
    });
    let r_stop = Arc::clone(&stop);
    let reader = std::thread::spawn(move || {
        while !r_stop.load(Ordering::Relaxed) {
            let _ = ServeGuard::run_raw(
                &url,
                &dir,
                &["--as", "nelson", "memory-hydrate", "--channel", "storm"],
            );
        }
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while acked.lock().expect("lock").len() < 10 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        acked.lock().expect("lock").len() >= 10,
        "too few acked writes"
    );
    let mut child = srv.child.take().expect("child");
    child.kill().expect("SIGKILL");
    let status = child.wait().expect("wait");
    assert_eq!(status.signal(), Some(9));
    stop.store(true, Ordering::Relaxed);
    let _ = writer.join();
    let _ = reader.join();

    srv.restart();
    let exp = srv.ok(
        "nelson",
        &["memory-export", "--channel", "storm", "--limit", "200"],
    );
    let saved: Vec<String> = exp["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|e| e["key"].as_str().expect("key").to_owned())
        .collect();
    for key in acked.lock().expect("lock").iter() {
        assert!(saved.contains(key), "lost acked write `{key}`");
    }
    let last = inflight.lock().expect("lock").clone();
    let (key, cid) = last.expect("inflight write recorded");
    let (rc, _, rerr) = srv.cli(
        "nelson",
        &[
            "memory-put",
            "--channel",
            "storm",
            "--key",
            &key,
            "--kind",
            "fact",
            "--title",
            "stormneedle",
            "--body",
            "concurrent write",
        ],
        Some(&cid),
    );
    assert_eq!(rc, 0, "inflight command_id replay failed: {rerr}");
}

#[test]
fn jsonl_cli_roundtrip_multi_page_multi_batch_and_error_guards() {
    let (mut srv, _owner) = ServeGuard::fresh();
    for ch in ["src-ch", "dst-ch"] {
        srv.create_ch("nelson", ch);
    }
    for batch_idx in 0..2 {
        let items: Vec<Value> = (0..30)
            .map(|i| {
                let n = batch_idx * 30 + i;
                json!({"key": format!("j-{n:02}"), "kind": "preference", "title": format!("Entry {n}"), "body": "x".repeat(600)})
            })
            .collect();
        let args = ServeGuard::import_args("src-ch", items);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        srv.ok("nelson", &refs);
    }
    let out_path = srv.dir.join("export.jsonl");
    let out_s = out_path.to_str().expect("utf8");
    let exp = srv.ok(
        "nelson",
        &["memory-export-jsonl", "--channel", "src-ch", "--out", out_s],
    );
    assert_eq!(exp["exported"], json!(60));
    // Stdout export mode works too.
    let (sc, sout, serr) = srv.cli(
        "nelson",
        &["memory-export-jsonl", "--channel", "src-ch"],
        None,
    );
    assert_eq!(sc, 0, "stdout export failed: {serr}");
    assert_eq!(sout.lines().count(), 60);
    // Multi-batch import into dst-ch (60 > 50).
    let imp1 = srv.ok(
        "nelson",
        &[
            "memory-import-jsonl",
            "--channel",
            "dst-ch",
            "--file",
            out_s,
        ],
    );
    assert_eq!(
        (imp1["batches"].clone(), imp1["created"].clone()),
        (json!(2), json!(60))
    );
    // Second import is fully idempotent.
    let imp_args = [
        "memory-import-jsonl",
        "--channel",
        "dst-ch",
        "--file",
        out_s,
    ];
    let imp2 = srv.ok("nelson", &imp_args);
    assert_eq!(
        (
            imp2["created"].clone(),
            imp2["updated"].clone(),
            imp2["unchanged"].clone()
        ),
        (json!(0), json!(0), json!(60))
    );
    // Update one entry in each batch: --skip-existing skips them, default updates both.
    let edited = std::fs::read_to_string(&out_path)
        .expect("read export")
        .replace("\"Entry 0\"", "\"Entry 0 v2\"")
        .replace("\"Entry 55\"", "\"Entry 55 v2\"");
    std::fs::write(&out_path, edited).expect("write edited");
    let skip_args = [
        "memory-import-jsonl",
        "--channel",
        "dst-ch",
        "--file",
        out_s,
        "--skip-existing",
    ];
    let imp_skip = srv.ok("nelson", &skip_args);
    assert_eq!(
        (imp_skip["updated"].clone(), imp_skip["skipped"].clone()),
        (json!(0), json!(2))
    );
    let imp3 = srv.ok("nelson", &imp_args);
    assert_eq!(
        (imp3["updated"].clone(), imp3["unchanged"].clone()),
        (json!(2), json!(58))
    );
    // Partial-batch failure: 50 clean entries in batch 1 commit, secret in batch 2 refuses and reports it.
    let partial = srv.dir.join("partial.jsonl");
    let mut plines: Vec<String> = (0..50)
        .map(|i| {
            json!({"key": format!("pb-{i:02}"), "kind": "fact", "title": "P", "body": "ok"})
                .to_string()
        })
        .collect();
    let fake_sec = ["GITHUB_TOKEN", "=", "ghp_0123456789abcdef"].concat();
    plines
        .push(json!({"key": "pb-bad", "kind": "fact", "title": "P", "body": fake_sec}).to_string());
    std::fs::write(&partial, format!("{}\n", plines.join("\n"))).expect("write partial");
    let ppath = partial.to_str().expect("utf8");
    let (pc, _, perr) = srv.cli(
        "nelson",
        &[
            "memory-import-jsonl",
            "--channel",
            "dst-ch",
            "--file",
            ppath,
        ],
        None,
    );
    assert_eq!(pc, 1, "expected refusal: {perr}");
    assert!(
        perr.contains("batch 2/2 failed; 1 earlier batch(es) already committed"),
        "{perr}"
    );
    let sym = srv.dir.join("sym.jsonl");
    symlink(&out_path, &sym).expect("symlink");
    let sym_s = sym.to_str().expect("utf8");
    let bad = srv.dir.join("bad.jsonl");
    std::fs::write(&bad, "not json\n").expect("write bad");
    for args in [
        ["memory-export-jsonl", "--channel", "src-ch", "--out", sym_s],
        [
            "memory-import-jsonl",
            "--channel",
            "dst-ch",
            "--file",
            sym_s,
        ],
        [
            "memory-import-jsonl",
            "--channel",
            "dst-ch",
            "--file",
            bad.to_str().expect("utf8"),
        ],
    ] {
        assert_eq!(srv.cli("nelson", &args, None).0, 2);
    }
    // Control-character 8192-byte legal body must round-trip cleanly over export/import JSONL.
    let ctrl_body = "\u{0001}".repeat(8_192);
    srv.ok(
        "nelson",
        &[
            "memory-put",
            "--channel",
            "src-ch",
            "--key",
            "ctrl-max",
            "--kind",
            "fact",
            "--title",
            "Ctrl",
            "--body",
            &ctrl_body,
        ],
    );
    let ctrl_out = srv.dir.join("ctrl.jsonl");
    let ctrl_s = ctrl_out.to_str().expect("utf8");
    srv.ok(
        "nelson",
        &[
            "memory-export-jsonl",
            "--channel",
            "src-ch",
            "--out",
            ctrl_s,
        ],
    );
    let ctrl_imp = srv.ok(
        "nelson",
        &[
            "memory-import-jsonl",
            "--channel",
            "dst-ch",
            "--file",
            ctrl_s,
        ],
    );
    assert_eq!(ctrl_imp["created"], json!(1));
    let ctrl_got = srv.ok(
        "nelson",
        &["memory-get", "--channel", "dst-ch", "--key", "ctrl-max"],
    );
    assert_eq!(ctrl_got["body"].as_str(), Some(ctrl_body.as_str()));
    drop(srv.child.take().map(|mut c| {
        let _ = c.kill();
        c.wait()
    }));
}

#[test]
fn init_respects_commons_memory_env_and_fails_closed_on_invalid_value() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace")
        .join("target")
        .join("sage-commons-scratch");
    std::fs::create_dir_all(&root).expect("scratch");
    let tmp = tempfile::tempdir_in(&root).expect("tempdir");
    let check_init = |name: &str, val: &str| {
        let dir = tmp.path().join(name);
        let out = common::commons_cmd(BIN)
            .args(["--data-dir"])
            .arg(&dir)
            .args(["init", "--max-claims", "2", "--crew-limit", "4"])
            .env("COMMONS_MEMORY", val)
            .output()
            .expect("commons init");
        (dir, out)
    };
    let (d_off, o_off) = check_init("off", "off");
    assert!(
        o_off.status.success(),
        "{}",
        String::from_utf8_lossy(&o_off.stderr)
    );
    let (d_on, o_on) = check_init("on", "on");
    assert!(
        o_on.status.success(),
        "{}",
        String::from_utf8_lossy(&o_on.stderr)
    );
    let (_d_bad, o_bad) = check_init("bad", "bogus");
    assert_eq!(o_bad.status.code(), Some(2));
    let has_tbl = |db: PathBuf| {
        let conn = rusqlite::Connection::open(db).expect("open db");
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'memory_heads')",
            [],
            |r| r.get::<_, i64>(0),
        )
        .expect("query")
            != 0
    };
    assert!(!has_tbl(d_off.join("commons.db")));
    assert!(has_tbl(d_on.join("commons.db")));
}
