//! Runtime and compile-time pluggability tests for shared project memory (`COMMONS-MEMORY-4`).

use crate::identity::Limits;
use crate::ids::Millis;
use crate::ops::{self, mint::bootstrap_owner, specs_for};
use crate::server::{self, App};
use crate::store::Store;
use serde_json::Value;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

fn table_exists(store: &Store, name: &str) -> bool {
    store.with(|i| {
        i.conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = ?1)",
                [name],
                |r| r.get::<_, i64>(0),
            )
            .expect("sqlite_master query")
            != 0
    })
}

fn assert_no_memory_ops(v: &Value) {
    assert!(v["ops"]
        .as_array()
        .expect("ops")
        .iter()
        .all(|o| !ops::is_memory_op_name(o["name"].as_str().unwrap_or(""))));
}

#[tokio::test]
async fn runtime_memory_off_skips_tables_hides_ops_and_refuses_memory_calls() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace")
        .join("target")
        .join("sage-commons-scratch");
    std::fs::create_dir_all(&root).expect("scratch");
    let dir = tempfile::tempdir_in(&root).expect("tempdir");
    let store = Store::open_with_memory(&dir.path().join("commons.db"), false).expect("store");
    assert!(!store.memory_enabled());
    for tbl in ["memory_heads", "memory_revisions", "memory_fts"] {
        assert!(!table_exists(&store, tbl), "unexpected table {tbl}");
    }
    assert!(ops::is_memory_op_name("memory-put"));
    assert!(!ops::is_memory_op_name("channel-list"));
    assert!(specs_for(&store)
        .iter()
        .all(|s| !ops::is_memory_op_name(s.name)));
    let (_owner, secret) = bootstrap_owner(
        &store,
        Millis(1_000),
        Limits {
            max_claims: 4,
            crew_limit: 4,
        },
    )
    .expect("owner");
    let (_who, callable_ops) =
        ops::callable(&store, &secret, None, Millis(2_000)).expect("callable");
    assert!(callable_ops.iter().all(|s| !ops::is_memory_op_name(s.name)));
    let listener =
        tokio::net::TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .await
            .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = Arc::new(App::new(store, dir.path().join("tokens"), addr));
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, server::router(app))
            .with_graceful_shutdown(async {
                let _ = stop_rx.await;
            })
            .await;
    });
    let http = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("client");
    let base = format!("http://{addr}");
    let v_anon: Value = http
        .get(format!("{base}/api/commons/v1/ops"))
        .send()
        .await
        .expect("anon")
        .json()
        .await
        .expect("json");
    assert_no_memory_ops(&v_anon);
    let v_auth: Value = http
        .get(format!("{base}/api/commons/v1/ops"))
        .bearer_auth(&secret)
        .send()
        .await
        .expect("auth")
        .json()
        .await
        .expect("json");
    assert_no_memory_ops(&v_auth);
    let unauth_resp = http
        .post(format!("{base}/api/commons/v1/ops/memory-get"))
        .json(&serde_json::json!({"channel": "sage", "key": "k"}))
        .send()
        .await
        .expect("unauth post");
    assert_eq!(unauth_resp.status(), reqwest::StatusCode::UNAUTHORIZED);
    let bad_tok_resp = http
        .post(format!("{base}/api/commons/v1/ops/memory-get"))
        .bearer_auth("wrong-token")
        .json(&serde_json::json!({"channel": "sage", "key": "k"}))
        .send()
        .await
        .expect("bad token post");
    assert_eq!(bad_tok_resp.status(), reqwest::StatusCode::UNAUTHORIZED);
    let resp = http
        .post(format!("{base}/api/commons/v1/ops/memory-put"))
        .bearer_auth(&secret)
        .json(&serde_json::json!({}))
        .send()
        .await
        .expect("post");
    assert_eq!(resp.status(), reqwest::StatusCode::UNPROCESSABLE_ENTITY);
    let v_post: Value = resp.json().await.expect("json");
    assert!(
        v_post["refused"]["cause"]
            .as_str()
            .unwrap_or("")
            .contains("disabled"),
        "{v_post}"
    );
    let ok_resp = http
        .post(format!("{base}/api/commons/v1/ops/channel-list"))
        .bearer_auth(&secret)
        .json(&serde_json::json!({}))
        .send()
        .await
        .expect("channel-list post");
    assert_eq!(ok_resp.status(), reqwest::StatusCode::OK);
    let _ = stop_tx.send(());
    task.await.expect("server stopped cleanly");
}

#[cfg(feature = "memory")]
#[test]
fn off_then_on_then_off_preserves_existing_board_and_memory_data() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace")
        .join("target")
        .join("sage-commons-scratch");
    std::fs::create_dir_all(&root).expect("scratch");
    let dir = tempfile::tempdir_in(&root).expect("tempdir");
    let db = dir.path().join("reopen.db");
    let run_op = |store: &Store, token: &str, name: &str, body: Value, cid: &str| {
        let op = ops::Op::from_parts(name, body).expect("op");
        let id = crate::ids::CommandId::new(cid).expect("cid");
        let call = ops::Call {
            token: Some(token),
            badge: None,
            command_id: Some(&id),
            now: Millis(5_000),
            random: 7,
            op: &op,
        };
        ops::run(store, &call)
    };
    let s1 = Store::open_with_memory(&db, false).expect("open off 1");
    let (_o, secret) = bootstrap_owner(
        &s1,
        Millis(1_000),
        Limits {
            max_claims: 4,
            crew_limit: 4,
        },
    )
    .expect("owner");
    run_op(
        &s1,
        &secret,
        "channel-create",
        serde_json::json!({"id": "proj", "title": "Proj", "project": "proj"}),
        "c1",
    )
    .expect("ch");
    run_op(
        &s1,
        &secret,
        "start-thread",
        serde_json::json!({"channel": "proj", "title": "Hello", "body": "Existing post"}),
        "c2",
    )
    .expect("th");
    assert!(!table_exists(&s1, "memory_heads"));
    drop(s1);

    let s2 = Store::open_with_memory(&db, true).expect("open on");
    assert!(table_exists(&s2, "memory_heads"));
    let feed = run_op(
        &s2,
        &secret,
        "channel-feed",
        serde_json::json!({"channel": "proj"}),
        "c3",
    )
    .expect("feed");
    assert_eq!(feed.value["threads"].as_array().expect("threads").len(), 1);
    run_op(
        &s2,
        &secret,
        "memory-put",
        serde_json::json!({"channel": "proj", "key": "k1", "kind": "fact", "title": "T", "body": "Persisted"}),
        "c4",
    )
    .expect("put");
    drop(s2);

    let s3 = Store::open_with_memory(&db, false).expect("open off 2");
    assert!(run_op(
        &s3,
        &secret,
        "channel-feed",
        serde_json::json!({"channel": "proj"}),
        "c5"
    )
    .is_ok());
    let err = run_op(
        &s3,
        &secret,
        "memory-get",
        serde_json::json!({"channel": "proj", "key": "k1"}),
        "c6",
    )
    .expect_err("off");
    assert_eq!(err.render().code, "bad_request");
    drop(s3);

    let s4 = Store::open_with_memory(&db, true).expect("open on 2");
    let got = run_op(
        &s4,
        &secret,
        "memory-get",
        serde_json::json!({"channel": "proj", "key": "k1"}),
        "c7",
    )
    .expect("get");
    assert_eq!(got.value["body"], serde_json::json!("Persisted"));
}

#[cfg(feature = "memory")]
#[test]
fn ops_run_refuses_memory_op_when_store_disables_memory() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace")
        .join("target")
        .join("sage-commons-scratch");
    std::fs::create_dir_all(&root).expect("scratch");
    let dir = tempfile::tempdir_in(&root).expect("tempdir");
    let store = Store::open_with_memory(&dir.path().join("commons.db"), false).expect("store");
    let (_owner, secret) = bootstrap_owner(
        &store,
        Millis(1_000),
        Limits {
            max_claims: 4,
            crew_limit: 4,
        },
    )
    .expect("owner");
    let cases = [
        (
            "memory-put",
            serde_json::json!({"channel": "sage", "key": "k", "kind": "fact", "title": "t", "body": "b"}),
        ),
        (
            "memory-retract",
            serde_json::json!({"channel": "sage", "key": "k", "reason": "r"}),
        ),
        (
            "memory-get",
            serde_json::json!({"channel": "sage", "key": "k"}),
        ),
        ("memory-search", serde_json::json!({})),
        ("memory-hydrate", serde_json::json!({"channel": "sage"})),
        ("memory-export", serde_json::json!({"channel": "sage"})),
        (
            "memory-import",
            serde_json::json!({"channel": "sage", "entries": []}),
        ),
    ];
    for (idx, (name, args)) in cases.iter().enumerate() {
        let op = ops::Op::from_parts(name, args.clone()).expect("op");
        let cmd = crate::ids::CommandId::new(&format!("mem-off-{idx}")).expect("cmd");
        let call = ops::Call {
            token: Some(&secret),
            badge: None,
            command_id: Some(&cmd),
            now: Millis(2_000 + idx as i64),
            random: 1,
            op: &op,
        };
        let r = ops::run(&store, &call).expect_err(name).render();
        assert_eq!(r.code, "bad_request", "{name}");
        assert!(r.cause.contains("disabled"), "{name}: {}", r.cause);
        assert!(r.fix.contains("--memory on"), "{name}: {}", r.fix);
    }
}
