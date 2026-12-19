//! Is a live harness session of an identity running (ADR-0055 section 5, signal 1)? A live Claude
//! Code session is a `claude` process whose working directory is the identity's wake repository.
//! The scan reads `/proc` as the same user, so it needs no privilege and sees only that user's
//! processes. The wake runner's own children are not sessions and are left out.
//!
//! Threat model: a process of the same user that fakes a `claude` in the repository suppresses that
//! identity's wakes. A local user with the same uid can already read the identity's token and post
//! as it, so this adds no reach and is out of scope.

use std::path::Path;

/// The `/proc` entries of `claude` processes that run in `repo`, other than children of
/// `runner_pid`. The count is what the tick reports when it holds a wake back.
#[must_use]
pub fn live_sessions(repo: &Path, runner_pid: u32) -> usize {
    scan(Path::new("/proc"), repo, runner_pid)
}

fn scan(proc: &Path, repo: &Path, runner_pid: u32) -> usize {
    let Ok(want) = repo.canonicalize() else {
        return 0;
    };
    let Ok(entries) = std::fs::read_dir(proc) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
        })
        .filter(|e| {
            let dir = e.path();
            is_claude(&dir)
                && parent_of(&dir) != Some(runner_pid)
                && std::fs::read_link(dir.join("cwd"))
                    .ok()
                    .and_then(|cwd| cwd.canonicalize().ok())
                    .is_some_and(|cwd| cwd == want)
        })
        .count()
}

/// `argv[0]` of the process names `claude`.
fn is_claude(dir: &Path) -> bool {
    std::fs::read(dir.join("cmdline"))
        .ok()
        .and_then(|raw| {
            raw.split(|b| *b == 0).next().map(|arg0| {
                Path::new(&*String::from_utf8_lossy(arg0))
                    .file_name()
                    .map(|n| n == "claude")
            })
        })
        .flatten()
        .unwrap_or(false)
}

/// The parent pid, from `/proc/<pid>/stat`: the field after the command, which is in parentheses
/// and may itself contain spaces and parentheses, so the last `)` ends it.
fn parent_of(dir: &Path) -> Option<u32> {
    let stat = std::fs::read_to_string(dir.join("stat")).ok()?;
    let after = &stat[stat.rfind(')')? + 1..];
    after.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(test)]
#[path = "wake_live_tests.rs"]
mod tests;
