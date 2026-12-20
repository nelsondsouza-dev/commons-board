//! Kernel confinement, a run-scoped home and a clean environment for a headless wake.
//!
//! Landlock restricts the child to the workspace and a fresh 0700 scratch `HOME`, with the system
//! runtime roots, the harness executable and the run's own token file read-only. The real
//! `~/.sage` and every other home secret is denied. A kernel without Landlock, or a policy that
//! does not enforce, fails closed: the wake is not started.
//!
//! The child environment is rebuilt from a small allowlist (`HOME`, `TMPDIR`, `PATH`, locale and
//! the harness profile), so provider keys, Commons tokens and launcher secrets never cross this
//! line. The confinement is applied on a fresh launcher thread, inherited across `execve(2)`, and
//! leaves the runner itself unrestricted.

#[cfg(target_os = "linux")]
use landlock::{
    path_beneath_rules, Access, AccessFs, BitFlags, CompatLevel, Compatible, Ruleset, RulesetAttr,
    RulesetCreated, RulesetCreatedAttr, RulesetStatus, Scope, ABI,
};
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;
use thiserror::Error;

// The MCP subprocess of a confined wake still has to present its identity, through the one token
// file the runner reads for it. The scratch `HOME` is where the harness believes `~` lives.
pub const SCRATCH_HOME_MODE: u32 = 0o700;

#[cfg(target_os = "linux")]
pub const REQUESTED_ABI: ABI = ABI::V5;

pub const SYSTEM_READ_ROOTS: [&str; 6] = ["/usr", "/bin", "/lib", "/lib64", "/etc", "/proc/self"];

pub const DEV_NULL: &str = "/dev/null";

pub const TOKEN_FILE_MODE: u32 = 0o600;

pub struct WakePaths {
    pub workspace: PathBuf,
    pub scratch_home: PathBuf,
    pub own_token: Option<PathBuf>,
    pub extra_read: Vec<PathBuf>,
}

impl WakePaths {
    pub fn new(workspace: PathBuf, scratch_home: PathBuf) -> Self {
        Self {
            workspace,
            scratch_home,
            own_token: None,
            extra_read: Vec::new(),
        }
    }
}

#[derive(Debug, Error)]
pub enum ConfineError {
    #[error("landlock unavailable: {0}")]
    Unavailable(String),
    #[error("landlock confinement failed: {0}")]
    Failed(String),
    #[error("the confined turn timed out")]
    TimedOut,
}

pub type ConfineResult<T> = Result<T, ConfineError>;

static SCAFFOLD: AtomicU64 = AtomicU64::new(0);

/// A run-scoped home directory, created mode 0700 and removed when the run ends.
#[derive(Debug)]
pub struct ScratchHome {
    path: PathBuf,
}

impl ScratchHome {
    /// Create a fresh private home below the system temporary directory.
    ///
    /// # Errors
    /// When the directory or its `tmp` child cannot be created.
    pub fn create() -> io::Result<Self> {
        Ok(Self {
            path: make_scratch_home()?,
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScratchHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A run-scoped home directory, created mode 0700.
pub fn make_scratch_home() -> io::Result<PathBuf> {
    for _ in 0..32u8 {
        let nonce = SCAFFOLD.fetch_add(1, Ordering::Relaxed);
        let name = format!(
            "commons-wake-home-{}-{nonce}-{}",
            std::process::id(),
            crate::token::random_u64()
        );
        let path = std::env::temp_dir().join(name);
        match std::fs::DirBuilder::new()
            .mode(SCRATCH_HOME_MODE)
            .create(&path)
        {
            Ok(()) => {
                let _ = std::fs::set_permissions(
                    &path,
                    std::fs::Permissions::from_mode(SCRATCH_HOME_MODE),
                );
                let tmp = path.join("tmp");
                std::fs::DirBuilder::new()
                    .mode(SCRATCH_HOME_MODE)
                    .create(&tmp)?;
                let _ = std::fs::set_permissions(
                    &tmp,
                    std::fs::Permissions::from_mode(SCRATCH_HOME_MODE),
                );
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create a unique wake home",
    ))
}

fn is_safe_path_dir(dir: &Path) -> bool {
    dir.is_absolute()
        && !dir.ends_with("mise/shims")
        && !dir.ends_with("agent-accounts/bin")
        && !dir
            .iter()
            .any(|c| c.to_string_lossy().eq_ignore_ascii_case(".sage"))
}

fn safe_path() -> std::ffi::OsString {
    let fallback = || std::ffi::OsString::from("/usr/local/bin:/usr/bin:/bin");
    let Some(raw) = std::env::var_os("PATH") else {
        return fallback();
    };
    let kept: Vec<PathBuf> = std::env::split_paths(&raw)
        .filter(|dir| is_safe_path_dir(dir))
        .collect();
    if kept.is_empty() {
        return fallback();
    }
    std::env::join_paths(kept).unwrap_or_else(|_| fallback())
}

/// The concrete executable a wake will run, for the Landlock read-and-execute rule. A bare name is
/// looked up on the same filtered `PATH` the child receives.
#[must_use]
pub fn resolve_program(program: &Path) -> Option<PathBuf> {
    let executable = |path: &Path| {
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.components().count() > 1 || program.is_absolute() {
        return executable(program)
            .then(|| std::fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf()));
    }
    let raw = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&raw).filter(|dir| is_safe_path_dir(dir)) {
        let candidate = dir.join(program);
        if executable(&candidate) {
            return Some(std::fs::canonicalize(&candidate).unwrap_or(candidate));
        }
    }
    None
}

/// The environment a confined wake child sees: a fresh home, a clean temporary directory, a
/// filtered path, locale, and nothing else. Provider keys, tokens and launcher secrets from the
/// parent are dropped by construction.
#[must_use]
pub fn child_env(
    scratch_home: &Path,
    config_dir: Option<&Path>,
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    let mut env: Vec<(std::ffi::OsString, std::ffi::OsString)> = vec![
        (
            std::ffi::OsString::from("HOME"),
            scratch_home.as_os_str().to_owned(),
        ),
        (
            std::ffi::OsString::from("TMPDIR"),
            scratch_home.join("tmp").into_os_string(),
        ),
        (std::ffi::OsString::from("PATH"), safe_path()),
    ];
    if let Some(dir) = config_dir {
        env.push((
            std::ffi::OsString::from("CLAUDE_CONFIG_DIR"),
            dir.as_os_str().to_owned(),
        ));
    }
    for name in ["LANG", "LC_ALL"] {
        if let Some(value) = std::env::var_os(name) {
            env.push((std::ffi::OsString::from(name), value));
        }
    }
    env
}

/// Replace the child's whole environment with [`child_env`].
pub fn apply_child_env(cmd: &mut Command, scratch_home: &Path, config_dir: Option<&Path>) {
    cmd.env_clear().envs(child_env(scratch_home, config_dir));
}

/// Copy only `.credentials.json` from a Claude profile directory into the scratch home, never
/// following symlinks and never copying gigabytes of session/job history into tmpfs.
pub fn copy_profile(src: &Path, dst: &Path) -> io::Result<()> {
    let creds = src.join(".credentials.json");
    let Ok(meta) = std::fs::symlink_metadata(&creds) else {
        return Ok(());
    };
    if !meta.is_file() {
        return Ok(());
    }
    std::fs::create_dir_all(dst)?;
    let _ = std::fs::set_permissions(dst, std::fs::Permissions::from_mode(SCRATCH_HOME_MODE));
    let target = dst.join(".credentials.json");
    std::fs::copy(&creds, &target)?;
    let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(TOKEN_FILE_MODE));
    Ok(())
}

fn unavailable(cause: String) -> ConfineError {
    ConfineError::Unavailable(cause)
}

fn failed(cause: String) -> ConfineError {
    ConfineError::Failed(cause)
}

/// Probe Landlock support without restricting the caller.
///
/// # Errors
/// [`ConfineError::Unavailable`] when the kernel has no Landlock or it is disabled.
#[cfg(target_os = "linux")]
pub fn probe_landlock() -> ConfineResult<()> {
    Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_all(ABI::V1))
        .and_then(Ruleset::create)
        .map_err(|err| unavailable(format!("landlock is not available on this kernel: {err}")))?;
    Ok(())
}

/// Fail-closed Landlock probe on non-Linux platforms.
///
/// # Errors
/// Always returns [`ConfineError::Unavailable`].
#[cfg(not(target_os = "linux"))]
pub fn probe_landlock() -> ConfineResult<()> {
    Err(unavailable(
        "landlock is only supported on Linux".to_owned(),
    ))
}

#[cfg(target_os = "linux")]
fn require_dir(path: &Path, name: &str) -> ConfineResult<()> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(failed(format!(
            "{name} {} is not a directory",
            path.display()
        ))),
        Err(err) => Err(failed(format!(
            "{name} {} is not accessible: {err}",
            path.display()
        ))),
    }
}

#[cfg(target_os = "linux")]
fn require_file(path: &Path, name: &str) -> ConfineResult<()> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => Ok(()),
        Ok(_) => Err(failed(format!("{name} {} is not a file", path.display()))),
        Err(err) => Err(failed(format!(
            "{name} {} is not accessible: {err}",
            path.display()
        ))),
    }
}

#[cfg(target_os = "linux")]
fn add_rules(
    created: RulesetCreated,
    paths: &[&Path],
    access: BitFlags<AccessFs>,
    what: &str,
) -> ConfineResult<RulesetCreated> {
    created
        .add_rules(path_beneath_rules(paths.iter().copied(), access))
        .map_err(|err| failed(format!("could not add landlock rules for {what}: {err}")))
}

/// Confine the calling thread: workspace and scratch home read-write, system roots read-only,
/// the harness executable and the run's own token file read-only, `/dev/null` read-write.
/// Everything else, in particular the real `~/.sage`, is denied.
///
/// # Errors
/// [`ConfineError`] when Landlock is unavailable, the policy is invalid, or the kernel does not
/// enforce the ruleset. The caller must not start the wake.
#[cfg(target_os = "linux")]
pub fn apply_landlock(paths: &WakePaths) -> ConfineResult<()> {
    probe_landlock()?;
    require_dir(&paths.workspace, "workspace")?;
    require_dir(&paths.scratch_home, "scratch home")?;
    if let Some(token) = &paths.own_token {
        require_file(token, "own token file")?;
    }
    for extra in &paths.extra_read {
        require_file(extra, "wake executable")?;
    }
    let all = AccessFs::from_all(REQUESTED_ABI);
    let read = AccessFs::from_read(REQUESTED_ABI);
    let ruleset = Ruleset::default()
        .handle_access(all)
        .map_err(|err| failed(format!("could not handle landlock access: {err}")))?;
    let ruleset = ruleset
        .scope(Scope::Signal)
        .map_err(|err| failed(format!("could not request the signal scope: {err}")))?;
    let mut created = ruleset
        .create()
        .map_err(|err| failed(format!("could not create the landlock ruleset: {err}")))?;
    created = add_rules(created, &[&paths.workspace], all, "the workspace")?;
    created = add_rules(created, &[&paths.scratch_home], all, "the scratch home")?;
    let roots: Vec<&Path> = SYSTEM_READ_ROOTS
        .iter()
        .chain(
            ["/run/systemd/resolve"]
                .iter()
                .filter(|p| Path::new(p).is_dir()),
        )
        .map(Path::new)
        .collect();
    created = add_rules(created, &roots, read, "the system roots")?;
    created = add_rules(created, &[Path::new(DEV_NULL)], all, "the null device")?;
    if let Some(token) = &paths.own_token {
        created = add_rules(created, &[token.as_path()], read, "the own token file")?;
    }
    let extras: Vec<&Path> = paths.extra_read.iter().map(PathBuf::as_path).collect();
    created = add_rules(created, &extras, read, "the wake executables")?;
    let status = created
        .no_new_privs(true)
        .restrict_self()
        .map_err(|err| failed(format!("restrict_self failed: {err}")))?;
    if status.ruleset == RulesetStatus::NotEnforced {
        return Err(unavailable(format!(
            "the kernel did not enforce the ruleset (ruleset: {:?}, landlock: {:?})",
            status.ruleset, status.landlock
        )));
    }
    Ok(())
}

/// Fail-closed Landlock confinement stub on non-Linux platforms.
///
/// # Errors
/// Always returns [`ConfineError::Unavailable`].
#[cfg(not(target_os = "linux"))]
pub fn apply_landlock(_paths: &WakePaths) -> ConfineResult<()> {
    Err(unavailable(
        "landlock is only supported on Linux".to_owned(),
    ))
}

/// Spawn `cmd` from a freshly confined launcher thread.
///
/// # Errors
/// [`ConfineError`] when the launcher cannot be started or the policy refuses the spawn.
pub fn spawn_confined(mut cmd: Command, paths: WakePaths) -> ConfineResult<std::process::Child> {
    if cmd.get_current_dir().is_none() {
        cmd.current_dir(&paths.workspace);
    }
    cmd.stdin(Stdio::null()).process_group(0);
    let (sender, receiver) = mpsc::sync_channel(1);
    let launcher = std::thread::Builder::new()
        .name("commons-wake-landlock".to_owned())
        .spawn(move || {
            let spawned = apply_landlock(&paths)
                .map_err(|e| e.to_string())
                .and_then(|()| {
                    cmd.spawn()
                        .map_err(|e| format!("cannot start the wake harness: {e}"))
                });
            let _ = sender.send(spawned.map_err(failed));
        })
        .map_err(|e| failed(format!("could not start the landlock launcher: {e}")))?;
    let child = receiver
        .recv()
        .map_err(|_| failed("the landlock launcher vanished".to_owned()))?;
    let _ = launcher.join();
    child
}

/// A finished confined turn: exit status and both captured streams.
#[derive(Debug)]
pub struct TurnOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Spawn `cmd` confined and wait for it, bounded by `bound`.
///
/// # Errors
/// [`ConfineError`] when confinement, the spawn, the wait, or the bound fails. A child that
/// cannot be confined is never started.
pub async fn run_bounded(
    cmd: Command,
    paths: WakePaths,
    bound: Duration,
) -> ConfineResult<TurnOutput> {
    let child = tokio::task::spawn_blocking(move || spawn_confined(cmd, paths))
        .await
        .map_err(|_| failed("the confined launcher task vanished".to_owned()))??;
    wait_bounded(child, bound).await
}

async fn wait_bounded(child: std::process::Child, bound: Duration) -> ConfineResult<TurnOutput> {
    let pid = child.id();
    let timed_out = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = std::sync::Arc::clone(&timed_out);
    let (done_tx, done_rx) = mpsc::channel();
    let watchdog = std::thread::Builder::new()
        .name("commons-wake-watchdog".to_owned())
        .spawn(move || {
            if done_rx.recv_timeout(bound).is_err() {
                flag.store(true, Ordering::SeqCst);
                kill_group(pid);
            }
        })
        .map_err(|e| failed(format!("could not start the wake watchdog: {e}")))?;
    let output = tokio::task::spawn_blocking(move || {
        let out = child.wait_with_output();
        let _ = done_tx.send(());
        out
    })
    .await
    .map_err(|_| failed("the wake wait task vanished".to_owned()))?
    .map_err(|e| failed(format!("waiting for the wake harness failed: {e}")))?;
    let _ = watchdog.join();
    if timed_out.load(Ordering::SeqCst) {
        return Err(ConfineError::TimedOut);
    }
    Ok(TurnOutput {
        status: output.status,
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

fn kill_group(pid: u32) {
    let _ = Command::new("/bin/kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = Command::new("/bin/kill")
        .args(["-KILL", "--", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod path_filter_tests {
    use super::is_safe_path_dir;
    use std::path::Path;

    #[test]
    fn safe_path_dir_rejects_relative_shims_agent_accounts_and_sage_dirs() {
        assert!(is_safe_path_dir(Path::new("/usr/bin")));
        assert!(!is_safe_path_dir(Path::new("relative/bin")));
        assert!(!is_safe_path_dir(Path::new(
            "/home/u/.local/share/mise/shims"
        )));
        assert!(!is_safe_path_dir(Path::new(
            "/home/u/.local/state/omarchy/agent-accounts/bin"
        )));
        assert!(!is_safe_path_dir(Path::new("/home/u/.sage/bin")));
    }
}
