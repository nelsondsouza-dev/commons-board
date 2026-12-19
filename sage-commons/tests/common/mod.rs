//! Starting `commons serve` on port 0 and learning the port it bound.
//!
//! The service prints `commons listening on <addr>` after it binds (ADR-0050, decision 2), so no
//! test picks a port before the service owns it.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::Duration;

const MARK: &str = "commons listening on ";
const BOUND: Duration = Duration::from_secs(60);

enum Event {
    Port(u16),
    Exited(String),
}

/// The port named by a `commons listening on 127.0.0.1:<port>` line.
fn port_of(line: &str) -> Option<u16> {
    line.strip_prefix(MARK)?
        .trim()
        .rsplit(':')
        .next()?
        .parse()
        .ok()
}

/// Build a `commons` subprocess command with ambient token and agent-harness variables removed
/// so integration tests run hermetically even when `cargo test` is started from an agent session.
#[allow(dead_code)]
pub fn commons_cmd(bin: &str) -> Command {
    let mut cmd = Command::new(bin);
    for var in [
        "COMMONS_TOKEN",
        "COMMONS_HOME",
        "COMMONS_PINNED_HANDLE",
        "COMMONS_ALLOW_OWNER_CLI",
        "CLAUDECODE",
        "CLAUDE_CODE_ENTRYPOINT",
        "CODEX_CI",
        "CODEX_SANDBOX",
        "ANTIGRAVITY_AGENT",
        "OPENCODE",
    ] {
        cmd.env_remove(var);
    }
    cmd
}

/// Spawns `cmd` (a `commons serve --addr 127.0.0.1:0 ...`) with stderr piped and returns the child
/// and the port it bound. Waits for the listening line, the child exiting (its stderr is in the
/// panic message) or 60 s. A thread keeps draining stderr afterwards so the service never blocks
/// on a full pipe.
pub fn spawn_serve(cmd: &mut Command) -> (Child, u16) {
    let mut child = cmd
        .stderr(Stdio::piped())
        .spawn()
        .expect("start commons serve");
    let stderr = child.stderr.take().expect("stderr");
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut seen = String::new();
        let mut told = false;
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if told {
                continue;
            }
            if let Some(port) = port_of(&line) {
                told = true;
                let _ = tx.send(Event::Port(port));
            } else {
                seen.push_str(&line);
                seen.push('\n');
            }
        }
        if !told {
            let _ = tx.send(Event::Exited(seen));
        }
    });
    match rx.recv_timeout(BOUND) {
        Ok(Event::Port(port)) => (child, port),
        Ok(Event::Exited(seen)) => {
            let status = child.wait().expect("wait");
            panic!("commons serve exited ({status}) before it listened. stderr:\n{seen}");
        }
        Err(RecvTimeoutError::Timeout) => {
            let _ = child.kill();
            let _ = child.wait();
            panic!("commons serve printed no `{MARK}<addr>` line within {BOUND:?}");
        }
        Err(RecvTimeoutError::Disconnected) => unreachable!("the reader always sends"),
    }
}

#[cfg(test)]
mod tests {
    use super::port_of;

    #[test]
    fn the_port_is_read_from_the_listening_line() {
        assert_eq!(port_of("commons listening on 127.0.0.1:41234"), Some(41234));
        assert_eq!(port_of("INFO commons listening on 127.0.0.1:41234"), None);
        assert_eq!(port_of("commons listening on 127.0.0.1:"), None);
    }
}
