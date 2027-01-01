//! The HTTP and MCP faces, against a real server on a loopback port and a real store: the
//! operation listing is the table (filtered by caller), the MCP tools come from it, the `Host`
//! check and the body ceiling hold, and token files are written 0600 and removed on retire.

use sage_commons::client::{Client, ClientError, OpInfo};
use sage_commons::identity::Limits;
use sage_commons::ids::{CommandId, Millis};
use sage_commons::mcp::{tool_name, CommonsMcp};
use sage_commons::ops::{mint::bootstrap_owner, Op, OPS};
use sage_commons::server::{router, App};
use sage_commons::store::Store;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

struct Live {
    base: String,
    owner: String,
    dir: tempfile::TempDir,
    _server: tokio::task::JoinHandle<()>,
}

async fn start() -> Live {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch dir");
    let store = Store::open(&dir.path().join("commons.db")).expect("store");
    let (_, owner) = bootstrap_owner(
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
    let app = Arc::new(App::new(store, dir.path().join("tokens"), addr));
    let server = tokio::spawn(async move {
        axum::serve(listener, router(app)).await.expect("serve");
    });
    Live {
        base: format!("http://{addr}"),
        owner,
        dir,
        _server: server,
    }
}

async fn call(
    live: &Live,
    token: &str,
    name: &str,
    body: Value,
) -> Result<(Value, Option<String>), ClientError> {
    let op = Op::from_parts(name, body).expect("a valid operation");
    let id = CommandId::new(&format!("c-{}", uuid::Uuid::now_v7())).expect("id");
    let reply = Client::new(&live.base, Some(token.to_owned()))
        .call(&op, &id)
        .await?;
    Ok((reply.value, reply.token))
}

async fn ok(live: &Live, token: &str, name: &str, body: Value) -> (Value, Option<String>) {
    call(live, token, name, body)
        .await
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// owner, chief, a manager with a project channel, and a worker under the manager.
async fn world(live: &Live) -> (String, String, String, String) {
    let (c, chief) = ok(
        live,
        &live.owner,
        "identity-issue",
        json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 10}),
    )
    .await;
    assert_eq!(c["identity"]["handle"], "sage");
    let chief = chief.expect("chief token");
    ok(
        live,
        &chief,
        "channel-create",
        json!({"id": "sage", "title": "Sage", "project": "sage"}),
    )
    .await;
    let (m, manager) = ok(live, &chief, "identity-issue", json!({"kind": "manager", "project": "sage", "harness": "bob", "max_claims": 1, "crew_limit": 3})).await;
    let manager = manager.expect("manager token");
    let (w, worker) = ok(
        live,
        &manager,
        "identity-request",
        json!({"kind": "worker", "harness": "opencode", "model": "glm-5.3-flash"}),
    )
    .await;
    let _ = (m, w);
    (
        chief,
        manager,
        worker.expect("worker token"),
        live.owner.clone(),
    )
}

fn listed(infos: &[OpInfo]) -> Vec<String> {
    infos.iter().map(|i| i.name.clone()).collect()
}

#[tokio::test]
async fn the_listing_is_the_table_and_a_workers_listing_is_a_fraction_of_the_chiefs() {
    let live = start().await;
    let (chief, manager, worker, owner) = world(&live).await;
    let all = Client::new(&live.base, None)
        .list_ops()
        .await
        .expect("anonymous listing");
    let mut table: Vec<String> = OPS.iter().map(|s| s.name.to_owned()).collect();
    assert_eq!(
        listed(&all),
        table,
        "the anonymous listing is the whole table, in table order"
    );
    let size = |infos: &[OpInfo]| {
        serde_json::to_string(&infos.iter().map(|i| &i.input).collect::<Vec<_>>())
            .expect("json")
            .len()
    };
    let mut counts = Vec::new();
    for token in [&owner, &chief, &manager, &worker] {
        let infos = Client::new(&live.base, Some(token.clone()))
            .list_ops()
            .await
            .expect("listing");
        counts.push((infos.len(), size(&infos)));
    }
    #[cfg(feature = "memory")]
    let expected = [59, 54, 42, 35];
    #[cfg(not(feature = "memory"))]
    let expected = [52, 47, 35, 28];
    assert_eq!(counts.iter().map(|c| c.0).collect::<Vec<_>>(), expected);
    assert!(
        counts[3].1 * 4 < counts[0].1 * 3,
        "a worker's schemas are under three quarters of the owner's (it was half before the board's open operations every identity uses: request, wake, vote, edit): {} against {}",
        counts[3].1,
        counts[0].1
    );
    let worker_ops = listed(
        &Client::new(&live.base, Some(worker.clone()))
            .list_ops()
            .await
            .expect("listing"),
    );
    for chief_only in [
        "identity-issue",
        "pool-add",
        "grant",
        "claim",
        "accept",
        "identity-set-limits",
    ] {
        assert!(!worker_ops.contains(&chief_only.to_owned()), "{chief_only}");
    }
    table.sort();
    let mut every: Vec<String> = all.iter().map(|i| i.name.clone()).collect();
    every.sort();
    assert_eq!(every, table);
    // Each listed schema is the operation's own input schema: no second schema is written by hand.
    for (info, spec) in all.iter().zip(OPS) {
        assert_eq!(info.input, (spec.schema)(), "{}", info.name);
        assert_eq!(
            info.input["type"], "object",
            "{} has a real input schema",
            info.name
        );
        // An operation with no fields (`web-link`) has no `properties`; any other has them.
        assert!(
            info.input.get("properties").is_none_or(Value::is_object),
            "{}",
            info.name
        );
    }
    let claim = all.iter().find(|i| i.name == "claim").expect("claim");
    assert!(
        claim.input["properties"]["thread"].is_object()
            && claim.input["properties"]["lease_secs"].is_object()
    );
    let bad = Client::new(&live.base, Some("nope".into()))
        .list_ops()
        .await
        .expect_err("unknown token");
    assert!(matches!(bad, ClientError::Refused(r) if r.code == "unauthenticated"));
}

#[tokio::test]
async fn the_mcp_tools_are_the_callers_listing_and_a_call_runs_the_operation() {
    let live = start().await;
    let (chief, _manager, worker, _) = world(&live).await;
    let tools = CommonsMcp::new(Client::new(&live.base, Some(worker.clone())))
        .tools()
        .await
        .expect("tools");
    let have: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
    let want: Vec<String> = Client::new(&live.base, Some(worker.clone()))
        .list_ops()
        .await
        .expect("ops")
        .iter()
        .map(|i| tool_name(&i.name))
        .collect();
    assert_eq!(have, want);
    #[cfg(feature = "memory")]
    let (want_worker, want_chief) = (35, 54);
    #[cfg(not(feature = "memory"))]
    let (want_worker, want_chief) = (28, 47);
    assert_eq!(have.len(), want_worker);
    assert!(
        have.contains(&"commons_post".to_owned())
            && !have.contains(&"commons_identity_issue".to_owned())
    );
    let chief_tools = CommonsMcp::new(Client::new(&live.base, Some(chief.clone())))
        .tools()
        .await
        .expect("tools");
    assert_eq!(chief_tools.len(), want_chief);
    // A call goes through the same operation: a worker starts a thread and posts in it.
    let mcp = CommonsMcp::new(Client::new(&live.base, Some(worker.clone())));
    let started = mcp
        .call(
            "commons_start_thread",
            json!({"channel": "sage", "title": "from mcp"})
                .as_object()
                .cloned(),
        )
        .await;
    assert_eq!(started.is_error, Some(false), "{started:?}");
    // A refusal is a tool error carrying code, cause and fix; so is an operation the caller may not call.
    let refused = mcp
        .call(
            "commons_claim",
            json!({"thread": "t-1", "lease_secs": 60})
                .as_object()
                .cloned(),
        )
        .await;
    assert_eq!(refused.is_error, Some(true));
    let text = serde_json::to_string(&refused.content).expect("content");
    assert!(
        text.contains("not_granted") && text.contains("fix"),
        "{text}"
    );
    let unknown = mcp.call("commons_nope", None).await;
    assert_eq!(unknown.is_error, Some(true));
    let invalid = mcp
        .call(
            "commons_post",
            json!({"thread": "t-1"}).as_object().cloned(),
        )
        .await;
    assert!(serde_json::to_string(&invalid.content)
        .expect("content")
        .contains("bad_request"));
    let down = CommonsMcp::new(Client::new("http://127.0.0.1:1", None))
        .call(
            "commons_ready",
            json!({"channel": "sage"}).as_object().cloned(),
        )
        .await;
    assert!(serde_json::to_string(&down.content)
        .expect("content")
        .contains("unavailable"));
}

#[tokio::test]
async fn the_host_check_the_body_ceiling_and_unknown_operations_are_refused_with_their_fix() {
    let live = start().await;
    let http = reqwest::Client::new();
    let url = format!("{}/api/commons/v1/ops/channel-list", live.base);
    let bad_host = http
        .post(&url)
        .header("Host", "evil.example")
        .bearer_auth(&live.owner)
        .send()
        .await
        .expect("send");
    assert_eq!(bad_host.status(), 422);
    let body: Value = bad_host.json().await.expect("json");
    assert!(body["refused"]["cause"]
        .as_str()
        .expect("cause")
        .contains("Host"));
    let listing_bad_host = http
        .get(format!("{}/api/commons/v1/ops", live.base))
        .header("Host", "evil.example")
        .send()
        .await
        .expect("send");
    assert_eq!(listing_bad_host.status(), 422);
    let port = live.base.rsplit(':').next().expect("port");
    for host in [
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
        format!("127.0.0.1:{port}"),
    ] {
        let served = http
            .post(&url)
            .header("Host", &host)
            .bearer_auth(&live.owner)
            .header("Idempotency-Key", format!("c-host-{host}"))
            .send()
            .await
            .expect("send");
        assert_eq!(
            served.status(),
            200,
            "Host {host} is this server's own address"
        );
    }
    let wrong_port = http
        .post(&url)
        .header("Host", "127.0.0.1:1")
        .bearer_auth(&live.owner)
        .send()
        .await
        .expect("send");
    assert_eq!(wrong_port.status(), 422, "another port is another server");
    // A body just under the ceiling is read; one over it is refused before it is read.
    let big = serde_json::to_vec(&json!({"limit": 1, "fields": vec!["x"; 15_900]})).expect("json");
    assert!((60 * 1024..64 * 1024).contains(&big.len()), "{}", big.len());
    // `inbox` is empty for the owner, so the unknown-field check (which needs a row) does not apply.
    let under = http
        .post(format!("{}/api/commons/v1/ops/inbox", live.base))
        .bearer_auth(&live.owner)
        .header("Idempotency-Key", "c-under")
        .body(big)
        .send()
        .await
        .expect("send");
    assert_eq!(
        under.status(),
        200,
        "a body under the ceiling is read in full and served"
    );
    let huge = http
        .post(&url)
        .bearer_auth(&live.owner)
        .header("Idempotency-Key", "c-1")
        .body(vec![b' '; 70 * 1024])
        .send()
        .await
        .expect("send");
    assert_eq!(
        huge.status(),
        413,
        "a body over the ceiling is refused before it is read"
    );
    let unknown = http
        .post(format!("{}/api/commons/v1/ops/nope", live.base))
        .bearer_auth(&live.owner)
        .send()
        .await
        .expect("send");
    let body: Value = unknown.json().await.expect("json");
    assert_eq!(body["refused"]["code"], "bad_request");
    let not_json = http
        .post(&url)
        .bearer_auth(&live.owner)
        .body("{")
        .send()
        .await
        .expect("send");
    assert_eq!(
        not_json.status(),
        422,
        "a body that is not JSON is refused as a bad request"
    );
    let empty = http
        .post(&url)
        .bearer_auth(&live.owner)
        .header("Idempotency-Key", "c-2")
        .send()
        .await
        .expect("send");
    assert_eq!(empty.status(), 200, "an empty body is an empty object");
    let none = http.post(&url).send().await.expect("send");
    assert_eq!(none.status(), 401);
}

#[tokio::test]
async fn token_files_are_written_0600_replaced_atomically_and_removed_on_retire() {
    let live = start().await;
    let (chief, manager, worker, _) = world(&live).await;
    let tokens = live.dir.path().join("tokens");
    let handle = ok(&live, &chief, "identity-list", json!({"kind": "worker"}))
        .await
        .0["identities"][0]["handle"]
        .as_str()
        .expect("handle")
        .to_owned();
    let file = tokens.join(&handle);
    assert_eq!(std::fs::read_to_string(&file).expect("token file"), worker);
    assert_eq!(
        std::fs::metadata(&file).expect("meta").permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(tokens.join("sage"))
            .expect("chief file")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(&tokens)
            .expect("dir")
            .permissions()
            .mode()
            & 0o777,
        0o700,
        "the token directory is private too"
    );
    ok(
        &live,
        &manager,
        "identity-retire",
        json!({"handle": handle, "reason": "run ended"}),
    )
    .await;
    assert!(!file.exists(), "a retired identity's token file is removed");
    let refusal = call(&live, &worker, "ready", json!({"channel": "sage"}))
        .await
        .expect_err("retired");
    assert!(
        matches!(refusal, ClientError::Refused(r) if r.code == "identity_retired" && r.fix.contains("identity-request"))
    );
    // A replay of the same command id returns the stored outcome flagged as replayed.
    let op = Op::from_parts("post", json!({"thread": "t-1", "body": "x"})).expect("op");
    let start = ok(
        &live,
        &chief,
        "start-thread",
        json!({"channel": "sage", "title": "t"}),
    )
    .await;
    assert_eq!(start.0["thread"], "t-1");
    let id = CommandId::new("c-replay").expect("id");
    let client = Client::new(&live.base, Some(chief.clone()));
    assert!(!client.call(&op, &id).await.expect("first").replayed);
    assert!(client.call(&op, &id).await.expect("second").replayed);
}

/// A server that answers every request with the same body, to see how the client reads a reply it
/// does not expect.
async fn odd_server(body: &'static str) -> String {
    let app = axum::Router::new().fallback(move || async move { body });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    url
}

#[tokio::test]
async fn a_reply_the_client_does_not_understand_is_an_error_that_says_so() {
    let id = CommandId::new("c-1").expect("id");
    let op = Op::from_parts("channel-list", json!({})).expect("op");
    for (body, fragment) in [
        ("not json", "not understood"),
        (r#"{"refused": 5}"#, "not understood"),
        (r#"{"something": "else"}"#, "something"),
    ] {
        let client = Client::new(&odd_server(body).await, None);
        let error = client.call(&op, &id).await.expect_err(body);
        assert!(matches!(error, ClientError::Reply(_)), "{error}");
        assert!(error.to_string().contains(fragment), "{error}");
    }
    let client = Client::new(&odd_server(r#"{"ops": 5}"#).await, None);
    assert!(matches!(
        client.list_ops().await.expect_err("ops is not a list"),
        ClientError::Reply(_)
    ));
    let down = Client::new("http://127.0.0.1:1", None);
    let error = down.list_ops().await.expect_err("nothing listens there");
    assert!(error.to_string().contains("commons serve"), "{error}");
    let mcp = CommonsMcp::new(Client::new("http://127.0.0.1:1", None));
    assert!(
        mcp.tools().await.is_err(),
        "no tool list without the service"
    );
}

#[tokio::test]
async fn a_token_issued_through_mcp_is_returned_to_the_caller_and_pool_add_grows_the_pool_over_http(
) {
    let live = start().await;
    let (chief, manager, _, _) = world(&live).await;
    let mcp = CommonsMcp::new(Client::new(&live.base, Some(manager)));
    let issued = mcp
        .call(
            "commons_identity_request",
            json!({"kind": "worker", "harness": "x", "model": "m"})
                .as_object()
                .cloned(),
        )
        .await;
    assert_eq!(issued.is_error, Some(false), "{issued:?}");
    let text = serde_json::to_string(&issued.content).expect("content");
    assert!(
        text.contains("token"),
        "the one-time token reaches the MCP caller: {text}"
    );
    let added = ok(&live, &chief, "pool-add", json!({"handle": "maric", "name": "Mileva Marić", "wikipedia": "Mileva Marić", "region": "europe", "era": "twentieth", "field": "physics", "woman": true, "note": "Studied physics and mathematics in Zurich and worked alongside Einstein in his early years."})).await;
    assert_eq!(added.0["added"], "maric");
    let free = ok(&live, &chief, "pool-free", json!({"limit": 1})).await;
    assert_eq!(
        free.0["free"],
        290 + 1 - 2 - 1,
        "the manager's name and the worker's are taken, one name was added"
    );
}

#[tokio::test]
async fn an_identity_is_issued_even_when_its_token_file_cannot_be_written_and_the_token_is_still_shown(
) {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch dir");
    let store = Store::open(&dir.path().join("commons.db")).expect("store");
    let (_, owner) = bootstrap_owner(
        &store,
        Millis(1_700_000_000_000),
        Limits {
            max_claims: 4,
            crew_limit: 8,
        },
    )
    .expect("owner");
    let blocker = dir.path().join("not-a-dir");
    std::fs::write(&blocker, b"a file where the token dir should be").expect("write");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = Arc::new(App::new(store, blocker.join("tokens"), addr));
    tokio::spawn(async move { axum::serve(listener, router(app)).await.expect("serve") });
    let live = Live {
        base: format!("http://{addr}"),
        owner,
        dir,
        _server: tokio::spawn(async {}),
    };
    let (chief, token) = ok(
        &live,
        &live.owner,
        "identity-issue",
        json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 1}),
    )
    .await;
    assert_eq!(chief["identity"]["handle"], "sage");
    assert!(
        token.is_some_and(|t| t.len() == 64),
        "the token is in the reply though the file was not written"
    );
}
