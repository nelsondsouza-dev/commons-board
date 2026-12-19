use super::*;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

#[tokio::test]
async fn exchange_auth_code_handles_blank_code_and_truncated_body() {
    let badge = BadgeCheck::new("http://127.0.0.1:9").expect("client");
    let err = badge
        .exchange_auth_code("   ", "commons")
        .await
        .expect_err("blank code");
    assert!(matches!(
        err,
        BadgeCheckError::Refused { ref code, .. } if code == "missing_credential"
    ));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await;
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nhi")
                .await;
        }
    });
    let trunc = BadgeCheck::new(&format!("http://{addr}"))
        .expect("client")
        .exchange_auth_code("c1", "commons")
        .await
        .expect_err("truncated");
    assert!(matches!(trunc, BadgeCheckError::Unreachable(_)));
}

#[derive(Clone)]
struct StatusServer {
    hits: Arc<AtomicUsize>,
    last_req: Arc<Mutex<Option<Value>>>,
    reply: Arc<Mutex<(StatusCode, Option<String>, Value)>>,
}

async fn spawn_status_server() -> (String, StatusServer, tokio::task::JoinHandle<()>) {
    let state = StatusServer {
        hits: Arc::new(AtomicUsize::new(0)),
        last_req: Arc::new(Mutex::new(None)),
        reply: Arc::new(Mutex::new((
            StatusCode::OK,
            None,
            json!({"ok": true, "live": true, "session_expires_at_ms": 1_700_000_000_000i64}),
        ))),
    };
    let st = state.clone();
    let app = Router::new().route(
        SESSION_STATUS_PATH,
        post(move |Json(payload): Json<Value>| {
            let st = st.clone();
            async move {
                st.hits.fetch_add(1, Ordering::SeqCst);
                *st.last_req.lock().expect("lock") = Some(payload);
                let (code, raw, body) = st.reply.lock().expect("lock").clone();
                if let Some(text) = raw {
                    return (code, text).into_response();
                }
                (code, Json(body)).into_response()
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let h = tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    (format!("http://{addr}"), state, h)
}

#[tokio::test]
async fn check_session_live_caches_only_positive_verdicts_and_evicts_on_failure() {
    let (base, server, _h) = spawn_status_server().await;
    let badge = BadgeCheck::new(&base).expect("client");

    for (sid, bid) in [("", "bid-1"), ("sid-1", "  ")] {
        let err = badge.check_session_live(sid, bid).await.expect_err("blank");
        assert!(matches!(
            err,
            BadgeCheckError::Refused { ref code, .. } if code == "missing_credential"
        ));
    }
    assert_eq!(server.hits.load(Ordering::SeqCst), 0);

    let t0 = Instant::now();
    badge
        .check_session_live_at("sid-1", "bid-1", true, t0)
        .await
        .expect("live");
    assert_eq!(server.hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        *server.last_req.lock().expect("lock"),
        Some(json!({"session_id": "sid-1", "badge_id": "bid-1"}))
    );

    badge
        .check_session_live_at("sid-1", "bid-1", true, t0 + Duration::from_secs(4))
        .await
        .expect("cached");
    assert_eq!(server.hits.load(Ordering::SeqCst), 1);

    *server.reply.lock().expect("lock") = (
        StatusCode::UNAUTHORIZED,
        None,
        json!({"ok": false, "refusal": {"code": "session_revoked", "cause": "revoked", "fix": "sign in"}}),
    );
    let err = badge
        .check_session_live_fresh("sid-1", "bid-1")
        .await
        .expect_err("evicted");
    assert!(matches!(
        err,
        BadgeCheckError::Refused { ref code, .. } if code == "session_revoked"
    ));
    assert_eq!(server.hits.load(Ordering::SeqCst), 2);

    *server.reply.lock().expect("lock") = (
        StatusCode::OK,
        None,
        json!({"ok": true, "live": true, "session_expires_at_ms": 999}),
    );
    badge
        .check_session_live_at("sid-1", "bid-1", true, t0 + Duration::from_secs(1))
        .await
        .expect("re-fetched after eviction");
    assert_eq!(server.hits.load(Ordering::SeqCst), 3);

    badge
        .check_session_live_at("sid-1", "bid-1", true, t0 + Duration::from_secs(6))
        .await
        .expect("ttl expired triggers fetch");
    assert_eq!(server.hits.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn check_session_live_fails_closed_on_errors_and_never_caches_them() {
    let (base, server, _h) = spawn_status_server().await;
    let badge = BadgeCheck::new(&base).expect("client");
    let cases = [
        (
            StatusCode::FORBIDDEN,
            None,
            json!({"ok": false, "refusal": {"code": "badge_suspended", "cause": "suspended", "fix": "reinstate"}}),
            "badge_suspended",
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            None,
            json!({}),
            "badge_http_500",
        ),
        (
            StatusCode::ACCEPTED,
            None,
            json!({"ok": true, "live": true}),
            "badge_http_202",
        ),
        (StatusCode::OK, None, json!({"ok": false}), "badge_refused"),
        (
            StatusCode::OK,
            None,
            json!({"ok": false, "refusal": {"code": "custom_refusal", "cause": "no", "fix": "fix"}}),
            "custom_refusal",
        ),
        (
            StatusCode::OK,
            None,
            json!({"ok": true, "live": false}),
            "session_not_live",
        ),
    ];
    for (st, raw, body, expected_code) in cases {
        *server.reply.lock().expect("lock") = (st, raw, body);
        let err = badge
            .check_session_live("sid-err", "bid-err")
            .await
            .expect_err("must refuse");
        assert!(
            matches!(err, BadgeCheckError::Refused { ref code, .. } if code == expected_code),
            "unexpected error for {expected_code}: {err:?}"
        );
    }

    for (raw, body) in [
        (Some("not-json".to_owned()), json!({})),
        (None, json!({"live": true})),
        (None, json!({"ok": true})),
    ] {
        *server.reply.lock().expect("lock") = (StatusCode::OK, raw, body);
        let err = badge
            .check_session_live("sid-err", "bid-err")
            .await
            .expect_err("invalid response");
        assert!(
            matches!(err, BadgeCheckError::InvalidResponse(_)),
            "{err:?}"
        );
    }

    let expected_hits = 9;
    assert_eq!(server.hits.load(Ordering::SeqCst), expected_hits);

    *server.reply.lock().expect("lock") = (
        StatusCode::OK,
        None,
        json!({"ok": true, "live": true, "session_expires_at_ms": 1}),
    );
    badge
        .check_session_live("sid-err", "bid-err")
        .await
        .expect("errors were never cached");
    assert_eq!(server.hits.load(Ordering::SeqCst), expected_hits + 1);

    let dead = BadgeCheck::new("http://127.0.0.1:9").expect("client");
    let err = dead
        .check_session_live("sid-1", "bid-1")
        .await
        .expect_err("unreachable");
    assert!(matches!(err, BadgeCheckError::Unreachable(_)));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await;
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nhi")
                .await;
        }
    });
    let trunc = BadgeCheck::new(&format!("http://{addr}"))
        .expect("client")
        .check_session_live("sid-1", "bid-1")
        .await
        .expect_err("truncated");
    assert!(matches!(trunc, BadgeCheckError::Unreachable(_)));
}

#[test]
fn session_status_cache_key_is_collision_free_and_cache_is_bounded() {
    use crate::badge_check::cache::{PROOF_CACHE_MAX_ENTRIES, PROOF_CACHE_TTL};
    assert_ne!(
        session_status_cache_key("http://127.0.0.1:1", "a\0b", "c"),
        session_status_cache_key("http://127.0.0.1:1", "a", "b\0c")
    );
    let mut cache = SessionStatusCache::default();
    let t0 = Instant::now();
    cache.insert(session_status_cache_key("u", "exp", "b"), (), t0);
    let t_later = t0 + PROOF_CACHE_TTL + Duration::from_secs(1);
    for i in 0..PROOF_CACHE_MAX_ENTRIES {
        cache.insert(
            session_status_cache_key("u", &format!("s-{i}"), "b"),
            (),
            t_later,
        );
    }
    let overflow = session_status_cache_key("u", "overflow", "b");
    cache.insert(overflow, (), t_later);
    assert!(cache.get(&overflow, t_later).is_some());
    assert!(cache
        .get(&session_status_cache_key("u", "s-0", "b"), t_later)
        .is_none());
}
