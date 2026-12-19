use crate::badge_check::cache::{cache_key, ProofCache, PROOF_CACHE_MAX_ENTRIES, PROOF_CACHE_TTL};
use crate::badge_check::{BadgeCheck, BadgeCheckError};
use crate::identity::Limits;
use crate::ids::{AgentId, Millis, Slug};
use crate::ops::mint::bootstrap_owner;
use crate::server::{router as commons_router, App};
use crate::store::{channels, messages, tasks, Store};
use axum::{http::StatusCode, response::IntoResponse, routing::post, Json, Router};
use serde_json::json;
use std::path::Path;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

#[derive(Clone)]
struct MockOfficeState {
    hits: Arc<AtomicUsize>,
    reply: Arc<Mutex<(StatusCode, String, Option<String>)>>,
}

async fn start_mock_office() -> (String, MockOfficeState, tokio::task::JoinHandle<()>) {
    let state = MockOfficeState {
        hits: Arc::new(AtomicUsize::new(0)),
        reply: Arc::new(Mutex::new((StatusCode::OK, "active".into(), None))),
    };
    let st = state.clone();
    let router = Router::new().route(
        "/api/badge/v1/ops/check",
        post(move || {
            let st = st.clone();
            async move {
                st.hits.fetch_add(1, Ordering::SeqCst);
                let (code, life, plain) = st.reply.lock().expect("reply").clone();
                if let Some(msg) = plain {
                    return (code, msg).into_response();
                }
                let id = "01945000-0000-7000-8000-000000000001";
                let badge = json!({"id": id, "handle": "nelson", "kind": "owner", "life": life});
                let body = json!({"ok": true, "result": {"badge": badge, "session": {"id": "s-1", "life": "live"}, "doors": []}});
                (code, Json(body)).into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let handle = tokio::spawn(async move { axum::serve(listener, router).await.expect("serve") });
    (base, state, handle)
}

async fn post_login(client: &reqwest::Client, base: &str, tok: &str) -> reqwest::Response {
    client
        .post(format!("{base}/web/login"))
        .header("Origin", base)
        .json(&json!({ "token": tok }))
        .send()
        .await
        .expect("login")
}

#[tokio::test]
async fn proof_cache_ttl_expiry_and_bounded_eviction() {
    let (base, _, _office) = start_mock_office().await;
    let proof = BadgeCheck::new(&base)
        .expect("c")
        .check("seed")
        .await
        .expect("p");
    let mut cache = ProofCache::default();
    let t0 = Instant::now();
    let ck = |s: &str| cache_key("http://127.0.0.1:1", s, "commons", None);
    let k0 = ck("tok-0");
    assert_ne!(
        k0,
        cache_key("http://127.0.0.1:1", "tok-0", "commons", Some("fp-1"))
    );
    cache.insert(k0, proof.clone(), t0);
    assert!(cache.get(&k0, t0 + Duration::from_secs(4)).is_some());
    assert!(cache.get(&k0, t0 + PROOF_CACHE_TTL).is_none());

    cache.insert(ck("expired"), proof.clone(), t0);
    let t_later = t0 + PROOF_CACHE_TTL + Duration::from_secs(1);
    for i in 1..PROOF_CACHE_MAX_ENTRIES {
        cache.insert(ck(&format!("live-{i}")), proof.clone(), t_later);
    }
    let extra = ck("extra");
    cache.insert(extra, proof.clone(), t_later);
    let live_one = ck("live-1");
    assert!(cache.get(&live_one, t_later).is_some() && cache.get(&extra, t_later).is_some());

    let overflow = ck("overflow");
    cache.insert(overflow, proof, t_later);
    assert!(cache.get(&live_one, t_later).is_none() && cache.get(&overflow, t_later).is_some());
    cache.evict(&overflow);
    assert!(cache.get(&overflow, t_later).is_none());
}

#[tokio::test]
async fn badge_check_caches_valid_proofs_and_invalidates_on_errors_and_fresh_checks() {
    let (base, state, _office) = start_mock_office().await;
    let checker = BadgeCheck::new(&base).expect("checker");
    assert!(matches!(
        checker.check("").await,
        Err(BadgeCheckError::Refused { ref code, .. }) if code == "missing_credential"
    ));

    for _ in 0..4 {
        assert_eq!(checker.check("tok-a").await.expect("ok").handle, "nelson");
    }
    assert_eq!(state.hits.load(Ordering::SeqCst), 1);

    checker
        .check_for("tok-a", "commons", Some("fp-1"))
        .await
        .expect("fp ok");
    assert_eq!(state.hits.load(Ordering::SeqCst), 2);

    state.reply.lock().expect("reply").1 = "suspended".into();
    let err = checker
        .check_for_fresh("tok-a", "commons", None)
        .await
        .expect_err("suspended");
    assert!(matches!(err, BadgeCheckError::Refused { .. }), "{err}");
    assert_eq!(state.hits.load(Ordering::SeqCst), 3);

    let err = checker.check("tok-a").await.expect_err("evicted");
    assert!(matches!(err, BadgeCheckError::Refused { .. }), "{err}");
    assert_eq!(state.hits.load(Ordering::SeqCst), 4);

    state.reply.lock().expect("reply").1 = "active".into();
    checker.check("tok-b").await.expect("tok-b ok");
    assert_eq!(state.hits.load(Ordering::SeqCst), 5);
    *state.reply.lock().expect("reply") = (
        StatusCode::INTERNAL_SERVER_ERROR,
        "active".into(),
        Some("upstream down".into()),
    );
    let err = checker.check_for_fresh("tok-b", "commons", None).await;
    assert!(
        matches!(err, Err(BadgeCheckError::Refused { ref code, .. }) if code == "badge_http_500"),
        "{err:?}"
    );
    *state.reply.lock().expect("reply") = (StatusCode::OK, "active".into(), None);
    checker.check("tok-b").await.expect("re-fetched");
    assert_eq!(state.hits.load(Ordering::SeqCst), 7);
}

#[tokio::test]
async fn badge_check_evicts_on_truncated_body() {
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.expect("accept");
        let _ = sock
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial")
            .await;
    });
    let checker = BadgeCheck::new(&format!("http://{addr}")).expect("checker");
    let err = checker.check("tok-trunc").await.expect_err("truncated");
    assert!(matches!(err, BadgeCheckError::Unreachable(_)), "{err}");
    let _ = server.await;
}

#[tokio::test]
async fn web_login_and_link_bypass_proof_cache_via_badge_gate_fresh() {
    let (base, state, _office) = start_mock_office().await;
    let checker = BadgeCheck::new(&base).expect("checker");
    let store = Store::open(Path::new(":memory:")).expect("store");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = App::new(store, std::path::PathBuf::from("unused"), addr).with_badge_check(checker);
    let router = commons_router(Arc::new(app));
    let _board = tokio::spawn(async move { axum::serve(listener, router).await.expect("serve") });
    let board_base = format!("http://{addr}");
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");

    let ok_login = post_login(&client, &board_base, "badge-tok").await;
    assert_eq!(ok_login.status(), 200);
    assert!(ok_login.headers().get("set-cookie").is_some());

    let link_url = format!("{board_base}/web/link?code=badge-tok");
    let ok_link = client.get(&link_url).send().await.expect("ok link");
    assert_eq!(ok_link.status(), 303);
    assert!(ok_link.headers().get("set-cookie").is_some());

    let ops = client
        .get(format!("{board_base}/api/commons/v1/ops"))
        .bearer_auth("badge-tok")
        .send()
        .await
        .expect("ops");
    assert_eq!(ops.status(), 200);
    assert_eq!(state.hits.load(Ordering::SeqCst), 2);

    state.reply.lock().expect("reply").1 = "suspended".into();
    let login = post_login(&client, &board_base, "badge-tok").await;
    assert_eq!(login.status(), 403);
    assert!(login.headers().get("set-cookie").is_none());

    let link = client.get(&link_url).send().await.expect("link");
    assert_eq!(link.status(), 403);
    assert!(link.headers().get("set-cookie").is_none());
    assert_eq!(state.hits.load(Ordering::SeqCst), 4);

    let dead_app = App::new(
        Store::open(Path::new(":memory:")).expect("dead store"),
        std::path::PathBuf::from("unused"),
        "127.0.0.1:4290".parse().expect("addr"),
    )
    .with_badge_check(BadgeCheck::new("http://127.0.0.1:1").expect("dead"));
    let hdrs = axum::http::HeaderMap::new();
    let err = crate::server::badge_gate_fresh(&dead_app, Some("tok"), &hdrs).await;
    assert!(matches!(
        err,
        Err(crate::refusal::Refusal::BadgeUnavailable { .. })
    ));
}

#[test]
fn messages_read_left_join_resolves_handle_and_falls_back_to_author_id() {
    let store = Store::open(Path::new(":memory:")).expect("store");
    let lim = Limits {
        max_claims: 4,
        crew_limit: 8,
    };
    let (owner, _) = bootstrap_owner(&store, Millis(1_700_000_000_000), lim).expect("owner");
    let unknown_id = AgentId::parse("01945000-0000-7000-8000-00000000dead").expect("id");

    store.with(|inner| {
        let ch = Slug::new("general").expect("slug");
        let tx = inner.conn.transaction().expect("tx");
        channels::create(&tx, &ch, None, "General", &owner.id, Millis(1)).expect("ch");
        let new_th = tasks::NewThread {
            channel: &ch,
            title: "Thread",
            author: &owner.id,
            under: None,
        };
        let thread = tasks::insert_conversation(&tx, &new_th, Millis(2)).expect("th");
        let seq1 = messages::append_post(&tx, thread.id, &owner.id, "known", None, &[], Millis(3))
            .expect("post1");
        tx.commit().expect("commit");

        inner
            .conn
            .execute_batch("PRAGMA foreign_keys = OFF;")
            .expect("fk off");
        let tx = inner.conn.transaction().expect("tx2");
        let seq2 =
            messages::append_post(&tx, thread.id, &unknown_id, "unknown", None, &[], Millis(4))
                .expect("post2");
        tx.commit().expect("commit2");
        inner
            .conn
            .execute_batch("PRAGMA foreign_keys = ON;")
            .expect("fk on");

        let tx = inner.conn.transaction().expect("read tx");
        let read_all = messages::read(&tx, thread.id, 0, 10).expect("read");
        assert_eq!(read_all.len(), 2);
        assert_eq!(read_all[0].shown["author"], "@nelson");
        assert_eq!(read_all[0].shown["author_id"], owner.id.to_string());
        assert_eq!(read_all[1].shown["author"], unknown_id.to_string());
        assert_eq!(read_all[1].shown["author_id"], unknown_id.to_string());

        let single = messages::read_seq(&tx, thread.id, seq1).expect("read_seq");
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].1["author"], "@nelson");

        let tail = messages::read_tail(&tx, thread.id, 1).expect("read_tail");
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].0, seq2.to_string());
        assert_eq!(tail[0].1["author"], unknown_id.to_string());
        drop(tx);

        inner
            .conn
            .execute(
                "INSERT INTO messages (thread, author, body, at) VALUES (?1, ?2, X'DEAD', 5)",
                rusqlite::params![thread.id.0, owner.id.to_string()],
            )
            .expect("blob");
        let tx = inner.conn.transaction().expect("err tx");
        assert!(messages::read(&tx, thread.id, 0, 10).is_err());
    });
}
