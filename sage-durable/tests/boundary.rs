//! The core's boundaries, checked from its own source (ADR-0038, ADR-0044). These are textual
//! checks: they prove the stated shape of the files, not behaviour (the store tests do that).

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The `[dependencies]` names of a crate's manifest.
fn dependencies(manifest: &str) -> Vec<String> {
    let table = manifest
        .split("[dependencies]")
        .nth(1)
        .and_then(|rest| rest.split("\n[").next())
        .expect("a [dependencies] table");
    table
        .lines()
        .filter_map(|line| line.split('=').next())
        .map(|name| name.trim().split('.').next().unwrap_or_default().to_owned())
        .filter(|name| !name.is_empty() && !name.starts_with('#'))
        .collect()
}

#[test]
fn the_durable_core_depends_on_no_other_sage_crate() {
    let manifest = read(&root().join("Cargo.toml"));
    let sage: Vec<String> = dependencies(&manifest)
        .into_iter()
        .filter(|name| name.starts_with("sage-"))
        .collect();
    assert!(sage.is_empty(), "the core must not depend on {sage:?}");
}

/// The non-test source of the store, without comments.
fn store_sources() -> Vec<(String, String)> {
    let dir = root().join("src/store");
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&dir).expect("src/store") {
        let path = entry.expect("entry").path();
        let name = path
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        let is_test = name.ends_with("_tests.rs")
            || ["testkit.rs", "sim.rs", "prop_tests.rs"].contains(&name.as_str());
        if name.ends_with(".rs") && !is_test {
            let code: String = read(&path)
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            files.push((name, code));
        }
    }
    files
}

/// Each statement that writes a lifecycle's state appears in exactly one place: the one write
/// path of that lifecycle.
#[test]
fn each_lifecycle_has_one_write_path() {
    let sources = store_sources();
    let count = |needle: &str| -> Vec<String> {
        sources
            .iter()
            .flat_map(|(name, code)| {
                code.matches(needle)
                    .map(|_| name.clone())
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    let writers = [
        ("UPDATE tasks SET state", "tasks.rs"),
        ("UPDATE tasks SET checkpoint", "tasks.rs"),
        ("UPDATE effects SET state", "effects.rs"),
        ("UPDATE managers SET state", "projects.rs"),
        ("UPDATE projects SET state", "projects.rs"),
        ("INSERT INTO signals", "signals.rs"),
        ("INSERT INTO steps", "mod.rs"),
        ("INSERT INTO receipts", "mod.rs"),
    ];
    for (statement, file) in writers {
        assert_eq!(
            count(statement),
            [file],
            "`{statement}` must appear once, in {file}"
        );
    }
}
