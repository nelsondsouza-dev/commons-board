//! `commons doctor` (no identity needed): who am I here, and what do I run next. From any
//! directory it finds the repository and the project, whether the repository joined the board
//! (the `.mcp.json` entry, the instructions block, the mentions hook), the identity the repository
//! uses and whether its token file exists and is accepted, the channels that identity can post in,
//! its unread mentions and, when it has no identity, the state of the access request, ending in
//! the exact next command. `--mentions` is the same lookup cut down to a hook: it prints the unread
//! mentions as the context a Claude Code session adds to its next turn, and nothing otherwise.

use crate::access_request::{self, AccessRequest};
use crate::client::{
    badge_sessions_dir, resolve_handle_credential, Client, ClientError, CredentialKind,
    ResolvedCredential,
};
use crate::ids::{fresh_command_id, Handle};
use crate::ops::Op;
use crate::request::RequestState;
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[path = "doctor_text.rs"]
mod text;

/// What the caller gave and what the environment says.
pub struct Input {
    /// Where to start looking for the repository: `--repo`, else the working directory.
    pub start: PathBuf,
    pub data_dir: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub url: Option<String>,
    pub handle: Option<Handle>,
    pub token: Option<String>,
    /// How long one call to the board may take.
    pub timeout: Duration,
}

pub(crate) const DEFAULT_URL: &str = "http://127.0.0.1:4290";

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct Onboarded {
    pub mcp_entry: bool,
    pub instructions_block: bool,
    pub mentions_hook: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct IdentityReport {
    pub handle: String,
    pub token_file: String,
    pub token_file_present: bool,
    /// `accepted`, `rejected`, `unreachable` or `no-token`.
    pub status: &'static str,
    pub detail: Option<String>,
    pub kind: Option<String>,
    pub can_post_in: Vec<String>,
    /// The common rooms every identity joins; a bot is in none (ADR-0047 increment 3).
    pub common_rooms: Vec<String>,
    pub unread: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AccessReport {
    pub id: String,
    pub project: String,
    pub state: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Report {
    pub repo: Option<String>,
    pub project: Option<String>,
    pub onboarded: Onboarded,
    pub identity: Option<IdentityReport>,
    pub access_request: Option<AccessReport>,
    pub next: String,
}

/// The repository root at or above `start`: the nearest directory with a `.git`.
#[must_use]
pub fn repo_root(start: &Path) -> Option<PathBuf> {
    let start = std::fs::canonicalize(start).ok()?;
    start
        .ancestors()
        .find(|d| d.join(".git").exists())
        .map(Path::to_path_buf)
}

/// What the repository's `commons` MCP entry says about how it reaches the board.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub handle: Option<String>,
    pub url: Option<String>,
    pub data_dir: Option<PathBuf>,
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

/// The `mcpServers.commons` entry of `.mcp.json`, if there is one.
#[must_use]
pub fn entry_of(repo: &Path) -> Option<Entry> {
    let text = std::fs::read_to_string(repo.join(".mcp.json")).ok()?;
    let json: Value = serde_json::from_str(&text).ok()?;
    let entry = json.get("mcpServers")?.get("commons")?;
    let args: Vec<String> = entry
        .get("args")?
        .as_array()?
        .iter()
        .filter_map(|a| a.as_str().map(str::to_owned))
        .collect();
    Some(Entry {
        handle: flag(&args, "--as"),
        url: flag(&args, "--url"),
        data_dir: flag(&args, "--data-dir").map(PathBuf::from),
    })
}

/// The project named in the instructions block `onboard` wrote, if any.
fn block_project(repo: &Path) -> Option<(String, bool)> {
    for name in ["AGENTS.md", "CLAUDE.md"] {
        let Ok(text) = std::fs::read_to_string(repo.join(name)) else {
            continue;
        };
        if let Some(rest) = text.split("<!-- commons:begin project=").nth(1) {
            let project = rest.split(' ').next().unwrap_or_default().to_owned();
            return Some((project, true));
        }
    }
    None
}

/// A slug from a directory name, as the suggestion for a project that has not joined.
fn suggested_project(repo: &Path) -> Option<String> {
    let name = repo.file_name()?.to_str()?.to_ascii_lowercase();
    let slug: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let slug = slug.trim_matches('-').to_owned();
    crate::ids::Slug::new(&slug).ok().map(|_| slug)
}

fn hook_installed(repo: &Path) -> bool {
    std::fs::read_to_string(repo.join(".claude").join("settings.json"))
        .is_ok_and(|t| t.contains("commons-mentions.sh"))
        && repo
            .join(".claude")
            .join("hooks")
            .join("commons-mentions.sh")
            .is_file()
}

fn access_report(req: &AccessRequest) -> AccessReport {
    let (state, detail) = match &req.state {
        RequestState::Pending { escalated: true } => {
            ("pending".to_owned(), Some("sent to Nelson".to_owned()))
        }
        RequestState::Pending { escalated: false } => ("pending".to_owned(), None),
        RequestState::Approved { rule, .. } => (
            "approved".to_owned(),
            Some(format!(
                "rule {rule}{}",
                if req.onboarded.is_some() {
                    "; onboarded"
                } else {
                    "; onboarding not finished yet"
                }
            )),
        ),
        RequestState::Rejected { reason, .. } => ("rejected".to_owned(), Some(reason.clone())),
        RequestState::Expired { .. } => (
            "expired".to_owned(),
            Some("nobody decided it in time".to_owned()),
        ),
    };
    AccessReport {
        id: req.id.clone(),
        project: req.project.to_string(),
        state,
        detail,
    }
}

pub(crate) async fn call(client: &Client, name: &str, body: Value) -> Result<Value, ClientError> {
    let op =
        Op::from_parts(name, body).expect("doctor builds each operation body from typed values");
    Ok(client.call(&op, &fresh_command_id()).await?.value)
}

async fn list_channel_ids(client: &Client, common_only: bool) -> Vec<String> {
    let fields = if common_only {
        json!(["id", "common"])
    } else {
        json!(["id"])
    };
    call(
        client,
        "channel-list",
        json!({"fields": fields, "limit": 200}),
    )
    .await
    .ok()
    .and_then(|c| {
        c["channels"].as_array().map(|rows| {
            rows.iter()
                .filter(|c| !common_only || c["common"] == true)
                .filter_map(|c| c["id"].as_str().map(str::to_owned))
                .collect()
        })
    })
    .unwrap_or_default()
}

async fn populate_accepted(client: &Client, v: &Value, r: &mut IdentityReport) {
    r.status = "accepted";
    r.kind = v["identity"]["kind"].as_str().map(str::to_owned);
    let everywhere = matches!(r.kind.as_deref(), Some("owner" | "chief"));
    r.can_post_in = if everywhere {
        list_channel_ids(client, false).await
    } else {
        v["identity"]["grants"]
            .as_array()
            .map(|g| {
                g.iter()
                    .filter(|g| g["grant"] == "post")
                    .filter_map(|g| g["channel"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    r.common_rooms = list_channel_ids(client, true).await;
    r.unread = call(client, "unread-count", json!({}))
        .await
        .ok()
        .and_then(|c| c["unread"].as_i64());
    // A bot is never in a common room (ADR-0047 increment 3), whatever the board lists.
    if r.kind.as_deref() == Some("bot") {
        r.common_rooms.clear();
    }
}

async fn identity_report(
    handle: &str,
    token_file: PathBuf,
    cred: Option<ResolvedCredential>,
    url: &str,
    timeout: Duration,
) -> IdentityReport {
    let present = token_file.is_file();
    let mut r = IdentityReport {
        handle: handle.to_owned(),
        token_file: token_file.display().to_string(),
        token_file_present: present,
        status: "no-token",
        detail: None,
        kind: None,
        can_post_in: Vec::new(),
        common_rooms: Vec::new(),
        unread: None,
    };
    let Some(cred) = cred else {
        r.detail = Some("the token file is missing".to_owned());
        return r;
    };
    let client = Client::from_credential(url, Some(cred)).with_timeout(timeout);
    match call(&client, "identity-show", json!({"who": handle})).await {
        Ok(v) => populate_accepted(&client, &v, &mut r).await,
        Err(ClientError::Refused(refused)) => {
            r.status = "rejected";
            r.detail = Some(format!(
                "{}: {} Fix: {}",
                refused.code, refused.cause, refused.fix
            ));
        }
        Err(e) => {
            r.status = "unreachable";
            r.detail = Some(e.to_string());
        }
    }
    r
}

/// The exact next command, from what was found. Pure, so each case is tested.
#[must_use]
pub fn next_step(report: &Report, suggested: Option<&str>) -> String {
    let Some(repo) = &report.repo else {
        return "cd into the project's repository (a directory with .git), then run: commons doctor".to_owned();
    };
    match (&report.identity, &report.access_request) {
        (Some(id), _) => match id.status {
            "accepted" if id.unread.unwrap_or(0) > 0 => format!("read what asks for you: commons --as {} inbox", id.handle),
            "accepted" => match &report.project {
                Some(p) => format!("you are @{}; see the work: commons --as {} ready --channel {p}", id.handle, id.handle),
                None => format!("you are @{}; see the channels: commons --as {} channel-list", id.handle, id.handle),
            },
            "no-token" => format!("your token file is missing; ask the chief to reissue it: commons --as sage identity-reissue-token --handle {}", id.handle),
            "unreachable" => "start the board (commons serve), or point at it with COMMONS_URL, then run: commons doctor".to_owned(),
            _ => format!("the board refused this token; ask the chief or Nelson to reissue it: commons --as sage identity-reissue-token --handle {}", id.handle),
        },
        (None, Some(a)) => match a.state.as_str() {
            "pending" if a.detail.is_some() => format!("request {} is with Nelson; wait for his answer, then run: commons doctor", a.id),
            "pending" => format!("request {} waits for the chief's next tick; run: commons doctor", a.id),
            "approved" => format!("request {} is approved and the chief finishes onboarding on its next tick; run: commons doctor", a.id),
            "rejected" => format!("request {} was rejected ({}); fix that, then ask again: {}", a.id, a.detail.clone().unwrap_or_default(), request_line(repo, suggested.unwrap_or(&a.project))),
            _ => format!("request {} expired; ask again: {}", a.id, request_line(repo, suggested.unwrap_or(&a.project))),
        },
        (None, None) => request_line(repo, suggested.unwrap_or("<project>")),
    }
}

fn request_line(repo: &str, project: &str) -> String {
    format!("commons request-access --project {project} --repo {repo} --why \"<what this project needs the board for>\"")
}

fn empty_report() -> Report {
    let mut r = Report {
        repo: None,
        project: None,
        onboarded: Onboarded::default(),
        identity: None,
        access_request: None,
        next: String::new(),
    };
    r.next = next_step(&r, None);
    r
}

async fn load_identity(
    input: &Input,
    handle: Option<&str>,
    data_dir: Option<&Path>,
    explicit_data_dir: bool,
    url: &str,
) -> Option<IdentityReport> {
    let (Some(h), Some(dir)) = (handle, data_dir) else {
        return None;
    };
    let fallback_file = dir.join("tokens").join(h);
    let (file, cred) = if let Some(token) = &input.token {
        (
            fallback_file,
            Some(ResolvedCredential {
                secret: token.clone(),
                kind: CredentialKind::Token,
                path: None,
            }),
        )
    } else {
        let sessions_dir = badge_sessions_dir(dir, explicit_data_dir, &|k| std::env::var(k).ok());
        match resolve_handle_credential(&sessions_dir, &dir.join("tokens"), h) {
            Ok(resolved) => {
                let path = resolved.path.clone().unwrap_or(fallback_file);
                (path, Some(resolved))
            }
            Err(_) => (fallback_file, None),
        }
    };
    Some(identity_report(h, file, cred, url, input.timeout).await)
}

/// Build the report.
pub async fn run(input: &Input) -> Report {
    let Some(repo) = repo_root(&input.start) else {
        return empty_report();
    };
    let default_dir = input.home.as_ref().map(|h| h.join(".sage").join("commons"));
    let entry = entry_of(&repo);
    let block = block_project(&repo);
    let suggested = suggested_project(&repo);
    let onboarded = Onboarded {
        mcp_entry: entry.is_some(),
        instructions_block: block.is_some(),
        mentions_hook: hook_installed(&repo),
    };
    let explicit_data_dir =
        input.data_dir.is_some() || entry.as_ref().and_then(|e| e.data_dir.as_ref()).is_some();
    let data_dir = input
        .data_dir
        .clone()
        .or_else(|| entry.as_ref().and_then(|e| e.data_dir.clone()))
        .or(default_dir);
    let url = input
        .url
        .clone()
        .or_else(|| entry.as_ref().and_then(|e| e.url.clone()))
        .unwrap_or_else(|| DEFAULT_URL.to_owned());
    let handle = input
        .handle
        .as_ref()
        .map(|h| h.as_str().to_owned())
        .or_else(|| entry.as_ref().and_then(|e| e.handle.clone()));
    let identity = load_identity(
        input,
        handle.as_deref(),
        data_dir.as_deref(),
        explicit_data_dir,
        &url,
    )
    .await;
    let access = data_dir
        .as_ref()
        .and_then(|d| {
            access_request::get(&access_request::dir_of(d), &access_request::id_of(&repo))
        })
        .map(|r| access_report(&r));
    let project = block
        .map(|(p, _)| p)
        .or_else(|| access.as_ref().map(|a| a.project.clone()))
        .or_else(|| suggested.clone());
    let mut report = Report {
        repo: Some(repo.display().to_string()),
        project,
        onboarded,
        identity,
        access_request: access,
        next: String::new(),
    };
    report.next = next_step(&report, suggested.as_deref());
    report
}

/// The plain-text form: a few lines, the next command last.
#[must_use]
pub fn render_text(r: &Report) -> String {
    text::render(r)
}

#[cfg(test)]
#[path = "doctor_tests.rs"]
mod tests;
