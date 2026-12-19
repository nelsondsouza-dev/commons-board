//! The store's tables (ADR-0038, Tables). Query columns are generated from the state JSON, so
//! they cannot disagree with the state they index.

use crate::error::StoreError;
use rusqlite::Connection;

/// Bumped by hand when the schema changes; a store with another version is refused.
const VERSION: i64 = 3;

/// `synchronous = FULL` because an effect may run as soon as its intent commits: a commit lost
/// to power failure after its effect ran would make the effect run twice. `busy_timeout` follows
/// the other Sage stores (`sage-core/src/delivery.rs`).
const PRAGMAS: &str = "
    PRAGMA journal_mode = WAL;
    PRAGMA synchronous = FULL;
    PRAGMA foreign_keys = ON;
    PRAGMA busy_timeout = 5000;
";

const TABLES: &str = "
    CREATE TABLE IF NOT EXISTS steps (
        seq INTEGER PRIMARY KEY AUTOINCREMENT,
        at_ms INTEGER NOT NULL,
        machine TEXT NOT NULL,
        entity TEXT NOT NULL,
        event TEXT NOT NULL,
        from_state TEXT,
        to_state TEXT NOT NULL,
        command_id TEXT
    );
    CREATE INDEX IF NOT EXISTS steps_entity ON steps(machine, entity, seq);

    CREATE TABLE IF NOT EXISTS projects (
        id TEXT PRIMARY KEY,
        record TEXT NOT NULL,
        state TEXT NOT NULL,
        status TEXT GENERATED ALWAYS AS (json_extract(state, '$.status')) VIRTUAL
    );

    CREATE TABLE IF NOT EXISTS managers (
        id INTEGER PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id),
        state TEXT NOT NULL,
        status TEXT GENERATED ALWAYS AS (json_extract(state, '$.status')) VIRTUAL
    );
    CREATE UNIQUE INDEX IF NOT EXISTS managers_one_active
        ON managers(project_id) WHERE status = 'active';

    CREATE TABLE IF NOT EXISTS tasks (
        id INTEGER PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id),
        parent_id INTEGER REFERENCES tasks(id),
        manager_id INTEGER NOT NULL REFERENCES managers(id),
        title TEXT NOT NULL,
        input TEXT NOT NULL,
        checkpoint TEXT,
        state TEXT NOT NULL,
        status TEXT GENERATED ALWAYS AS (json_extract(state, '$.status')) VIRTUAL,
        wake_at INTEGER GENERATED ALWAYS AS (json_extract(state, '$.park.until')) VIRTUAL
    );
    CREATE INDEX IF NOT EXISTS tasks_parent ON tasks(parent_id);
    CREATE INDEX IF NOT EXISTS tasks_project ON tasks(project_id, parent_id);
    CREATE INDEX IF NOT EXISTS tasks_due ON tasks(wake_at) WHERE wake_at IS NOT NULL;

    CREATE TABLE IF NOT EXISTS signals (
        task_id INTEGER NOT NULL REFERENCES tasks(id),
        key TEXT NOT NULL,
        slot TEXT NOT NULL,
        PRIMARY KEY (task_id, key)
    );

    CREATE TABLE IF NOT EXISTS effects (
        id INTEGER PRIMARY KEY,
        task_id INTEGER NOT NULL REFERENCES tasks(id),
        kind TEXT NOT NULL,
        intent_seq INTEGER NOT NULL REFERENCES steps(seq),
        state TEXT NOT NULL,
        fence TEXT,
        status TEXT GENERATED ALWAYS AS (json_extract(state, '$.status')) VIRTUAL,
        lease_until INTEGER GENERATED ALWAYS AS (json_extract(state, '$.until')) VIRTUAL
    );
    CREATE INDEX IF NOT EXISTS effects_open ON effects(status, id);
    CREATE INDEX IF NOT EXISTS effects_task ON effects(task_id);

    CREATE TABLE IF NOT EXISTS receipts (
        command_id TEXT PRIMARY KEY,
        digest TEXT NOT NULL,
        outcome TEXT NOT NULL,
        seq INTEGER NOT NULL
    );
";

/// Prepares a connection: pragmas, then the tables, for a new file or one of this schema version.
///
/// # Errors
/// [`StoreError::SchemaVersion`] for a file written by another version, else the SQLite error.
pub(crate) fn apply(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(PRAGMAS)?;
    let found: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if found != 0 && found != VERSION && found != VERSION - 1 {
        return Err(StoreError::SchemaVersion {
            found,
            expected: VERSION,
        });
    }
    conn.execute_batch(TABLES)?;
    // Additive migration from the previous version: generated columns and
    // all existing rows are kept, claims simply gain a fence slot.
    if !has_column(conn, "effects", "fence")? {
        conn.execute("ALTER TABLE effects ADD COLUMN fence TEXT", [])?;
    }
    conn.pragma_update(None, "user_version", VERSION)?;
    Ok(())
}

fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool, StoreError> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = stmt.query_map([], |row| row.get::<usize, String>(1))?;
    for name in names {
        if name?.eq_ignore_ascii_case(column) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The SQL mirror of `TaskState::is_terminal`; `store_tests` proves they agree for every state.
macro_rules! live_task {
    () => {
        "status NOT IN ('completed', 'failed', 'aborted')"
    };
}
pub(crate) use live_task;

#[cfg(test)]
#[path = "schema_tests.rs"]
mod tests;
