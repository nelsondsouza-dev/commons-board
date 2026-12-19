use super::*;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};

/// A real process standing in for a session: stopped when the test ends.
struct Stand(Child);

impl Drop for Stand {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `sleep` in `cwd`, whose `argv[0]` is `name`.
fn stand(cwd: &Path, name: &str) -> Stand {
    let child = Command::new("sleep")
        .arg0(name)
        .arg("300")
        .current_dir(cwd)
        .spawn()
        .expect("start the stand-in");
    let stand = Stand(child);
    // the process has exec'd once its cmdline shows the name it was given
    for _ in 0..200 {
        let raw = std::fs::read(format!("/proc/{}/cmdline", stand.0.id())).unwrap_or_default();
        if raw.starts_with(name.as_bytes()) {
            return stand;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the stand-in never showed argv[0] {name}");
}

const NOBODY: u32 = u32::MAX;

#[test]
fn a_claude_process_in_the_repository_is_one_live_session() {
    let repo = tempfile::tempdir().expect("repo");
    let _live = stand(repo.path(), "claude");
    assert_eq!(live_sessions(repo.path(), NOBODY), 1);
}

#[test]
fn no_process_in_the_repository_is_no_live_session() {
    let repo = tempfile::tempdir().expect("repo");
    assert_eq!(live_sessions(repo.path(), NOBODY), 0);
}

#[test]
fn a_claude_elsewhere_or_another_program_in_the_repository_is_not_a_session_of_it() {
    let repo = tempfile::tempdir().expect("repo");
    let other = tempfile::tempdir().expect("other");
    let _elsewhere = stand(other.path(), "claude");
    let _not_claude = stand(repo.path(), "tail");
    assert_eq!(live_sessions(repo.path(), NOBODY), 0);
}

#[test]
fn the_runners_own_child_is_not_a_session_and_two_sessions_are_counted_as_two() {
    let repo = tempfile::tempdir().expect("repo");
    let (a, b) = (stand(repo.path(), "claude"), stand(repo.path(), "claude"));
    assert_eq!(live_sessions(repo.path(), NOBODY), 2);
    // both are children of this process: as the runner's own they are left out
    assert_eq!(live_sessions(repo.path(), std::process::id()), 0);
    drop((a, b));
}

#[test]
fn a_session_in_a_subdirectory_or_a_missing_repository_is_not_counted() {
    let repo = tempfile::tempdir().expect("repo");
    let sub = repo.path().join("src");
    std::fs::create_dir(&sub).expect("sub");
    let _live = stand(&sub, "claude");
    assert_eq!(live_sessions(repo.path(), NOBODY), 0);
    assert_eq!(live_sessions(&repo.path().join("gone"), NOBODY), 0);
}

#[test]
fn the_parent_is_read_past_a_command_name_with_spaces_and_parentheses() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("stat"), "42 (a b) c) S 77 1 1 0\n").expect("stat");
    assert_eq!(parent_of(dir.path()), Some(77));
}

#[test]
fn an_unreadable_proc_directory_is_no_live_session() {
    let repo = tempfile::tempdir().expect("repo");
    assert_eq!(scan(&repo.path().join("no-proc"), repo.path(), NOBODY), 0);
}
