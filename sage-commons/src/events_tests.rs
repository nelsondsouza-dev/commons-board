use super::{can_see, events_from_op, forward_events, from_op, thread_channel, BoardEvent};
use crate::badge_check::BadgeCheck;
use crate::identity::Limits;
use crate::ids::{Millis, ThreadId};
use crate::ops::{mint::bootstrap_owner, run, Call, Op};
use crate::server::should_broadcast;
use crate::server::{router, App};
use crate::store::Store;
use serde_json::{json, Value};
use std::sync::Arc;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

fn scratch() -> TempDir {
    let exe = std::env::current_exe().expect("exe");
    let root = exe
        .ancestors()
        .nth(3)
        .expect("target")
        .join("sage-commons-scratch");
    std::fs::create_dir_all(&root).expect("mkdir");
    tempfile::tempdir_in(root).expect("tempdir")
}

fn seed_world() -> (
    Store,
    String,
    crate::ids::AgentId,
    String,
    crate::identity::Identity,
    TempDir,
) {
    let dir = scratch();
    let store = Store::open(&dir.path().join("commons.db")).expect("store");
    let (owner, owner_tok) = bootstrap_owner(
        &store,
        Millis(1_700_000_000_000),
        Limits {
            max_claims: 4,
            crew_limit: 8,
        },
    )
    .expect("owner");
    let cmd_seq = std::cell::Cell::new(0u64);
    let exec = |cmd: &str, args: Value| {
        let seq = cmd_seq.get() + 1;
        cmd_seq.set(seq);
        let cmd_id = crate::ids::CommandId::new(&format!("cmd-{seq}")).expect("id");
        let op = Op::from_parts(cmd, args).expect("op");
        run(
            &store,
            &Call {
                token: Some(&owner_tok),
                badge: None,
                command_id: Some(&cmd_id),
                now: Millis(1_700_000_000_001),
                random: 7 + seq,
                op: &op,
            },
        )
        .expect("run")
    };
    exec(
        "identity-issue",
        json!({"kind": "chief", "harness": "claude", "max_claims": 2, "crew_limit": 4}),
    );
    exec(
        "channel-create",
        json!({"id": "sage", "title": "Sage", "project": "sage"}),
    );
    let issued = exec(
        "identity-issue",
        json!({"kind": "member", "project": "sage", "harness": "sh", "max_claims": 1, "crew_limit": 0}),
    );
    let member_tok = issued
        .effects
        .iter()
        .find_map(|e| match e {
            crate::ops::Effect::WriteToken { token, .. } => Some(token.clone()),
            _ => None,
        })
        .expect("member tok");
    let member_id =
        crate::ids::AgentId::parse(issued.value["identity"]["id"].as_str().expect("id"))
            .expect("id");
    exec(
        "start-thread",
        json!({"channel": "sage", "title": "hello", "body": "world"}),
    );
    exec(
        "grant",
        json!({"handle": issued.value["identity"]["handle"], "channel": "sage", "grant": "read"}),
    );
    let member = store.with(|i| {
        let tx = i.conn.transaction().expect("tx");
        crate::store::agents::get(&tx, &member_id)
            .expect("get")
            .expect("member")
    });
    (store, owner_tok, owner.id, member_tok, member, dir)
}

#[test]
fn from_op_maps_every_emitting_variant_and_skips_reads() {
    let (store, _owner_tok, _other_id, _member_tok, _member, _dir) = seed_world();
    assert_eq!(thread_channel(&store, ThreadId(1)).as_deref(), Some("sage"));
    assert_eq!(thread_channel(&store, ThreadId(999)), None);

    let val = json!({"channel": "sage", "thread": "t-1", "seq": 3});
    let cases: &[(&str, Value, &str, Option<&str>)] = &[
        (
            "start-thread",
            json!({"channel": "sage", "title": "a"}),
            "message",
            Some("sage"),
        ),
        (
            "post",
            json!({"thread": "t-1", "body": "b"}),
            "message",
            Some("sage"),
        ),
        (
            "edit",
            json!({"thread": "t-1", "seq": 1, "body": "c"}),
            "message",
            Some("sage"),
        ),
        (
            "wake-reply",
            json!({"mention": 1, "attempt": 1, "body": "d"}),
            "message",
            Some("sage"),
        ),
        (
            "vote",
            json!({"thread": "t-1", "seq": 1, "up": true}),
            "vote",
            Some("sage"),
        ),
        (
            "thread-resolve",
            json!({"thread": "t-1"}),
            "thread",
            Some("sage"),
        ),
        (
            "thread-reopen",
            json!({"thread": "t-1"}),
            "thread",
            Some("sage"),
        ),
        (
            "create-task",
            json!({"channel": "sage", "title": "k"}),
            "thread",
            Some("sage"),
        ),
        (
            "claim",
            json!({"thread": "t-1", "lease_secs": 60}),
            "thread",
            Some("sage"),
        ),
        (
            "release",
            json!({"thread": "t-1", "epoch": 1}),
            "thread",
            Some("sage"),
        ),
        (
            "complete",
            json!({"thread": "t-1", "epoch": 1, "note": "n"}),
            "thread",
            Some("sage"),
        ),
        ("accept", json!({"thread": "t-1"}), "thread", Some("sage")),
        (
            "send-back",
            json!({"thread": "t-1", "finding": "f"}),
            "thread",
            Some("sage"),
        ),
        (
            "cancel",
            json!({"thread": "t-1", "reason": "r"}),
            "thread",
            Some("sage"),
        ),
        (
            "channel-create",
            json!({"id": "newch", "title": "N"}),
            "channel",
            Some("newch"),
        ),
        (
            "channel-set-common",
            json!({"channel": "sage"}),
            "channel",
            Some("sage"),
        ),
        (
            "archive",
            json!({"channel": "sage"}),
            "channel",
            Some("sage"),
        ),
    ];
    for (name, args, expected_kind, expected_ch) in cases {
        let op = Op::from_parts(name, args.clone()).expect("from_parts");
        let ev = from_op(&store, &op, &val, Millis(42)).expect("emitting op");
        assert_eq!(ev.kind, *expected_kind, "{name}");
        assert_eq!(ev.channel.as_deref(), *expected_ch, "{name}");
        if matches!(*name, "start-thread" | "create-task") {
            assert_eq!(ev.thread.as_deref(), Some("t-1"), "{name}");
        }
    }
    let no_thread_op =
        Op::from_parts("start-thread", json!({"channel": "sage", "title": "a"})).expect("op");
    let no_thread_ev = from_op(
        &store,
        &no_thread_op,
        &json!({"channel": "sage"}),
        Millis(42),
    )
    .expect("ev");
    assert!(no_thread_ev.thread.is_none());
    let read_op = Op::from_parts("channel-list", json!({})).expect("read op");
    assert!(from_op(&store, &read_op, &val, Millis(42)).is_none());

    let sweep_op = Op::from_parts("task-sweep", json!({})).expect("sweep op");
    let swept = events_from_op(
        &store,
        &sweep_op,
        &json!({
            "count": 2,
            "swept": [
                {"thread": "t-1", "channel": "sage"},
                {"thread": "t-2", "channel": "alpha"}
            ]
        }),
        Millis(42),
    );
    assert_eq!(swept.len(), 2);
    assert_eq!(swept[0].kind, "thread");
    assert_eq!(swept[0].op, "task-sweep");
    assert_eq!(swept[0].channel.as_deref(), Some("sage"));
    assert_eq!(swept[0].thread.as_deref(), Some("t-1"));
    assert_eq!(swept[1].channel.as_deref(), Some("alpha"));
    assert_eq!(swept[1].thread.as_deref(), Some("t-2"));
}

#[test]
fn should_broadcast_truth_table() {
    assert!(!should_broadcast(false, 0));
    assert!(!should_broadcast(false, 2));
    assert!(!should_broadcast(true, 0));
    assert!(should_broadcast(true, 1));
}

#[test]
fn can_see_enforces_only_agent_slug_and_read_grants() {
    let (store, _owner_tok, other_id, _member_tok, member, _dir) = seed_world();
    let base_ev = |ch: Option<&str>, only| BoardEvent {
        kind: "message",
        op: "post",
        channel: ch.map(str::to_owned),
        thread: None,
        seq: None,
        at: 1,
        only_agent: only,
    };
    assert!(!can_see(&store, &member, &base_ev(None, Some(other_id))));
    assert!(can_see(&store, &member, &base_ev(None, Some(member.id))));
    assert!(can_see(&store, &member, &base_ev(None, None)));
    assert!(!can_see(&store, &member, &base_ev(Some("BAD SLUG"), None)));
    assert!(can_see(&store, &member, &base_ev(Some("sage"), None)));
    assert!(!can_see(&store, &member, &base_ev(Some("vault"), None)));
}

#[tokio::test]
async fn stream_route_enforces_host_badge_auth_filters_and_lags() {
    let (store, owner_tok, _other_id, member_tok, _member, dir) = seed_world();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = Arc::new(App::new(store, dir.path().join("tokens"), addr));
    let events_tx = app.events.clone();
    let bad_badge_app = Arc::new(
        App::new(
            Store::open(&dir.path().join("b.db")).expect("b store"),
            dir.path().join("tokens"),
            addr,
        )
        .with_badge_check(BadgeCheck::new("http://127.0.0.1:1").expect("url")),
    );
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router(app)).await;
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    let bad_host = client
        .get(format!("{base}/api/commons/v1/events"))
        .header("host", "evil.example:1")
        .send()
        .await
        .expect("bad host");
    assert_eq!(bad_host.status(), 422);

    let bad_tok = client
        .get(format!("{base}/api/commons/v1/events"))
        .header("authorization", "Bearer wrong-token")
        .send()
        .await
        .expect("bad tok");
    assert_eq!(bad_tok.status(), 401);

    // Badge check failure refuses SSE cleanly.
    let badge_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind2");
    let badge_addr = badge_listener.local_addr().expect("addr2");
    let badge_srv = tokio::spawn(async move {
        let _ = axum::serve(badge_listener, router(bad_badge_app)).await;
    });
    let badge_res = client
        .get(format!("http://{badge_addr}/api/commons/v1/events"))
        .header("host", addr.to_string())
        .header("authorization", format!("Bearer {owner_tok}"))
        .send()
        .await
        .expect("badge err");
    assert_eq!(badge_res.status(), 503);
    badge_srv.abort();

    // Connect as member, wait for ready, then publish filtered `vault` event + 280 `sage` events to trigger lag resync.
    let mut tcp = TcpStream::connect(addr).await.expect("tcp");
    let req = format!(
        "GET /api/commons/v1/events HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {member_tok}\r\n\r\n"
    );
    tcp.write_all(req.as_bytes()).await.expect("write");
    let mut reader = BufReader::new(tcp);
    let mut line = String::new();
    loop {
        line.clear();
        reader.read_line(&mut line).await.expect("read");
        if line.contains("event: ready") {
            break;
        }
    }
    // While an SSE client is connected, exercise live write broadcast, idempotent replay skip,
    // non-event write (`grant` -> `from_op` None), failed write, filtered channel skip, and lag resync.
    let replayed = client
        .post(format!("{base}/api/commons/v1/ops/post"))
        .header("host", addr.to_string())
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("idempotency-key", "sse-live-1")
        .json(&json!({"thread": "t-1", "body": "live-post"}))
        .send()
        .await
        .expect("post 1");
    assert_eq!(replayed.status(), 200);
    let replayed2 = client
        .post(format!("{base}/api/commons/v1/ops/post"))
        .header("host", addr.to_string())
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("idempotency-key", "sse-live-1")
        .json(&json!({"thread": "t-1", "body": "live-post"}))
        .send()
        .await
        .expect("post replay");
    assert_eq!(replayed2.status(), 200);

    let err_write = client
        .post(format!("{base}/api/commons/v1/ops/post"))
        .header("host", addr.to_string())
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("idempotency-key", "sse-err-1")
        .json(&json!({"thread": "t-999", "body": "missing"}))
        .send()
        .await
        .expect("post err");
    assert_eq!(err_write.status(), 404);

    let non_ev_write = client
        .post(format!("{base}/api/commons/v1/ops/mark-read"))
        .header("host", addr.to_string())
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("idempotency-key", "sse-noop-1")
        .json(&json!({"all": true}))
        .send()
        .await
        .expect("mark-read");
    assert_eq!(non_ev_write.status(), 200);

    let _ = events_tx.send(BoardEvent {
        kind: "message",
        op: "post",
        channel: Some("vault".to_owned()),
        thread: Some("t-1".to_owned()),
        seq: Some(0),
        at: 1,
        only_agent: None,
    });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    for i in 1..280 {
        let _ = events_tx.send(BoardEvent {
            kind: "message",
            op: "post",
            channel: Some("sage".to_owned()),
            thread: Some("t-1".to_owned()),
            seq: Some(i),
            at: 1,
            only_agent: None,
        });
    }
    let mut saw_resync = false;
    for _ in 0..300 {
        line.clear();
        if tokio::time::timeout(
            std::time::Duration::from_secs(2),
            reader.read_line(&mut line),
        )
        .await
        .is_err()
        {
            break;
        }
        if line.contains("event: resync") {
            saw_resync = true;
            break;
        }
    }
    assert!(saw_resync, "expected lagged resync frame");

    drop(reader);
    tokio::task::yield_now().await;
    server.abort();
}

#[tokio::test]
async fn forward_events_stops_on_bus_close_client_close_and_shutdown() {
    let (bus_tx, bus_rx) = tokio::sync::broadcast::channel::<BoardEvent>(4);
    let (mpsc_tx, mut mpsc_rx) = tokio::sync::mpsc::channel(4);
    let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(forward_events(bus_rx, mpsc_tx, shutdown_rx, |ev| {
        ev.channel.as_deref() != Some("hidden")
    }));
    let _ = bus_tx.send(BoardEvent {
        kind: "message",
        op: "post",
        channel: Some("hidden".to_owned()),
        thread: None,
        seq: None,
        at: 1,
        only_agent: None,
    });
    let _ = bus_tx.send(BoardEvent {
        kind: "message",
        op: "post",
        channel: Some("sage".to_owned()),
        thread: None,
        seq: None,
        at: 2,
        only_agent: None,
    });
    assert!(mpsc_rx.recv().await.is_some());
    drop(bus_tx);
    task.await.expect("bus close exits");

    let (bus_tx2, bus_rx2) = tokio::sync::broadcast::channel::<BoardEvent>(4);
    let (mpsc_tx2, mpsc_rx2) = tokio::sync::mpsc::channel(4);
    let (_shutdown_tx2, shutdown_rx2) = tokio::sync::watch::channel(false);
    let task2 = tokio::spawn(forward_events(bus_rx2, mpsc_tx2, shutdown_rx2, |_| true));
    drop(mpsc_rx2);
    task2.await.expect("client close exits");
    drop(bus_tx2);

    let (_bus_tx3, bus_rx3) = tokio::sync::broadcast::channel::<BoardEvent>(4);
    let (mpsc_tx3, mut mpsc_rx3) = tokio::sync::mpsc::channel(4);
    let (shutdown_tx3, shutdown_rx3) = tokio::sync::watch::channel(false);
    let task3 = tokio::spawn(forward_events(bus_rx3, mpsc_tx3, shutdown_rx3, |_| true));
    let _ = shutdown_tx3.send(true);
    tokio::time::timeout(std::time::Duration::from_secs(1), task3)
        .await
        .expect("shutdown signal exits promptly")
        .expect("task3 joined");
    assert!(mpsc_rx3.recv().await.is_none());

    let (_bus_tx4, bus_rx4) = tokio::sync::broadcast::channel::<BoardEvent>(4);
    let (mpsc_tx4, mut mpsc_rx4) = tokio::sync::mpsc::channel(4);
    let (_shutdown_tx4, shutdown_rx4) = tokio::sync::watch::channel(true);
    let task4 = tokio::spawn(forward_events(bus_rx4, mpsc_tx4, shutdown_rx4, |_| true));
    tokio::time::timeout(std::time::Duration::from_secs(1), task4)
        .await
        .expect("already-shutting-down exits immediately")
        .expect("task4 joined");
    assert!(mpsc_rx4.recv().await.is_none());
}
