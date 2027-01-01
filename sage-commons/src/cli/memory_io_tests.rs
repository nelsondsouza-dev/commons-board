//! Unit tests for client-side JSONL memory export/import helpers (`ADR-0070` Slices 3–4).

use super::*;
use std::os::unix::fs::symlink;

fn scratch() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace")
        .join("target")
        .join("sage-commons-scratch");
    fs::create_dir_all(&root).expect("scratch root");
    tempfile::tempdir_in(&root).expect("tempdir")
}

fn sample_line(key: &str, body: &str) -> String {
    json!({
        "schema_version": 1, "channel": "sage", "key": key, "rev": 2,
        "kind": "fact", "status": "active", "pinned": false, "title": "T",
        "body": body, "tags": ["a"], "evidence": "e", "superseded_by": null,
        "retract_reason": null, "author": "@sage", "created_at": 1,
        "updated_at": 2, "head_seq": 3
    })
    .to_string()
}

fn sample_entry(key: &str, body: &str) -> MemoryImportEntry {
    MemoryImportEntry {
        schema_version: Some(1),
        key: Slug::new(key).expect("slug"),
        kind: MemoryKind::Fact,
        status: Some(MemoryStatus::Active),
        title: "T".into(),
        body: body.into(),
        tags: vec!["a".into()],
        evidence: Some("e".into()),
        pinned: false,
    }
}

fn collect_batches(
    path: &Path,
    max_file_bytes: u64,
    max_entries: usize,
    max_batch_bytes: usize,
    max_total_entries: usize,
) -> Result<(usize, Vec<Vec<MemoryImportEntry>>), String> {
    collect_batches_line(
        path,
        max_file_bytes,
        max_entries,
        max_batch_bytes,
        max_batch_bytes,
        max_total_entries,
    )
}

fn collect_batches_line(
    path: &Path,
    max_file_bytes: u64,
    max_entries: usize,
    max_batch_bytes: usize,
    max_line_bytes: usize,
    max_total_entries: usize,
) -> Result<(usize, Vec<Vec<MemoryImportEntry>>), String> {
    let mut handle = file::open_regular_file(path)?;
    let limits = file::StreamLimits {
        max_file_bytes,
        max_batch_entries: max_entries,
        max_batch_bytes,
        max_line_bytes,
        max_total_entries,
    };
    let plan = file::validate_jsonl_file(&mut handle, path, limits)?;
    let mut iter = file::JsonlBatchIter::new(&handle, limits, plan);
    let mut out = Vec::new();
    while let Some(b) = iter.next_batch()? {
        assert!(!b.is_empty(), "batch must be non-empty");
        out.push(b);
    }
    Ok((plan.batches, out))
}

#[test]
fn streaming_validate_and_batch_covers_bounds_and_errors() {
    let dir = scratch();
    let p = dir.path().join("in.jsonl");
    let line = sample_line("k-1", "B");
    fs::write(&p, format!("\n{line}\n\n")).expect("write");
    let (bc, batches) = collect_batches(&p, 10_000, 50, 48_000, 100).expect("ok");
    assert_eq!((bc, batches.len(), batches[0].len()), (1, 1, 1));
    fs::write(&p, "\nnot json\n").expect("write");
    assert!(collect_batches(&p, 10_000, 50, 48_000, 100)
        .expect_err("line 2")
        .contains("line 2:"));
    for bad in [
        "   \n",
        "not json",
        r#"{"key":"k-1","kind":"fact","title":"T","body":"B","extra":1}"#,
        r#"{"schema_version":2,"key":"k-1","kind":"fact","title":"T","body":"B"}"#,
        r#"{"status":"retracted","key":"k-1","kind":"fact","title":"T","body":"B"}"#,
    ] {
        fs::write(&p, bad).expect("write");
        assert!(
            collect_batches(&p, 10_000, 50, 48_000, 100).is_err(),
            "{bad}"
        );
    }
    // Duplicate key splits into 2 batches.
    let dup = format!("{}\n{}\n", sample_line("d", "x"), sample_line("d", "x"));
    fs::write(&p, dup).expect("write");
    assert_eq!(
        collect_batches(&p, 10_000, 50, 48_000, 100).expect("dup").0,
        2
    );
    // Exact entry count vs split by count.
    let two = format!("{}\n{}\n", sample_line("a", "x"), sample_line("b", "x"));
    fs::write(&p, two).expect("write");
    assert_eq!(collect_batches(&p, 10_000, 2, 48_000, 100).expect("2").0, 1);
    let three = format!(
        "{}\n{}\n{}\n",
        sample_line("a", "x"),
        sample_line("b", "x"),
        sample_line("c", "x")
    );
    fs::write(&p, three).expect("write");
    assert_eq!(collect_batches(&p, 10_000, 2, 48_000, 100).expect("3").0, 2);
    // Byte-size split boundary.
    let one_len = serde_json::to_vec(&sample_entry("a", "hello"))
        .expect("ser")
        .len()
        + 1;
    let two_hello = format!(
        "{}\n{}\n",
        sample_line("a", "hello"),
        sample_line("b", "hello")
    );
    fs::write(&p, two_hello).expect("write");
    let full_cap = 2 + one_len * 2;
    assert_eq!(
        collect_batches(&p, 10_000, 50, full_cap, 100)
            .expect("exact bytes")
            .0,
        1
    );
    assert_eq!(
        collect_batches(&p, 10_000, 50, full_cap - 1, 100)
            .expect("split bytes")
            .0,
        2
    );
}

#[test]
fn streaming_validate_enforces_file_entry_line_and_utf8_bounds() {
    let dir = scratch();
    let p = dir.path().join("bounds.jsonl");
    let two_hello = format!(
        "{}\n{}\n",
        sample_line("a", "hello"),
        sample_line("b", "hello")
    );
    fs::write(&p, two_hello).expect("write");
    assert!(collect_batches(&p, 10, 50, 48_000, 100)
        .expect_err("file bytes")
        .contains("exceeds limit"));
    assert!(collect_batches(&p, 10_000, 50, 48_000, 1)
        .expect_err("entry cap")
        .contains("entry limit"));
    assert!(collect_batches(&p, 10_000, 50, 20, 100)
        .expect_err("line cap")
        .contains("exceeds line limit"));
    let compact = serde_json::to_string(&sample_entry("a", "hi")).expect("compact");
    for ending in ["\n", "\r\n"] {
        fs::write(&p, format!("{compact}{ending}")).expect("write ending");
        assert_eq!(
            collect_batches_line(&p, 10_000, 50, 48_000, compact.len(), 100)
                .expect("exact with ending")
                .0,
            1
        );
        assert!(
            collect_batches_line(&p, 10_000, 50, 48_000, compact.len() - 1, 100)
                .expect_err("over with ending")
                .contains("exceeds line limit")
        );
    }
    fs::write(&p, [0xffu8, 0xfe, b'\n']).expect("write utf8");
    assert!(collect_batches(&p, 10_000, 50, 48_000, 100)
        .expect_err("utf8 err")
        .contains("UTF-8"));
}

#[test]
fn cursor_pages_client_errors_and_exit_helpers() {
    assert!(check_export_pages(0, 1).is_ok() && check_export_pages(1, 1).is_err());
    let s1 = Slug::new("k-1").expect("slug");
    assert_eq!(
        next_export_cursor(&json!({"truncated": false}), None).expect("done"),
        None
    );
    assert_eq!(
        next_export_cursor(&json!({"truncated": true, "next_after": "k-1"}), None).expect("next"),
        Some(s1.clone())
    );
    assert!(next_export_cursor(&json!({"truncated": true}), None).is_err());
    assert!(
        next_export_cursor(&json!({"truncated": true, "next_after": "k-1"}), Some(&s1)).is_err()
    );
    assert!(
        next_export_cursor(&json!({"truncated": true, "next_after": "BAD SLUG"}), None).is_err()
    );
    let refused = ClientError::Refused(crate::client::Refused {
        code: "c".into(),
        status: 422,
        cause: "why".into(),
        fix: "how".into(),
    });
    assert_eq!(fail_client(refused).0, 1);
    let tr = ClientError::Transport {
        url: "u".into(),
        why: "w".into(),
    };
    assert_eq!(fail_client(tr).0, 2);
    assert_eq!(run_exit(Ok(())), ExitCode::SUCCESS);
    assert_eq!(run_exit(Err((2, "err".into()))), ExitCode::from(2));
}

#[test]
fn regular_file_symlink_atomic_write_and_batch_error_guards() {
    let dir = scratch();
    let file_p = dir.path().join("data.jsonl");
    let missing = dir.path().join("missing.jsonl");
    let sym = dir.path().join("sym.jsonl");
    assert_eq!(parent_dir(Path::new("x.jsonl")), Path::new("."));
    assert_eq!(parent_dir(&file_p), dir.path());
    assert!(file::open_regular_file(&missing).is_err());
    assert!(file::open_regular_file(dir.path()).is_err());
    write_atomic_jsonl(&file_p, &[]).expect("write empty");
    write_atomic_jsonl(&file_p, &["abc".into()]).expect("write abc");
    let tmp = dir.path().join("cleanup.tmp");
    fs::write(&tmp, b"partial").expect("write tmp");
    assert!(finish_atomic(&tmp, &file_p, Err(std::io::Error::other("io"))).is_err());
    assert!(!tmp.exists());
    symlink(&file_p, &sym).expect("symlink");
    let sym_err = file::open_regular_file(&sym).expect_err("symlink err");
    assert!(
        sym_err.contains("must be a regular file (symlinks are refused)"),
        "{sym_err}"
    );
    assert!(write_atomic_jsonl(&sym, &[]).is_err());
    assert!(write_atomic_jsonl(dir.path(), &[]).is_err());
    assert!(write_atomic_jsonl(&dir.path().join("no/such/file.jsonl"), &[]).is_err());

    let mut totals = ImportTotals::default();
    totals
        .add(&json!({"created": 2, "updated": 3, "reactivated": 4, "unchanged": 5, "skipped": 6}));
    totals
        .add(&json!({"created": 1, "updated": 2, "reactivated": 3, "unchanged": 4, "skipped": 5}));
    assert_eq!(
        totals,
        ImportTotals {
            created: 3,
            updated: 5,
            reactivated: 7,
            unchanged: 9,
            skipped: 11,
        }
    );
    let tr0 = format_batch_error(
        ClientError::Transport {
            url: "u".into(),
            why: "w".into(),
        },
        1,
        2,
        0,
        &totals,
    );
    assert_eq!(tr0.0, 2);
    assert!(tr0
        .1
        .contains("batch 1/2 hit a transport error and may have committed"));
    assert!(!tr0.1.contains("earlier batch(es)"));
    let tr1 = format_batch_error(
        ClientError::Transport {
            url: "u".into(),
            why: "w".into(),
        },
        2,
        3,
        1,
        &totals,
    );
    assert!(tr1
        .1
        .contains("batch 2/3 hit a transport error and may have committed"));
    assert!(tr1.1.contains("1 earlier batch(es) already committed"));
    assert!(tr1
        .1
        .contains("created=3, updated=5, reactivated=7, unchanged=9, skipped=11"));
    let ref0 = format_batch_error(
        ClientError::Refused(crate::client::Refused {
            code: "c".into(),
            status: 422,
            cause: "bad".into(),
            fix: "fix".into(),
        }),
        1,
        2,
        0,
        &totals,
    );
    assert_eq!(ref0.0, 1);
    assert!(!ref0.1.contains("partial import"));
    let ref1 = format_batch_error(
        ClientError::Refused(crate::client::Refused {
            code: "c".into(),
            status: 422,
            cause: "bad".into(),
            fix: "fix".into(),
        }),
        2,
        3,
        1,
        &totals,
    );
    assert!(ref1
        .1
        .contains("batch 2/3 failed; 1 earlier batch(es) already committed"));
}

#[test]
fn read_regular_file_bounded_rejects_fifo_without_blocking() {
    let dir = scratch();
    let fifo = dir.path().join("input.fifo");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo");
    assert!(status.success(), "mkfifo failed: {status}");
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let _ = tx.send(file::open_regular_file(&fifo));
    });
    let err = rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("fifo open must not block")
        .expect_err("fifo err");
    assert!(err.contains("regular file"), "{err}");
    handle.join().expect("fifo thread");
}

#[test]
fn pass2_enforces_caps_and_detects_mid_import_file_changes() {
    let dir = scratch();
    let p = dir.path().join("drift.jsonl");
    let a = sample_line("k-a", "one");
    let b = sample_line("k-b", "two");
    let base = format!("{a}\n");
    fs::write(&p, &base).expect("write base");

    let mut f = file::open_regular_file(&p).expect("open");
    let lim_bytes = file::StreamLimits {
        max_file_bytes: base.len() as u64,
        max_batch_entries: 50,
        max_batch_bytes: 48_000,
        max_line_bytes: 65_536,
        max_total_entries: 10,
    };
    let plan = file::validate_jsonl_file(&mut f, &p, lim_bytes).expect("pass 1");
    fs::write(&p, format!("{a}\n{b}\n")).expect("append over bytes");
    let mut it = file::JsonlBatchIter::new(&f, lim_bytes, plan);
    let err = it.next_batch().expect_err("bytes cap");
    assert!(
        err.contains("changed during import") && err.contains("exceeds limit"),
        "{err}"
    );

    let long_a = sample_line("k-a", &"a".repeat(400));
    fs::write(&p, format!("{long_a}\n")).expect("rewrite long_a");
    let mut f = file::open_regular_file(&p).expect("open");
    let lim_entries = file::StreamLimits {
        max_file_bytes: 10_000,
        max_total_entries: 1,
        ..lim_bytes
    };
    let plan = file::validate_jsonl_file(&mut f, &p, lim_entries).expect("pass 1");
    let pair = format!("{a}\n{b}\n");
    assert!(pair.len() as u64 <= plan.bytes);
    fs::write(&p, &pair).expect("append over entries");
    let mut it = file::JsonlBatchIter::new(&f, lim_entries, plan);
    let err = it.next_batch().expect_err("entry cap");
    assert!(
        err.contains("changed during import") && err.contains("entry limit"),
        "{err}"
    );

    assert_eq!(a.len(), b.len());
    fs::write(&p, format!("{a}\n{b}\n")).expect("rewrite distinct pair");
    let mut f = file::open_regular_file(&p).expect("open");
    let lim_wide = file::StreamLimits {
        max_file_bytes: 10_000,
        max_total_entries: 10,
        ..lim_bytes
    };
    let plan = file::validate_jsonl_file(&mut f, &p, lim_wide).expect("pass 1");
    assert_eq!((plan.batches, plan.entries), (1, 2));
    fs::write(&p, format!("{a}\n{a}\n")).expect("rewrite duplicate pair");
    let mut it = file::JsonlBatchIter::new(&f, lim_wide, plan);
    assert!(it.next_batch().expect("first").is_some());
    let err = it.next_batch().expect_err("batch overflow");
    assert!(err.contains("batch count exceeded pass 1"), "{err}");

    for mutated in ["".to_owned(), base.replace("one", "uno")] {
        fs::write(&p, &base).expect("rewrite");
        let mut f = file::open_regular_file(&p).expect("open");
        let plan = file::validate_jsonl_file(&mut f, &p, lim_wide).expect("pass 1");
        let mut w = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&p)
            .expect("trunc");
        w.write_all(mutated.as_bytes()).expect("write mutated");
        drop(w);
        let mut it = file::JsonlBatchIter::new(&f, lim_wide, plan);
        let err = it.next_batch().expect_err("digest mismatch");
        assert!(err.contains("pass 2 did not match pass 1"), "{err}");
    }

    // 4b. Append into a partial last batch fails BEFORE returning that last batch.
    let big = "z".repeat(4_000);
    let partial_3: String = (0..5)
        .map(|i| format!("{}\n", sample_line(&format!("p-{i}"), &big)))
        .collect();
    fs::write(&p, &partial_3).expect("write 5");
    let mut f = file::open_regular_file(&p).expect("open");
    let lim_part = file::StreamLimits {
        max_file_bytes: 100_000,
        max_batch_entries: 2,
        max_batch_bytes: 48_000,
        max_line_bytes: 65_536,
        max_total_entries: 10,
    };
    let plan = file::validate_jsonl_file(&mut f, &p, lim_part).expect("pass 1 partial");
    assert_eq!((plan.batches, plan.entries), (3, 5));
    let mut it = file::JsonlBatchIter::new(&f, lim_part, plan);
    assert_eq!(it.next_batch().expect("b1").expect("some b1").len(), 2);
    let mut app = fs::OpenOptions::new()
        .append(true)
        .open(&p)
        .expect("append open");
    app.write_all(format!("{}\n", sample_line("p-5", &big)).as_bytes())
        .expect("append p-5");
    drop(app);
    assert_eq!(it.next_batch().expect("b2").expect("some b2").len(), 2);
    let err = it.next_batch().expect_err("partial last batch append");
    assert!(err.contains("byte count exceeded pass 1"), "{err}");

    // 4c. Appending enough lines to fill the last batch and trigger would_split fails BEFORE yielding it.
    fs::write(&p, &partial_3).expect("rewrite 5");
    let mut f = file::open_regular_file(&p).expect("open");
    let plan = file::validate_jsonl_file(&mut f, &p, lim_part).expect("pass 1 split byte");
    assert_eq!((plan.batches, plan.entries), (3, 5));
    let mut it = file::JsonlBatchIter::new(&f, lim_part, plan);
    assert_eq!(it.next_batch().expect("b1").expect("some b1").len(), 2);
    assert_eq!(it.next_batch().expect("b2").expect("some b2").len(), 2);
    let mut app = fs::OpenOptions::new()
        .append(true)
        .open(&p)
        .expect("append open");
    app.write_all(
        format!(
            "{}\n{}\n",
            sample_line("p-5", &big),
            sample_line("p-6", &big)
        )
        .as_bytes(),
    )
    .expect("append p-5 and p-6");
    drop(app);
    let err = it.next_batch().expect_err("split-branch byte drift");
    assert!(err.contains("byte count exceeded pass 1"), "{err}");

    // 4d. Entry-count drift hitting would_split within byte budget fails BEFORE yielding batch 1.
    let long_pair = format!(
        "{}\n{}\n",
        sample_line("k-a", &"a".repeat(400)),
        sample_line("k-b", &"b".repeat(400))
    );
    fs::write(&p, &long_pair).expect("write long pair");
    let mut f = file::open_regular_file(&p).expect("open");
    let lim_split = file::StreamLimits {
        max_file_bytes: 10_000,
        max_batch_entries: 2,
        max_batch_bytes: 48_000,
        max_line_bytes: 65_536,
        max_total_entries: 10,
    };
    let plan = file::validate_jsonl_file(&mut f, &p, lim_split).expect("pass 1 split entry");
    assert_eq!((plan.batches, plan.entries), (1, 2));
    let short_triple = format!("{a}\n{b}\n{}\n", sample_line("k-c", "six"));
    assert!(short_triple.len() as u64 <= plan.bytes);
    fs::write(&p, &short_triple).expect("rewrite short triple");
    let mut it = file::JsonlBatchIter::new(&f, lim_split, plan);
    let err = it.next_batch().expect_err("split-branch entry drift");
    assert!(err.contains("entry count exceeded pass 1"), "{err}");

    let mut totals = ImportTotals::default();
    totals
        .add(&json!({"created": 50, "updated": 0, "reactivated": 0, "unchanged": 0, "skipped": 0}));
    assert_eq!(
        format_read_error("boom".into(), 2, 0, &totals),
        (2, "boom".into())
    );
    let (code, msg) = format_read_error("boom".into(), 2, 1, &totals);
    assert_eq!(code, 2);
    assert!(
        msg.contains("partial import: 1/2 batch(es) already committed")
            && msg.contains("created=50")
            && msg.contains("safe to retry"),
        "{msg}"
    );
}

#[tokio::test]
async fn import_jsonl_reports_partial_import_when_file_changes_mid_import() {
    use axum::{extract::State, routing::post, Json, Router};
    use std::sync::{Arc, Mutex};
    let dir = scratch();
    let p = dir.path().join("mid.jsonl");
    let big = "x".repeat(4_000);
    let content: String = (0..20)
        .map(|i| format!("{}\n", sample_line(&format!("k-{i:02}"), &big)))
        .collect();
    fs::write(&p, &content).expect("write");
    let hit = Arc::new(Mutex::new((0usize, p.clone())));
    let app = Router::new()
        .route(
            "/api/commons/v1/ops/memory-import",
            post(
                |State(st): State<Arc<Mutex<(usize, PathBuf)>>>| async move {
                    let mut g = st.lock().expect("lock");
                    g.0 += 1;
                    if g.0 == 1 {
                        fs::write(&g.1, "corrupted-mid-import\n").expect("mutate");
                    }
                    Json(json!({"ok": {"created": 1, "updated": 0, "reactivated": 0, "unchanged": 0, "skipped": 0, "head_seq": 1}}))
                },
            ),
        )
        .with_state(hit);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = rx.await;
            })
            .await;
    });
    let cli = Cli {
        url: format!("http://{addr}"),
        token: Some("tok".into()),
        session_file: None,
        as_handle: None,
        data_dir: Some(dir.path().to_path_buf()),
        command_id: None,
        command: crate::cli::Command::Init(crate::cli::InitArgs {
            max_claims: 1,
            crew_limit: 1,
            memory: crate::cli::MemoryMode::On,
        }),
    };
    let args = ImportArgs {
        channel: Slug::new("sage").expect("slug"),
        file: p,
        skip_existing: false,
    };
    let (code, msg) = import_jsonl_inner(&cli, dir.path(), &args)
        .await
        .expect_err("mid-import change");
    let _ = tx.send(());
    task.await.expect("stop");
    assert_eq!(code, 2);
    assert!(
        msg.contains("partial import: 1/2 batch(es) already committed")
            && msg.contains("created=1")
            && msg.contains("safe to retry"),
        "{msg}"
    );
}
