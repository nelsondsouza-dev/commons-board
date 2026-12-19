//! Read-only full-text search over `messages_fts` (schema & triggers live in `store/messages.rs`).

use crate::ids::ThreadId;
use crate::refusal::Refusal;
use rusqlite::{params_from_iter, types::Value as SqlValue, Transaction};
use serde::Serialize;

/// Convert arbitrary user text into a safe FTS5 prefix-AND query (`"tok1"* "tok2"*`).
/// Punctuation, dashes (`ADR-0045`), colons, and `@handles` never cause FTS5 syntax errors.
#[must_use]
pub fn sanitize_query(raw: &str) -> Option<String> {
    let mut terms = Vec::new();
    for part in raw.split_whitespace() {
        let trimmed = part.trim_matches(|c: char| c == '"' || c == '*');
        if trimmed.is_empty() {
            continue;
        }
        let escaped = trimmed.replace('"', "\"\"");
        terms.push(format!("\"{escaped}\"*"));
    }
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub seq: i64,
    pub thread: ThreadId,
    pub channel: String,
    pub thread_title: String,
    pub author: String,
    pub snippet: String,
    pub body: String,
    pub at: i64,
    pub rank: f64,
}

/// Search messages restricted strictly to `allowed_channels` (which the caller has already verified
/// via `Grant::Read`). Ordered by BM25 relevance, breaking ties by newest `seq`.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn search_messages(
    tx: &Transaction<'_>,
    fts_query: &str,
    allowed_channels: &[String],
    author_handle: Option<&str>,
    limit: usize,
) -> Result<Vec<Hit>, Refusal> {
    if allowed_channels.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = vec!["?"; allowed_channels.len()].join(", ");
    let author_clause = if author_handle.is_some() {
        " AND a.handle = ?"
    } else {
        ""
    };
    let sql = format!(
        "SELECT m.seq, m.thread, t.channel, t.title, a.handle,
                snippet(messages_fts, 0, '[', ']', '...', 24),
                m.body, m.at, bm25(messages_fts) AS rank
         FROM messages_fts
         JOIN messages m ON m.seq = messages_fts.rowid
         JOIN threads t ON t.id = m.thread
         JOIN agents a ON a.id = m.author
         WHERE messages_fts MATCH ?
           AND t.channel IN ({placeholders}){author_clause}
         ORDER BY rank ASC, m.seq DESC
         LIMIT ?"
    );
    let mut args: Vec<SqlValue> = Vec::with_capacity(allowed_channels.len() + 3);
    args.push(SqlValue::Text(fts_query.to_owned()));
    for ch in allowed_channels {
        args.push(SqlValue::Text(ch.clone()));
    }
    if let Some(handle) = author_handle {
        args.push(SqlValue::Text(handle.to_owned()));
    }
    args.push(SqlValue::Integer(i64::try_from(limit).unwrap_or(50)));

    let mut stmt = tx.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(args), |r| {
        Ok(Hit {
            seq: r.get(0)?,
            thread: ThreadId(r.get(1)?),
            channel: r.get(2)?,
            thread_title: r.get(3)?,
            author: r.get(4)?,
            snippet: r.get(5)?,
            body: r.get(6)?,
            at: r.get(7)?,
            rank: r.get(8)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}
