//! Where alfred keeps the page about a person from the name pool.
//!
//! alfred stores a person as an entity page, `wiki/entities/<slug>.md`, served at
//! `/wiki/entities/<slug>` (alfred `docs/MANUAL.md`, "entity"; route
//! `src/routes/(app)/wiki/[...path]`). `<slug>` is alfred's own `slugify` of the page title
//! (`src/lib/server/domain/types.ts`), and the page title is the pool entry's `wikipedia` field, the
//! English Wikipedia article title, which is stable and unambiguous where a display name is not.
//! The scheme is recorded in ADR-0045, "increment 2"; the generator that writes the briefs
//! (`scripts/commons_pool_briefs.py`) names each page by the same slug.

use super::pool::PoolEntry;

/// alfred's `slugify`, character for character: lowercase, drop everything but `a-z`, `0-9`,
/// whitespace and `-`, whitespace to `-`, collapse `-`, cut at 100, trim `-`. Accented letters are
/// dropped, not transliterated, because alfred drops them: the link must name the file alfred wrote.
#[must_use]
pub fn slugify(title: &str) -> String {
    let kept: String = title
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c.is_whitespace() || *c == '-')
        .collect();
    let mut out = String::new();
    for c in kept.chars() {
        let c = if c.is_whitespace() { '-' } else { c };
        if !(c == '-' && out.ends_with('-')) {
            out.push(c);
        }
    }
    out.truncate(100);
    out.trim_matches('-').to_owned()
}

/// The alfred route of a person's page, below the alfred origin: `entities/<slug>`. `None` when the
/// title has no letters or digits to name a page by.
#[must_use]
pub fn alfred_path(entry: &PoolEntry) -> Option<String> {
    let slug = slugify(&entry.wikipedia);
    (!slug.is_empty()).then(|| format!("entities/{slug}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::pool::NamePool;

    #[test]
    fn the_slug_is_alfreds_slugify() {
        for (title, slug) in [
            ("Emmy Noether", "emmy-noether"),
            ("Ada Lovelace", "ada-lovelace"),
            ("Émilie du Châtelet", "milie-du-chtelet"),
            ("Nicole-Reine Lepaute", "nicole-reine-lepaute"),
            ("Thales of Miletus", "thales-of-miletus"),
            ("  A  --  B  ", "a-b"),
            ("Pope Gregory XIII 1502", "pope-gregory-xiii-1502"),
            (
                "Alan Turing (computer scientist)",
                "alan-turing-computer-scientist",
            ),
        ] {
            assert_eq!(slugify(title), slug, "{title}");
        }
        assert_eq!(slugify(&"x".repeat(150)).len(), 100);
        assert_eq!(slugify("日本語"), "");
    }

    #[test]
    fn every_seed_entry_gets_the_slug_alfreds_own_function_made() {
        // The golden file is written by `node scripts/commons_pool_alfred_slugs.mjs`, a verbatim
        // copy of alfred's `slugify`; the Python generator is tested against the same file.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../docs/adr/contracts/agent-name-pool-alfred-slugs.v1.json");
        let golden: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).expect("the golden file"))
                .expect("json");
        let slugs = golden["slugs"].as_object().expect("slugs");
        let pool = NamePool::load(Vec::new()).expect("seed");
        let differ: Vec<&str> = pool
            .entries()
            .iter()
            .filter(|e| {
                slugs.get(e.handle.as_str()).and_then(|s| s.as_str())
                    != Some(&slugify(&e.wikipedia))
            })
            .map(|e| e.handle.as_str())
            .collect();
        assert!(
            differ.is_empty(),
            "slug differs from alfred's for {differ:?}"
        );
        assert_eq!(
            slugs.len(),
            pool.entries().len(),
            "regenerate the golden file"
        );
    }

    #[test]
    fn every_pool_entry_has_a_distinct_alfred_page() {
        let pool = NamePool::load(Vec::new()).expect("seed");
        let paths: Vec<String> = pool.entries().iter().filter_map(alfred_path).collect();
        let distinct: std::collections::HashSet<&String> = paths.iter().collect();
        assert_eq!(
            paths.len(),
            pool.entries().len(),
            "every entry has a page name"
        );
        assert_eq!(distinct.len(), paths.len(), "no two entries share a page");
    }
}
