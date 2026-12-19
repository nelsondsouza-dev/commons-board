//! Access requests: how an agent in a repository that has not joined the board asks to join
//! (`commons request-access`), before it has an identity and so before it can call the board.
//! One file per repository in `<data dir>/requests/` (mode 0600, in a 0700 directory), written
//! under one lock so the chief, the owner and the agent never overwrite each other.
//!
//! Trust (ADR-0045 increment 4, threat T7): anything that can write this directory runs as Nelson's
//! user and can already read every token file in `<data dir>/tokens/`, so a request file gives it
//! nothing it lacks. What the file can do is bounded instead: one pending request per repository
//! (a repeat updates it), a ceiling on pending requests, a size limit on `why`, and no decision is
//! taken from the file's content beyond what the chief's rules read from the repository itself.
//! The lifecycle is [`crate::request`]'s, the same machine as a request on the board.

use crate::ids::{Millis, Slug};
use crate::limits::{PENDING_ACCESS_REQUESTS, REQUEST_REASON_BYTES};
use crate::request::{self, RequestError, RequestEvent, RequestState};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

/// The largest request file read back: a request is a few hundred bytes.
const FILE_MAX_BYTES: u64 = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessRequest {
    /// `ar-` and twelve hex digits of the SHA-256 of the repository's canonical path.
    pub id: String,
    pub project: Slug,
    pub repo: PathBuf,
    pub why: String,
    pub created_at: Millis,
    pub updated_at: Millis,
    pub state: RequestState,
    /// What onboarding reported once it ran: the manager, the channel. Present only when approved
    /// and done; an approved request without it is finished again by the next tick.
    #[serde(default)]
    pub onboarded: Option<serde_json::Value>,
}

/// Whether `submit` made a new request or updated the pending one for the repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submitted {
    Created,
    Updated,
}

/// Every refusal names its cause and its fix (CODE_STANDARD 3).
#[derive(Debug, thiserror::Error)]
pub enum AccessError {
    #[error("{0}")]
    Refused(String),
    #[error("{what}: {why}. Fix: make sure {dir} is yours and writable, then run the same command again")]
    Io {
        what: String,
        why: String,
        dir: String,
    },
    #[error("{0}")]
    Machine(String),
}

fn refuse(cause: impl Into<String>, fix: &str) -> AccessError {
    AccessError::Refused(format!("{} Fix: {fix}", cause.into()))
}

/// The directory of requests under a data dir.
#[must_use]
pub fn dir_of(data_dir: &Path) -> PathBuf {
    data_dir.join("requests")
}

/// The id of the request for a repository: stable, so a repeat finds its file.
#[must_use]
pub fn id_of(repo: &Path) -> String {
    let digest = Sha256::digest(repo.as_os_str().as_encoded_bytes());
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("ar-{hex}")
}

fn valid_id(id: &str) -> bool {
    id.len() == 15
        && id.starts_with("ar-")
        && id[3..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn io_err(dir: &Path, what: &str, e: &std::io::Error) -> AccessError {
    AccessError::Io {
        what: what.to_owned(),
        why: e.to_string(),
        dir: dir.display().to_string(),
    }
}

fn ensure_dir(dir: &Path) -> Result<(), AccessError> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| io_err(dir, "cannot create the requests directory", &e))
}

/// Run `f` holding the directory's lock, so read-modify-write of a request is one step.
fn locked<T>(dir: &Path, f: impl FnOnce() -> Result<T, AccessError>) -> Result<T, AccessError> {
    ensure_dir(dir)?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(dir.join(".lock"))
        .map_err(|e| io_err(dir, "cannot open the lock", &e))?;
    lock.lock()
        .map_err(|e| io_err(dir, "cannot take the lock", &e))?;
    let out = f();
    let _ = lock.unlock();
    out
}

fn path_of(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

fn read_file(path: &Path) -> Option<AccessRequest> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() > FILE_MAX_BYTES {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn write_file(dir: &Path, req: &AccessRequest) -> Result<(), AccessError> {
    let text = serde_json::to_string_pretty(req)
        .map_err(|e| AccessError::Machine(format!("cannot encode the request: {e}")))?;
    let tmp = dir.join(format!(".{}.tmp", req.id));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| io_err(dir, "cannot write the request", &e))?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| io_err(dir, "cannot write the request", &e))?;
    std::fs::rename(&tmp, path_of(dir, &req.id))
        .map_err(|e| io_err(dir, "cannot write the request", &e))
}

fn all(dir: &Path) -> Vec<AccessRequest> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<AccessRequest> = entries
        .filter_map(Result::ok)
        .filter(|e| {
            let name = e.file_name();
            name.to_str()
                .and_then(|n| n.strip_suffix(".json"))
                .is_some_and(valid_id)
        })
        .filter_map(|e| read_file(&e.path()))
        .collect();
    found.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
    found
}

/// Every request, oldest first. A file that does not parse or is over [`FILE_MAX_BYTES`] is
/// ignored, not trusted.
#[must_use]
pub fn list(dir: &Path) -> Vec<AccessRequest> {
    all(dir)
}

/// One request by id.
#[must_use]
pub fn get(dir: &Path, id: &str) -> Option<AccessRequest> {
    valid_id(id).then(|| read_file(&path_of(dir, id))).flatten()
}

fn check_submit(repo: &Path, why: &str) -> Result<PathBuf, AccessError> {
    if why.trim().is_empty() {
        return Err(refuse(
            "`--why` is empty.",
            "say what the project needs the board for, in a sentence",
        ));
    }
    if why.len() > REQUEST_REASON_BYTES {
        return Err(refuse(
            format!(
                "`--why` is {} bytes; the most is {REQUEST_REASON_BYTES}.",
                why.len()
            ),
            "shorten it to a sentence or two",
        ));
    }
    let canonical = std::fs::canonicalize(repo).map_err(|e| {
        refuse(
            format!("{} cannot be used as a repository: {e}.", repo.display()),
            "pass the repository's root: --repo <path>",
        )
    })?;
    if !canonical.is_dir() || !canonical.join(".git").exists() {
        return Err(refuse(
            format!(
                "{} is not a git repository (no .git in it).",
                canonical.display()
            ),
            "pass the root of a git checkout: --repo <path>, or run `git init` there first",
        ));
    }
    Ok(canonical)
}

fn upsert_request(
    dir: &Path,
    id: &str,
    canonical: &Path,
    project: &Slug,
    why: &str,
    now: Millis,
) -> Result<(AccessRequest, Submitted), AccessError> {
    let existing = get(dir, id);
    let pending_elsewhere = all(dir)
        .iter()
        .filter(|r| r.id != id && r.state.is_pending())
        .count();
    let (req, how) = match existing {
        Some(r) if matches!(r.state, RequestState::Approved { .. }) => {
            return Err(refuse(
                format!(
                    "{} was approved already as project `{}`.",
                    canonical.display(),
                    r.project
                ),
                "run `commons doctor` there: it shows your identity and what to run next",
            ))
        }
        Some(mut r) if r.state.is_pending() => {
            let project_changed = r.project != *project;
            r.project = project.clone();
            r.why = why.to_owned();
            r.updated_at = now;
            if project_changed {
                r.state = RequestState::Pending { escalated: false };
            }
            (r, Submitted::Updated)
        }
        _ => {
            if pending_elsewhere >= PENDING_ACCESS_REQUESTS {
                return Err(refuse(
                    format!("{pending_elsewhere} access requests are waiting already, the most there may be."),
                    "ask Nelson to clear them: commons reject <request> --reason <why>",
                ));
            }
            let fresh = AccessRequest {
                id: id.to_owned(),
                project: project.clone(),
                repo: canonical.to_path_buf(),
                why: why.to_owned(),
                created_at: now,
                updated_at: now,
                state: RequestState::Pending { escalated: false },
                onboarded: None,
            };
            (fresh, Submitted::Created)
        }
    };
    write_file(dir, &req)?;
    Ok((req, how))
}

/// File a request for `repo` to join as `project`, or update the pending one for the same
/// repository.
///
/// # Errors
/// [`AccessError`]: an unusable repository or reason, an approved request already there, the
/// ceiling of pending requests, or an I/O failure.
pub fn submit(
    dir: &Path,
    project: &Slug,
    repo: &Path,
    why: &str,
    now: Millis,
) -> Result<(AccessRequest, Submitted), AccessError> {
    let canonical = check_submit(repo, why)?;
    let id = id_of(&canonical);
    locked(dir, || {
        upsert_request(dir, &id, &canonical, project, why, now)
    })
}

/// Run an event through the machine and store the result, in one locked step: the file is read
/// again under the lock, so two deciders cannot both win.
///
/// # Errors
/// [`AccessError::Machine`] naming the state when the event has no edge from it.
pub fn decide(dir: &Path, id: &str, event: &RequestEvent) -> Result<AccessRequest, AccessError> {
    locked(dir, || {
        let mut req = get(dir, id).ok_or_else(|| {
            refuse(
                format!("no access request `{id}`."),
                "list them: commons doctor --requests",
            )
        })?;
        req.state = request::next(&req.state, event).map_err(|e| {
            AccessError::Machine(match e {
                RequestError::NotPending { state } => {
                    format!("request {id} is already {state}; a decided request does not change. Fix: nothing to do")
                }
                RequestError::AlreadyEscalated => {
                    format!("request {id} is already with Nelson. Fix: wait for him: commons approve {id}")
                }
                RequestError::EscalatedNeedsOwner => {
                    format!("request {id} was sent to Nelson, so the chief may not decide it. Fix: commons approve {id}, or commons reject {id} --reason <why>")
                }
                RequestError::NotADecider { kind } => {
                    format!("a {kind} may not decide a request. Fix: only the owner and the chief do")
                }
            })
        })?;
        req.updated_at = match event {
            RequestEvent::Approve { at, .. }
            | RequestEvent::Reject { at, .. }
            | RequestEvent::Expire { at, .. } => *at,
            RequestEvent::Escalate => req.updated_at,
        };
        write_file(dir, &req)?;
        Ok(req)
    })
}

/// Record that onboarding ran for an approved request.
///
/// # Errors
/// [`AccessError`] for an unknown request or an I/O failure.
pub fn record_onboarded(
    dir: &Path,
    id: &str,
    report: &serde_json::Value,
) -> Result<(), AccessError> {
    locked(dir, || {
        let mut req = get(dir, id)
            .ok_or_else(|| refuse(format!("no access request `{id}`."), "run `commons doctor`"))?;
        req.onboarded = Some(report.clone());
        write_file(dir, &req)
    })
}

#[cfg(test)]
#[path = "access_request_tests.rs"]
mod tests;
