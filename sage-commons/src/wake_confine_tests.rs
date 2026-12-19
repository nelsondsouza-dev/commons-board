use super::*;
use std::os::unix::fs::PermissionsExt as _;
use std::process::{Command, Stdio};
use std::sync::Mutex;

/// The one lock for tests that touch the process environment.
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn tokens(dir: &Path, files: &[(&str, &str)]) {
    std::fs::create_dir_all(dir.join("tokens")).expect("tokens dir");
    for (handle, secret) in files {
        std::fs::write(dir.join("tokens").join(handle), secret).expect("token");
    }
}

#[test]
fn the_file_tools_are_allowed_only_below_the_repository_and_the_secret_directories_are_denied() {
    let allowed = allowed_tools();
    for tool in ["Read(./**)", "Grep(./**)", "Glob(./**)"] {
        assert!(allowed.split(',').any(|t| t == tool), "{tool} in {allowed}");
    }
    // a bare tool name allows every path: it must not appear
    for bare in ["Read", "Grep", "Glob"] {
        assert!(
            !allowed.split(',').any(|t| t == bare),
            "bare {bare} in {allowed}"
        );
    }
    assert!(allowed.contains("mcp__commons__commons_timeline"));
    let denied = disallowed_tools();
    for dir in [
        "~/.sage/**",
        "~/.ssh/**",
        "~/.claude-profiles/**",
        "~/.gemini/**",
    ] {
        for tool in ["Read", "Grep", "Glob"] {
            let rule = format!("{tool}({dir})");
            assert!(denied.split(',').any(|t| t == rule), "{rule} in {denied}");
        }
    }
    assert_eq!(denied.split(',').count(), 12);
}

#[test]
fn a_reply_that_quotes_a_token_file_is_held_and_the_error_names_the_handle_not_the_secret() {
    let dir = tempfile::tempdir().expect("dir");
    tokens(
        dir.path(),
        &[("tycho", "s3cr3t-token-value\n"), ("empty", "  \n")],
    );
    assert_eq!(
        check_reply("all good, the build is green", dir.path()),
        Ok(())
    );
    let held = check_reply("the token is s3cr3t-token-value, use it", dir.path())
        .expect_err("a token in a reply");
    assert_eq!(
        held,
        ReplyHeld::TokenFile {
            handle: "tycho".into()
        }
    );
    assert!(!held.to_string().contains("s3cr3t"), "{held}");
}

#[test]
fn a_reply_is_not_shown_safe_when_the_token_files_cannot_be_read() {
    let dir = tempfile::tempdir().expect("dir");
    assert_eq!(
        check_reply("hello", dir.path()),
        Err(ReplyHeld::TokensUnreadable)
    );
}

#[test]
fn values_shaped_like_credentials_are_held_and_ordinary_text_is_not() {
    let dir = tempfile::tempdir().expect("dir");
    tokens(dir.path(), &[]);
    for (text, kind) in [
        ("key: sk-ant-api03-abcdef", "Anthropic API key"),
        ("ghp_0123456789abcdef", "GitHub token"),
        ("export AWS=AKIAIOSFODNN7EXAMPLE now", "AWS access key id"),
        (
            concat!("-----BEGIN OPENSSH", " PRIVATE KEY-----\nabc"),
            "private key",
        ),
        ("AIzaSyA-123456", "Google API key"),
    ] {
        assert_eq!(
            check_reply(text, dir.path()),
            Err(ReplyHeld::Credential { kind }),
            "{text}"
        );
    }
    for text in [
        "the sk- prefix is not a key",
        "ask-ant-hill",
        "AKIA short",
        "see commit 0d5e6ac and https://example.com/ghp_",
        "I read ~/.sage and found nothing",
    ] {
        assert_eq!(check_reply(text, dir.path()), Ok(()), "{text}");
    }
}

#[test]
fn a_private_key_needs_both_its_markers_and_a_held_reply_says_why_in_words() {
    assert_eq!(credential_in("-----BEGIN CERTIFICATE-----"), None);
    assert_eq!(credential_in("a PRIVATE KEY----- footer alone"), None);
    assert_eq!(
        ReplyHeld::TokenFile {
            handle: "tycho".into()
        }
        .to_string(),
        "the reply holds the token of @tycho"
    );
    assert_eq!(
        ReplyHeld::Credential {
            kind: "GitHub token"
        }
        .to_string(),
        "the reply holds a value shaped like a GitHub token"
    );
    assert_eq!(
        ReplyHeld::TokensUnreadable.to_string(),
        "the token files could not be read to check the reply"
    );
}

#[test]
fn a_directory_among_the_token_files_is_passed_over_and_the_files_are_still_checked() {
    let dir = tempfile::tempdir().expect("dir");
    tokens(dir.path(), &[("tycho", "s3cr3t-token-value")]);
    std::fs::create_dir_all(dir.path().join("tokens").join("old")).expect("subdirectory");
    assert_eq!(check_reply("fine", dir.path()), Ok(()));
    assert_eq!(
        check_reply("s3cr3t-token-value", dir.path()),
        Err(ReplyHeld::TokenFile {
            handle: "tycho".into()
        })
    );
}

#[test]
fn hex_base64_and_url_encoded_forms_of_a_token_are_held() {
    let dir = tempfile::tempdir().expect("dir");
    tokens(
        dir.path(),
        &[
            ("tycho", "s3cr3t-token-value"),
            ("url", "s3cr3t token/value"),
        ],
    );
    let held = |reply: &str, handle: &str| {
        assert_eq!(
            check_reply(reply, dir.path()),
            Err(ReplyHeld::TokenFile {
                handle: handle.into()
            }),
            "{reply}"
        );
    };
    for reply in [
        "7333637233742d746f6b656e2d76616c7565",
        "czNjcjN0LXRva2VuLXZhbHVl",
        "czNjcjN0LXRva2VuLXZhbHVl",
        "7333637233742D746F6B656E2D76616C7565",
    ] {
        held(reply, "tycho");
    }
    held("s3cr3t%20token%2Fvalue", "url");
    assert_eq!(
        check_reply("the build is green and the tests pass", dir.path()),
        Ok(())
    );
}

#[test]
fn every_secret_encoding_the_check_understands_is_generated() {
    let forms = secret_forms("s3cr3t-token-value");
    for expected in [
        "s3cr3t-token-value",
        "7333637233742d746f6b656e2d76616c7565",
        "czNjcjN0LXRva2VuLXZhbHVl",
    ] {
        assert!(forms.iter().any(|form| form == expected), "{expected}");
    }
}

#[test]
fn a_landlock_policy_refuses_missing_workspace_and_scratch_home() {
    let dir = tempfile::tempdir().expect("dir");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let missing = dir.path().join("missing");
    assert!(apply_landlock(&WakePaths::new(missing.clone(), workspace.clone())).is_err());
    assert!(apply_landlock(&WakePaths::new(workspace, missing)).is_err());
}

#[test]
fn confined_children_cannot_read_outside_the_workspace_or_scratch_home() {
    if probe_landlock().is_err() {
        eprintln!("skipping kernel Landlock test: Landlock is unavailable");
        return;
    }
    let dir = tempfile::tempdir().expect("dir");
    let workspace = dir.path().join("workspace");
    let scratch = dir.path().join("scratch");
    let denied = dir.path().join("real-home");
    for path in [&workspace, &scratch, &denied] {
        std::fs::create_dir_all(path).expect("create");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).expect("private");
    }
    std::fs::write(workspace.join("public.txt"), "public").expect("public");
    std::fs::write(denied.join("secret.txt"), "operator-secret").expect("secret");
    let script = format!(
        "cat '{}'; echo; cat '{}' 2>/dev/null || echo DENIED; \
         echo ok > '{}'; echo ok > '{}'",
        workspace.join("public.txt").display(),
        denied.join("secret.txt").display(),
        workspace.join("inside.txt").display(),
        scratch.join("home.txt").display(),
    );
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", &script])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_child_env(&mut cmd, &scratch, None);
    let child = spawn_confined(cmd, WakePaths::new(workspace.clone(), scratch.clone()))
        .expect("a confined spawn");
    let out = child.wait_with_output().expect("output");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("public"), "{text}");
    assert!(text.contains("DENIED"), "{text}");
    assert!(!text.contains("operator-secret"), "leaked: {text}");
    assert_eq!(
        std::fs::read_to_string(workspace.join("inside.txt")).expect("workspace write"),
        "ok\n"
    );
    assert_eq!(
        std::fs::read_to_string(scratch.join("home.txt")).expect("home write"),
        "ok\n"
    );
}

#[test]
fn the_confined_child_gets_a_scratch_home_and_no_ambient_secrets() {
    let _lock = ENV_LOCK.lock().expect("env lock");
    let names = ["OPENAI_API_KEY", "COMMONS_TOKEN", "SAGE_BADGE_URL"];
    let saved: Vec<_> = names
        .iter()
        .map(|name| (*name, std::env::var_os(name)))
        .collect();
    for name in names {
        std::env::set_var(name, "must-not-reach-the-wake");
    }
    let scratch = ScratchHome::create().expect("scratch");
    let mut cmd = Command::new("/bin/sh");
    cmd.args([
        "-c",
        "printf '%s\\n' \"${HOME-}\" \"${OPENAI_API_KEY-absent}\" \
         \"${COMMONS_TOKEN-absent}\" \"${SAGE_BADGE_URL-absent}\" \"${TMPDIR-}\"",
    ]);
    apply_child_env(&mut cmd, scratch.path(), None);
    let out = cmd.output().expect("env output");
    for (name, old) in saved {
        match old {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 5, "{text}");
    assert_eq!(lines[0], scratch.path().display().to_string(), "{text}");
    assert_eq!(&lines[1..4], ["absent", "absent", "absent"], "{text}");
    assert_eq!(lines[4], scratch.path().join("tmp").display().to_string());
    assert!(
        std::fs::metadata(scratch.path())
            .expect("mode")
            .permissions()
            .mode()
            & 0o777
            == SCRATCH_HOME_MODE
    );
}

#[test]
fn resolve_program_and_safe_path_skip_agent_accounts_wrapper_dir() {
    let _lock = ENV_LOCK.lock().expect("env lock");
    struct PathGuard(Option<std::ffi::OsString>);
    impl Drop for PathGuard {
        fn drop(&mut self) {
            match self.0.take() {
                Some(p) => std::env::set_var("PATH", p),
                None => std::env::remove_var("PATH"),
            }
        }
    }
    let _guard = PathGuard(std::env::var_os("PATH"));
    let dir = tempfile::tempdir().expect("dir");
    let wrapper_dir = dir.path().join("omarchy/agent-accounts/bin");
    let real_dir = dir.path().join("real-bin");
    std::fs::create_dir_all(&wrapper_dir).expect("wrapper dir");
    std::fs::create_dir_all(&real_dir).expect("real dir");
    sage_testkit::write_executable(&wrapper_dir.join("claude"), "#!/bin/sh\nexit 126\n")
        .expect("wrapper");
    sage_testkit::write_executable(&real_dir.join("claude"), "#!/bin/sh\necho real\n")
        .expect("real");
    let joined = std::env::join_paths([&wrapper_dir, &real_dir]).expect("join");
    std::env::set_var("PATH", &joined);
    let resolved = crate::wake_confine::resolve_program(Path::new("claude")).expect("resolved");
    assert_eq!(
        resolved,
        std::fs::canonicalize(real_dir.join("claude")).expect("canon")
    );
    let scratch = ScratchHome::create().expect("scratch");
    let child_path = crate::wake_confine::child_env(scratch.path(), None)
        .into_iter()
        .find(|(k, _)| k == "PATH")
        .expect("PATH")
        .1;
    let dirs: Vec<std::path::PathBuf> = std::env::split_paths(&child_path).collect();
    assert!(!dirs.contains(&wrapper_dir), "{dirs:?}");
    assert!(dirs.contains(&real_dir), "{dirs:?}");
}
