//! Read-only shared project memory search & hydrate (`ADR-0070`): uses FTS5 strictly as a per-row
//! boolean candidate filter and ranks strictly by row-local field scores so hidden channels never
//! leak through corpus-wide BM25 IDF weights. Self-contained query-bound keyset pagination with an
//! explicit SQL `LIMIT`.

use super::{head_from_row, MemoryHead, MemoryKind, MemoryStatus, HEAD_COLS};
use crate::ids::Slug;
use crate::refusal::Refusal;
use rusqlite::types::Value as SqlVal;
use rusqlite::{params, params_from_iter, Transaction};
use sha2::{Digest, Sha256};

const MAX_FTS_TOKENS: usize = 32;

/// Filter parameters for [`search`].
pub struct SearchFilter<'a> {
    pub channels: &'a [String],
    pub query: Option<&'a str>,
    pub kind: Option<MemoryKind>,
    pub status: Option<MemoryStatus>,
    pub tag: Option<&'a str>,
    pub pinned_only: bool,
    pub limit: usize,
    pub after: Option<&'a str>,
}

/// Extract safe alphanumeric/`_`/`-` tokens (bounded at [`MAX_FTS_TOKENS`]).
#[must_use]
pub(crate) fn sanitize_fts_tokens(raw: &str) -> Vec<String> {
    raw.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
        .filter(|t| !t.is_empty())
        .take(MAX_FTS_TOKENS)
        .map(str::to_owned)
        .collect()
}

/// Tokenize and double-quote arbitrary input so FTS5 never parses operators or punctuation.
#[must_use]
pub fn sanitize_fts_query(raw: &str) -> Option<String> {
    let tokens: Vec<String> = sanitize_fts_tokens(raw)
        .into_iter()
        .map(|t| format!("\"{t}\""))
        .collect();
    (!tokens.is_empty()).then(|| tokens.join(" "))
}

/// Row-local relevance score using only the matched row's own fields (zero cross-channel stats).
#[must_use]
pub(crate) fn local_score(head: &MemoryHead, lower_tokens: &[String]) -> i64 {
    let title = head.title.to_ascii_lowercase();
    let key = head.key.to_ascii_lowercase();
    let tags = serde_json::to_string(&head.tags)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut score = 0i64;
    for tok in lower_tokens {
        if title.contains(tok.as_str()) {
            score += 10;
        }
        if key.contains(tok.as_str()) {
            score += 6;
        }
        if tags.contains(tok.as_str()) {
            score += 4;
        }
    }
    score
}

const SUB_COLS: &str = "s.id, s.channel, s.key, s.rev, s.kind, s.status, s.pinned, s.title, s.body, s.tags, s.evidence, s.superseded_by, s.retract_reason, s.author, s.created_at, s.updated_at, s.head_seq";

fn score_sql(lower_tokens: &[String], vals: &mut Vec<SqlVal>) -> String {
    if lower_tokens.is_empty() {
        return "0".to_owned();
    }
    let parts: Vec<String> = lower_tokens
        .iter()
        .map(|tok| {
            vals.push(SqlVal::Text(tok.clone()));
            let p = vals.len();
            format!(
                "(CASE WHEN instr(lower(h.title), ?{p}) > 0 THEN 10 ELSE 0 END \
                 + CASE WHEN instr(h.key, ?{p}) > 0 THEN 6 ELSE 0 END \
                 + CASE WHEN instr(lower(h.tags), ?{p}) > 0 THEN 4 ELSE 0 END)"
            )
        })
        .collect();
    parts.join(" + ")
}

fn query_fingerprint(filter: &SearchFilter<'_>, lower_tokens: &[String]) -> String {
    let mut sorted_ch = filter.channels.to_vec();
    sorted_ch.sort();
    let mut h = Sha256::new();
    let mut feed = |label: &str, val: &str| {
        h.update(label.as_bytes());
        h.update((val.len() as u64).to_le_bytes());
        h.update(val.as_bytes());
    };
    feed("ch", &sorted_ch.join("\0"));
    feed("tok", &lower_tokens.join("\0"));
    feed("kind", filter.kind.map_or("", MemoryKind::as_str));
    feed("status", filter.status.map_or("", MemoryStatus::as_str));
    feed("tag", filter.tag.unwrap_or(""));
    feed("pin", if filter.pinned_only { "1" } else { "0" });
    let digest = h.finalize();
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn encode_cursor(fp: &str, head: &MemoryHead, lower_tokens: &[String]) -> String {
    let score = local_score(head, lower_tokens);
    let pin = i64::from(head.pinned);
    format!(
        "v1:{fp}:{score}:{pin}:{}:{}:{}",
        head.updated_at.0, head.channel, head.key
    )
}

pub(crate) fn parse_cursor(
    cursor: &str,
    expected_fp: &str,
    channels: &[String],
) -> Result<(i64, i64, i64, String, String), Refusal> {
    let bad = |cause: String| Refusal::BadRequest {
        cause,
        fix: "repeat the call without --after, or with the next_after of the previous page".into(),
    };
    let parts: Vec<&str> = cursor.split(':').collect();
    if parts.len() != 7 || parts[0] != "v1" {
        return Err(bad("invalid memory search cursor".into()));
    }
    if parts[1] != expected_fp {
        return Err(bad("cursor does not match this search query".into()));
    }
    let score: i64 = parts[2]
        .parse()
        .map_err(|_| bad("invalid memory search cursor score".into()))?;
    if score < 0 {
        return Err(bad("invalid memory search cursor score".into()));
    }
    let pin: i64 = match parts[3] {
        "0" => 0,
        "1" => 1,
        _ => return Err(bad("invalid memory search cursor pin flag".into())),
    };
    let updated_at: i64 = parts[4]
        .parse()
        .map_err(|_| bad("invalid memory search cursor timestamp".into()))?;
    if updated_at < 0 {
        return Err(bad("invalid memory search cursor timestamp".into()));
    }
    let ch = Slug::new(parts[5]).map_err(|_| bad("invalid memory search cursor channel".into()))?;
    let key = Slug::new(parts[6]).map_err(|_| bad("invalid memory search cursor key".into()))?;
    if !channels.iter().any(|c| c == ch.as_str()) {
        return Err(bad("cursor does not match this search query".into()));
    }
    Ok((score, pin, updated_at, ch.to_string(), key.to_string()))
}

fn push_filters(filter: &SearchFilter<'_>, conds: &mut Vec<String>, vals: &mut Vec<SqlVal>) {
    let placeholders: Vec<String> = filter
        .channels
        .iter()
        .map(|ch| {
            vals.push(SqlVal::Text(ch.clone()));
            format!("?{}", vals.len())
        })
        .collect();
    conds.push(format!("h.channel IN ({})", placeholders.join(", ")));
    if let Some(kind) = filter.kind {
        vals.push(SqlVal::Text(kind.as_str().to_owned()));
        conds.push(format!("h.kind = ?{}", vals.len()));
    }
    if let Some(status) = filter.status {
        vals.push(SqlVal::Text(status.as_str().to_owned()));
        conds.push(format!("h.status = ?{}", vals.len()));
    }
    if filter.pinned_only {
        conds.push("h.pinned = 1".to_owned());
    }
    if let Some(tag) = filter.tag {
        vals.push(SqlVal::Text(tag.to_owned()));
        conds.push(format!(
            "EXISTS (SELECT 1 FROM json_each(h.tags) WHERE value = ?{})",
            vals.len()
        ));
    }
}

fn cursor_clause(
    after: Option<&str>,
    fp: &str,
    channels: &[String],
    has_tokens: bool,
    vals: &mut Vec<SqlVal>,
) -> Result<String, Refusal> {
    let Some(after) = after else {
        return Ok(String::new());
    };
    let (cs, cp, cu, ch, key) = parse_cursor(after, fp, channels)?;
    let base = vals.len();
    if !has_tokens {
        vals.extend([
            SqlVal::Integer(cp.saturating_neg()),
            SqlVal::Integer(cu.saturating_neg()),
            SqlVal::Text(ch),
            SqlVal::Text(key),
        ]);
        return Ok(format!(
            " WHERE (-s.pinned, -s.updated_at, s.channel, s.key) > (?{}, ?{}, ?{}, ?{})",
            base + 1,
            base + 2,
            base + 3,
            base + 4
        ));
    }
    vals.extend([
        SqlVal::Integer(cs.saturating_neg()),
        SqlVal::Integer(cp.saturating_neg()),
        SqlVal::Integer(cu.saturating_neg()),
        SqlVal::Text(ch),
        SqlVal::Text(key),
    ]);
    Ok(format!(
        " WHERE (-s._score, -s.pinned, -s.updated_at, s.channel, s.key) > (?{}, ?{}, ?{}, ?{}, ?{})",
        base + 1,
        base + 2,
        base + 3,
        base + 4,
        base + 5
    ))
}

/// Search materialized memory heads across `filter.channels` with zero corpus-wide statistics,
/// self-contained query-bound keyset cursors, and explicit `LIMIT filter.limit + 1`.
/// Returns `(cursor_and_heads, has_more)`.
///
/// # Errors
/// [`Refusal::BadRequest`] on an invalid or mismatched cursor, or [`Refusal::Internal`] on a store failure.
pub fn search(
    tx: &Transaction<'_>,
    filter: &SearchFilter<'_>,
) -> Result<(Vec<(String, MemoryHead)>, bool), Refusal> {
    if filter.channels.is_empty() {
        return Ok((Vec::new(), false));
    }
    let raw_tokens = filter.query.map(sanitize_fts_tokens).unwrap_or_default();
    if filter.query.is_some_and(|q| !q.trim().is_empty()) && raw_tokens.is_empty() {
        return Ok((Vec::new(), false));
    }
    let lower_tokens: Vec<String> = raw_tokens.iter().map(|t| t.to_ascii_lowercase()).collect();
    let fp = query_fingerprint(filter, &lower_tokens);
    let mut vals: Vec<SqlVal> = Vec::new();
    let mut conds: Vec<String> = Vec::new();
    let from = if !raw_tokens.is_empty() {
        let fts_q = raw_tokens
            .iter()
            .map(|t| format!("\"{t}\""))
            .collect::<Vec<_>>()
            .join(" ");
        vals.push(SqlVal::Text(fts_q));
        conds.push(format!("memory_fts MATCH ?{}", vals.len()));
        "memory_fts JOIN memory_heads h ON h.id = memory_fts.rowid"
    } else {
        "memory_heads h"
    };
    push_filters(filter, &mut conds, &mut vals);
    let score_expr = score_sql(&lower_tokens, &mut vals);
    let outer_where = cursor_clause(
        filter.after,
        &fp,
        filter.channels,
        !lower_tokens.is_empty(),
        &mut vals,
    )?;
    let lim = i64::try_from(filter.limit.saturating_add(1)).unwrap_or(i64::MAX);
    vals.push(SqlVal::Integer(lim));
    let lim_p = vals.len();
    let order = if lower_tokens.is_empty() {
        "s.pinned DESC, s.updated_at DESC, s.channel ASC, s.key ASC"
    } else {
        "s._score DESC, s.pinned DESC, s.updated_at DESC, s.channel ASC, s.key ASC"
    };
    let sql = format!(
        "SELECT {SUB_COLS} FROM (SELECT {HEAD_COLS}, ({score_expr}) AS _score FROM {from} WHERE {}) s{outer_where} ORDER BY {order} LIMIT ?{lim_p}",
        conds.join(" AND ")
    );
    let mut stmt = tx.prepare_cached(&sql)?;
    let mut rows = stmt.query(params_from_iter(vals))?;
    let mut heads = Vec::new();
    while let Some(r) = rows.next()? {
        heads.push(head_from_row(r)?);
    }
    let has_more = heads.len() > filter.limit;
    heads.truncate(filter.limit);
    let out = heads
        .into_iter()
        .map(|h| (encode_cursor(&fp, &h, &lower_tokens), h))
        .collect();
    Ok((out, has_more))
}

/// Latest revision sequence number in `channel` (`0` when the channel has no revisions).
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn channel_head_seq(tx: &Transaction<'_>, channel: &str) -> Result<i64, Refusal> {
    let mut stmt =
        tx.prepare_cached("SELECT COALESCE(MAX(seq), 0) FROM memory_revisions WHERE channel = ?1")?;
    Ok(stmt.query_row(params![channel], |r| r.get(0))?)
}

/// Load up to `limit` active memory heads for `memory-hydrate` ordered deterministically
/// (`pinned DESC, updated_at DESC, key ASC`), plus the total count matching the filter.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn hydrate_candidates(
    tx: &Transaction<'_>,
    channel: &str,
    kinds: &[MemoryKind],
    pinned_only: bool,
    limit: usize,
) -> Result<(Vec<MemoryHead>, usize), Refusal> {
    let mut vals = vec![SqlVal::Text(channel.to_owned())];
    let mut conds = vec![
        "h.channel = ?1".to_owned(),
        "h.status = 'active'".to_owned(),
    ];
    if !kinds.is_empty() {
        let ph: Vec<String> = kinds
            .iter()
            .map(|k| {
                vals.push(SqlVal::Text(k.as_str().to_owned()));
                format!("?{}", vals.len())
            })
            .collect();
        conds.push(format!("h.kind IN ({})", ph.join(", ")));
    }
    if pinned_only {
        conds.push("h.pinned = 1".to_owned());
    }
    let where_sql = conds.join(" AND ");
    let count_sql = format!("SELECT COUNT(*) FROM memory_heads h WHERE {where_sql}");
    let total_i64: i64 = tx.query_row(&count_sql, params_from_iter(vals.clone()), |r| r.get(0))?;
    let total = usize::try_from(total_i64).unwrap_or(0);
    vals.push(SqlVal::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));
    let sql = format!(
        "SELECT {HEAD_COLS} FROM memory_heads h WHERE {where_sql} \
         ORDER BY h.pinned DESC, h.updated_at DESC, h.key ASC LIMIT ?{}",
        vals.len()
    );
    let mut stmt = tx.prepare_cached(&sql)?;
    let mut rows = stmt.query(params_from_iter(vals))?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(head_from_row(r)?);
    }
    Ok((out, total))
}

/// Export materialized memory heads in deterministic `key ASC` order using keyset pagination.
/// Returns `(heads, has_more)`.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn export_heads(
    tx: &Transaction<'_>,
    channel: &str,
    include_inactive: bool,
    after: Option<&str>,
    limit: usize,
) -> Result<(Vec<MemoryHead>, bool), Refusal> {
    let mut vals = vec![SqlVal::Text(channel.to_owned())];
    let mut conds = vec!["h.channel = ?1".to_owned()];
    if !include_inactive {
        conds.push("h.status = 'active'".to_owned());
    }
    if let Some(after_key) = after {
        vals.push(SqlVal::Text(after_key.to_owned()));
        conds.push(format!("h.key > ?{}", vals.len()));
    }
    let lim = i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX);
    vals.push(SqlVal::Integer(lim));
    let sql = format!(
        "SELECT {HEAD_COLS} FROM memory_heads h WHERE {} ORDER BY h.key ASC LIMIT ?{}",
        conds.join(" AND "),
        vals.len()
    );
    let mut stmt = tx.prepare_cached(&sql)?;
    let mut rows = stmt.query(params_from_iter(vals))?;
    let mut heads = Vec::new();
    while let Some(r) = rows.next()? {
        heads.push(head_from_row(r)?);
    }
    let has_more = heads.len() > limit;
    heads.truncate(limit);
    Ok((heads, has_more))
}
