use super::*;
use crate::identity::{LifeEvent, Limits, Runtime};
use crate::ids::{Kind, Millis, Slug};
use crate::limits::{PHONE_WEB_SESSION_SECS, WEB_SESSION_SECS};
use crate::ops::{mint, mint::bootstrap_owner, touch_sliding_web_session};
use crate::store::{agents, web as store_web, Store};
use axum::http::StatusCode;
use rusqlite::Connection;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Arc;

#[tokio::test]
async fn callback_fails_closed_on_badge_exchange_and_identity_errors() {
    let stub = Arc::new(StubBadge::ok("nelson"));
    let (badge_url, _bh) = spawn_stub(Arc::clone(&stub)).await;
    let on = spawn_board(Some(&badge_url), true, false, true).await;

    for (st, body) in [
        (
            StatusCode::FORBIDDEN,
            json!({"ok": false, "refusal": {"code": "replayed", "cause": "x", "fix": "y"}}),
        ),
        (StatusCode::INTERNAL_SERVER_ERROR, json!({})),
        (StatusCode::OK, json!({"ok": false})),
        (StatusCode::OK, json!({"door": "commons"})),
        (
            StatusCode::OK,
            ex_payload("nelson", "owner", "commons", false),
        ),
        (
            StatusCode::OK,
            ex_payload("nelson", "owner", "docket", true),
        ),
        (
            StatusCode::OK,
            ex_payload("nelson", "worker", "commons", true),
        ),
        (
            StatusCode::OK,
            json!({"ok": true, "passkey_verified": true, "door": "commons", "kind": "owner", "handle": "nelson", "badge_id": "1", "session_id": "2"}),
        ),
        (
            StatusCode::OK,
            json!({"ok": true, "passkey_verified": true, "door": "commons", "kind": "owner", "handle": "nelson", "badge_id": "1", "session_expires_at_ms": T0 + 1000}),
        ),
        (
            StatusCode::OK,
            json!({"ok": true, "passkey_verified": true, "door": "commons", "kind": "owner", "handle": "nelson", "session_id": "2", "session_expires_at_ms": T0 + 1000}),
        ),
        (
            StatusCode::OK,
            json!({"ok": true, "passkey_verified": true, "door": "commons", "kind": "owner", "handle": "nelson", "badge_id": " ", "session_id": "2", "session_expires_at_ms": T0 + 1000}),
        ),
        (
            StatusCode::OK,
            json!({"ok": true, "passkey_verified": true, "door": "commons", "kind": "owner", "handle": "nelson", "badge_id": "1", "session_id": "", "session_expires_at_ms": T0 + 1000}),
        ),
        (StatusCode::OK, ex_payload("", "owner", "commons", true)),
        (
            StatusCode::OK,
            ex_payload("bad handle!", "owner", "commons", true),
        ),
        (
            StatusCode::OK,
            ex_payload("missing", "owner", "commons", true),
        ),
    ] {
        *stub.status.lock().expect("lock") = st;
        *stub.body.lock().expect("lock") = body;
        let r = on
            .get(
                "/web/badge-callback?code=sec-1&state=s1",
                Some("commons_passkey_state=s1"),
            )
            .await;
        assert_eq!(r.status(), 403);
        assert!(cookie_hdr(&r, PASSKEY_STATE_COOKIE)
            .expect("c")
            .contains("Max-Age=0"));
        assert!(cookie_hdr(&r, crate::web::COOKIE).is_none());
    }
    *stub.raw.lock().expect("lock") = Some("not-json sec-2".into());
    *stub.status.lock().expect("lock") = StatusCode::OK;
    let raw_r = on
        .get(
            "/web/badge-callback?code=sec-2&state=s1",
            Some("commons_passkey_state=s1"),
        )
        .await;
    assert_eq!(raw_r.status(), 403);
    assert!(!raw_r.text().await.expect("t").contains("sec-2"));
    *stub.raw.lock().expect("lock") = None;

    let dead = spawn_board(Some("http://127.0.0.1:9"), true, false, true).await;
    assert_eq!(
        dead.get(
            "/web/badge-callback?code=c&state=s1",
            Some("commons_passkey_state=s1")
        )
        .await
        .status(),
        503
    );

    let no_owner = spawn_board(Some(&badge_url), true, false, false).await;
    *stub.body.lock().expect("lock") = ex_payload("sage", "owner", "commons", true);
    Store::open(&no_owner.db).expect("db").with(|inner| {
        let tx = inner.conn.transaction().expect("tx");
        let spec = mint::Spec {
            kind: Kind::Chief,
            chosen: None,
            project: None,
            manager: None,
            runtime: Runtime {
                harness: Slug::new("sage").expect("s"),
                model: None,
            },
            limits: Limits {
                max_claims: 0,
                crew_limit: 1,
            },
            grants: Vec::new(),
            created_by: None,
            named: None,
        };
        mint::mint(&tx, &inner.pool, 1, Millis(T0), spec).expect("chief");
        tx.commit().expect("commit");
    });
    assert_eq!(
        no_owner
            .get(
                "/web/badge-callback?code=c&state=s1",
                Some("commons_passkey_state=s1")
            )
            .await
            .status(),
        403
    );

    *stub.body.lock().expect("lock") = ex_payload("nelson", "owner", "commons", true);
    Store::open(&on.db).expect("db").with(|inner| {
        let tx = inner.conn.transaction().expect("tx");
        let owner = agents::live_of_kind(&tx, Kind::Owner)
            .expect("q")
            .expect("o");
        agents::apply(
            &tx,
            &owner.id,
            &LifeEvent::Retire {
                at: Millis(T0 + 1),
                by: owner.id,
                reason: "t".into(),
                live_crew: 0,
            },
            None,
        )
        .expect("r");
        tx.commit().expect("commit");
    });
    assert_eq!(
        on.get(
            "/web/badge-callback?code=c&state=s1",
            Some("commons_passkey_state=s1")
        )
        .await
        .status(),
        403
    );
}

#[tokio::test]
async fn e2e_passkey_flow_creates_30d_sliding_session_and_logout_stops_renewal() {
    let stub = Arc::new(StubBadge::ok("nelson"));
    let (badge_url, _bh) = spawn_stub(Arc::clone(&stub)).await;
    let on = spawn_board(Some(&badge_url), true, true, true).await;

    let r1 = on.get("/web/passkey-start", None).await;
    let st_kv = cookie_hdr(&r1, PASSKEY_STATE_COOKIE)
        .expect("sc")
        .split(';')
        .next()
        .expect("kv")
        .to_owned();
    let r2 = on
        .http
        .get(r1.headers()[header::LOCATION].to_str().expect("l"))
        .send()
        .await
        .expect("a");
    let cb_path = r2.headers()[header::LOCATION]
        .to_str()
        .expect("cb")
        .strip_prefix(&on.base)
        .expect("rel");
    let r3 = on.get(cb_path, Some(&st_kv)).await;
    assert_eq!(
        (
            r3.status(),
            r3.headers()[header::LOCATION].to_str().expect("l")
        ),
        (StatusCode::SEE_OTHER, "/web/")
    );
    assert_eq!(r3.headers()[header::CACHE_CONTROL], "no-store");
    assert!(cookie_hdr(&r3, PASSKEY_STATE_COOKIE)
        .expect("c")
        .contains("Max-Age=0"));
    let sh = cookie_hdr(&r3, crate::web::COOKIE).expect("s");
    for pat in [
        "HttpOnly",
        "SameSite=Strict",
        "Path=/",
        "Max-Age=2592000",
        "; Secure",
    ] {
        assert!(sh.contains(pat), "{sh}");
    }
    let sess = sh.split(';').next().expect("kv").to_owned();

    let t1 = T0 + 20 * 86_400_000;
    on.clock.store(t1, Ordering::SeqCst);
    let ops = on.get("/api/commons/v1/ops", Some(&sess)).await;
    assert_eq!(ops.status(), 200);
    assert!(cookie_hdr(&ops, crate::web::COOKIE)
        .expect("slid")
        .contains("Max-Age=2592000"));
    assert_eq!(*stub.checks.lock().expect("lock"), 0);
    assert_eq!(*stub.session_status_hits.lock().expect("lock"), 1);
    assert_eq!(
        *stub.last_session_status.lock().expect("lock"),
        Some(json!({
            "session_id": "00000000-0000-7000-8000-000000000002",
            "badge_id": "00000000-0000-7000-8000-000000000001"
        }))
    );

    let t2 = t1 + 5 * 86_400_000;
    on.clock.store(t2, Ordering::SeqCst);
    let op = on.post_op("channel-list", &sess, json!({})).await;
    assert_eq!(op.status(), 200);
    assert!(cookie_hdr(&op, crate::web::COOKIE)
        .expect("slid")
        .contains("Max-Age=2592000"));
    assert_eq!(*stub.session_status_hits.lock().expect("lock"), 1);
    let row: (i64, i64, Option<String>, Option<String>) = Connection::open(&on.db)
        .expect("db")
        .query_row(
            "SELECT expires_at, sliding, badge_session_id, badge_id FROM web_sessions",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .expect("row");
    assert_eq!(
        row,
        (
            t2 + PHONE_WEB_SESSION_SECS * 1000,
            1,
            Some("00000000-0000-7000-8000-000000000002".into()),
            Some("00000000-0000-7000-8000-000000000001".into()),
        )
    );

    assert_eq!(
        on.post_op("channel-create", &sess, json!({"id": "x", "title": "x"}))
            .await
            .status(),
        403
    );
    on.clock
        .store(t2 + PHONE_WEB_SESSION_SECS * 1000 + 1, Ordering::SeqCst);
    assert_eq!(
        on.get("/api/commons/v1/ops", Some(&sess)).await.status(),
        401
    );
    assert_eq!(
        on.post_op("channel-list", &sess, json!({})).await.status(),
        401
    );
    on.clock.store(t2, Ordering::SeqCst);

    let fixed = Store::open(&on.db).expect("s").with(|inner| {
        let tx = inner.conn.transaction().expect("tx");
        let owner = agents::live_of_kind(&tx, Kind::Owner)
            .expect("q")
            .expect("o");
        let s = store_web::open_session(&tx, &owner.id, Millis(t2)).expect("f");
        tx.commit().expect("c");
        s
    });
    let fixed_kv = format!("{}={fixed}", crate::web::COOKIE);
    let fixed_cols: (Option<String>, Option<String>) = Connection::open(&on.db)
        .expect("db")
        .query_row(
            "SELECT badge_session_id, badge_id FROM web_sessions WHERE sliding = 0",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("fixed cols");
    assert_eq!(fixed_cols, (None, None));
    on.clock.store(t2 + 1000, Ordering::SeqCst);
    let f_ops = on.get("/api/commons/v1/ops", Some(&fixed_kv)).await;
    assert_eq!(f_ops.status(), 200);
    assert!(cookie_hdr(&f_ops, crate::web::COOKIE).is_none());
    assert_eq!(*stub.session_status_hits.lock().expect("lock"), 1);
    on.clock
        .store(t2 + WEB_SESSION_SECS * 1000 + 1, Ordering::SeqCst);
    assert_eq!(
        on.get("/api/commons/v1/ops", Some(&fixed_kv))
            .await
            .status(),
        401
    );

    let out = on
        .http
        .post(format!("{}/web/logout", on.base))
        .header(header::COOKIE, &sess)
        .header(header::ORIGIN, &on.base)
        .send()
        .await
        .expect("out");
    assert_eq!(out.status(), 200);
    assert!(cookie_hdr(&out, crate::web::COOKIE)
        .expect("c")
        .contains("Max-Age=0"));
    assert_eq!(
        on.get("/api/commons/v1/ops", Some(&sess)).await.status(),
        403
    );
    let mut dummy_resp = StatusCode::OK.into_response();
    let app = Arc::new(App::new(
        Store::open(&on.db).expect("s"),
        on._dir.path().join("t"),
        "127.0.0.1:0".parse().expect("a"),
    ));
    crate::server::slide_cookie(&app, &mut dummy_resp, "missing-secret").await;
    assert!(dummy_resp.headers().get(header::SET_COOKIE).is_none());
    assert!(!touch_sliding_web_session(
        &Store::open(&on.db).expect("s"),
        sess.split_once('=').expect("kv").1,
        Millis(t2 + 2000)
    )
    .expect("t"));
    Connection::open(&on.db)
        .expect("db")
        .execute_batch("DROP TABLE web_sessions;")
        .expect("drop");
    assert_eq!(
        on.get("/api/commons/v1/ops", Some(&sess)).await.status(),
        500
    );
}

#[test]
fn web_sessions_migration_and_expiry_guard_prevent_extending_dead_sessions() {
    let dir = scratch();
    let db_path = dir.path().join("legacy.db");
    Connection::open(&db_path)
        .expect("o")
        .execute_batch("CREATE TABLE web_sessions (secret_hash TEXT PRIMARY KEY, agent TEXT NOT NULL, expires_at INTEGER NOT NULL); INSERT INTO web_sessions VALUES ('old', 'a1', 999);")
        .expect("l");
    let store = Store::open(&db_path).expect("migrate");
    let sliding_only_path = dir.path().join("sliding_only.db");
    Connection::open(&sliding_only_path)
        .expect("o")
        .execute_batch("CREATE TABLE web_sessions (secret_hash TEXT PRIMARY KEY, agent TEXT NOT NULL, expires_at INTEGER NOT NULL, sliding INTEGER NOT NULL DEFAULT 0);")
        .expect("s");
    Store::open(&sliding_only_path).expect("migrate badge cols");
    let (owner, _) = bootstrap_owner(
        &store,
        Millis(T0),
        Limits {
            max_claims: 1,
            crew_limit: 1,
        },
    )
    .expect("o");
    assert!(open_owner_passkey_session(&store, "nelson", "", "bid-1", Millis(T0)).is_err());
    assert!(open_owner_passkey_session(&store, "nelson", "sid-1", " ", Millis(T0)).is_err());
    let s1 =
        open_owner_passkey_session(&store, "nelson", "sid-1", "bid-1", Millis(T0)).expect("s1");
    assert!(
        !touch_sliding_web_session(&store, &s1, Millis(T0 + PHONE_WEB_SESSION_SECS * 1000))
            .expect("exp")
    );
    let s2 =
        open_owner_passkey_session(&store, "nelson", "sid-2", "bid-1", Millis(T0)).expect("s2");
    store.with(|inner| {
        let tx = inner.conn.transaction().expect("tx");
        agents::apply(
            &tx,
            &owner.id,
            &LifeEvent::Retire {
                at: Millis(T0 + 1),
                by: owner.id,
                reason: "d".into(),
                live_crew: 0,
            },
            None,
        )
        .expect("r");
        tx.commit().expect("c");
    });
    assert!(!touch_sliding_web_session(&store, &s2, Millis(T0 + 2)).expect("ret"));
}
