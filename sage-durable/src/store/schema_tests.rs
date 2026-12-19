//! Additive schema migrations keep existing durable stores openable.

use rusqlite::Connection;

use super::{apply, has_column};

const V2_EFFECTS: &str = "
    CREATE TABLE effects (
        id INTEGER PRIMARY KEY,
        task_id INTEGER NOT NULL,
        kind TEXT NOT NULL,
        intent_seq INTEGER NOT NULL,
        state TEXT NOT NULL,
        status TEXT GENERATED ALWAYS AS (json_extract(state, '$.status')) VIRTUAL,
        lease_until INTEGER GENERATED ALWAYS AS (json_extract(state, '$.until')) VIRTUAL
    );
";

#[test]
fn a_v2_store_gains_the_fence_column_and_is_bumped_to_v3() {
    let conn = Connection::open_in_memory().expect("in-memory store");
    conn.execute_batch(V2_EFFECTS).expect("v2 effects table");
    conn.pragma_update(None, "user_version", 2)
        .expect("mark v2");

    apply(&conn).expect("migrate");

    assert!(has_column(&conn, "effects", "fence").expect("inspect"));
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, 3);
}

#[test]
fn an_unknown_schema_version_is_still_refused() {
    let conn = Connection::open_in_memory().expect("in-memory store");
    conn.pragma_update(None, "user_version", 99)
        .expect("mark future version");
    assert!(apply(&conn).is_err());
}
