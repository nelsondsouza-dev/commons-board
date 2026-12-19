//! The people the chief added to the name pool with `pool-add`: stored beside the embedded seed.

use crate::identity::pool::PoolEntry;
use crate::ids::{AgentId, Millis};
use crate::refusal::Refusal;
use rusqlite::{Connection, Transaction};

const INSERT: &str =
    "INSERT INTO pool_extra (handle, entry, added_by, added_at) VALUES (?1, ?2, ?3, ?4)";
const ALL: &str = "SELECT entry FROM pool_extra ORDER BY added_at, handle";

/// Store one added entry. The pool only grows: nothing deletes or changes an entry.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn insert(
    tx: &Transaction<'_>,
    entry: &PoolEntry,
    by: &AgentId,
    now: Millis,
) -> Result<(), Refusal> {
    let json = serde_json::to_string(entry)?;
    tx.execute(INSERT, (entry.handle.as_str(), json, by.to_string(), now.0))?;
    Ok(())
}

/// Every stored addition, in the order it was added.
///
/// # Errors
/// [`rusqlite::Error`] or [`serde_json::Error`] when the table cannot be read or an entry does not parse.
pub fn all(conn: &Connection) -> Result<Vec<PoolEntry>, super::StoreError> {
    let mut stmt = conn.prepare(ALL)?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut out = Vec::new();
    for entry in rows {
        out.push(serde_json::from_str::<PoolEntry>(&entry?)?);
    }
    Ok(out)
}
