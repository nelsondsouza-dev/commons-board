//! The hook `commons onboard` writes into a repository: a script that differs from the shipped one
//! is left exactly as it is and reported, and a script or settings file that cannot be read is
//! refused instead of being treated as absent. Real files, real calls.

use sage_commons::onboard::OnboardError;
use sage_commons::onboard_hook::{self, SCRIPT};
use serde_json::Value;
use std::path::Path;

fn scratch() -> tempfile::TempDir {
    let exe = std::env::current_exe().expect("test binary path");
    let target = exe.ancestors().nth(3).expect("<target>/<profile>/deps");
    let root = target.join("sage-commons-scratch");
    std::fs::create_dir_all(&root).expect("create scratch root");
    tempfile::tempdir_in(root).expect("create scratch dir")
}

#[test]
fn a_hook_script_that_differs_is_left_exactly_as_it_is_and_reported() {
    let dir = scratch();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".claude").join("hooks")).expect("hooks");
    let script = repo.join(".claude/hooks/commons-mentions.sh");
    std::fs::write(&script, "#!/bin/sh\nsomeone else's hook\n").expect("write");
    let out = onboard_hook::install(&repo).expect("the install reports, it does not rewrite");
    assert_eq!(
        out["script"], "exists-differs: not changed; remove it to have it rewritten",
        "{out}"
    );
    assert_eq!(
        std::fs::read_to_string(&script).expect("read"),
        "#!/bin/sh\nsomeone else's hook\n",
        "the script is untouched"
    );
    // The settings are still merged around the script that was left alone.
    assert_eq!(out["settings"], "created");
    let settings: Value = serde_json::from_str(
        &std::fs::read_to_string(repo.join(".claude/settings.json")).expect("s"),
    )
    .expect("json");
    assert!(
        settings["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"]
            .as_str()
            .expect("command")
            .contains("commons-mentions.sh"),
        "{settings}"
    );
}

#[test]
fn the_installed_script_matches_the_one_shipped_and_a_second_run_changes_nothing() {
    let dir = scratch();
    let repo = dir.path().join("repo");
    let out = onboard_hook::install(&repo).expect("install");
    assert_eq!(
        (out["script"].clone(), out["settings"].clone()),
        (
            Value::String("created".into()),
            Value::String("created".into())
        )
    );
    assert_eq!(
        std::fs::read_to_string(repo.join(".claude/hooks/commons-mentions.sh")).expect("script"),
        SCRIPT,
        "the script is the shipped one"
    );
    let again = onboard_hook::install(&repo).expect("again");
    assert_eq!(
        (again["script"].clone(), again["settings"].clone()),
        (
            Value::String("already".into()),
            Value::String("already".into())
        )
    );
}

#[test]
fn a_hook_script_that_cannot_be_read_is_refused_not_treated_as_missing() {
    let dir = scratch();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".claude/hooks/commons-mentions.sh"))
        .expect("a directory in the script's place");
    let err = onboard_hook::install(&repo).expect_err("a directory is not a script");
    let OnboardError::Io { path, why } = &err else {
        panic!("expected an io error: {err:?}")
    };
    assert!(path.ends_with("commons-mentions.sh"), "{path}");
    assert!(why.contains("Is a directory"), "why the read failed: {why}");
    // The script path still holds only the directory, nothing was written beside it.
    assert!(Path::new(path).is_dir(), "{path}");
    assert!(
        !repo.join(".claude/settings.json").is_file(),
        "the refusal stops before the settings"
    );
}

#[test]
fn a_settings_file_that_cannot_be_read_refuses_instead_of_reading_none() {
    let dir = scratch();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".claude/settings.json"))
        .expect("a directory in the settings' place");
    let err = onboard_hook::survey(&repo).expect_err("a settings file that errors is not absent");
    let OnboardError::Io { path, why } = &err else {
        panic!("expected an io error: {err:?}")
    };
    assert!(path.ends_with("settings.json"), "{path}");
    assert!(why.contains("Is a directory"), "why the read failed: {why}");
    assert!(
        onboard_hook::install(&repo).is_err(),
        "the install refuses too"
    );
}
