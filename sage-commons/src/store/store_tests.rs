use std::path::Path;

/// A scratch directory under the build's target directory, never `/tmp` (a RAM disk here).
fn scratch() -> tempfile::TempDir {
    let exe = std::env::current_exe().expect("test binary path");
    let target = exe
        .ancestors()
        .nth(3)
        .expect("test binaries live in <target>/<profile>/deps");
    let root = target.join("sage-commons-scratch");
    std::fs::create_dir_all(&root).expect("create scratch root");
    tempfile::tempdir_in(root).expect("create scratch dir")
}

/// The old shape of a table, before a migration added columns to it: what an upgrade of a
/// pre-reaction, pre-resolution store really holds.
mod old_shape {
    pub const MENTIONS: &str = "CREATE TABLE mentions (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        message INTEGER NOT NULL,
        target TEXT NOT NULL,
        state TEXT NOT NULL);";
    pub const THREADS: &str = "CREATE TABLE threads (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        channel TEXT NOT NULL REFERENCES channels(id),
        title TEXT NOT NULL,
        author TEXT NOT NULL REFERENCES agents(id),
        under_thread INTEGER REFERENCES threads(id),
        kind TEXT NOT NULL CHECK (kind IN ('conversation','task')),
        state TEXT CHECK (state IS NULL OR json_valid(state)),
        created_at INTEGER NOT NULL,
        CHECK ((kind = 'task') = (state IS NOT NULL)));";
}

fn sources(dir: &Path, out: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).expect("read dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let text = std::fs::read_to_string(&path).expect("read");
            // Test modules and test files are not production writers.
            if path.components().any(|c| c.as_os_str() == "tests")
                || path.to_string_lossy().ends_with("_tests.rs")
            {
                continue;
            }
            let production = text
                .split("#[cfg(test)]")
                .next()
                .unwrap_or_default()
                .to_owned();
            out.push((path.to_string_lossy().into_owned(), production));
        }
    }
}

/// One module per lifecycle owns its state column ("one write path per lifecycle"): a
/// write of that column from anywhere else fails here.
#[test]
fn one_writer_per_state_column() {
    let mut files = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    let owners = [
        ("UPDATE threads SET state", "store/tasks.rs"),
        ("INSERT INTO threads", "store/tasks.rs"),
        ("UPDATE threads SET resolved_by", "store/conversations.rs"),
        ("UPDATE agents SET life", "store/agents.rs"),
        ("INSERT INTO agents", "store/agents.rs"),
        ("UPDATE channels SET state", "store/channels.rs"),
        ("INSERT INTO channels", "store/channels.rs"),
        ("UPDATE channels SET common", "store/channels.rs"),
        ("UPDATE mentions SET state", "store/mentions.rs"),
        ("UPDATE mentions SET reaction", "store/mentions.rs"),
        ("INSERT INTO mentions", "store/mentions.rs"),
        ("INSERT INTO messages", "store/messages.rs"),
        ("UPDATE requests SET state", "store/requests.rs"),
        ("INSERT INTO requests", "store/requests.rs"),
        ("INSERT INTO votes", "store/votes.rs"),
        ("UPDATE messages SET body", "store/messages.rs"),
        ("INSERT INTO message_edits", "store/messages.rs"),
        ("UPDATE wakes SET state", "store/wakes.rs"),
        ("INSERT INTO wakes", "store/wakes.rs"),
        ("INSERT INTO wake_targets", "store/wakes.rs"),
    ];
    for (pattern, owner) in owners {
        let writers: Vec<&str> = files
            .iter()
            .filter(|(_, text)| text.contains(pattern))
            .map(|(p, _)| p.as_str())
            .collect();
        assert_eq!(
            writers.len(),
            1,
            "`{pattern}` must be written in exactly one file, found {writers:?}"
        );
        assert!(
            writers[0].ends_with(owner),
            "`{pattern}` is written in {} but {owner} owns it",
            writers[0]
        );
    }
}

#[test]
fn an_entry_of_a_shape_the_store_never_writes_is_refused_not_guessed() {
    use crate::ids::{AgentId, Millis};
    use crate::store::mentions::Entry;
    use crate::store::votes::Vote;
    let voter = AgentId::mint();
    let id = voter.to_string();
    assert_eq!(
        Entry::from_columns("mention", None, None, None).expect("mention"),
        Entry::Mention
    );
    assert_eq!(
        Entry::from_columns("reaction", Some(-1), Some(id.clone()), Some(5)).expect("reaction"),
        Entry::Reaction {
            value: Vote::Down,
            voter,
            at: Millis(5)
        }
    );
    for (kind, reaction, voter, at) in [
        ("mention", Some(1), None, None),
        ("reaction", None, Some(id.clone()), Some(5)),
        ("reaction", Some(1), None, Some(5)),
        ("reaction", Some(1), Some(id.clone()), None),
        ("reaction", Some(2), Some(id.clone()), Some(5)),
        ("state", None, None, None),
    ] {
        assert!(
            Entry::from_columns(kind, reaction, voter, at).is_err(),
            "{kind} {reaction:?} is not a shape the store writes"
        );
    }
}

#[test]
fn a_vote_is_up_or_down_and_nothing_else() {
    use crate::store::votes::Vote;
    assert_eq!((Vote::Up.value(), Vote::Up.name()), (1, "up"));
    assert_eq!((Vote::Down.value(), Vote::Down.name()), (-1, "down"));
    assert_eq!(Vote::of(1), Some(Vote::Up));
    assert_eq!(Vote::of(-1), Some(Vote::Down));
    assert_eq!(Vote::of(0), None);
    assert_eq!(Vote::of(2), None);
}

// The request store (store/requests.rs): what it does when the store itself is broken — a row a
// previous writer left half-made, a reference that does not exist, a schema that lost a table, a
// state write the storage refuses (read-only media, a full disk).

/// A real store with one agent, its project channel and one conversation thread.
fn fixture() -> (tempfile::TempDir, crate::store::Store, String) {
    let dir = scratch();
    let store = crate::store::Store::open(&dir.path().join("commons.db")).expect("open store");
    let agent = crate::ids::AgentId::mint().to_string();
    let sql = format!(
        "INSERT INTO agents (id, handle, name, note, kind, project, manager, harness, model, max_claims, crew_limit, created_by, created_at, life, token_hash)
         VALUES ('{agent}', 'tester', 'Tester', '', 'member', 'alpha', NULL, 'sh', NULL, 1, 0, '{agent}', 1, '{{\"state\":\"active\",\"at\":1}}', 'hash-fixture');
         INSERT INTO channels (id, project, title, state, created_by, created_at) VALUES ('alpha', 'alpha', 'Alpha', '{{\"state\":\"open\"}}', '{agent}', 1);
         INSERT INTO threads (channel, title, author, kind, created_at) VALUES ('alpha', 't', '{agent}', 'conversation', 1);"
    );
    store.with(|i| i.conn.execute_batch(&sql).expect("fixture rows"));
    (dir, store, agent)
}

#[test]
fn a_request_row_with_a_state_the_machine_never_wrote_is_refused_not_guessed() {
    use crate::store::requests;
    let (_dir, store, _agent) = fixture();
    store.with(|i| {
        i.conn
            .execute(
                "INSERT INTO requests (requester, channel, thread, detail, reason, state, created_at)
                 VALUES ((SELECT id FROM agents LIMIT 1), 'alpha', 1, '{\"kind\":\"other\"}', 'x', '{\"state\":\"bogus\"}', 1)",
                [],
            )
            .expect("a half-made row a bug could leave behind");
        let tx = i.conn.unchecked_transaction().expect("tx");
        let Err(r) = requests::get(&tx, 1) else {
            panic!("a state the machine never wrote was read back");
        };
        let m = r.to_string();
        assert!(m.contains("the store failed") && m.contains("bogus"), "{m}");
    });
}

#[test]
fn a_request_whose_thread_does_not_exist_is_refused_by_the_referential_integrity() {
    use crate::ids::{Slug, ThreadId};
    use crate::request::RequestDetail;
    use crate::store::requests;
    let (_dir, store, agent) = fixture();
    store.with(|i| {
        let tx = i.conn.unchecked_transaction().expect("tx");
        let channel = Slug::new("alpha").expect("slug");
        let Err(r) = requests::insert(
            &tx,
            &requests::New {
                requester: &crate::ids::AgentId::parse(&agent).expect("agent"),
                channel: &channel,
                thread: ThreadId(4242),
                detail: &RequestDetail::Other,
                reason: "x",
            },
            crate::ids::Millis(1),
        ) else {
            panic!("a request was filed against a thread that does not exist");
        };
        assert!(r.to_string().contains("FOREIGN KEY"), "{r}");
    });
}

#[test]
fn a_store_that_lost_its_requests_table_refuses_to_count_pending() {
    use crate::store::requests;
    let (_dir, store, agent) = fixture();
    store.with(|i| {
        i.conn
            .execute_batch("DROP TABLE requests")
            .expect("a schema that lost a table");
        let tx = i.conn.unchecked_transaction().expect("tx");
        let Err(r) = requests::pending_of(&tx, &crate::ids::AgentId::parse(&agent).expect("agent"))
        else {
            panic!("pending requests were counted without the table");
        };
        assert!(r.to_string().contains("no such table"), "{r}");
    });
}

#[test]
fn an_unknown_request_cannot_be_decided_and_the_store_says_so() {
    use crate::request::RequestEvent;
    use crate::store::requests;
    let (_dir, store, _agent) = fixture();
    store.with(|i| {
        let tx = i.conn.unchecked_transaction().expect("tx");
        let Err(r) = requests::apply(&tx, 999, &RequestEvent::Escalate) else {
            panic!("a request that does not exist was decided");
        };
        let r = r.render();
        assert_eq!(r.code, "not_found", "{r:?}");
        assert!(r.cause.contains("request 999"), "{r:?}");
        assert_eq!(r.fix, "commons request-list");
    });
}

#[test]
fn a_state_write_the_storage_refuses_makes_the_decision_fail_and_change_nothing() {
    use crate::request::RequestEvent;
    use crate::store::requests;
    let (_dir, store, _agent) = fixture();
    store.with(|i| {
        i.conn
            .execute(
                "INSERT INTO requests (requester, channel, thread, detail, reason, state, created_at)
                 VALUES ((SELECT id FROM agents LIMIT 1), 'alpha', 1, '{\"kind\":\"other\"}', 'x', '{\"state\":\"pending\",\"escalated\":false}', 1)",
                [],
            )
            .expect("a pending row");
        // the storage refuses the state write (read-only media, a full disk)
        i.conn
            .execute_batch(
                "CREATE TRIGGER requests_state_read_only BEFORE UPDATE ON requests
                 BEGIN SELECT RAISE(ABORT, 'requests are read-only here'); END;",
            )
            .expect("trigger");
        let tx = i.conn.unchecked_transaction().expect("tx");
        match requests::apply(&tx, 1, &RequestEvent::Escalate) {
            Ok(Ok(to)) => panic!("the state changed on storage that refuses writes: {to:?}"),
            Ok(Err(e)) => panic!("the machine, not the storage, refused: {e:?}"),
            Err(r) => assert!(r.to_string().contains("requests are read-only here"), "{r}"),
        }
    });
}

#[test]
fn a_reaction_whose_voter_does_not_parse_is_refused_not_guessed() {
    use crate::store::mentions::Entry;
    let refused = Entry::from_columns(
        "reaction",
        Some(1),
        Some("a-handle-is-not-an-agent-id".to_owned()),
        Some(5),
    )
    .expect_err("the ids refuse that voter");
    assert!(
        refused
            .render()
            .cause
            .contains("the voter of a reaction entry does not parse"),
        "{}",
        refused.render().cause
    );
}

#[test]
fn unread_counts_refuse_an_inbox_kind_the_store_never_writes() {
    use crate::ids::AgentId;
    use crate::store::mentions;
    let dir = scratch();
    let conn = rusqlite::Connection::open(dir.path().join("old.db")).expect("open");
    conn.execute_batch("PRAGMA foreign_keys = OFF;")
        .expect("disable fk");
    conn.execute_batch(old_shape::MENTIONS).expect("old shape");
    mentions::migrate(&conn).expect("the upgrade adds the reaction columns");
    let target = AgentId::mint();
    conn.execute(
        "INSERT INTO mentions (message, target, state, kind) VALUES (1, ?1, 'unread', 'zap')",
        [target.to_string()],
    )
    .expect("a mention-shaped row slips past the guards of an altered store");
    let tx = conn.unchecked_transaction().expect("tx");
    let refused = mentions::unread_by_kind(&tx, &target).expect_err("`zap` is no kind");
    assert!(
        refused
            .render()
            .cause
            .contains("which the store never writes"),
        "{}",
        refused.render().cause
    );
}

#[test]
fn a_vote_on_a_seq_that_is_not_a_message_writes_no_reaction_entry() {
    use crate::ids::{AgentId, Millis, ThreadId};
    use crate::store::votes::{self, Vote};
    let dir = scratch();
    let conn = rusqlite::Connection::open(dir.path().join("votes.db")).expect("open");
    conn.execute_batch(
        "CREATE TABLE messages (seq INTEGER PRIMARY KEY AUTOINCREMENT, thread INTEGER NOT NULL, \
             author TEXT NOT NULL, body TEXT NOT NULL, event TEXT, at INTEGER NOT NULL);
         CREATE TABLE votes (thread INTEGER NOT NULL, seq INTEGER NOT NULL, voter TEXT NOT NULL, \
             value INTEGER NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (thread, seq, voter));
         CREATE TABLE mentions (id INTEGER PRIMARY KEY AUTOINCREMENT, message INTEGER NOT NULL, \
             target TEXT NOT NULL, state TEXT NOT NULL);",
    )
    .expect("just what the vote path touches");
    let tx = conn.unchecked_transaction().expect("tx");
    votes::set(
        &tx,
        ThreadId(1),
        9,
        &AgentId::mint(),
        Some(Vote::Up),
        Millis(5),
    )
    .expect("the vote itself is kept");
    let entries: i64 = tx
        .query_row("SELECT COUNT(*) FROM mentions", [], |r| r.get(0))
        .expect("mentions");
    assert_eq!(
        entries, 0,
        "a seq that is not a message has no author to notify"
    );
}

#[test]
fn the_home_feed_of_no_channels_is_an_empty_list() {
    use crate::store::tasks;
    let dir = scratch();
    let store = super::Store::open(&dir.path().join("commons.db")).expect("open");
    store.with(|i| {
        let tx = i.conn.unchecked_transaction().expect("tx");
        let rows = tasks::in_channels(&tx, &[], None, 10).expect("an empty page is not refused");
        assert!(rows.is_empty());
    });
}

#[test]
fn a_common_room_mark_on_an_unknown_channel_is_refused() {
    use crate::ids::Slug;
    use crate::store::channels;
    let dir = scratch();
    let store = super::Store::open(&dir.path().join("commons.db")).expect("open");
    store.with(|i| {
        let tx = i.conn.unchecked_transaction().expect("tx");
        let refused = channels::set_common(&tx, &Slug::new("nowhere").expect("slug"))
            .expect_err("no such channel");
        assert_eq!(
            refused.render().code,
            "not_found",
            "{}",
            refused.render().cause
        );
        assert!(
            refused.render().fix.contains("commons channel-list"),
            "{}",
            refused.render().fix
        );
    });
}

#[test]
fn the_message_migration_refuses_a_store_it_cannot_read() {
    use crate::store::messages;
    let dir = scratch();
    let path = dir.path().join("junk.db");
    std::fs::write(&path, "not a database").expect("junk");
    let conn = rusqlite::Connection::open(&path).expect("open");
    let err = messages::migrate(&conn).expect_err("the file is no store");
    assert!(err.to_string().contains("not a database"), "{err}");
}

#[test]
fn a_half_resolution_is_a_corrupt_store_refused_not_guessed() {
    use crate::ids::ThreadId;
    use crate::store::conversations;
    let dir = scratch();
    let author = crate::ids::AgentId::mint();
    let conn = rusqlite::Connection::open(dir.path().join("old.db")).expect("open");
    conn.execute_batch("PRAGMA foreign_keys = OFF;")
        .expect("disable fk");
    conn.execute_batch(
        "CREATE TABLE agents (id TEXT PRIMARY KEY);
         CREATE TABLE channels (id TEXT PRIMARY KEY);",
    )
    .expect("stubs");
    conn.execute("INSERT INTO agents VALUES (?1)", [author.to_string()])
        .expect("agent");
    conn.execute_batch(old_shape::THREADS).expect("old shape");
    conversations::migrate(&conn).expect("the upgrade adds the pair");
    conn.execute_batch("DROP TRIGGER threads_resolved_pair_insert;")
        .expect("a store edited outside its writers loses its guard");
    conn.execute(
        "INSERT INTO threads (channel, title, author, kind, created_at, resolved_by) \
         VALUES ('c', 'half', ?1, 'conversation', 1, ?1)",
        [author.to_string()],
    )
    .expect("an old store without the CHECK can hold half a resolution");
    let tx = conn.unchecked_transaction().expect("tx");
    let refused = super::tasks::get(&tx, ThreadId(1)).expect_err("half a resolution is no state");
    assert!(
        refused.render().cause.contains("both NULL or both set"),
        "{}",
        refused.render().cause
    );
}

#[test]
fn a_store_failure_reaches_the_read_helpers_as_a_refusal() {
    use crate::ids::ThreadId;
    use crate::store::messages;
    let dir = scratch();
    let conn = rusqlite::Connection::open(dir.path().join("empty.db")).expect("open");
    let tx = conn.unchecked_transaction().expect("tx");
    let internal = |r: Result<i64, crate::refusal::Refusal>| {
        let refused = r.expect_err("the helper reads a table this store has not");
        assert_eq!(
            refused.render().code,
            "internal",
            "{}",
            refused.render().cause
        );
        assert!(
            refused.render().cause.contains("no such table"),
            "{}",
            refused.render().cause
        );
    };
    internal(messages::count_after(&tx, ThreadId(1), 0));
    internal(messages::last_seq(&tx, ThreadId(1)));
    internal(messages::edit_count(&tx, 1));
}

#[test]
fn the_channel_migration_refuses_a_store_it_cannot_read() {
    use crate::store::channels;
    let dir = scratch();
    let path = dir.path().join("junk.db");
    std::fs::write(&path, "not a database").expect("junk");
    let conn = rusqlite::Connection::open(&path).expect("open");
    let err = channels::migrate(&conn).expect_err("the file is no store");
    assert!(err.to_string().contains("not a database"), "{err}");
}

#[test]
fn the_channel_migration_refuses_a_lounge_it_cannot_mark_common() {
    use crate::store::channels;
    let dir = scratch();
    let conn = rusqlite::Connection::open(dir.path().join("old.db")).expect("open");
    conn.execute_batch(
        "CREATE TABLE channels (id TEXT PRIMARY KEY, project TEXT, title TEXT NOT NULL, \
             state TEXT NOT NULL, created_by TEXT NOT NULL, created_at INTEGER NOT NULL, \
             common INTEGER NOT NULL DEFAULT 0);
         INSERT INTO channels (id, title, state, created_by, created_at) \
             VALUES ('lounge', 'L', '{}', 'a', 1);
         CREATE TRIGGER no_common BEFORE UPDATE ON channels \
             BEGIN SELECT RAISE(ABORT, 'the lounge cannot be marked common'); END;",
    )
    .expect("a guard the store never writes");
    let err = channels::migrate(&conn).expect_err("the update is refused");
    assert!(
        err.to_string()
            .contains("the lounge cannot be marked common"),
        "{err}"
    );
}

#[test]
fn the_mention_migration_refuses_a_store_it_cannot_alter() {
    use crate::store::mentions;
    let dir = scratch();
    let path = dir.path().join("old.db");
    {
        let conn = rusqlite::Connection::open(&path).expect("open");
        conn.execute_batch(old_shape::MENTIONS).expect("old shape");
    }
    let conn =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("read only");
    let err = mentions::migrate(&conn).expect_err("read only");
    assert!(err.to_string().contains("readonly"), "{err}");
}

#[test]
fn the_agents_migration_leaves_an_empty_database_empty() {
    use crate::store::agents;
    let dir = scratch();
    let conn =
        rusqlite::Connection::open(dir.path().join("empty-agents.db")).expect("open the database");
    agents::migrate(&conn).expect("a database without an agents table needs no rebuild");
    let objects: i64 = conn
        .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
        .expect("read the schema");
    assert_eq!(objects, 0, "the migration created a schema object");
}

#[test]
fn the_agents_migration_refuses_a_rebuild_that_breaks_a_foreign_key() {
    use crate::store::agents;
    let dir = scratch();
    let conn = rusqlite::Connection::open(dir.path().join("old-agents.db")).expect("open");
    conn.execute_batch("PRAGMA foreign_keys = OFF;")
        .expect("disable fk");
    // The shape before the `bot` kind: no 'bot' in the CHECK, so migrate rebuilds it.
    conn.execute_batch(
        "CREATE TABLE agents (
             id TEXT PRIMARY KEY,
             handle TEXT NOT NULL,
             name TEXT NOT NULL,
             note TEXT NOT NULL,
             kind TEXT NOT NULL CHECK (kind IN ('owner','chief','manager','member','session','worker','reviewer')),
             project TEXT,
             manager TEXT REFERENCES agents(id),
             harness TEXT NOT NULL,
             model TEXT,
             max_claims INTEGER NOT NULL CHECK (max_claims >= 0),
             crew_limit INTEGER NOT NULL CHECK (crew_limit >= 0),
             created_by TEXT NOT NULL,
             created_at INTEGER NOT NULL,
             life TEXT NOT NULL CHECK (json_valid(life)),
             status TEXT GENERATED ALWAYS AS (json_extract(life, '$.state')) VIRTUAL,
             token_hash TEXT NOT NULL UNIQUE
         );
         INSERT INTO agents (id, handle, name, note, kind, project, manager, harness, model, max_claims, crew_limit, created_by, created_at, life, token_hash)
             VALUES ('orphan', 'orphan', 'Orphan', '', 'member', NULL, 'missing-manager', 'sh', NULL, 0, 0, 'orphan', 1, '{\"state\":\"active\",\"at\":1}', 'hash-orphan');",
    )
    .expect("an old store can hold a manager reference that no longer exists");
    let err = agents::migrate(&conn).expect_err("the rebuild broke a foreign key");
    assert!(
        err.to_string()
            .contains("the agents table rebuild broke a foreign key"),
        "{err}"
    );
}

#[test]
fn the_resolution_migration_refuses_a_store_it_cannot_alter() {
    use crate::store::conversations;
    let dir = scratch();
    let path = dir.path().join("old.db");
    {
        let conn = rusqlite::Connection::open(&path).expect("open");
        conn.execute_batch(old_shape::THREADS).expect("old shape");
    }
    let conn =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("read only");
    let err = conversations::migrate(&conn).expect_err("read only");
    assert!(err.to_string().contains("readonly"), "{err}");
}

#[test]
fn read_pool_handles_memory_bad_paths_corrupt_files_and_contention() {
    let mem = super::Store::open(std::path::Path::new(":memory:")).expect("memory store");
    assert!(mem.readers.is_empty());
    let mem_val: i64 = mem.with_read(|c, _| c.query_row("SELECT 1", [], |r| r.get(0)).expect("q"));
    assert_eq!(mem_val, 1);

    let dir = scratch();
    assert!(super::open_readers(&dir.path().join("missing/commons.db")).is_empty());

    let corrupt = dir.path().join("corrupt.db");
    std::fs::write(&corrupt, b"not sqlite format 3\0").expect("write corrupt");
    assert!(super::open_readers(&corrupt).is_empty());

    let db_path = dir.path().join("real.db");
    let store = super::Store::open(&db_path).expect("disk store");
    assert!(!store.readers.is_empty());
    let ready = std::sync::Barrier::new(2);
    let count: i64 = std::thread::scope(|s| {
        s.spawn(|| {
            let _locks: Vec<_> = store
                .readers
                .iter()
                .map(|m| m.lock().expect("lock"))
                .collect();
            ready.wait();
            std::thread::sleep(std::time::Duration::from_millis(20));
        });
        ready.wait();
        store.with_read(|c, _| c.query_row("SELECT 2", [], |r| r.get(0)).expect("q"))
    });
    assert_eq!(count, 2);
}
