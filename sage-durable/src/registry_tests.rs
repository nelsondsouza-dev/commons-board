use super::*;

const GOOD: &str = r#"
[[project]]
id = "demo"
path = "/srv/demo"
remote = "https://example.test/demo.git"
gate = ["true"]
memory = [{ kind = "todo", path = "TODO.md" }, { kind = "decisions", path = "docs/adr" }]
"#;

fn with(field: &str, value: &str) -> String {
    GOOD.lines()
        .map(|line| {
            if line.starts_with(&format!("{field} =")) {
                format!("{field} = {value}")
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse_err(text: &str) -> String {
    Registry::parse(text)
        .expect_err("must be refused")
        .to_string()
}

#[test]
fn a_valid_record_parses_into_typed_fields() {
    let registry = Registry::parse(GOOD).expect("valid");
    let record = &registry.projects[0];
    assert_eq!(record.id.as_str(), "demo");
    assert_eq!(record.path, PathBuf::from("/srv/demo"));
    assert_eq!(record.remote, "https://example.test/demo.git");
    assert_eq!(record.gate, ["true"]);
    assert_eq!(
        record.memory,
        [
            MemoryRef {
                kind: MemoryKind::Todo,
                path: "TODO.md".into()
            },
            MemoryRef {
                kind: MemoryKind::Decisions,
                path: "docs/adr".into()
            }
        ]
    );
}

#[test]
fn invalid_records_are_refused_with_the_rule_they_break() {
    let cases = [
        (with("id", r#""Demo""#), "invalid project id"),
        (with("path", r#""srv/demo""#), "path must be absolute"),
        (with("path", r#""/srv/../etc""#), "path must be absolute"),
        (with("remote", r#""http://example.test/x""#), "https URL"),
        (with("remote", r#""https://""#), "https URL"),
        (with("gate", "[]"), "non-empty argv"),
        (with("gate", r#"["python3", ""]"#), "non-empty argv"),
        (with("memory", "[]"), "at least one file"),
        (
            with("memory", r#"[{ kind = "todo", path = "../x" }]"#),
            "stay inside the repository",
        ),
        (
            with("memory", r#"[{ kind = "todo", path = "/etc/passwd" }]"#),
            "stay inside the repository",
        ),
        (
            with("memory", r#"[{ kind = "todo", path = "" }]"#),
            "stay inside the repository",
        ),
        (
            with("memory", r#"[{ kind = "notes", path = "x" }]"#),
            "unknown variant",
        ),
        (
            with("memory", r#"[{ kind = "todo", path = "x", extra = 1 }]"#),
            "unknown field",
        ),
        (format!("{GOOD}\nowner = \"x\""), "unknown field"),
        (GOOD.replace("[[project]]", "[[projects]]"), "unknown field"),
    ];
    for (text, rule) in cases {
        let err = parse_err(&text);
        assert!(err.contains(rule), "expected {rule:?} in {err:?}");
    }
}

#[test]
fn a_repeated_id_is_refused() {
    let err = parse_err(&format!("{GOOD}\n{GOOD}"));
    assert_eq!(err, "project demo is listed twice");
}

#[test]
fn records_round_trip_through_json_with_validation() {
    let record = Registry::parse(GOOD).expect("valid").projects.remove(0);
    let json = serde_json::to_string(&record).expect("serialize");
    let back: ProjectRecord = serde_json::from_str(&json).expect("decode");
    assert_eq!(back, record);
    let tampered = json.replace("/srv/demo", "relative");
    assert!(serde_json::from_str::<ProjectRecord>(&tampered).is_err());
}

#[test]
fn memory_resolves_only_when_every_path_exists() {
    let dir = crate::scratch();
    let text = with("path", &format!("{:?}", dir.path().display().to_string()));
    let record = Registry::parse(&text).expect("valid").projects.remove(0);
    let missing = record.resolve_memory().expect_err("nothing exists yet");
    assert_eq!(
        missing.to_string(),
        format!(
            "memory path {} does not exist",
            dir.path().join("TODO.md").display()
        )
    );
    std::fs::write(dir.path().join("TODO.md"), "- [ ] one").expect("write");
    assert!(matches!(
        record.resolve_memory(),
        Err(StoreError::MemoryMissing(p)) if p == dir.path().join("docs/adr")
    ));
    std::fs::create_dir_all(dir.path().join("docs/adr")).expect("mkdir");
    let files = record.resolve_memory().expect("all present");
    assert_eq!(
        files,
        [
            MemoryFile {
                kind: MemoryKind::Todo,
                path: dir.path().join("TODO.md")
            },
            MemoryFile {
                kind: MemoryKind::Decisions,
                path: dir.path().join("docs/adr")
            }
        ]
    );
}

#[test]
fn a_symlink_leading_outside_the_repo_is_refused_and_one_staying_inside_is_accepted() {
    let repo = crate::scratch();
    let outside = crate::scratch();
    std::fs::write(outside.path().join("secret.md"), "x").expect("write");
    std::fs::write(repo.path().join("real.md"), "- [ ] one").expect("write");
    std::fs::create_dir_all(repo.path().join("docs/adr")).expect("mkdir");
    std::os::unix::fs::symlink(repo.path().join("real.md"), repo.path().join("TODO.md"))
        .expect("inside link");
    let text = with("path", &format!("{:?}", repo.path().display().to_string()));
    let record = Registry::parse(&text).expect("valid").projects.remove(0);
    let files = record.resolve_memory().expect("inside link resolves");
    assert_eq!(
        files[0].path,
        repo.path().join("real.md").canonicalize().expect("canon")
    );

    std::fs::remove_file(repo.path().join("TODO.md")).expect("rm");
    std::os::unix::fs::symlink(
        outside.path().join("secret.md"),
        repo.path().join("TODO.md"),
    )
    .expect("escaping link");
    let err = record.resolve_memory().expect_err("escapes");
    assert!(matches!(
        err,
        StoreError::MemoryEscapes(p) if p == outside.path().join("secret.md").canonicalize().expect("canon")
    ));
}

#[test]
fn a_repo_root_that_does_not_exist_is_missing() {
    let text = with("path", "\"/nonexistent/repo\"");
    let record = Registry::parse(&text).expect("valid").projects.remove(0);
    assert!(matches!(
        record.resolve_memory(),
        Err(StoreError::MemoryMissing(p)) if p == Path::new("/nonexistent/repo")
    ));
}

#[test]
fn load_reports_an_unreadable_file() {
    let err = Registry::load(Path::new("/nonexistent/projects.toml")).expect_err("missing");
    assert!(err
        .to_string()
        .starts_with("cannot read /nonexistent/projects.toml:"));
}

/// The checked-in example registry template is valid and names the sanitized template projects.
#[test]
fn the_seed_registry_is_valid_and_resolves_on_this_box() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("projects.toml");
    let registry = Registry::load(&path).expect("seed registry is valid");
    let ids: Vec<_> = registry.projects.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["sage", "example-app"]);
    for record in &registry.projects {
        assert!(!record.memory.is_empty(), "{} has memory refs", record.id);
        assert!(!record.gate.is_empty(), "{} has a gate", record.id);
    }
}

mod arbitrary_input {
    use super::*;
    use proptest::prelude::*;

    fn assert_invariants(registry: &Registry) {
        let mut ids = BTreeSet::new();
        for r in &registry.projects {
            assert!(ids.insert(r.id.clone()), "duplicate id {}", r.id);
            assert!(r.path.is_absolute());
            assert!(r.remote.starts_with("https://") && r.remote.len() > "https://".len());
            assert!(!r.gate.is_empty() && r.gate.iter().all(|a| !a.is_empty()));
            assert!(!r.memory.is_empty());
            assert!(r.memory.iter().all(|m| {
                m.path.components().next().is_some()
                    && m.path
                        .components()
                        .all(|c| matches!(c, Component::Normal(_)))
            }));
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        #[test]
        fn arbitrary_text_never_panics_and_accepted_registries_are_valid(text in "\\PC{0,200}") {
            if let Ok(registry) = Registry::parse(&text) {
                assert_invariants(&registry);
            }
        }

        #[test]
        fn mutated_valid_registries_are_refused_or_still_valid(
            cut in 0usize..GOOD.len(),
            len in 0usize..12,
            insert in "\\PC{0,6}",
        ) {
            let mut text = GOOD.to_owned();
            let end = (cut + len).min(text.len());
            if text.is_char_boundary(cut) && text.is_char_boundary(end) {
                text.replace_range(cut..end, &insert);
            }
            if let Ok(registry) = Registry::parse(&text) {
                assert_invariants(&registry);
            }
        }
    }
}
