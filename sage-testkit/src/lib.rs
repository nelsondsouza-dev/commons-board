//! Helpers shared by the tests of several crates. Only `[dev-dependencies]` name this crate.

pub mod bus;

use std::io;
use std::path::Path;
use std::process::Command;

/// Writes an executable script that a test then runs.
///
/// A file cannot be executed while any process holds it open for writing (`ETXTBSY`). Another
/// test thread that forks while this one has the file open gives its child a copy of the write
/// descriptor, and the child keeps it until its own `exec` closes it, so under load the exec of the
/// script races that child. A separate `sh` process writes the file here: its descriptor is in
/// no process this one can fork, and it has exited before this returns. The body travels as an
/// argument, so a script is limited to the kernel's single-argument size (128 KiB), far above
/// any test script.
///
/// # Errors
///
/// Fails when `sh` cannot start or cannot write the file (a missing parent directory, say).
pub fn write_executable(path: &Path, body: &str) -> io::Result<()> {
    let status = Command::new("sh")
        .args([
            "-c",
            r#"printf '%s' "$2" > "$1" && chmod 755 -- "$1""#,
            "sh",
        ])
        .arg(path)
        .arg(body)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "writing {} failed: sh {status}",
            path.display()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;

    const SCRIPT: &str = "#!/bin/sh\nexit 0\n";

    /// A scratch directory under `~/.cache`, never `/tmp` (a RAM disk here).
    fn scratch() -> tempfile::TempDir {
        let home = std::env::var_os("HOME").expect("HOME is set for tests");
        let root = Path::new(&home).join(".cache/sage-testkit-tests");
        std::fs::create_dir_all(&root).expect("create scratch root");
        tempfile::tempdir_in(root).expect("create scratch dir")
    }

    /// The state a fork on another thread leaves behind: a child that holds a copy of the
    /// script's write descriptor until it execs. Here the child is given it on purpose.
    #[test]
    fn a_script_a_child_still_holds_open_for_writing_cannot_be_executed() {
        let dir = scratch();
        let script = dir.path().join("busy");
        let mut open = std::fs::File::create(&script).expect("create");
        open.write_all(SCRIPT.as_bytes()).expect("write");
        let mut holder = Command::new("sleep")
            .arg("5")
            .stdout(Stdio::from(open.try_clone().expect("dup")))
            .spawn()
            .expect("sleep runs");
        drop(open);
        // standard-exception: this test needs the busy state write_executable prevents; remove when ETXTBSY cannot be reproduced another way
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let err = Command::new(&script).status().expect_err("script is busy");
        holder.kill().expect("stop the holder");
        holder.wait().expect("reap the holder");
        assert_eq!(err.raw_os_error(), Some(26), "{err}");
    }

    #[test]
    fn a_written_executable_runs_and_keeps_its_content_and_mode() {
        let dir = scratch();
        let script = dir.path().join("ok");
        write_executable(&script, SCRIPT).expect("write");
        assert!(Command::new(&script).status().expect("exec").success());
        assert_eq!(std::fs::read_to_string(&script).expect("read"), SCRIPT);
        let mode = std::fs::metadata(&script)
            .expect("stat")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    #[test]
    fn a_body_with_quotes_backslashes_and_no_final_newline_is_written_byte_for_byte() {
        let dir = scratch();
        let script = dir.path().join("tricky");
        let body = "#!/bin/sh\necho 'a' \"b\" \\n $HOME %s `x` $(y)\n\n# end";
        write_executable(&script, body).expect("write");
        assert_eq!(std::fs::read_to_string(&script).expect("read"), body);
    }

    #[test]
    fn a_path_with_spaces_quotes_and_shell_syntax_is_written_exactly_and_nothing_runs() {
        let dir = scratch();
        let name = "a b;touch pwned\"'$(touch pwned2)`touch pwned3`-x";
        let script = dir.path().join(name);
        write_executable(&script, SCRIPT).expect("write");
        let mut names: Vec<_> = std::fs::read_dir(dir.path())
            .expect("list")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        names.sort();
        assert_eq!(names, [std::ffi::OsString::from(name)]);
        assert!(Command::new(&script).status().expect("exec").success());
    }

    #[test]
    fn writing_into_a_missing_directory_is_an_error_naming_the_path() {
        let dir = scratch();
        let script = dir.path().join("missing").join("script");
        let err = write_executable(&script, SCRIPT).expect_err("no such directory");
        assert!(err.to_string().contains("missing"), "{err}");
        assert!(!script.exists());
    }

    /// Sets the flag when dropped, so the forking threads stop when the test body panics too:
    /// without it a failed assertion leaves them looping and the scope never ends.
    struct StopOnDrop<'a>(&'a std::sync::atomic::AtomicBool);

    impl Drop for StopOnDrop<'_> {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Eight threads fork all the time while this one writes and runs 400 scripts. Written in
    /// place, about one in seven of those runs failed with `ETXTBSY`.
    #[test]
    fn a_script_runs_every_time_while_other_threads_keep_forking() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = scratch();
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    while !stop.load(Ordering::Relaxed) {
                        Command::new("true").status().expect("forked child runs");
                    }
                });
            }
            let _stop = StopOnDrop(&stop);
            for i in 0..400 {
                let script = dir.path().join(format!("s{i}"));
                write_executable(&script, SCRIPT).expect("write");
                let status = Command::new(&script).status();
                assert!(status.expect("exec").success(), "script {i}");
            }
        });
    }
}
