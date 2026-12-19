use super::*;
use crate::ids::{Kind, Millis};
use crate::limits::PHONE_WEB_SESSION_SECS;
use crate::ops::open_owner_passkey_session;
use crate::store::{agents, web as store_web, Store};
use axum::http::StatusCode;
use rusqlite::Connection;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Arc;

async fn board_on_db(
    db: &std::path::Path,
    badge_url: Option<&str>,
    clock: Arc<AtomicI64>,
) -> (String, reqwest::Client, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let mut app = App::new(Store::open(db).expect("db"), db.with_file_name("t"), addr)
        .with_clock(Arc::new(move || Millis(clock.load(Ordering::SeqCst))));
    if let Some(u) = badge_url {
        app = app.with_badge_check(BadgeCheck::new(u).expect("badge"));
    }
    let h = tokio::spawn(async move {
        axum::serve(listener, router(Arc::new(app)))
            .await
            .expect("serve")
    });
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("c");
    (format!("http://{addr}"), http, h)
}

#[tokio::test]
async fn revoked_or_unconfigured_badge_passkey_session_fails_closed_without_sliding() {
    let stub = Arc::new(StubBadge::ok("nelson"));
    let (badge_url, _bh) = spawn_stub(Arc::clone(&stub)).await;
    let board = spawn_board(Some(&badge_url), true, false, true).await;
    let passkey_secret = open_owner_passkey_session(
        &Store::open(&board.db).expect("db"),
        "nelson",
        "sid-live",
        "bid-1",
        Millis(T0),
    )
    .expect("passkey");
    let local_secret = Store::open(&board.db).expect("db").with(|inner| {
        let tx = inner.conn.transaction().expect("tx");
        let owner = agents::live_of_kind(&tx, Kind::Owner)
            .expect("q")
            .expect("o");
        let s = store_web::open_session(&tx, &owner.id, Millis(T0)).expect("local");
        tx.commit().expect("c");
        s
    });
    let passkey_ck = format!("{}={passkey_secret}", crate::web::COOKIE);
    let local_ck = format!("{}={local_secret}", crate::web::COOKIE);
    let orig_exp = T0 + PHONE_WEB_SESSION_SECS * 1000;

    *stub.session_status.lock().expect("lock") = (
        StatusCode::UNAUTHORIZED,
        json!({"ok": false, "refusal": {"code": "session_revoked", "cause": "revoked", "fix": "sign in"}}),
    );
    let clock = Arc::new(AtomicI64::new(T0 + 5_000));
    let (rev_base, http, _h1) = board_on_db(&board.db, Some(&badge_url), Arc::clone(&clock)).await;
    let r_get = http
        .get(format!("{rev_base}/api/commons/v1/ops"))
        .header(header::COOKIE, &passkey_ck)
        .send()
        .await
        .expect("get");
    let r_post = http
        .post(format!("{rev_base}/api/commons/v1/ops/channel-list"))
        .header(header::COOKIE, &passkey_ck)
        .header(header::ORIGIN, &rev_base)
        .json(&json!({}))
        .send()
        .await
        .expect("post");
    assert_eq!(
        (r_get.status(), r_post.status()),
        (StatusCode::FORBIDDEN, StatusCode::FORBIDDEN)
    );
    assert!(cookie_hdr(&r_get, crate::web::COOKIE).is_none());
    assert!(cookie_hdr(&r_post, crate::web::COOKIE).is_none());
    assert_eq!(
        http.get(format!("{rev_base}/api/commons/v1/ops"))
            .header(header::COOKIE, &local_ck)
            .send()
            .await
            .expect("local")
            .status(),
        200
    );

    let (dead_base, _, _h2) =
        board_on_db(&board.db, Some("http://127.0.0.1:9"), Arc::clone(&clock)).await;
    let r_dead = http
        .get(format!("{dead_base}/api/commons/v1/ops"))
        .header(header::COOKIE, &passkey_ck)
        .send()
        .await
        .expect("dead");
    assert_eq!(r_dead.status(), 503);
    assert!(cookie_hdr(&r_dead, crate::web::COOKIE).is_none());

    let (none_base, _, _h3) = board_on_db(&board.db, None, Arc::clone(&clock)).await;
    let r_none = http
        .get(format!("{none_base}/api/commons/v1/ops"))
        .header(header::COOKIE, &passkey_ck)
        .send()
        .await
        .expect("none");
    assert_eq!(r_none.status(), 503);
    assert!(cookie_hdr(&r_none, crate::web::COOKIE).is_none());
    assert_eq!(
        http.get(format!("{none_base}/api/commons/v1/ops"))
            .header(header::COOKIE, &local_ck)
            .send()
            .await
            .expect("local none")
            .status(),
        200
    );

    let stored_exp: i64 = Connection::open(&board.db)
        .expect("db")
        .query_row(
            "SELECT expires_at FROM web_sessions WHERE sliding = 1",
            [],
            |r| r.get(0),
        )
        .expect("exp");
    assert_eq!(stored_exp, orig_exp);
}
