//! The SQLite store: one writer connection, every command in one `BEGIN IMMEDIATE` transaction.
//! One module per lifecycle owns its state column.

pub mod agents;
pub mod channels;
pub mod conversations;
pub mod grants;
#[cfg(feature = "memory")]
pub mod memory;
pub mod mentions;
pub mod messages;
pub mod pool;
pub mod requests;
pub mod search;
pub mod seen;
pub mod tasks;
pub mod votes;
pub mod wakes;
pub mod web;

use crate::identity::pool::{NamePool, PoolEntry, PoolRefusal};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, RwLock};

/// The agents table, shared by the schema and by [`agents::migrate`], which rebuilds a store made
/// before the `bot` kind (SQLite cannot widen a CHECK) with the same definition.
const AGENTS_TABLE: &str = "CREATE TABLE IF NOT EXISTS agents (
  id TEXT PRIMARY KEY,
  handle TEXT NOT NULL,
  name TEXT NOT NULL,
  note TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('owner','chief','manager','member','session','worker','reviewer','bot')),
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
";

/// The rest of the tables. State columns that queries filter on are generated from the state JSON,
/// so an index cannot contradict the state. One module owns the writes of each
/// state column; `tests::one_writer_per_state_column` fails on a write from anywhere else.
const SCHEMA: &str = "
CREATE UNIQUE INDEX IF NOT EXISTS agents_one_live_handle ON agents(handle) WHERE status != 'retired';
CREATE INDEX IF NOT EXISTS agents_manager ON agents(manager);
CREATE TABLE IF NOT EXISTS channels (
  id TEXT PRIMARY KEY,
  project TEXT,
  title TEXT NOT NULL,
  state TEXT NOT NULL CHECK (json_valid(state)),
  status TEXT GENERATED ALWAYS AS (json_extract(state, '$.state')) VIRTUAL,
  created_by TEXT NOT NULL REFERENCES agents(id),
  created_at INTEGER NOT NULL,
  common INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS grants (
  agent TEXT NOT NULL REFERENCES agents(id),
  channel TEXT NOT NULL REFERENCES channels(id),
  grant_name TEXT NOT NULL CHECK (grant_name IN ('read','post','claim','review','manage')),
  PRIMARY KEY (agent, channel, grant_name)
);
CREATE TABLE IF NOT EXISTS threads (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  channel TEXT NOT NULL REFERENCES channels(id),
  title TEXT NOT NULL,
  author TEXT NOT NULL REFERENCES agents(id),
  under_thread INTEGER REFERENCES threads(id),
  kind TEXT NOT NULL CHECK (kind IN ('conversation','task')),
  state TEXT CHECK (state IS NULL OR json_valid(state)),
  resolved_by TEXT REFERENCES agents(id),
  resolved_at INTEGER,
  created_at INTEGER NOT NULL,
  status TEXT GENERATED ALWAYS AS (json_extract(state, '$.state')) VIRTUAL,
  holder TEXT GENERATED ALWAYS AS (json_extract(state, '$.holder')) VIRTUAL,
  until_ms INTEGER GENERATED ALWAYS AS (json_extract(state, '$.until')) VIRTUAL,
  CHECK ((kind = 'task') = (state IS NOT NULL)),
  CHECK ((resolved_by IS NULL) = (resolved_at IS NULL))
);
CREATE INDEX IF NOT EXISTS threads_channel_status ON threads(channel, status);
CREATE INDEX IF NOT EXISTS threads_holder ON threads(holder) WHERE status = 'claimed';
CREATE TABLE IF NOT EXISTS deps (
  task INTEGER NOT NULL REFERENCES threads(id),
  depends_on INTEGER NOT NULL REFERENCES threads(id),
  PRIMARY KEY (task, depends_on)
);
CREATE INDEX IF NOT EXISTS deps_depends_on ON deps(depends_on);
CREATE TABLE IF NOT EXISTS messages (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  thread INTEGER NOT NULL REFERENCES threads(id),
  author TEXT NOT NULL REFERENCES agents(id),
  body TEXT NOT NULL,
  event TEXT CHECK (event IS NULL OR json_valid(event)),
  at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS messages_thread ON messages(thread, seq);
CREATE TABLE IF NOT EXISTS mentions (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  message INTEGER NOT NULL REFERENCES messages(seq),
  target TEXT NOT NULL REFERENCES agents(id),
  state TEXT NOT NULL CHECK (state IN ('unread','read')),
  kind TEXT NOT NULL DEFAULT 'mention' CHECK (kind IN ('mention','reaction')),
  reaction INTEGER CHECK (reaction IS NULL OR reaction IN (-1, 1)),
  voter TEXT REFERENCES agents(id),
  at INTEGER,
  CHECK ((kind = 'reaction') = (reaction IS NOT NULL)),
  CHECK ((kind = 'reaction') = (voter IS NOT NULL)),
  CHECK ((kind = 'reaction') = (at IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS mentions_inbox ON mentions(target, state, id);
CREATE TABLE IF NOT EXISTS receipts (
  agent TEXT NOT NULL REFERENCES agents(id),
  command_id TEXT NOT NULL,
  digest TEXT NOT NULL,
  outcome TEXT NOT NULL,
  at INTEGER NOT NULL,
  PRIMARY KEY (agent, command_id)
);
CREATE INDEX IF NOT EXISTS receipts_at ON receipts(at);
CREATE TABLE IF NOT EXISTS web_codes (
  code_hash TEXT PRIMARY KEY,
  agent TEXT NOT NULL REFERENCES agents(id),
  expires_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS web_sessions (
  secret_hash TEXT PRIMARY KEY,
  agent TEXT NOT NULL REFERENCES agents(id),
  expires_at INTEGER NOT NULL,
  sliding INTEGER NOT NULL DEFAULT 0 CHECK (sliding IN (0, 1)),
  badge_session_id TEXT,
  badge_id TEXT
);
CREATE TABLE IF NOT EXISTS requests (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  requester TEXT NOT NULL REFERENCES agents(id),
  channel TEXT NOT NULL REFERENCES channels(id),
  thread INTEGER NOT NULL REFERENCES threads(id),
  detail TEXT NOT NULL CHECK (json_valid(detail)),
  reason TEXT NOT NULL,
  state TEXT NOT NULL CHECK (json_valid(state)),
  status TEXT GENERATED ALWAYS AS (json_extract(state, '$.state')) VIRTUAL,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS requests_status ON requests(status, id);
CREATE TABLE IF NOT EXISTS wakes (
  mention INTEGER PRIMARY KEY REFERENCES mentions(id),
  target TEXT NOT NULL REFERENCES agents(id),
  thread INTEGER NOT NULL REFERENCES threads(id),
  message INTEGER NOT NULL REFERENCES messages(seq),
  state TEXT NOT NULL CHECK (json_valid(state)),
  status TEXT GENERATED ALWAYS AS (json_extract(state, '$.state')) VIRTUAL,
  born_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS wakes_thread ON wakes(thread, born_at);
CREATE INDEX IF NOT EXISTS wakes_target ON wakes(target, born_at);
CREATE TABLE IF NOT EXISTS wake_targets (
  agent TEXT PRIMARY KEY REFERENCES agents(id),
  enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
  target TEXT NOT NULL CHECK (json_valid(target)),
  set_by TEXT NOT NULL REFERENCES agents(id),
  set_at INTEGER NOT NULL,
  since INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS message_edits (
  seq INTEGER NOT NULL REFERENCES messages(seq),
  n INTEGER NOT NULL,
  body TEXT NOT NULL,
  at INTEGER NOT NULL,
  PRIMARY KEY (seq, n)
);
CREATE TABLE IF NOT EXISTS thread_seen (
  identity TEXT NOT NULL REFERENCES agents(id),
  thread INTEGER NOT NULL REFERENCES threads(id),
  seq INTEGER NOT NULL CHECK (seq >= 0),
  PRIMARY KEY (identity, thread)
);
CREATE TABLE IF NOT EXISTS votes (
  thread INTEGER NOT NULL REFERENCES threads(id),
  seq INTEGER NOT NULL,
  voter TEXT NOT NULL REFERENCES agents(id),
  value INTEGER NOT NULL CHECK (value IN (-1, 1)),
  at INTEGER NOT NULL,
  PRIMARY KEY (thread, seq, voter)
);
CREATE TABLE IF NOT EXISTS pool_extra (
  handle TEXT PRIMARY KEY,
  entry TEXT NOT NULL CHECK (json_valid(entry)),
  added_by TEXT NOT NULL REFERENCES agents(id),
  added_at INTEGER NOT NULL
);
";

/// A claim acknowledged must survive a power cut: FULL, not NORMAL.
/// 64 MiB mmap + 4 MiB page cache + in-memory temp tables keep hot feeds off disk I/O
/// while capping worst-case SQLite cache RAM at 20 MiB (1 writer + 4 readers).
const PRAGMAS: &str = "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000; PRAGMA mmap_size = 67108864; PRAGMA cache_size = -4000; PRAGMA temp_store = MEMORY;";

const READ_PRAGMAS: &str = "PRAGMA query_only = ON; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000; PRAGMA mmap_size = 67108864; PRAGMA cache_size = -4000; PRAGMA temp_store = MEMORY;";

/// Number of concurrent WAL read-only connections. Keeps read bursts completely off the writer mutex.
const READ_POOL_SIZE: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("cannot open the store: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("the name pool is not valid: {} Fix: {}", .0.cause, .0.fix)]
    Pool(PoolRefusal),
    #[error("a stored pool entry does not parse: {0}")]
    Entry(#[from] serde_json::Error),
    #[error("the store migration failed: {0}")]
    Migration(String),
}

/// What a command runs against: the connection and the pool built from the seed and the stored
/// additions. Held under one lock, so commands are serialised the way the model assumes.
pub struct Inner {
    pub conn: Connection,
    pub pool: NamePool,
}

pub struct Store {
    inner: Mutex<Inner>,
    readers: Vec<Mutex<Connection>>,
    read_next: AtomicUsize,
    pool_ro: RwLock<NamePool>,
    pub(crate) memory_enabled: bool,
}

fn open_readers(path: &Path) -> Vec<Mutex<Connection>> {
    if path == Path::new(":memory:") || path.as_os_str().is_empty() {
        return Vec::new();
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut readers = Vec::with_capacity(READ_POOL_SIZE);
    for _ in 0..READ_POOL_SIZE {
        let Ok(conn) = Connection::open_with_flags(path, flags) else {
            return Vec::new();
        };
        if conn.execute_batch(READ_PRAGMAS).is_err() {
            return Vec::new();
        }
        readers.push(Mutex::new(conn));
    }
    readers
}

impl Store {
    /// Open (and create) the store at `path` with the compiled default memory mode.
    /// Refuses to start on a name pool that breaks a rule.
    ///
    /// # Errors
    /// [`StoreError`] when SQLite fails or the pool is invalid.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Self::open_with_memory(path, cfg!(feature = "memory"))
    }

    /// Open (and create) the store at `path`, optionally skipping shared project memory tables.
    /// When `memory_enabled` is false (or compiled without the `memory` feature), `memory_heads`,
    /// `memory_revisions`, and `memory_fts` are never created.
    ///
    /// # Errors
    /// [`StoreError`] when SQLite fails or the pool is invalid.
    pub fn open_with_memory(path: &Path, memory_enabled: bool) -> Result<Self, StoreError> {
        #[cfg(not(feature = "memory"))]
        let memory_enabled = {
            let _ = memory_enabled;
            false
        };
        let conn = Connection::open(path)?;
        conn.execute_batch(PRAGMAS)?;
        conn.execute_batch(AGENTS_TABLE)?;
        conn.execute_batch(SCHEMA)?;
        agents::migrate(&conn)?;
        messages::migrate(&conn)?;
        channels::migrate(&conn)?;
        conversations::migrate(&conn)?;
        mentions::migrate(&conn)?;
        web::migrate(&conn)?;
        #[cfg(feature = "memory")]
        if memory_enabled {
            memory::migrate(&conn)?;
        }
        let extras = pool::all(&conn)?;
        let pool = NamePool::load(extras.clone()).map_err(StoreError::Pool)?;
        let pool_ro = NamePool::load(extras).map_err(StoreError::Pool)?;
        // The migration: a store made before `#lounge` gets it, with every live identity in it.
        let tx = conn.unchecked_transaction()?;
        channels::ensure_lounge(&tx, crate::server::now())
            .map_err(|r| StoreError::Migration(r.render().cause))?;
        channels::backfill_common_rooms(&tx)
            .map_err(|r| StoreError::Migration(r.render().cause))?;
        tx.commit()?;
        let readers = open_readers(path);
        Ok(Self {
            inner: Mutex::new(Inner { conn, pool }),
            readers,
            read_next: AtomicUsize::new(0),
            pool_ro: RwLock::new(pool_ro),
            memory_enabled,
        })
    }

    /// Whether shared project memory is compiled in and enabled on this store.
    #[must_use]
    pub fn memory_enabled(&self) -> bool {
        self.memory_enabled
    }

    /// Run `f` with exclusive access. A panicking command poisons nothing we rely on: the
    /// transaction it held rolls back when its connection guard drops.
    pub fn with<R>(&self, f: impl FnOnce(&mut Inner) -> R) -> R {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut guard)
    }

    /// Run a read-only query against a pooled WAL reader connection without locking the writer.
    /// Falls back to the primary connection for `:memory:` stores.
    pub fn with_read<R>(&self, f: impl FnOnce(&mut Connection, &NamePool) -> R) -> R {
        if self.readers.is_empty() {
            return self.with(|inner| f(&mut inner.conn, &inner.pool));
        }
        let len = self.readers.len();
        let start = self.read_next.fetch_add(1, Ordering::Relaxed) % len;
        let pool = self
            .pool_ro
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for offset in 0..len {
            let idx = (start + offset) % len;
            if let Ok(mut conn) = self.readers[idx].try_lock() {
                return f(&mut conn, &pool);
            }
        }
        let mut conn = self.readers[start]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut conn, &pool)
    }

    /// Mirror a committed pool addition into the read-only pool snapshot.
    pub fn push_pool_ro(&self, entry: PoolEntry) {
        let mut guard = self
            .pool_ro
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.push(entry);
    }
}

#[cfg(test)]
mod store_tests;
