//! The conversation thread lifecycle through the real operation table: resolve, reopen, the reply
//! that reopens, the refusals with their cause and fix, and the reads that show the status.

use super::kit::World;
use serde_json::{json, Value};

fn timeline(w: &World, thread: &str) -> Vec<Value> {
    w.kit.ok(&w.chief, "timeline", json!({"thread": thread}))["messages"]
        .as_array()
        .expect("messages")
        .clone()
}

fn events(w: &World, thread: &str) -> Vec<Value> {
    timeline(w, thread)
        .into_iter()
        .map(|m| m["event"].clone())
        .filter(Value::is_object)
        .collect()
}

fn last_event(w: &World, thread: &str) -> Value {
    timeline(w, thread).last().expect("a message")["event"].clone()
}

#[test]
fn resolving_records_who_and_when_in_the_timeline_and_the_reads_and_a_second_resolve_is_refused() {
    let w = World::new();
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "plan"}),
    )["thread"]
        .as_str()
        .expect("thread")
        .to_owned();
    let now = w.kit.now().0;
    w.kit.advance_secs(30);
    let v = w.kit.ok(&w.member, "thread-resolve", json!({"thread": t}));
    assert_eq!(v["status"], "resolved");
    assert_eq!(v["resolved_by"], format!("@{}", w.member_handle));
    assert!(
        v["resolved_at"].as_i64().is_some_and(|at| at > now),
        "resolved_at is the time of the resolve: {v}"
    );
    // The timeline carries the event, and it names the resolver.
    let last = timeline(&w, &t).last().expect("a message").clone();
    assert!(
        last["body"]
            .as_str()
            .expect("body")
            .contains("resolved this conversation"),
        "{last}"
    );
    assert_eq!(last["event"]["event"], "resolved");
    assert_eq!(last["event"]["from"], "open");
    assert_eq!(last["event"]["to"]["state"], "resolved");
    assert!(
        last["event"]["to"]["by"].is_string(),
        "the event carries the resolver's id: {last}"
    );
    // The reads show it: the timeline, the thread list and the feeds.
    let tl = w.kit.ok(&w.chief, "timeline", json!({"thread": t}));
    assert_eq!(tl["status"], "resolved");
    assert_eq!(tl["resolved_by"], format!("@{}", w.member_handle));
    assert_eq!(tl["resolved_at"], v["resolved_at"]);
    let rows = |status: &str| {
        w.kit.ok(
            &w.chief,
            "thread-list",
            json!({"channel": "sage", "status": status}),
        )["threads"]
            .as_array()
            .expect("threads")
            .to_vec()
    };
    let resolved = rows("resolved");
    assert_eq!(resolved.len(), 1, "{resolved:?}");
    assert_eq!(resolved[0]["id"], t);
    assert_eq!(resolved[0]["status"], "resolved");
    assert_eq!(resolved[0]["resolved_by"], format!("@{}", w.member_handle));
    assert!(resolved[0]["resolved_at"].is_i64());
    // A feed card carries the same fields, and the default list is `all`.
    let feed = w.kit.ok(&w.chief, "thread-feed", json!({"thread": t}));
    assert_eq!(feed["status"], "resolved");
    assert_eq!(feed["resolved_by"], format!("@{}", w.member_handle));
    assert_eq!(rows("all").len(), 1);
    assert_eq!(
        w.kit
            .ok(&w.chief, "thread-list", json!({"channel": "sage"}))["threads"]
            .as_array()
            .expect("threads")
            .len(),
        1,
        "without --status every thread is listed"
    );
    // Resolving again is refused, with who and when and the way to continue.
    let r = w
        .kit
        .refused(&w.member, "thread-resolve", json!({"thread": t}));
    assert_eq!(r.code, "already_resolved");
    assert!(
        r.cause.contains("resolved by") && r.cause.contains(&format!("@{}", w.member_handle)),
        "{r:?}"
    );
    assert!(
        r.fix.contains("commons thread-reopen") && r.fix.contains(&t),
        "{r:?}"
    );
    assert_eq!(events(&w, &t).len(), 1, "the refusal added no event");
}

#[test]
fn reopening_an_open_thread_is_refused_and_a_resolved_one_returns_to_open() {
    let w = World::new();
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "plan"}),
    )["thread"]
        .as_str()
        .expect("thread")
        .to_owned();
    let r = w
        .kit
        .refused(&w.chief, "thread-reopen", json!({"thread": t}));
    assert_eq!(r.code, "thread_not_resolved");
    assert!(r.cause.contains("open") && r.cause.contains(&t), "{r:?}");
    assert!(r.fix.contains("commons timeline"), "{r:?}");
    assert!(events(&w, &t).is_empty(), "the refusal added no event");
    w.kit.ok(&w.member, "thread-resolve", json!({"thread": t}));
    let v = w.kit.ok(&w.chief, "thread-reopen", json!({"thread": t}));
    assert_eq!(v["status"], "open");
    assert!(v["resolved_by"].is_null() && v["resolved_at"].is_null());
    let ev = last_event(&w, &t);
    assert_eq!(ev["event"], "reopened");
    assert_eq!(ev["from"], "resolved");
    assert_eq!(ev["to"]["state"], "open");
    assert_eq!(
        w.kit.ok(
            &w.chief,
            "thread-list",
            json!({"channel": "sage", "status": "open"})
        )["threads"]
            .as_array()
            .expect("threads")[0]["id"],
        t,
        "the reopened thread is open again"
    );
    assert!(w.kit.ok(
        &w.chief,
        "thread-list",
        json!({"channel": "sage", "status": "resolved"})
    )["threads"]
        .as_array()
        .expect("threads")
        .is_empty());
    // And it resolves again from open: the machine loops, the record stays.
    w.kit.ok(&w.member, "thread-resolve", json!({"thread": t}));
    assert_eq!(events(&w, &t).len(), 3, "resolved, reopened, resolved");
    assert_eq!(
        w.kit.ok(
            &w.chief,
            "thread-list",
            json!({"channel": "sage", "status": "resolved"})
        )["threads"]
            .as_array()
            .expect("threads")[0]["resolved_by"],
        format!("@{}", w.member_handle),
        "the last resolve is the one shown"
    );
}

#[test]
fn a_reply_to_a_resolved_thread_reopens_it_in_the_same_transaction_with_the_event_before_the_reply()
{
    let w = World::new();
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "plan"}),
    )["thread"]
        .as_str()
        .expect("thread")
        .to_owned();
    w.kit.ok(&w.member, "thread-resolve", json!({"thread": t}));
    let v = w.kit.ok(
        &w.member,
        "post",
        json!({"thread": t, "body": "one more thing"}),
    );
    let reply_seq = v["seq"].as_i64().expect("seq");
    // Both parts of the same transaction are in the store, in order: the reopened event, then the
    // reply. Nothing between them.
    let msgs = timeline(&w, &t);
    let last = msgs.last().expect("a message");
    let before = &msgs[msgs.len() - 2];
    assert_eq!(last["seq"], json!(reply_seq));
    assert_eq!(
        last["event"],
        Value::Null,
        "the reply is a reply, not an event"
    );
    assert_eq!(last["body"], "one more thing");
    assert_eq!(before["event"]["event"], "reopened");
    assert_eq!(before["event"]["to"]["state"], "open", "{before}");
    // The thread is open, and a second reply does not reopen it again.
    assert_eq!(
        w.kit.ok(
            &w.chief,
            "thread-list",
            json!({"channel": "sage", "status": "open"})
        )["threads"]
            .as_array()
            .expect("threads")[0]["id"],
        t
    );
    assert_eq!(events(&w, &t).len(), 2, "resolved, reopened");
    w.kit
        .ok(&w.member, "post", json!({"thread": t, "body": "and done"}));
    assert_eq!(
        events(&w, &t).len(),
        2,
        "an open thread takes a plain reply"
    );
    // A reply to a task thread is a plain post: a task has no resolution to reopen.
    let task = w.task("work", &[]);
    let n = events(&w, &task).len();
    w.kit
        .ok(&w.member, "post", json!({"thread": task, "body": "note"}));
    assert_eq!(events(&w, &task).len(), n, "no reopened event on a task");
}

#[test]
fn a_task_thread_is_refused_with_the_task_commands_named() {
    let w = World::new();
    let t = w.task("work", &[]);
    for op in ["thread-resolve", "thread-reopen"] {
        let r = w.kit.refused(&w.member, op, json!({"thread": t}));
        assert_eq!(r.code, "not_a_conversation", "{op}");
        assert!(
            r.cause.contains(&t) && r.cause.contains("task"),
            "{op}: {}",
            r.cause
        );
        assert!(
            r.fix.contains("commons accept") && r.fix.contains("commons cancel"),
            "{op}: {}",
            r.fix
        );
    }
    assert_eq!(w.state(&t), "ready", "the refusals changed nothing");
}

#[test]
fn resolving_needs_post_on_the_channel_and_visibility_follows_read() {
    let w = World::new();
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "plan"}),
    )["thread"]
        .as_str()
        .expect("thread")
        .to_owned();
    // A session with read but no post sees the thread and may not resolve it.
    let (v, read_only) = w.kit.issue(
        &w.kit.owner,
        "identity-issue",
        json!({"kind": "session", "harness": "claude-code", "model": "m", "max_claims": 1, "crew_limit": 0, "grants": [{"channel": "sage", "grant": "read"}]}),
    );
    assert_eq!(
        w.kit.ok(&read_only, "timeline", json!({"thread": t}))["status"],
        "open"
    );
    let r = w
        .kit
        .refused(&read_only, "thread-resolve", json!({"thread": t}));
    assert_eq!(r.code, "not_granted");
    assert!(
        r.fix.contains("commons grant") && r.fix.contains("--grant post"),
        "{r:?}"
    );
    assert_eq!(
        w.kit
            .code(&read_only, "thread-reopen", json!({"thread": t})),
        "not_granted"
    );
    // An identity with no grant on the channel does not see the thread at all.
    let (_, blind) = w.kit.issue(
        &w.kit.owner,
        "identity-issue",
        json!({"kind": "session", "harness": "claude-code", "model": "m", "max_claims": 1, "crew_limit": 0}),
    );
    assert_eq!(
        w.kit.code(&blind, "thread-resolve", json!({"thread": t})),
        "not_found"
    );
    assert_eq!(w.state(&t), "conversation", "nothing was resolved");
    let _ = v;
}

#[test]
fn a_store_made_before_resolutions_gains_the_columns_and_the_guards() {
    let dir = super::kit::scratch();
    let conn = rusqlite::Connection::open(dir.path().join("old.db")).expect("open");
    conn.execute_batch(
        "CREATE TABLE agents (id TEXT PRIMARY KEY);
         CREATE TABLE channels (id TEXT PRIMARY KEY);
         CREATE TABLE threads (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           channel TEXT NOT NULL REFERENCES channels(id),
           title TEXT NOT NULL,
           author TEXT NOT NULL REFERENCES agents(id),
           under_thread INTEGER REFERENCES threads(id),
           kind TEXT NOT NULL CHECK (kind IN ('conversation','task')),
           state TEXT CHECK (state IS NULL OR json_valid(state)),
           created_at INTEGER NOT NULL,
           CHECK ((kind = 'task') = (state IS NOT NULL)));
         INSERT INTO agents VALUES ('a');
         INSERT INTO channels VALUES ('c');",
    )
    .expect("old shape");
    crate::store::conversations::migrate(&conn).expect("migrate");
    crate::store::conversations::migrate(&conn).expect("migrate twice");
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('threads')")
        .expect("pragma")
        .query_map([], |r| r.get(0))
        .expect("rows")
        .collect::<Result<_, _>>()
        .expect("names");
    for column in ["resolved_by", "resolved_at"] {
        assert!(columns.iter().any(|c| c == column), "{columns:?}");
    }
    // The guards hold on the altered store too: half a resolution is refused ...
    for (by, at) in [(Some("a"), None), (None, Some(5))] {
        let half = conn.execute(
            "INSERT INTO threads (channel, title, author, kind, created_at, resolved_by, resolved_at) \
             VALUES ('c', 'half', 'a', 'conversation', 1, ?1, ?2)",
            (by, at),
        );
        assert!(
            half.is_err(),
            "one of the pair alone is refused: {by:?} {at:?}"
        );
    }
    // ... a task thread carries no resolution (no CHECK covers that: the trigger does) ...
    let task = conn.execute(
        "INSERT INTO threads (channel, title, author, kind, state, created_at, resolved_by, resolved_at) \
         VALUES ('c', 'task', 'a', 'task', '{\"state\":\"ready\"}', 1, 'a', 5)",
        [],
    );
    assert!(task.is_err(), "a resolution on a task thread is refused");
    // ... and a resolved conversation is stored.
    conn.execute(
        "INSERT INTO threads (channel, title, author, kind, created_at, resolved_by, resolved_at) \
         VALUES ('c', 'done', 'a', 'conversation', 1, 'a', 5)",
        [],
    )
    .expect("a whole resolution is accepted");
}

#[test]
fn the_status_filter_serves_open_resolved_and_all_and_tasks_count_as_open() {
    let w = World::new();
    let open = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "open one"}),
    )["thread"]
        .as_str()
        .expect("thread")
        .to_owned();
    let resolved = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "done one"}),
    )["thread"]
        .as_str()
        .expect("thread")
        .to_owned();
    let task = w.task("work", &[]);
    w.kit
        .ok(&w.member, "thread-resolve", json!({"thread": resolved}));
    let ids = |status: Option<&str>| -> Vec<String> {
        let mut body = json!({"channel": "sage"});
        if let Some(s) = status {
            body["status"] = json!(s);
        }
        let mut v: Vec<String> = w.kit.ok(&w.chief, "thread-list", body)["threads"]
            .as_array()
            .expect("threads")
            .iter()
            .map(|t| t["id"].as_str().expect("id").to_owned())
            .collect();
        v.sort();
        v
    };
    let mut all = vec![task.clone(), open.clone(), resolved.clone()];
    all.sort();
    assert_eq!(ids(None), all, "the default is `all`");
    assert_eq!(ids(Some("all")), all);
    assert_eq!(ids(Some("resolved")), vec![resolved.clone()]);
    let mut open_only = vec![task.clone(), open.clone()];
    open_only.sort();
    assert_eq!(
        ids(Some("open")),
        open_only,
        "an open filter keeps task threads: they are not resolved"
    );
    // No read hides a resolved thread on its own: the feeds and the home page show it.
    let feed = w
        .kit
        .ok(&w.chief, "channel-feed", json!({"channel": "sage"}))["threads"]
        .as_array()
        .expect("threads")
        .to_vec();
    assert_eq!(feed.len(), 3);
    assert!(feed.iter().any(|t| t["status"] == "resolved"));
    let home = w.kit.ok(&w.chief, "home-feed", json!({}))["threads"]
        .as_array()
        .expect("threads")
        .to_vec();
    assert!(home
        .iter()
        .any(|t| t["status"] == "resolved"
            && t["resolved_by"].as_str().is_some_and(|b| b.contains("@"))));
}

#[test]
fn a_reopen_that_cannot_be_written_refuses_the_post_and_writes_nothing() {
    let w = World::new();
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "plan"}),
    )["thread"]
        .as_str()
        .expect("thread")
        .to_owned();
    w.kit.ok(&w.member, "thread-resolve", json!({"thread": t}));
    // A guard the store never writes: the reopen's clearing update cannot run.
    w.kit.store.with(|i| {
        i.conn
            .execute_batch(
                "CREATE TRIGGER no_reopen BEFORE UPDATE ON threads \
                 WHEN NEW.resolved_by IS NULL AND NEW.resolved_at IS NULL \
                 BEGIN SELECT RAISE(ABORT, 'the reopen cannot be written'); END;",
            )
            .expect("trigger");
    });
    let r = w.kit.refused(
        &w.member,
        "post",
        json!({"thread": t, "body": "one more thing"}),
    );
    assert_eq!(r.code, "internal", "{r:?}");
    assert!(r.cause.contains("the reopen cannot be written"), "{r:?}");
    // The whole post rolled back: the timeline holds the resolve and nothing else.
    assert_eq!(events(&w, &t).len(), 1, "the refusal added no event");
}
