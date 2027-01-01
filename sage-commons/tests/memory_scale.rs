//! Scale and 16-thread contention benchmark for Shared Project Memory (`ADR-0070` Slice 2).
//! Runs a tiny smoke pass under normal CI; set `SAGE_MEMORY_BENCH=1` for full 10k/50k + 16-thread.
#![cfg(feature = "memory")]

use sage_commons::identity::Limits;
use sage_commons::ids::{AgentId, CommandId, Millis, Slug};
use sage_commons::ops::mint::bootstrap_owner;
use sage_commons::ops::{self, Call, Op};
use sage_commons::store::memory::{append_and_upsert, MemoryKind, MemoryStatus, WriteRow};
use sage_commons::store::{self, Store};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

struct BenchStats {
    label: &'static str,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    count: usize,
}

fn percentiles(label: &'static str, mut samples_us: Vec<u128>) -> BenchStats {
    samples_us.sort_unstable();
    let pick = |pct: usize| -> f64 {
        let idx = (samples_us.len().saturating_sub(1) * pct) / 100;
        samples_us[idx] as f64 / 1000.0
    };
    BenchStats {
        label,
        p50_ms: pick(50),
        p95_ms: pick(95),
        p99_ms: pick(99),
        count: samples_us.len(),
    }
}

fn scratch_dir() -> tempfile::TempDir {
    let exe = std::env::current_exe().expect("test binary path");
    let target = exe.ancestors().nth(3).expect("target dir");
    let root = target.join("sage-commons-scratch");
    std::fs::create_dir_all(&root).expect("create scratch root");
    tempfile::tempdir_in(root).expect("create scratch dir")
}

fn run_op(
    store: &Store,
    token: &str,
    name: &str,
    body: Value,
    cmd_id: Option<&str>,
    at: i64,
) -> Value {
    let op = Op::from_parts(name, body).expect("parse op");
    let cid = cmd_id.map(|c| CommandId::new(c).expect("cmd id"));
    let call = Call {
        token: Some(token),
        badge: None,
        command_id: cid.as_ref(),
        now: Millis(at),
        random: 1,
        op: &op,
    };
    ops::run(store, &call).expect("op ok").value
}

fn setup_store(
    rows_per_channel: usize,
    channels: usize,
) -> (tempfile::TempDir, Arc<Store>, String) {
    let dir = scratch_dir();
    let db = dir.path().join("commons.db");
    let store = Arc::new(Store::open(&db).expect("open store"));
    let (owner_id, token) = bootstrap_owner(
        &store,
        Millis(1),
        Limits {
            max_claims: 4,
            crew_limit: 8,
        },
    )
    .expect("bootstrap owner");
    let owner: AgentId = owner_id.id;
    let mut seq = 1i64;
    store.with(|i| {
        let tx = i.conn.unchecked_transaction().expect("tx");
        for c in 0..channels {
            let ch_id = Slug::new(&format!("proj{c}")).expect("slug");
            store::channels::create(
                &tx,
                &ch_id,
                Some(&ch_id),
                &format!("Project {c}"),
                &owner,
                Millis(1),
            )
            .expect("channel");
            for r in 0..rows_per_channel {
                let kind = match r % 5 {
                    0 => MemoryKind::Adr,
                    1 => MemoryKind::Learning,
                    2 => MemoryKind::Preference,
                    3 => MemoryKind::Fact,
                    _ => MemoryKind::DeadEnd,
                };
                let extra = if r % 200 == 0 {
                    " wal_busy_timeout"
                } else {
                    ""
                };
                let title = format!("Memory {c}-{r} sqlite wal latency{extra}");
                let body = format!("Channel {c} row {r} details about indexing and cache.");
                let tags = ["sqlite".to_owned(), format!("grp{}", r % 10)];
                append_and_upsert(
                    &tx,
                    &WriteRow {
                        channel: ch_id.as_str(),
                        key: &format!("k-{r}"),
                        rev: 1,
                        op: "put",
                        kind,
                        status: MemoryStatus::Active,
                        pinned: r < 5,
                        title: &title,
                        body: &body,
                        tags: &tags,
                        evidence: None,
                        superseded_by: None,
                        retract_reason: None,
                        author: &owner,
                        at: Millis(seq),
                    },
                )
                .expect("seed row");
                seq += 1;
            }
        }
        tx.commit().expect("commit");
    });
    (dir, store, token)
}

fn measure_single_thread(store: &Store, token: &str, iters: usize) -> Vec<BenchStats> {
    let mut hyd_full = Vec::with_capacity(iters);
    let mut hyd_same = Vec::with_capacity(iters);
    let mut srch_fts = Vec::with_capacity(iters);
    let mut srch_p2 = Vec::with_capacity(iters);
    let mut srch_list = Vec::with_capacity(iters);
    let mut srch_sel = Vec::with_capacity(iters);
    let mut writes = Vec::with_capacity(iters);
    for i in 0..iters {
        let t0 = Instant::now();
        let h = run_op(
            store,
            token,
            "memory-hydrate",
            json!({"channel": "proj0"}),
            None,
            10,
        );
        hyd_full.push(t0.elapsed().as_micros());
        assert!(
            h["used_bytes"].as_u64().expect("used") <= h["budget_bytes"].as_u64().expect("cap")
        );

        let etag = h["etag"].as_str().expect("etag");
        let t1 = Instant::now();
        let u = run_op(
            store,
            token,
            "memory-hydrate",
            json!({"channel": "proj0", "since": etag}),
            None,
            10,
        );
        hyd_same.push(t1.elapsed().as_micros());
        assert_eq!(u["unchanged"], json!(true));

        let t2 = Instant::now();
        let p1 = run_op(
            store,
            token,
            "memory-search",
            json!({"channel": "proj0", "query": "sqlite wal", "limit": 20}),
            None,
            10,
        );
        srch_fts.push(t2.elapsed().as_micros());

        let cur = p1["next_after"].as_str().expect("next_after");
        let t3 = Instant::now();
        run_op(
            store,
            token,
            "memory-search",
            json!({"channel": "proj0", "query": "sqlite wal", "limit": 20, "after": cur}),
            None,
            10,
        );
        srch_p2.push(t3.elapsed().as_micros());

        let t4 = Instant::now();
        run_op(
            store,
            token,
            "memory-search",
            json!({"channel": "proj0", "kind": "adr", "limit": 20}),
            None,
            10,
        );
        srch_list.push(t4.elapsed().as_micros());

        let t4b = Instant::now();
        run_op(
            store,
            token,
            "memory-search",
            json!({"channel": "proj0", "query": "wal_busy_timeout", "limit": 20}),
            None,
            10,
        );
        srch_sel.push(t4b.elapsed().as_micros());

        let t5 = Instant::now();
        let _written = run_op(
            store,
            token,
            "memory-put",
            json!({
                "channel": "proj0",
                "key": format!("bench-w-{i}"),
                "kind": "fact",
                "title": "Bench write",
                "body": "Measured WAL write",
            }),
            Some(&format!("bench-w-{i}")),
            1000 + i as i64,
        );
        writes.push(t5.elapsed().as_micros());
    }
    vec![
        percentiles("hydrate_full", hyd_full),
        percentiles("hydrate_since", hyd_same),
        percentiles("search_fts_p1", srch_fts),
        percentiles("search_fts_p2", srch_p2),
        percentiles("search_fts_selective", srch_sel),
        percentiles("search_kind_list", srch_list),
        percentiles("write_put", writes),
    ]
}

fn measure_concurrent(
    store: &Arc<Store>,
    token: &str,
    readers: usize,
    writers: usize,
    ops_per_thread: usize,
) -> Vec<BenchStats> {
    let acked = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for r in 0..readers {
        let st = Arc::clone(store);
        let tk = token.to_owned();
        handles.push(thread::spawn(move || {
            let mut lat = Vec::with_capacity(ops_per_thread);
            for i in 0..ops_per_thread {
                let t = Instant::now();
                if i % 2 == 0 {
                    run_op(
                        &st,
                        &tk,
                        "memory-hydrate",
                        json!({"channel": "proj0"}),
                        None,
                        2000,
                    );
                } else {
                    run_op(
                        &st,
                        &tk,
                        "memory-search",
                        json!({"channel": "proj0", "query": "sqlite", "limit": 10}),
                        None,
                        2000 + r as i64,
                    );
                }
                lat.push(t.elapsed().as_micros());
            }
            (true, lat)
        }));
    }
    for w in 0..writers {
        let st = Arc::clone(store);
        let tk = token.to_owned();
        let ack = Arc::clone(&acked);
        handles.push(thread::spawn(move || {
            let mut lat = Vec::with_capacity(ops_per_thread);
            for i in 0..ops_per_thread {
                let key = format!("conc-{w}-{i}");
                let t = Instant::now();
                run_op(
                    &st,
                    &tk,
                    "memory-put",
                    json!({"channel": "proj0", "key": key, "kind": "learning", "title": "Conc", "body": "ok"}),
                    Some(&format!("c-{w}-{i}")),
                    3000 + (w * 1000 + i) as i64,
                );
                lat.push(t.elapsed().as_micros());
                ack.fetch_add(1, Ordering::Relaxed);
            }
            (false, lat)
        }));
    }
    let mut r_lat = Vec::new();
    let mut w_lat = Vec::new();
    for h in handles {
        let (is_reader, lat) = h.join().expect("thread join");
        if is_reader {
            r_lat.extend(lat);
        } else {
            w_lat.extend(lat);
        }
    }
    let expected = writers * ops_per_thread;
    assert_eq!(acked.load(Ordering::Relaxed), expected);
    for w in 0..writers {
        let last = format!("conc-{w}-{}", ops_per_thread - 1);
        run_op(
            store,
            token,
            "memory-get",
            json!({"channel": "proj0", "key": last}),
            None,
            9999,
        );
    }
    vec![
        percentiles("conc_read", r_lat),
        percentiles("conc_write", w_lat),
    ]
}

fn run_scale_suite(
    label: &str,
    rows_per_channel: usize,
    channels: usize,
    readers: usize,
    writers: usize,
    single_iters: usize,
    ops_per_thread: usize,
) {
    let t_seed = Instant::now();
    let (_dir, store, token) = setup_store(rows_per_channel, channels);
    println!(
        "=== {label}: total_rows={} seed_ms={:.1} ===",
        rows_per_channel * channels,
        t_seed.elapsed().as_secs_f64() * 1000.0
    );
    for s in measure_single_thread(&store, &token, single_iters) {
        println!(
            "  {:<20} n={:<4} p50={:.3}ms p95={:.3}ms p99={:.3}ms",
            s.label, s.count, s.p50_ms, s.p95_ms, s.p99_ms
        );
    }
    for s in measure_concurrent(&store, &token, readers, writers, ops_per_thread) {
        println!(
            "  {:<20} n={:<4} p50={:.3}ms p95={:.3}ms p99={:.3}ms",
            s.label, s.count, s.p50_ms, s.p95_ms, s.p99_ms
        );
    }
}

#[test]
fn memory_scale_smoke_or_full_bench() {
    const CASES: &[(&str, usize, usize, usize, usize, usize, usize)] = &[
        ("smoke_100", 50, 2, 6, 2, 5, 5),
        // Leave headroom for 40 single-thread + 4*25 concurrent new keys so each channel ends at 10,000.
        ("10k_1ch", 9_860, 1, 12, 4, 40, 25),
        ("50k_5ch", 9_860, 5, 12, 4, 40, 25),
    ];
    let full = usize::from(std::env::var("SAGE_MEMORY_BENCH").as_deref() == Ok("1"));
    for &(label, rows, ch, r, w, iters, ops) in &CASES[full..1 + 2 * full] {
        run_scale_suite(label, rows, ch, r, w, iters, ops);
    }
}
