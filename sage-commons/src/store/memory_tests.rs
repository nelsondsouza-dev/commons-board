use super::*;
use crate::ids::{AgentId, Millis};
use crate::ops::tests::World;
use proptest::prelude::*;
use std::path::Path;

fn sources(dir: &Path, out: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).expect("read dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            sources(&path, out);
        } else {
            out.push((
                path.to_string_lossy().into_owned(),
                std::fs::read_to_string(&path).expect("read file"),
            ));
        }
    }
}

#[test]
fn one_writer_per_memory_table() {
    let mut files = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    let owners = [
        ("INSERT INTO memory_revisions", "store/memory.rs"),
        ("INSERT INTO memory_heads", "store/memory.rs"),
        ("INSERT INTO memory_fts", "store/memory.rs"),
    ];
    for (pattern, owner) in owners {
        let writers: Vec<&str> = files
            .iter()
            .filter(|(p, text)| !p.ends_with("memory_tests.rs") && text.contains(pattern))
            .map(|(p, _)| p.as_str())
            .collect();
        assert_eq!(writers.len(), 1, "`{pattern}` writers: {writers:?}");
        assert!(
            writers[0].ends_with(owner),
            "`{pattern}` must live in {owner}, found {}",
            writers[0]
        );
    }
    for forbidden in [
        "INSERT OR REPLACE INTO memory_heads",
        "DELETE FROM memory_heads",
        "UPDATE memory_heads",
    ] {
        assert!(
            files
                .iter()
                .all(|(p, text)| p.ends_with("memory_tests.rs") || !text.contains(forbidden)),
            "`{forbidden}` must never be used (preserves FTS5 rowid)"
        );
    }
}

#[test]
fn migrate_is_idempotent_and_rowid_stays_stable_with_fts5_sync() {
    let w = World::new();
    let author: AgentId = w.kit.store.with(|i| {
        migrate(&i.conn).expect("migrate again");
        let raw: String = i
            .conn
            .query_row("SELECT id FROM agents LIMIT 1", [], |r| r.get(0))
            .expect("agent");
        AgentId::parse(&raw).expect("id")
    });
    w.kit.store.with(|i| {
        let tx = i.conn.unchecked_transaction().expect("tx");
        let h1 = append_and_upsert(
            &tx,
            &WriteRow {
                channel: "sage",
                key: "wal-note",
                rev: 1,
                op: "put",
                kind: MemoryKind::Learning,
                status: MemoryStatus::Active,
                pinned: false,
                title: "Initial alpha title",
                body: "alpha_token details",
                tags: &["sqlite".to_owned()],
                evidence: None,
                superseded_by: None,
                retract_reason: None,
                author: &author,
                at: Millis(1_000),
            },
        )
        .expect("insert");
        let h2 = append_and_upsert(
            &tx,
            &WriteRow {
                channel: "sage",
                key: "wal-note",
                rev: 2,
                op: "put",
                kind: MemoryKind::Adr,
                status: MemoryStatus::Active,
                pinned: true,
                title: "Updated beta title",
                body: "beta_token details",
                tags: &["wal".to_owned()],
                evidence: Some("deadbeef"),
                superseded_by: None,
                retract_reason: None,
                author: &author,
                at: Millis(2_000),
            },
        )
        .expect("update");
        assert_eq!(h1.id, h2.id, "ON CONFLICT DO UPDATE must preserve rowid");
        let ch = vec!["sage".to_owned()];
        assert!(search(
            &tx,
            &SearchFilter {
                channels: &ch,
                query: Some("alpha_token"),
                kind: None,
                status: Some(MemoryStatus::Active),
                tag: None,
                pinned_only: false,
                limit: 50,
                after: None,
            }
        )
        .expect("search old")
        .0
        .is_empty());
        assert_eq!(
            search(
                &tx,
                &SearchFilter {
                    channels: &ch,
                    query: Some("beta_token"),
                    kind: None,
                    status: Some(MemoryStatus::Active),
                    tag: None,
                    pinned_only: false,
                    limit: 50,
                    after: None,
                }
            )
            .expect("search new")
            .0
            .len(),
            1
        );
        assert!(search(
            &tx,
            &SearchFilter {
                channels: &[],
                query: Some("beta"),
                kind: None,
                status: None,
                tag: None,
                pinned_only: false,
                limit: 50,
                after: None,
            }
        )
        .expect("empty channels")
        .0
        .is_empty());
        assert!(search(
            &tx,
            &SearchFilter {
                channels: &ch,
                query: Some("!!!"),
                kind: None,
                status: None,
                tag: None,
                pinned_only: false,
                limit: 50,
                after: None,
            }
        )
        .expect("punctuation-only")
        .0
        .is_empty());
        assert_eq!(
            history(&tx, "sage", "wal-note", None, 50)
                .expect("history")
                .len(),
            2
        );
        assert_eq!(count_heads(&tx, "sage").expect("heads"), 1);
        assert_eq!(count_revisions(&tx, "sage").expect("revs"), 2);
        tx.commit().expect("commit");
    });
    assert!(MemoryKind::from_db("bogus").is_err());
    assert!(MemoryStatus::from_db("bogus").is_err());
    assert_eq!(MemoryKind::Fact.as_str(), "fact");
    assert_eq!(MemoryKind::Preference.as_str(), "preference");
    assert_eq!(MemoryKind::DeadEnd.as_str(), "dead-end");
    assert_eq!(MemoryStatus::Superseded.as_str(), "superseded");
    assert_eq!(MemoryStatus::Retracted.as_str(), "retracted");
    assert_eq!(sanitize_fts_query("  :::  "), None);
    assert_eq!(
        sanitize_fts_query("foo-bar baz_qux NEAR \"unclosed title:x"),
        Some("\"foo-bar\" \"baz_qux\" \"NEAR\" \"unclosed\" \"title\" \"x\"".to_owned())
    );
}

#[test]
fn local_score_weights_title_key_and_tags_independently() {
    let head = MemoryHead {
        id: 1,
        channel: "sage".to_owned(),
        key: "beta-key".to_owned(),
        rev: 1,
        kind: MemoryKind::Fact,
        status: MemoryStatus::Active,
        pinned: false,
        title: "alpha note".to_owned(),
        body: "delta body".to_owned(),
        tags: vec!["gamma".to_owned()],
        evidence: None,
        superseded_by: None,
        retract_reason: None,
        author: AgentId::parse("01a2130e-9d39-7482-984e-f5862b64c92c").expect("id"),
        created_at: Millis(1_000),
        updated_at: Millis(1_000),
        head_seq: 1,
    };
    let s = |toks: &[&str]| {
        let v: Vec<String> = toks.iter().map(|t| (*t).to_owned()).collect();
        memory_search::local_score(&head, &v)
    };
    assert_eq!(s(&["alpha"]), 10);
    assert_eq!(s(&["beta"]), 6);
    assert_eq!(s(&["gamma"]), 4);
    assert_eq!(s(&["delta"]), 0);
    assert_eq!(s(&["alpha", "beta", "gamma"]), 20);
}

#[test]
fn parse_cursor_validates_every_field_with_matching_fingerprint() {
    let ch = vec!["sage".to_owned()];
    let fp = "0123456789abcdef";
    for bad in [
        "v1:short".to_owned(),
        format!("v2:{fp}:0:0:1:sage:k1"),
        format!("v1:{fp}:nan:0:1:sage:k1"),
        format!("v1:{fp}:0:2:1:sage:k1"),
        format!("v1:{fp}:0:0:nope:sage:k1"),
        format!("v1:{fp}:0:0:1:BadCh:k1"),
        format!("v1:{fp}:0:0:1:sage:BadKey"),
        format!("v1:{fp}:0:0:1:other:k1"),
    ] {
        assert!(memory_search::parse_cursor(&bad, fp, &ch).is_err(), "{bad}");
    }
    assert_eq!(
        memory_search::parse_cursor(&format!("v1:{fp}:10:1:42:sage:k1"), fp, &ch).expect("ok"),
        (10, 1, 42, "sage".to_owned(), "k1".to_owned())
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn proptest_sanitize_fts_query_never_errors_in_sqlite(raw in ".*") {
        let conn = Connection::open_in_memory().expect("mem");
        migrate(&conn).expect("migrate");
        let tx = conn.unchecked_transaction().expect("tx");
        let ch = vec!["sage".to_owned()];
        let res = search(
            &tx,
            &SearchFilter {
                channels: &ch,
                query: Some(&raw),
                kind: None,
                status: None,
                tag: None,
                pinned_only: false,
                limit: 50,
                after: None,
            },
        );
        prop_assert!(res.is_ok(), "FTS5 failed on {raw:?}: {res:?}");
    }
}
