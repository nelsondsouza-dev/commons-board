//! Every list operation takes `limit`, `fields` and `after`, and says when it was cut and how to
//! continue (CODE_STANDARD 3: no unbounded list). `limit` defaults to [`LIST_DEFAULT`] and is
//! capped at [`LIST_MAX`]; a page is also cut at [`PAGE_BYTES`] of JSON.

use crate::limits::{LIST_DEFAULT, LIST_MAX, PAGE_BYTES};
use crate::refusal::Refusal;
use serde_json::{json, Map, Value};

/// What a caller asked of a list.
pub struct Query<'a> {
    pub limit: Option<u32>,
    pub fields: &'a [String],
    /// The cursor of the last row already seen (a previous page's `next_after`).
    pub after: Option<String>,
}

fn bad(cause: String, fix: &str) -> Refusal {
    Refusal::BadRequest {
        cause,
        fix: fix.to_owned(),
    }
}

fn project(item: &Value, fields: &[String]) -> Value {
    match (item, fields.is_empty()) {
        (Value::Object(map), false) => Value::Object(
            fields
                .iter()
                .filter_map(|f| map.get(f).map(|v| (f.clone(), v.clone())))
                .collect::<Map<_, _>>(),
        ),
        _ => item.clone(),
    }
}

/// The page size a caller gets: its `limit` or the default, capped at [`LIST_MAX`].
///
/// # Errors
/// [`Refusal::BadRequest`] for a `limit` of 0.
pub fn limit_of(asked: Option<u32>) -> Result<usize, Refusal> {
    let limit = asked.unwrap_or(LIST_DEFAULT);
    if limit == 0 {
        return Err(bad(
            "a limit of 0 returns nothing".into(),
            "ask for at least 1, or leave --limit out for the default",
        ));
    }
    Ok(limit.min(LIST_MAX) as usize)
}

/// One page of `rows` (each a cursor and an item, in the order the list is read). The result is
/// the items under `key` plus `limit`, `truncated`, `next_after` and, when cut, how to continue.
///
/// # Errors
/// [`Refusal::BadRequest`] for a `limit` of 0, a `fields` name no row has, or an `after` that is not
/// in the list.
pub fn page(q: &Query<'_>, key: &str, rows: &[(String, Value)]) -> Result<Value, Refusal> {
    page_inner(q, key, rows, false)
}

/// Paginate a SQL-windowed slice where `q.after` was already applied by the store and
/// `sql_has_more` indicates whether additional rows exist past `rows`.
///
/// # Errors
/// [`Refusal::BadRequest`] for a `limit` of 0, a `fields` name no row has, or an invalid cursor.
pub fn page_window(
    q: &Query<'_>,
    key: &str,
    rows: &[(String, Value)],
    sql_has_more: bool,
) -> Result<Value, Refusal> {
    page_inner(q, key, rows, sql_has_more)
}

fn page_inner(
    q: &Query<'_>,
    key: &str,
    rows: &[(String, Value)],
    sql_has_more: bool,
) -> Result<Value, Refusal> {
    let limit = limit_of(q.limit)?;
    let start = match &q.after {
        None => 0,
        Some(after) => rows
            .iter()
            .position(|r| &r.0 == after)
            .map(|i| i + 1)
            .ok_or_else(|| {
                bad(
                    format!("`{after}` is not a row of this list"),
                    "repeat the call without --after, or with the next_after of the previous page",
                )
            })?,
    };
    let rest = &rows[start..];
    if let (Some((_, Value::Object(first))), false) = (rest.first(), q.fields.is_empty()) {
        if let Some(unknown) = q.fields.iter().find(|f| !first.contains_key(*f)) {
            let known: Vec<&str> = first.keys().map(String::as_str).collect();
            return Err(bad(
                format!(
                    "`{unknown}` is not a field of these rows; they have {}",
                    known.join(", ")
                ),
                "pick from those names: --fields a,b",
            ));
        }
    }
    let mut items = Vec::new();
    let mut used = 0;
    for (_, item) in rest.iter().take(limit) {
        let shown = project(item, q.fields);
        used += shown.to_string().len();
        if used > PAGE_BYTES && !items.is_empty() {
            break;
        }
        items.push(shown);
    }
    let truncated = sql_has_more || items.len() < rest.len();
    let next = truncated.then(|| rest[items.len() - 1].0.clone());
    let mut out = json!({key: items, "limit": limit, "truncated": truncated, "next_after": next});
    if let Some(cursor) = &next {
        let more = if sql_has_more {
            format!(
                "more rows available; repeat the call with after={cursor} (CLI: --after {cursor})"
            )
        } else {
            format!(
                "{} more row(s); repeat the call with after={cursor} (CLI: --after {cursor})",
                rest.len() - items.len()
            )
        };
        out["more"] = json!(more);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(n: usize) -> Vec<(String, Value)> {
        (0..n)
            .map(|i| {
                (
                    format!("r{i}"),
                    json!({"id": i, "name": format!("n{i}"), "pad": "x".repeat(10)}),
                )
            })
            .collect()
    }

    fn q<'a>(limit: Option<u32>, fields: &'a [String], after: Option<&str>) -> Query<'a> {
        Query {
            limit,
            fields,
            after: after.map(str::to_owned),
        }
    }

    #[test]
    fn the_default_limit_cuts_a_long_list_and_says_how_to_continue() {
        let all = rows(LIST_DEFAULT as usize + 5);
        let page1 = page(&q(None, &[], None), "rows", &all).expect("page");
        assert_eq!(
            page1["rows"].as_array().expect("rows").len(),
            LIST_DEFAULT as usize
        );
        assert_eq!(
            (page1["truncated"].clone(), page1["limit"].clone()),
            (json!(true), json!(LIST_DEFAULT))
        );
        let cursor = page1["next_after"].as_str().expect("cursor").to_owned();
        assert_eq!(cursor, format!("r{}", LIST_DEFAULT - 1));
        assert!(page1["more"]
            .as_str()
            .expect("more")
            .contains(&format!("--after {cursor}")));
        let page2 = page(&q(None, &[], Some(&cursor)), "rows", &all).expect("page");
        assert_eq!(page2["rows"].as_array().expect("rows").len(), 5);
        assert_eq!(
            (page2["truncated"].clone(), page2["next_after"].clone()),
            (json!(false), Value::Null)
        );
        assert!(page2.get("more").is_none());
    }

    #[test]
    fn the_ceiling_is_hard_and_reported() {
        let all = rows(LIST_MAX as usize + 30);
        let p = page(&q(Some(LIST_MAX + 1000), &[], None), "rows", &all).expect("page");
        assert_eq!(p["limit"], LIST_MAX);
        assert!(p["rows"].as_array().expect("rows").len() <= LIST_MAX as usize);
        let exactly = page(&q(Some(5), &[], None), "rows", &rows(5)).expect("page");
        assert_eq!(
            exactly["truncated"], false,
            "a full page that ends the list is not truncated"
        );
    }

    #[test]
    fn the_byte_budget_cuts_a_page_before_the_limit_and_always_returns_one_row() {
        let fat: Vec<(String, Value)> = (0..10)
            .map(|i| (format!("r{i}"), json!({"blob": "z".repeat(PAGE_BYTES / 3)})))
            .collect();
        let p = page(&q(Some(10), &[], None), "rows", &fat).expect("page");
        let n = p["rows"].as_array().expect("rows").len();
        assert!((1..10).contains(&n) && p["truncated"] == true, "{n}");
        let huge = vec![("r0".to_owned(), json!({"blob": "z".repeat(PAGE_BYTES * 2)}))];
        assert_eq!(
            page(&q(None, &[], None), "rows", &huge).expect("page")["rows"]
                .as_array()
                .expect("rows")
                .len(),
            1
        );
    }

    #[test]
    fn fields_project_each_row_and_unknown_names_are_refused_with_the_known_ones() {
        let all = rows(3);
        let fields = vec!["name".to_owned()];
        let p = page(&q(None, &fields, None), "rows", &all).expect("page");
        assert_eq!(p["rows"][1], json!({"name": "n1"}));
        let unknown = vec!["nope".to_owned()];
        let r = page(&q(None, &unknown, None), "rows", &all)
            .expect_err("unknown field")
            .render();
        assert_eq!(r.code, "bad_request");
        assert!(r.cause.contains("id") && r.cause.contains("name") && r.fix.contains("--fields"));
        assert_eq!(
            page(&q(None, &unknown, None), "rows", &[])
                .expect("an empty list has no fields to check")["rows"],
            json!([])
        );
    }

    #[test]
    fn a_page_may_be_exactly_the_byte_budget() {
        // Each row is 8192 bytes of JSON, so four fill the budget exactly and the fifth does not fit.
        let row = |i: usize| (format!("r{i}"), json!({"b": "x".repeat(8192 - 8)}));
        let rows: Vec<(String, Value)> = (0..5).map(row).collect();
        assert_eq!(rows[0].1.to_string().len(), 8192);
        let p = page(&q(Some(5), &[], None), "rows", &rows).expect("page");
        assert_eq!(
            p["rows"].as_array().expect("rows").len(),
            4,
            "a page exactly at the budget is whole"
        );
        assert_eq!(p["truncated"], true);
    }

    #[test]
    fn a_zero_limit_and_a_stray_cursor_are_refused() {
        let all = rows(3);
        assert_eq!(
            page(&q(Some(0), &[], None), "rows", &all)
                .expect_err("zero")
                .render()
                .code,
            "bad_request"
        );
        let r = page(&q(None, &[], Some("zzz")), "rows", &all)
            .expect_err("stray")
            .render();
        assert!(r.cause.contains("zzz") && r.fix.contains("--after"));
    }
}
