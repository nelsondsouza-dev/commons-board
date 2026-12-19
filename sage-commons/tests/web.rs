//! The HTTP side of the web view, against a real server on a loopback port and a real store: which
//! `Host` and `Origin` values are accepted, sign-in by one-time link and by pasted token, the
//! read-only session, and the embedded page (its CSP and the operations it calls).

use sage_commons::badge_check::BadgeCheck;
use sage_commons::client::Client;
use sage_commons::host::AllowedHost;
use sage_commons::identity::Limits;
use sage_commons::ids::{CommandId, Millis};
use sage_commons::ops::{mint::bootstrap_owner, Access, Op, OPS};
use sage_commons::server::{router, App};
use sage_commons::store::Store;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const TAILNET: &str = "board.example.ts.net:4290";

struct Live {
    addr: std::net::SocketAddr,
    base: String,
    owner: String,
    owner_id: sage_commons::ids::AgentId,
    http: reqwest::Client,
    _dir: tempfile::TempDir,
    _server: tokio::task::JoinHandle<()>,
}

async fn start() -> Live {
    start_with_badge(None).await
}

async fn start_with_badge(badge: Option<BadgeCheck>) -> Live {
    let allowed: AllowedHost = TAILNET.parse().expect("allowed host");
    start_with_options(&[allowed], badge, None).await
}

async fn start_local(secure_cookies: bool) -> Live {
    start_with_options(&[], None, Some(secure_cookies)).await
}

async fn start_with_options(
    allowed: &[AllowedHost],
    badge: Option<BadgeCheck>,
    secure_cookies: Option<bool>,
) -> Live {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch dir");
    let store = Store::open(&dir.path().join("commons.db")).expect("store");
    let (owner_identity, owner) = bootstrap_owner(
        &store,
        Millis(1_700_000_000_000),
        Limits {
            max_claims: 4,
            crew_limit: 8,
        },
    )
    .expect("owner");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let mut app = App::new(store, dir.path().join("tokens"), addr)
        .allowing(allowed)
        .with_alfred_url("http://alfred.test:5173/");
    if let Some(secure) = secure_cookies {
        app = app.with_secure_cookies(secure);
    }
    if let Some(badge) = badge {
        app = app.with_badge_check(badge);
    }
    let app = Arc::new(app);
    let server = tokio::spawn(async move {
        axum::serve(listener, router(app)).await.expect("serve");
    });
    Live {
        addr,
        base: format!("http://{addr}"),
        owner,
        owner_id: owner_identity.id,
        http: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("client"),
        _dir: dir,
        _server: server,
    }
}

impl Live {
    async fn ok(
        &self,
        token: &str,
        name: &str,
        body: Value,
    ) -> (Value, Option<String>, Option<String>) {
        let op = Op::from_parts(name, body).expect("a valid operation");
        let id = CommandId::new(&format!("c-{}", uuid::Uuid::now_v7())).expect("id");
        let reply = Client::new(&self.base, Some(token.to_owned()))
            .call(&op, &id)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        (reply.value, reply.token, reply.code)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// A POST of an operation, as a browser page would send it.
    fn post(&self, name: &str, body: &Value) -> reqwest::RequestBuilder {
        self.http
            .post(self.url(&format!("/api/commons/v1/ops/{name}")))
            .json(body)
    }
}

async fn refused(response: reqwest::Response, status: u16) -> Value {
    assert_eq!(response.status(), status);
    let body: Value = response.json().await.expect("json");
    body["refused"].clone()
}

/// One `POST /web/login` as the page makes it, returning the `Set-Cookie` value.
async fn login_headers(
    live: &Live,
    host: Option<&str>,
    origin: &str,
    transport: Option<&str>,
) -> String {
    let mut request = live
        .http
        .post(live.url("/web/login"))
        .header("Origin", origin)
        .json(&json!({"token": live.owner}));
    if let Some(host) = host {
        request = request.header("Host", host);
    }
    if let Some(transport) = transport {
        let (name, value) = transport.split_once(':').expect("transport header");
        request = request.header(name, value);
    }
    let reply = request.send().await.expect("send");
    assert_eq!(reply.status(), 200);
    reply.headers()["set-cookie"]
        .to_str()
        .expect("set-cookie")
        .to_owned()
}

#[tokio::test]
async fn allowed_hosts_are_accepted_and_every_other_host_and_a_missing_one_are_refused() {
    let live = start().await;
    let url = live.url("/api/commons/v1/ops/channel-list");
    // Each accepted Host serves, including the allowed name in any case.
    for host in [
        TAILNET.to_owned(),
        "BOARD.example.ts.net:4290".to_owned(),
        format!("127.0.0.1:{}", live.addr.port()),
    ] {
        let served = live
            .http
            .post(&url)
            .header("Host", &host)
            .bearer_auth(&live.owner)
            .send()
            .await
            .expect("send");
        assert_eq!(served.status(), 200, "Host {host}");
    }
    // Refused: another name, the allowed name on another port, the bare name, a look-alike suffix.
    for host in [
        "evil.example",
        "board.example.ts.net:4291",
        "board.example.ts.net",
        "evil.board.example.ts.net:4290",
        "board.example.ts.net:4290.evil.example",
    ] {
        let r = refused(
            live.http
                .post(&url)
                .header("Host", host)
                .bearer_auth(&live.owner)
                .send()
                .await
                .expect("send"),
            422,
        )
        .await;
        assert!(r["cause"].as_str().expect("cause").contains(host), "{r}");
        assert!(
            r["fix"].as_str().expect("fix").contains("--allowed-host"),
            "{r}"
        );
    }
    // The listing and the page are behind the same check.
    for path in [
        "/api/commons/v1/ops",
        "/web/",
        "/web/app.js",
        "/web/panel.js",
        "/web/feed.js",
        "/web/pure.js",
        "/web/avatar.js",
        "/web/notify.js",
        "/web/compose.js",
        "/web/inbox.js",
        "/web/app.css",
        "/web/config",
        "/web/link?code=x",
    ] {
        let r = live
            .http
            .get(live.url(path))
            .header("Host", "evil.example")
            .send()
            .await
            .expect("send");
        assert_eq!(r.status(), 422, "{path}");
    }
    let r = live
        .http
        .get(live.url("/web/"))
        .header("Host", TAILNET)
        .send()
        .await
        .expect("send");
    assert_eq!(r.status(), 200);
    // A request with no Host at all (HTTP/1.0 allows it) is refused, with the cause saying so.
    let mut stream = tokio::net::TcpStream::connect(live.addr)
        .await
        .expect("connect");
    let request = format!(
        "POST /api/commons/v1/ops/channel-list HTTP/1.0\r\nAuthorization: Bearer {}\r\n\r\n",
        live.owner
    );
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.expect("read");
    assert!(reply.contains(" 422 "), "{reply}");
    assert!(reply.contains("no Host header"), "{reply}");
}

#[tokio::test]
async fn origin_is_checked_on_posts_and_a_cookie_request_must_send_one() {
    let live = start().await;
    // A bearer client sends no Origin and is served; an Origin it does send must be ours.
    assert_eq!(
        live.post("channel-list", &json!({}))
            .bearer_auth(&live.owner)
            .send()
            .await
            .expect("send")
            .status(),
        200
    );
    for origin in [
        format!("http://127.0.0.1:{}", live.addr.port()),
        format!("https://{TAILNET}"),
    ] {
        let r = live
            .post("channel-list", &json!({}))
            .bearer_auth(&live.owner)
            .header("Origin", &origin)
            .header("Host", TAILNET)
            .send()
            .await
            .expect("send");
        assert_eq!(r.status(), 200, "{origin}");
    }
    for origin in [
        "https://evil.example",
        "null",
        "http://127.0.0.1:1",
        "https://board.example.ts.net",
    ] {
        let r = refused(
            live.post("channel-list", &json!({}))
                .bearer_auth(&live.owner)
                .header("Origin", origin)
                .send()
                .await
                .expect("send"),
            422,
        )
        .await;
        assert!(
            r["cause"].as_str().expect("cause").contains("Origin"),
            "{origin}: {r}"
        );
    }
    // A request signed in by the cookie and sending no Origin is refused: it is not a page of ours.
    let (value, _, code) = live.ok(&live.owner, "web-link", json!({})).await;
    assert_eq!(value["path"], "/web/link");
    let cookie = sign_in(&live, &code.expect("a code")).await;
    let r = refused(
        live.post("channel-list", &json!({}))
            .header("Cookie", &cookie)
            .send()
            .await
            .expect("send"),
        422,
    )
    .await;
    assert!(
        r["cause"].as_str().expect("cause").contains("Origin"),
        "{r}"
    );
    let origin = format!("http://127.0.0.1:{}", live.addr.port());
    let served = live
        .post("channel-list", &json!({}))
        .header("Cookie", &cookie)
        .header("Origin", &origin)
        .send()
        .await
        .expect("send");
    assert_eq!(served.status(), 200);
    // The login and logout posts are behind the same check.
    let r = live
        .http
        .post(live.url("/web/login"))
        .json(&json!({"token": live.owner}))
        .header("Origin", "https://evil.example")
        .send()
        .await
        .expect("send");
    assert_eq!(r.status(), 422);
    let r = live
        .http
        .post(live.url("/web/logout"))
        .header("Origin", "https://evil.example")
        .header("Cookie", &cookie)
        .send()
        .await
        .expect("send");
    assert_eq!(r.status(), 422, "logout is behind the Origin check too");
}

/// Exchange a code and return the `Cookie` header value a browser would send.
async fn sign_in(live: &Live, code: &str) -> String {
    let r = live
        .http
        .get(live.url(&format!("/web/link?code={code}")))
        .send()
        .await
        .expect("send");
    assert_eq!(r.status(), 303);
    assert_eq!(r.headers()["location"], "/web/");
    let set = r.headers()["set-cookie"]
        .to_str()
        .expect("set-cookie")
        .to_owned();
    for flag in ["HttpOnly", "SameSite=Strict", "Path=/", "commons_session="] {
        assert!(set.contains(flag), "{flag} in {set}");
    }
    assert!(
        set.contains("; Secure"),
        "allowing a proxied host enables Secure: {set}"
    );
    set.split(';').next().expect("pair").to_owned()
}

#[tokio::test]
async fn a_web_link_signs_in_once_and_the_session_reads_but_never_writes() {
    let live = start().await;
    let (value, _, code) = live.ok(&live.owner, "web-link", json!({})).await;
    let code = code.expect("the code is shown once");
    assert_eq!(code.len(), 64);
    assert!(
        !value.to_string().contains(&code),
        "the code is not in the stored outcome: {value}"
    );
    let cookie = sign_in(&live, &code).await;
    // The code is spent.
    let again = live
        .http
        .get(live.url(&format!("/web/link?code={code}")))
        .send()
        .await
        .expect("send");
    let r = refused(again, 422).await;
    assert!(
        r["cause"].as_str().expect("cause").contains("already used"),
        "{r}"
    );
    assert!(r["fix"].as_str().expect("fix").contains("web-link"), "{r}");
    // A made-up code is refused the same way.
    let nothing = live
        .http
        .get(live.url("/web/link?code=nope"))
        .send()
        .await
        .expect("send");
    assert_eq!(nothing.status(), 422);

    let origin = format!("http://127.0.0.1:{}", live.addr.port());
    // The listing for the session is the identity's reads, and the writes it may make: its own
    // mentions, its votes and edits, resolving and reopening, and talking.
    let listing: Value = live
        .http
        .get(live.url("/api/commons/v1/ops"))
        .header("Cookie", &cookie)
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(listing["for"], "@nelson");
    let names: Vec<&str> = listing["ops"]
        .as_array()
        .expect("ops")
        .iter()
        .map(|o| o["name"].as_str().expect("n"))
        .collect();
    for op in OPS {
        assert_eq!(
            names.contains(&op.name),
            op.access == Access::Read
                || [
                    "start-thread",
                    "thread-resolve",
                    "thread-reopen",
                    "post",
                    "edit",
                    "mark-read",
                    "vote",
                    "thread-seen"
                ]
                .contains(&op.name),
            "{}",
            op.name
        );
    }
    assert!(
        names.contains(&"thread-list") && !names.contains(&"claim") && !names.contains(&"web-link")
    );
    // A read works; a write is refused with the CLI command that does it.
    let read = live
        .post("channel-list", &json!({}))
        .header("Cookie", &cookie)
        .header("Origin", &origin)
        .send()
        .await
        .expect("send");
    assert_eq!(read.status(), 200);
    let body: Value = read.json().await.expect("json");
    assert_eq!(body["ok"]["channels"][0]["id"], "lounge");
    let write = live
        .post("channel-create", &json!({"id": "x", "title": "x"}))
        .header("Cookie", &cookie)
        .header("Origin", &origin)
        .header("Idempotency-Key", "c-w")
        .send()
        .await
        .expect("send");
    let r = refused(write, 403).await;
    assert_eq!(r["code"], "not_allowed");
    assert!(
        r["cause"]
            .as_str()
            .expect("cause")
            .contains("and nothing else"),
        "{r}"
    );
    assert!(
        r["fix"]
            .as_str()
            .expect("fix")
            .contains("commons --as nelson channel-create"),
        "{r}"
    );
    let after = live
        .ok(&live.owner, "channel-list", json!({"fields": ["id"]}))
        .await
        .0;
    assert_eq!(
        after["channels"].as_array().expect("c").len(),
        1,
        "nothing was created"
    );
    // A session cannot open another session.
    let r = live
        .http
        .post(live.url("/web/login"))
        .header("Origin", &origin)
        .json(&json!({"token": cookie.split('=').nth(1).expect("secret")}))
        .send()
        .await
        .expect("send");
    assert_eq!(r.status(), 401);
}

#[tokio::test]
async fn a_pasted_token_signs_in_a_wrong_one_is_refused_and_sign_out_ends_the_session() {
    let live = start().await;
    let origin = format!("http://127.0.0.1:{}", live.addr.port());
    let wrong = live
        .http
        .post(live.url("/web/login"))
        .header("Origin", &origin)
        .json(&json!({"token": "0".repeat(64)}))
        .send()
        .await
        .expect("send");
    assert_eq!(wrong.status(), 401);
    let junk = live
        .http
        .post(live.url("/web/login"))
        .header("Origin", &origin)
        .body("nope")
        .send()
        .await
        .expect("send");
    assert_eq!(junk.status(), 422);
    // With `.allowing(...)` configured, the cookie is Secure even without forwarded headers.
    let ok = live
        .http
        .post(live.url("/web/login"))
        .header("Origin", format!("https://{TAILNET}"))
        .header("Host", TAILNET)
        .json(&json!({"token": live.owner}))
        .send()
        .await
        .expect("send");
    assert_eq!(ok.status(), 200);
    let set = ok.headers()["set-cookie"]
        .to_str()
        .expect("set-cookie")
        .to_owned();
    assert!(
        set.contains("; Secure") && set.contains("HttpOnly") && set.contains("SameSite=Strict"),
        "{set}"
    );
    let cookie = set.split(';').next().expect("pair").to_owned();
    let who: Value = live
        .http
        .get(live.url("/api/commons/v1/ops"))
        .header("Cookie", &cookie)
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(who["for"], "@nelson");
    // Signing out with no cookie at all is not an error, and the browser's cookie is cleared.
    let nothing = live
        .http
        .post(live.url("/web/logout"))
        .header("Origin", &origin)
        .send()
        .await
        .expect("send");
    assert_eq!(nothing.status(), 200);
    let nothing_set = nothing.headers()["set-cookie"].to_str().expect("sc");
    assert!(
        nothing_set.contains("Max-Age=0") && nothing_set.contains("; Secure"),
        "{nothing_set}"
    );
    // Forwarded transport headers are never trusted: without `secure_cookies`, cookies are NOT Secure.
    let local = start_local(false).await;
    let local_origin = format!("http://127.0.0.1:{}", local.addr.port());
    for transport in [
        Some("x-forwarded-proto:https"),
        Some("forwarded:proto=https"),
        None,
    ] {
        let cookie_hdr = login_headers(&local, None, &local_origin, transport).await;
        assert!(
            !cookie_hdr.contains("Secure"),
            "forwarded header must not enable Secure ({transport:?}): {cookie_hdr}"
        );
    }
    let (_, _, local_code) = local.ok(&local.owner, "web-link", json!({})).await;
    let link_res = local
        .http
        .get(local.url(&format!("/web/link?code={}", local_code.expect("code"))))
        .header("x-forwarded-proto", "https")
        .send()
        .await
        .expect("send");
    assert_eq!(link_res.status(), 303);
    let link_hdr = link_res.headers()["set-cookie"].to_str().expect("sc");
    assert!(
        !link_hdr.contains("Secure"),
        "link with forwarded header must not enable Secure: {link_hdr}"
    );
    // Explicit `.with_secure_cookies(true)` or `.allowing(...)` sets Secure even without forwarded headers.
    let local_secure = start_local(true).await;
    let local_secure_origin = format!("http://127.0.0.1:{}", local_secure.addr.port());
    let forced = login_headers(&local_secure, None, &local_secure_origin, None).await;
    assert!(forced.contains("; Secure"), "{forced}");
    let via_allowing = login_headers(&live, Some(TAILNET), &origin, None).await;
    assert!(via_allowing.contains("; Secure"), "{via_allowing}");
    // Sign out: the same cookie no longer works.
    let out = live
        .http
        .post(live.url("/web/logout"))
        .header("Origin", &origin)
        .header("Cookie", &cookie)
        .send()
        .await
        .expect("send");
    assert_eq!(out.status(), 200);
    assert!(out.headers()["set-cookie"]
        .to_str()
        .expect("sc")
        .contains("Max-Age=0"));
    let gone = live
        .http
        .get(live.url("/api/commons/v1/ops"))
        .header("Cookie", &cookie)
        .send()
        .await
        .expect("send");
    assert_eq!(refused(gone, 401).await["code"], "unauthenticated");
}

#[tokio::test]
async fn a_retired_identitys_session_stops_working() {
    let live = start().await;
    let (_, chief, _) = live
        .ok(
            &live.owner,
            "identity-issue",
            json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 1}),
        )
        .await;
    let chief = chief.expect("chief token");
    let (_, _, code) = live.ok(&chief, "web-link", json!({})).await;
    let cookie = sign_in(&live, &code.expect("code")).await;
    let ok = live
        .http
        .get(live.url("/api/commons/v1/ops"))
        .header("Cookie", &cookie)
        .send()
        .await
        .expect("send");
    assert_eq!(ok.status(), 200);
    live.ok(
        &live.owner,
        "identity-retire",
        json!({"handle": "sage", "reason": "test"}),
    )
    .await;
    let gone = live
        .http
        .get(live.url("/api/commons/v1/ops"))
        .header("Cookie", &cookie)
        .send()
        .await
        .expect("send");
    assert_eq!(refused(gone, 403).await["code"], "identity_retired");
}

#[tokio::test]
async fn the_page_has_a_strict_csp_and_calls_only_read_operations_of_the_table() {
    let live = start().await;
    for (path, kind) in [
        ("/web/", "text/html"),
        ("/web", "text/html"),
        ("/web/app.js", "text/javascript"),
        ("/web/panel.js", "text/javascript"),
        ("/web/feed.js", "text/javascript"),
        ("/web/pure.js", "text/javascript"),
        ("/web/avatar.js", "text/javascript"),
        ("/web/notify.js", "text/javascript"),
        ("/web/compose.js", "text/javascript"),
        ("/web/inbox.js", "text/javascript"),
        ("/web/app.css", "text/css"),
    ] {
        let r = live.http.get(live.url(path)).send().await.expect("send");
        assert_eq!(r.status(), 200, "{path}");
        assert!(
            r.headers()["content-type"]
                .to_str()
                .expect("ct")
                .starts_with(kind),
            "{path}"
        );
        let csp = r.headers()["content-security-policy"]
            .to_str()
            .expect("csp");
        assert!(
            csp.starts_with("default-src 'self'") && csp.contains("frame-ancestors 'none'"),
            "{csp}"
        );
        assert!(!csp.contains("unsafe"), "{csp}");
        assert_eq!(r.headers()["x-content-type-options"], "nosniff");
        assert_eq!(r.headers()["referrer-policy"], "no-referrer");
    }
    let html = live
        .http
        .get(live.url("/web/"))
        .send()
        .await
        .expect("send")
        .text()
        .await
        .expect("html");
    for script in html.split("<script").skip(1) {
        assert!(
            script.trim_start().starts_with("src="),
            "an inline script: {script}"
        );
    }
    assert!(
        !html.contains("style=") && !html.contains(" onclick=") && !html.contains("<style"),
        "inline style or handler"
    );
    // The scripts name every operation they call; each is a read of the table, or one of the
    // session's own writes: its mentions, its votes and edits, resolving and reopening, talking.
    let mut js = String::new();
    for path in [
        "/web/pure.js",
        "/web/avatar.js",
        "/web/panel.js",
        "/web/feed.js",
        "/web/app.js",
        "/web/notify.js",
        "/web/compose.js",
        "/web/inbox.js",
    ] {
        let chunk = live
            .http
            .get(live.url(path))
            .send()
            .await
            .expect("send")
            .text()
            .await
            .expect("js");
        if path == "/web/avatar.js" {
            assert!(!chunk.is_empty(), "avatar.js is non-empty");
            assert!(
                chunk.contains("buildAvatarElement"),
                "avatar.js exports buildAvatarElement"
            );
            assert!(!chunk.contains("https://"), "no external https:// URLs");
            assert!(
                !chunk
                    .replace("http://www.w3.org/2000/svg", "")
                    .contains("http://"),
                "only SVG namespace http:// URL is allowed"
            );
            for forbidden in ["<style", "style=", "fetch(", "XMLHttpRequest"] {
                assert!(
                    !chunk.contains(forbidden),
                    "avatar.js must not contain {forbidden}"
                );
            }
        }
        js.push_str(&chunk);
    }
    assert!(
        !js.contains("innerHTML") && !js.contains("eval(") && !js.contains("document.write"),
        "unsafe DOM use"
    );
    let mut called: Vec<String> = Vec::new();
    for part in js.split("call('").skip(1) {
        called.push(part.split('\'').next().expect("name").to_owned());
    }
    called.sort();
    called.dedup();
    assert_eq!(
        called,
        [
            "channel-feed",
            "channel-list",
            "edit",
            "home-feed",
            "identity-list",
            "identity-show",
            "inbox",
            "mark-read",
            "post",
            "start-thread",
            "thread-feed",
            "thread-reopen",
            "thread-resolve",
            "unread-count",
            "vote"
        ]
    );
    for name in &called {
        let spec = OPS
            .iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("`{name}` is in the table"));
        assert!(
            spec.access == Access::Read
                || [
                    "start-thread",
                    "thread-resolve",
                    "thread-reopen",
                    "post",
                    "edit",
                    "mark-read",
                    "vote"
                ]
                .contains(&name.as_str()),
            "{name} is a read, or a write of the session's own"
        );
    }
    // The channel badge's feed asks for the thread's `id` with its `summary`: the page clears a
    // badge by matching its cache on that id, so a summary-only page could never clear.
    let app_js = live
        .http
        .get(live.url("/web/app.js"))
        .send()
        .await
        .expect("send")
        .text()
        .await
        .expect("js");
    assert!(
        app_js.contains("fields: ['id', 'summary']"),
        "the badge feed carries the id the page clears its count by"
    );
    // Alfred's address reaches the page by config, normalised.
    let config: Value = live
        .http
        .get(live.url("/web/config"))
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(config["alfred_url"], "http://alfred.test:5173");
}

#[tokio::test]
async fn the_cards_data_comes_through_the_session_as_the_page_asks_for_it() {
    let live = start().await;
    let (_, chief, _) = live
        .ok(
            &live.owner,
            "identity-issue",
            json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 3}),
        )
        .await;
    let chief = chief.expect("chief");
    live.ok(
        &chief,
        "channel-create",
        json!({"id": "sage", "title": "Sage", "project": "sage"}),
    )
    .await;
    live.ok(&chief, "identity-issue", json!({"kind": "member", "handle": "noether", "project": "sage", "harness": "alfred", "max_claims": 1, "crew_limit": 0})).await;
    let (_, _, code) = live.ok(&live.owner, "web-link", json!({})).await;
    let cookie = sign_in(&live, &code.expect("code")).await;
    let origin = format!("http://127.0.0.1:{}", live.addr.port());
    let card: Value = live
        .post("identity-show", &json!({"who": "noether"}))
        .header("Cookie", &cookie)
        .header("Origin", &origin)
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(card["ok"]["identity"]["name"], "Emmy Noether");
    assert_eq!(card["ok"]["wiki"], "entities/emmy-noether");
    assert_eq!(card["ok"]["history"]["posts"], 0);
    let threads: Value = live
        .post("thread-list", &json!({"channel": "sage"}))
        .header("Cookie", &cookie)
        .header("Origin", &origin)
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(threads["ok"]["threads"], json!([]));
    assert_eq!(threads["ok"]["channel"], "sage");
}

#[tokio::test]
async fn a_web_session_resolves_and_reopens_a_conversation_thread_and_a_second_resolve_is_refused()
{
    let live = start().await;
    let (_, chief, _) = live
        .ok(
            &live.owner,
            "identity-issue",
            json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 3}),
        )
        .await;
    let chief = chief.expect("chief");
    live.ok(
        &chief,
        "channel-create",
        json!({"id": "sage", "title": "Sage"}),
    )
    .await;
    live.ok(
        &chief,
        "start-thread",
        json!({"channel": "sage", "title": "t"}),
    )
    .await;
    let (cookie, origin) = web_session(&live, &live.owner).await;
    let call = |name: &'static str, body: Value, key: &'static str| {
        live.post(name, &body)
            .header("Cookie", cookie.clone())
            .header("Origin", origin.clone())
            .header("Idempotency-Key", key.to_owned())
    };
    let resolved: Value = call("thread-resolve", json!({"thread": "t-1"}), "c-res-1")
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(resolved["ok"]["status"], "resolved");
    assert_eq!(resolved["ok"]["resolved_by"], "@nelson");
    assert!(resolved["ok"]["resolved_at"].is_i64(), "{resolved}");
    // Resolving a resolved thread is refused, and the refusal names who resolved it and the fix.
    let r = refused(
        call("thread-resolve", json!({"thread": "t-1"}), "c-res-2")
            .send()
            .await
            .expect("send"),
        409,
    )
    .await;
    assert_eq!(r["code"], "already_resolved");
    assert!(
        r["cause"].as_str().expect("cause").contains("@nelson"),
        "{r}"
    );
    assert!(
        r["fix"]
            .as_str()
            .expect("fix")
            .contains("commons thread-reopen"),
        "{r}"
    );
    // The session reopens it, and the reads show it open again, with nothing carried.
    let opened: Value = call("thread-reopen", json!({"thread": "t-1"}), "c-reo-1")
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(opened["ok"]["status"], "open");
    assert!(opened["ok"]["resolved_by"].is_null() && opened["ok"]["resolved_at"].is_null());
    let listing: Value = call("thread-list", json!({"channel": "sage"}), "c-rl-1")
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(listing["ok"]["threads"][0]["status"], "open");
}

#[tokio::test]
async fn a_web_sessions_writes_are_limited_to_the_web_write_set_and_create_task_is_refused() {
    let live = start().await;
    let (_, chief, _) = live
        .ok(
            &live.owner,
            "identity-issue",
            json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 3}),
        )
        .await;
    let chief = chief.expect("chief");
    live.ok(
        &chief,
        "channel-create",
        json!({"id": "sage", "title": "Sage", "project": "sage"}),
    )
    .await;
    live.ok(
        &chief,
        "start-thread",
        json!({"channel": "sage", "title": "t", "body": "@nelson look at this"}),
    )
    .await;
    let (_, _, code) = live.ok(&live.owner, "web-link", json!({})).await;
    let cookie = sign_in(&live, &code.expect("code")).await;
    let origin = format!("http://127.0.0.1:{}", live.addr.port());
    let call = |name: &'static str, body: Value| {
        live.post(name, &body)
            .header("Cookie", cookie.clone())
            .header("Origin", origin.clone())
            .header("Idempotency-Key", format!("c-{}", uuid::Uuid::now_v7()))
    };
    let count: Value = call("unread-count", json!({}))
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(count["ok"]["unread"], 1);
    // the listing the page reads shows the one write it may make, and no other
    let listing: Value = live
        .http
        .get(live.url("/api/commons/v1/ops"))
        .header("Cookie", cookie.clone())
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    let writes: Vec<&str> = listing["ops"]
        .as_array()
        .expect("ops")
        .iter()
        .filter(|o| o["access"] == "write")
        .filter_map(|o| o["name"].as_str())
        .collect();
    assert_eq!(
        writes,
        [
            "start-thread",
            "thread-resolve",
            "thread-reopen",
            "post",
            "vote",
            "edit",
            "thread-seen",
            "mark-read"
        ]
    );
    let post = call("create-task", json!({"channel": "sage", "title": "x"}))
        .send()
        .await
        .expect("send");
    let r = refused(post, 403).await;
    assert!(
        r["cause"]
            .as_str()
            .expect("cause")
            .contains("and nothing else"),
        "{r}"
    );
    let mark: Value = call("mark-read", json!({"all": true}))
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(
        (mark["ok"]["marked"].clone(), mark["ok"]["unread"].clone()),
        (json!(1), json!(0))
    );
    // the count the CLI and MCP read is the same one: read state is the identity's, on the server
    let (v, _, _) = live.ok(&live.owner, "unread-count", json!({})).await;
    assert_eq!(v["unread"], 0);
    let again: Value = call("mark-read", json!({"all": true}))
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    assert_eq!(again["ok"]["marked"], 0, "marking again changes nothing");
}

/// A signed-in web session for `token`'s identity: the cookie and the origin to send.
async fn web_session(live: &Live, token: &str) -> (String, String) {
    let (_, _, code) = live.ok(token, "web-link", json!({})).await;
    let cookie = sign_in(live, &code.expect("code")).await;
    (cookie, format!("http://127.0.0.1:{}", live.addr.port()))
}

#[tokio::test]
async fn a_web_session_replies_starts_a_thread_and_edits_through_the_same_operations_with_mentions_and_idempotency(
) {
    let live = start().await;
    let (_, chief, _) = live
        .ok(
            &live.owner,
            "identity-issue",
            json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 3}),
        )
        .await;
    let chief = chief.expect("chief");
    live.ok(
        &chief,
        "channel-create",
        json!({"id": "sage", "title": "Sage", "project": "sage"}),
    )
    .await;
    let (member, member_token, _) = live
        .ok(&chief, "identity-issue", json!({"kind": "member", "project": "sage", "harness": "alfred", "max_claims": 1, "crew_limit": 0}))
        .await;
    let member_token = member_token.expect("token");
    let handle = member["identity"]["handle"]
        .as_str()
        .expect("handle")
        .to_owned();
    let (cookie, origin) = web_session(&live, &live.owner).await;
    let write = |name: &'static str, body: Value, key: &str| {
        live.post(name, &body)
            .header("Cookie", cookie.clone())
            .header("Origin", origin.clone())
            .header("Idempotency-Key", key.to_owned())
    };
    // a new thread, by the owner's session, mentioning the member
    let started: Value = write(
        "start-thread",
        json!({"channel": "sage", "title": "from my phone", "body": format!("@{handle} hello")}),
        "c-new-1",
    )
    .send()
    .await
    .expect("send")
    .json()
    .await
    .expect("json");
    let thread = started["ok"]["thread"].as_str().expect("thread").to_owned();
    // a reply to message 1, nested by reply_to, with a mention that resolves and notifies
    let reply: Value = write(
        "post",
        json!({"thread": thread, "body": format!("a reply, cc @{handle}"), "reply_to": 1}),
        "c-reply-1",
    )
    .send()
    .await
    .expect("send")
    .json()
    .await
    .expect("json");
    let seq = reply["ok"]["seq"].as_i64().expect("seq");
    // a double tap carries the same key: the same outcome, one message
    let again: Value = write(
        "post",
        json!({"thread": thread, "body": format!("a reply, cc @{handle}"), "reply_to": 1}),
        "c-reply-1",
    )
    .send()
    .await
    .expect("send")
    .json()
    .await
    .expect("json");
    assert_eq!(
        again["ok"]["seq"], reply["ok"]["seq"],
        "a replay returns the stored outcome"
    );
    let feed: Value = write("thread-feed", json!({"thread": thread}), "c-r")
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    let roots = feed["ok"]["messages"].as_array().expect("m");
    assert_eq!(roots.len(), 1, "one root: {feed}");
    let kids = roots[0]["replies"].as_array().expect("r");
    assert_eq!(
        (kids.len(), kids[0]["seq"].clone()),
        (1, json!(seq)),
        "the reply is nested under its parent, once"
    );
    // the mentions resolved and woke as usual: two mentions reached the member's inbox
    let (inbox, _, _) = live.ok(&member_token, "inbox", json!({})).await;
    assert_eq!(inbox["unread"].as_array().expect("u").len(), 2, "{inbox}");
    // the author edits their own message; the earlier body stays
    let edited: Value = write(
        "edit",
        json!({"thread": thread, "seq": seq, "body": "a reply, corrected"}),
        "c-edit-1",
    )
    .send()
    .await
    .expect("send")
    .json()
    .await
    .expect("json");
    assert_eq!(edited["ok"]["edits"], 1);
    let shown: Value = write(
        "thread-feed",
        json!({"thread": thread, "history": true}),
        "c-r2",
    )
    .send()
    .await
    .expect("send")
    .json()
    .await
    .expect("json");
    let m = &shown["ok"]["messages"][0]["replies"][0];
    assert_eq!(
        (m["body"].clone(), m["history"][0]["body"].clone()),
        (
            json!("a reply, corrected"),
            json!(format!("a reply, cc @{handle}"))
        )
    );
    // someone else's message is not the session's to edit
    let (_, member_cookie_origin) = (0, web_session(&live, &member_token).await);
    let theirs = live
        .post(
            "edit",
            &json!({"thread": thread, "seq": seq, "body": "mine now"}),
        )
        .header("Cookie", member_cookie_origin.0.clone())
        .header("Origin", member_cookie_origin.1.clone())
        .header("Idempotency-Key", "c-edit-2")
        .send()
        .await
        .expect("send");
    assert_eq!(refused(theirs, 403).await["code"], "not_allowed");
}

#[tokio::test]
async fn web_writes_are_authorised_as_the_identity_bounded_and_refuse_cross_site_and_originless_requests(
) {
    let live = start().await;
    let (_, chief, _) = live
        .ok(
            &live.owner,
            "identity-issue",
            json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 3}),
        )
        .await;
    let chief = chief.expect("chief");
    live.ok(
        &chief,
        "channel-create",
        json!({"id": "sage", "title": "Sage", "project": "sage"}),
    )
    .await;
    let (_, reader, _) = live
        .ok(&live.owner, "identity-issue", json!({"kind": "session", "harness": "claude-code", "model": "m", "max_claims": 1, "crew_limit": 0, "grants": [{"channel": "sage", "grant": "read"}]}))
        .await;
    let reader = reader.expect("token");
    live.ok(
        &chief,
        "start-thread",
        json!({"channel": "sage", "title": "t", "body": "first"}),
    )
    .await;
    let (cookie, origin) = web_session(&live, &reader).await;
    let send = |body: Value, origin: Option<&str>, key: &str| {
        let mut r = live
            .post("post", &body)
            .header("Cookie", cookie.clone())
            .header("Idempotency-Key", key.to_owned());
        if let Some(o) = origin {
            r = r.header("Origin", o.to_owned());
        }
        r
    };
    let body = json!({"thread": "t-1", "body": "hello"});
    // authorised exactly as the identity: a read-only session cannot post, from the web either
    let r = refused(
        send(body.clone(), Some(&origin), "c-1")
            .send()
            .await
            .expect("send"),
        403,
    )
    .await;
    assert_eq!(r["code"], "not_granted", "{r}");
    // CSRF: no Origin, a cross-site Origin, and a cross-site form post are all refused before anything runs
    let r = refused(
        send(body.clone(), None, "c-2").send().await.expect("send"),
        422,
    )
    .await;
    assert!(r["cause"].as_str().expect("c").contains("Origin"), "{r}");
    let r = refused(
        send(body.clone(), Some("https://evil.example"), "c-3")
            .send()
            .await
            .expect("send"),
        422,
    )
    .await;
    assert!(
        r["cause"]
            .as_str()
            .expect("c")
            .contains("not this server's address"),
        "{r}"
    );
    let form = live
        .http
        .post(live.url("/api/commons/v1/ops/post"))
        .header("Cookie", cookie.clone())
        .header("Origin", "https://evil.example")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Idempotency-Key", "c-4")
        .body("thread=t-1&body=hello")
        .send()
        .await
        .expect("send");
    assert_eq!(refused(form, 422).await["code"], "bad_request");
    // the cookie that carries the session is SameSite=Strict and HttpOnly
    let (_, _, code) = live.ok(&reader, "web-link", json!({})).await;
    let link = live
        .http
        .get(live.url(&format!("/web/link?code={}", code.expect("code"))))
        .send()
        .await
        .expect("send");
    let set = link.headers()["set-cookie"]
        .to_str()
        .expect("set-cookie")
        .to_owned();
    assert!(
        set.contains("SameSite=Strict") && set.contains("HttpOnly"),
        "{set}"
    );
    // claim and complete stay CLI and MCP: not offered to a session
    let claim = live
        .post("claim", &json!({"thread": "t-1", "lease_secs": 60}))
        .header("Cookie", cookie.clone())
        .header("Origin", origin.clone())
        .header("Idempotency-Key", "c-5")
        .send()
        .await
        .expect("send");
    assert_eq!(refused(claim, 403).await["code"], "not_allowed");
    // a poster with the grant is still bounded: a body over the ceiling is refused with its limit
    let (_, writer, _) = live
        .ok(&live.owner, "identity-issue", json!({"kind": "session", "harness": "claude-code", "model": "m", "max_claims": 1, "crew_limit": 0, "grants": [{"channel": "sage", "grant": "read"}, {"channel": "sage", "grant": "post"}]}))
        .await;
    let (wc, wo) = web_session(&live, &writer.expect("token")).await;
    let big = live
        .post(
            "post",
            &json!({"thread": "t-1", "body": "x".repeat(sage_commons::limits::BODY_BYTES + 1)}),
        )
        .header("Cookie", wc)
        .header("Origin", wo)
        .header("Idempotency-Key", "c-6")
        .send()
        .await
        .expect("send");
    assert_eq!(refused(big, 413).await["code"], "too_large");
}

struct BadgeStubState {
    suspended: AtomicBool,
    badge_id: std::sync::Mutex<String>,
}

async fn badge_check_stub(
    axum::extract::State(state): axum::extract::State<Arc<BadgeStubState>>,
) -> axum::Json<Value> {
    let life = if state.suspended.load(Ordering::SeqCst) {
        "suspended"
    } else {
        "active"
    };
    let badge_id = state.badge_id.lock().expect("lock").clone();
    axum::Json(json!({
        "ok": true,
        "result": {
            "badge": {
                "id": badge_id,
                "handle": "nelson",
                "kind": "owner",
                "runtime": {"harness": "human", "model": null},
                "life": life
            },
            "session": {"id": "s-1", "via": "launcher", "life": "live"},
            "doors": []
        }
    }))
}

/// A badge office stub flipped by the returned flag, plus its loopback client.
async fn badge_stub(
    suspended: bool,
) -> (BadgeCheck, Arc<BadgeStubState>, tokio::task::JoinHandle<()>) {
    let state = Arc::new(BadgeStubState {
        suspended: AtomicBool::new(suspended),
        badge_id: std::sync::Mutex::new(sage_commons::ids::AgentId::mint().to_string()),
    });
    let app = axum::Router::new()
        .route(
            "/api/badge/v1/ops/check",
            axum::routing::post(badge_check_stub),
        )
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind badge stub");
    let base = format!("http://{}", listener.local_addr().expect("badge addr"));
    let handle =
        tokio::spawn(async move { axum::serve(listener, app).await.expect("serve badge stub") });
    (BadgeCheck::new(&base).expect("badge client"), state, handle)
}

#[tokio::test]
async fn a_suspended_badge_is_refused_on_web_login() {
    let (badge, state, _badge_handle) = badge_stub(false).await;
    let live = start_with_badge(Some(badge)).await;
    *state.badge_id.lock().expect("lock") = live.owner_id.to_string();
    let origin = format!("http://127.0.0.1:{}", live.addr.port());
    // Positive control: a live badge signs in and receives the cookie.
    let ok = live
        .http
        .post(live.url("/web/login"))
        .header("Origin", &origin)
        .json(&json!({"token": live.owner}))
        .send()
        .await
        .expect("send");
    assert_eq!(ok.status(), 200, "a live badge signs in");
    assert!(
        ok.headers().get("set-cookie").is_some(),
        "a live badge receives the cookie"
    );
    state.suspended.store(true, Ordering::SeqCst);
    let reply = live
        .http
        .post(live.url("/web/login"))
        .header("Origin", &origin)
        .json(&json!({"token": live.owner}))
        .send()
        .await
        .expect("send");
    assert_eq!(reply.status(), 403, "a suspended badge must not sign in");
    assert!(
        reply.headers().get("set-cookie").is_none(),
        "no cookie issued"
    );
    let text = reply.text().await.expect("body");
    assert!(!text.contains(&live.owner), "the token leaked: {text}");
    let body: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(body["refused"]["code"], "badge_refused", "{body}");
}

#[tokio::test]
async fn a_badge_suspended_after_a_link_is_issued_gets_no_cookie_on_exchange() {
    let (badge, state, _badge_handle) = badge_stub(false).await;
    let live = start_with_badge(Some(badge)).await;
    *state.badge_id.lock().expect("lock") = live.owner_id.to_string();
    let (_, _, code) = live.ok(&live.owner, "web-link", json!({})).await;
    state.suspended.store(true, Ordering::SeqCst);
    let reply = live
        .http
        .get(live.url(&format!("/web/link?code={}", code.expect("code"))))
        .send()
        .await
        .expect("send");
    assert_eq!(reply.status(), 403, "a suspended badge must not exchange");
    assert!(
        reply.headers().get("set-cookie").is_none(),
        "no cookie issued"
    );
    let body: Value = reply.json().await.expect("json");
    assert_eq!(body["refused"]["code"], "badge_refused", "{body}");
}
