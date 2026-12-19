//! The live-session hook `commons onboard` installs in a repository: a small script that runs
//! `commons doctor --mentions` on `SessionStart` and `UserPromptSubmit`, so a running agent sees
//! its unread mentions on its next turn. The script goes to `.claude/hooks/commons-mentions.sh`;
//! `.claude/settings.json` is merged, never overwritten: other hooks and keys stay as they were, and
//! a file that is not a JSON object is refused before anything is written.

use crate::onboard::OnboardError;
use serde_json::{json, Map, Value};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

/// The script, shipped in this crate and written into each onboarded repository.
pub const SCRIPT: &str = include_str!("../hooks/commons-mentions.sh");
const NAME: &str = "commons-mentions.sh";
const EVENTS: [&str; 2] = ["SessionStart", "UserPromptSubmit"];

fn command(event: &str) -> String {
    format!("\"$CLAUDE_PROJECT_DIR\"/.claude/hooks/{NAME} {event}")
}

fn refuse(cause: &str, fix: &str) -> OnboardError {
    OnboardError::Refused(format!("{cause} Fix: {fix}"))
}

fn io(path: &Path, e: &std::io::Error) -> OnboardError {
    OnboardError::Io {
        path: path.display().to_string(),
        why: e.to_string(),
    }
}

/// The settings with our two hooks added, or `None` when they are all there already.
fn merged(
    settings: &Map<String, Value>,
    path: &Path,
) -> Result<Option<Map<String, Value>>, OnboardError> {
    let mut out = settings.clone();
    let hooks = match out.remove("hooks") {
        None => Map::new(),
        Some(Value::Object(h)) => h,
        Some(_) => {
            return Err(refuse(
                &format!("`hooks` in {} is not an object.", path.display()),
                "repair it, then run the same command again",
            ))
        }
    };
    let mut hooks = hooks;
    let mut changed = false;
    for event in EVENTS {
        let groups = match hooks.remove(event) {
            None => Vec::new(),
            Some(Value::Array(a)) => a,
            Some(_) => {
                return Err(refuse(
                    &format!("`hooks.{event}` in {} is not a list.", path.display()),
                    "repair it, then run the same command again",
                ))
            }
        };
        let has = groups.iter().any(|g| g.to_string().contains(NAME));
        let mut groups = groups;
        if !has {
            groups.push(json!({"hooks": [{"type": "command", "command": command(event)}]}));
            changed = true;
        }
        hooks.insert(event.to_owned(), Value::Array(groups));
    }
    out.insert("hooks".into(), Value::Object(hooks));
    Ok(changed.then_some(out))
}

fn read_settings(path: &Path) -> Result<Option<Map<String, Value>>, OnboardError> {
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(map)) => Ok(Some(map)),
            _ => Err(refuse(
                &format!(
                    "{} is not a JSON object, so it cannot be merged.",
                    path.display()
                ),
                "repair it (or move it aside), then run the same command again",
            )),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(path, &e)),
    }
}

/// Check that the repository can take the hook, before the board is touched.
///
/// # Errors
/// [`OnboardError`] for a settings file that cannot be merged.
pub fn survey(repo: &Path) -> Result<(), OnboardError> {
    let path = repo.join(".claude").join("settings.json");
    if let Some(settings) = read_settings(&path)? {
        merged(&settings, &path)?;
    }
    Ok(())
}

/// Write the script and merge the settings. Existing text is kept: a script that differs is left
/// alone and reported, as an existing `.mcp.json` entry is.
///
/// # Errors
/// [`OnboardError`] for a file that cannot be read or written.
pub fn install(repo: &Path) -> Result<Value, OnboardError> {
    let dir = repo.join(".claude");
    let hooks_dir = dir.join("hooks");
    std::fs::create_dir_all(&hooks_dir).map_err(|e| io(&hooks_dir, &e))?;
    let script_path = hooks_dir.join(NAME);
    let script = match std::fs::read_to_string(&script_path) {
        Ok(text) if text == SCRIPT => "already",
        Ok(_) => "exists-differs: not changed; remove it to have it rewritten",
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o755)
                .open(&script_path)
                .map_err(|e| io(&script_path, &e))?;
            std::io::Write::write_all(&mut file, SCRIPT.as_bytes())
                .map_err(|e| io(&script_path, &e))?;
            "created"
        }
        Err(e) => return Err(io(&script_path, &e)),
    };
    let path = dir.join("settings.json");
    let existing = read_settings(&path)?;
    let settings = match &existing {
        Some(map) => merged(map, &path)?.map(|m| (m, "merged")),
        None => merged(&Map::new(), &path)?.map(|m| (m, "created")),
    };
    let result = match settings {
        None => "already",
        Some((map, how)) => {
            let tmp = path.with_extension("json.tmp");
            std::fs::write(&tmp, format!("{:#}\n", Value::Object(map)))
                .map_err(|e| io(&tmp, &e))?;
            std::fs::rename(&tmp, &path).map_err(|e| io(&path, &e))?;
            how
        }
    };
    Ok(json!({"script": script, "settings": result, "path": path.display().to_string()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> tempfile::TempDir {
        let exe = std::env::current_exe().expect("test binary path");
        let target = exe.ancestors().nth(3).expect("<target>/<profile>/deps");
        let root = target.join("sage-commons-scratch");
        std::fs::create_dir_all(&root).expect("root");
        tempfile::tempdir_in(root).expect("scratch")
    }

    #[test]
    fn the_hook_is_installed_into_a_repository_without_settings_and_run_again_changes_nothing() {
        let repo = scratch();
        let first = install(repo.path()).expect("install");
        assert_eq!(
            (first["script"].clone(), first["settings"].clone()),
            (json!("created"), json!("created"))
        );
        let script = repo.path().join(".claude/hooks").join(NAME);
        assert_eq!(std::fs::read_to_string(&script).expect("script"), SCRIPT);
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(&script).expect("meta").permissions(),
        );
        assert_eq!(mode & 0o111, 0o111, "the script is executable");
        let settings: Value = serde_json::from_str(
            &std::fs::read_to_string(repo.path().join(".claude/settings.json")).expect("s"),
        )
        .expect("json");
        for event in EVENTS {
            assert_eq!(
                settings["hooks"][event][0]["hooks"][0]["command"],
                json!(command(event))
            );
        }
        let second = install(repo.path()).expect("again");
        assert_eq!(
            (second["script"].clone(), second["settings"].clone()),
            (json!("already"), json!("already"))
        );
    }

    #[test]
    fn existing_settings_and_hooks_are_kept_and_a_file_that_is_not_an_object_is_refused_untouched()
    {
        let repo = scratch();
        std::fs::create_dir_all(repo.path().join(".claude")).expect("dir");
        let path = repo.path().join(".claude/settings.json");
        std::fs::write(&path, r#"{"model":"x","hooks":{"UserPromptSubmit":[{"hooks":[{"type":"command","command":"echo mine"}]}],"Stop":[]}}"#).expect("write");
        install(repo.path()).expect("merge");
        let s: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("s")).expect("json");
        assert_eq!(s["model"], json!("x"));
        assert_eq!(s["hooks"]["Stop"], json!([]));
        let groups = s["hooks"]["UserPromptSubmit"].as_array().expect("groups");
        assert_eq!(
            (groups.len(), groups[0]["hooks"][0]["command"].clone()),
            (2, json!("echo mine"))
        );
        // a settings file that is not an object is refused before the script is written
        let other = scratch();
        std::fs::create_dir_all(other.path().join(".claude")).expect("dir");
        std::fs::write(other.path().join(".claude/settings.json"), "[1]").expect("write");
        assert!(survey(other.path()).is_err());
        let m = install(other.path())
            .expect_err("an array of settings is refused")
            .to_string();
        assert!(m.contains("not a JSON object") && m.contains("Fix:"), "{m}");
        assert_eq!(
            std::fs::read_to_string(other.path().join(".claude/settings.json")).expect("s"),
            "[1]"
        );
    }

    #[test]
    fn a_hooks_value_that_is_not_an_object_and_an_event_that_is_not_a_list_are_refused_untouched() {
        let repo = scratch();
        std::fs::create_dir_all(repo.path().join(".claude")).expect("dir");
        let path = repo.path().join(".claude/settings.json");
        // `hooks` that is a string, where an object belongs.
        std::fs::write(&path, r#"{"hooks":"gone"}"#).expect("write");
        let m = survey(repo.path())
            .expect_err("a `hooks` string is refused")
            .to_string();
        assert!(
            m.contains("`hooks` in") && m.contains("is not an object") && m.contains("Fix:"),
            "{m}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("s"),
            r#"{"hooks":"gone"}"#,
            "the refusal leaves the file as it was"
        );
        // An event whose value is an object, where a list belongs.
        std::fs::write(&path, r#"{"hooks":{"SessionStart":{"hooks":[]}}}"#).expect("write");
        let m = install(repo.path())
            .expect_err("an object where a list belongs is refused")
            .to_string();
        assert!(
            m.contains("`hooks.SessionStart`") && m.contains("is not a list") && m.contains("Fix:"),
            "{m}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("s"),
            r#"{"hooks":{"SessionStart":{"hooks":[]}}}"#,
            "the refusal leaves the file as it was"
        );
    }
}
