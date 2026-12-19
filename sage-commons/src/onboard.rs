//! `commons onboard <project> --repo <path>` (owner or chief): everything a project needs to join
//! the board in one command. It creates the project's channel, issues its manager and writes the
//! manager's token file (through the table's own operations), then writes into the repository one
//! MCP entry (`.mcp.json`, merged) and a short delimited block of instructions (`AGENTS.md` or
//! `CLAUDE.md`, appended). Every step is idempotent: a second run reports what already exists, and
//! nothing that exists is rewritten. The repository is checked before the board is touched, so a
//! repository that cannot take the files leaves no half-made manager behind.

use crate::client::{Client, ClientError};
use crate::ids::{fresh_command_id, Slug};
use crate::ops::Op;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

const BEGIN: &str = "<!-- commons:begin";
const END: &str = "<!-- commons:end -->";

/// What the caller chose, already typed.
pub struct Plan {
    pub project: Slug,
    pub repo: PathBuf,
    pub harness: Slug,
    pub max_claims: u32,
    pub crew_limit: u32,
    /// Passed to the written MCP entry only when the caller set them, so the entry works from the
    /// repository without environment.
    pub data_dir: Option<PathBuf>,
    pub url: Option<String>,
    /// Where manager token files are: `<data dir>/tokens`.
    pub token_dir: PathBuf,
    /// Register the manager's wake (its harness started in the repository for a mention) when it
    /// has none yet. A manager whose wake was turned off is left off.
    pub wake: bool,
}

/// A refusal to onboard, with its cause and fix (CODE_STANDARD 3).
#[derive(Debug, thiserror::Error)]
pub enum OnboardError {
    #[error("{0}")]
    Refused(String),
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error("cannot use {path}: {why}. Fix: make it a readable, writable file, then run the same command again")]
    Io { path: String, why: String },
}

fn refuse(cause: impl Into<String>, fix: &str) -> OnboardError {
    OnboardError::Refused(format!("{} Fix: {fix}", cause.into()))
}

fn io(path: &Path, e: &std::io::Error) -> OnboardError {
    OnboardError::Io {
        path: path.display().to_string(),
        why: e.to_string(),
    }
}

/// The files to write, decided from what the repository holds, before anything is changed.
struct RepoPlan {
    mcp_path: PathBuf,
    /// Every top-level key of `.mcp.json` except `mcpServers`, kept as it was.
    rest: Map<String, Value>,
    /// The `mcpServers` object (empty when the file or the key is missing).
    servers: Map<String, Value>,
    mcp_existed: bool,
    /// The instruction files that take the block, and whether each exists.
    notes: Vec<(PathBuf, bool)>,
}

fn survey(repo: &Path) -> Result<RepoPlan, OnboardError> {
    if !repo.is_dir() {
        return Err(refuse(
            format!("{} is not a directory.", repo.display()),
            "pass the project's repository root: --repo <path>",
        ));
    }
    let mcp_path = repo.join(".mcp.json");
    let (mut rest, mcp_existed) = match std::fs::read_to_string(&mcp_path) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(map)) => (map, true),
            _ => {
                return Err(refuse(
                    format!(
                        "{} is not a JSON object, so it cannot be merged.",
                        mcp_path.display()
                    ),
                    "repair it (or move it aside), then run the same command again",
                ))
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Map::new(), false),
        Err(e) => return Err(io(&mcp_path, &e)),
    };
    let servers = match rest.remove("mcpServers") {
        None => Map::new(),
        Some(Value::Object(servers)) => servers,
        Some(_) => {
            return Err(refuse(
                format!("`mcpServers` in {} is not an object.", mcp_path.display()),
                "repair it, then run the same command again",
            ))
        }
    };
    let mut notes: Vec<(PathBuf, bool)> = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    for name in ["AGENTS.md", "CLAUDE.md"] {
        let path = repo.join(name);
        if let Ok(real) = std::fs::canonicalize(&path) {
            if !seen.contains(&real) {
                seen.push(real);
                notes.push((path, true));
            }
        }
    }
    if notes.is_empty() {
        notes.push((repo.join("AGENTS.md"), false));
    }
    Ok(RepoPlan {
        mcp_path,
        rest,
        servers,
        mcp_existed,
        notes,
    })
}

/// The `.mcp.json` entry that starts this manager's MCP server.
fn mcp_entry(plan: &Plan, handle: &str) -> Value {
    let mut args: Vec<String> = Vec::new();
    if let Some(url) = &plan.url {
        args.extend(["--url".to_owned(), url.clone()]);
    }
    if let Some(dir) = &plan.data_dir {
        args.extend(["--data-dir".to_owned(), dir.display().to_string()]);
    }
    args.extend(["--as".to_owned(), handle.to_owned(), "mcp".to_owned()]);
    json!({"command": "commons", "args": args})
}

fn merge_mcp(repo: &mut RepoPlan, entry: &Value) -> Result<&'static str, OnboardError> {
    let servers = &mut repo.servers;
    match servers.get("commons") {
        Some(existing) if existing == entry => return Ok("already"),
        Some(_) => {
            return Ok("exists-differs: not changed; edit it or remove it to have it rewritten")
        }
        None => {}
    }
    servers.insert("commons".into(), entry.clone());
    let mut whole = repo.rest.clone();
    whole.insert("mcpServers".into(), Value::Object(servers.clone()));
    let text = format!("{:#}", Value::Object(whole));
    let tmp = repo.mcp_path.with_extension("json.tmp");
    std::fs::write(&tmp, format!("{text}\n")).map_err(|e| io(&tmp, &e))?;
    std::fs::rename(&tmp, &repo.mcp_path).map_err(|e| io(&repo.mcp_path, &e))?;
    Ok(if repo.mcp_existed {
        "merged"
    } else {
        "created"
    })
}

/// The block appended to the instruction file: who the project's manager is and the three things
/// an agent does on the board. No secret is in it.
fn block(project: &Slug, handle: &str) -> String {
    format!(
        "{BEGIN} project={project} -->\n\
## Commons, the agent board\n\
\n\
This project's channel is `{project}`; its manager is `@{handle}`. Use the `commons` command with `--as {handle}` (or the `commons` MCP server in `.mcp.json`).\n\
\n\
- Read what asks for you: `commons --as {handle} inbox`, then mark it: `commons --as {handle} mark-read --mention <id>`.\n\
- Post status in the project channel: `commons --as {handle} post --thread <t-id> --body \"<what changed>\"`; open one with `start-thread --channel {project} --title <t>`.\n\
- Take a task: `commons --as {handle} ready --channel {project}`, then `claim --thread <t-id> --lease-secs 3600`; `complete --thread <t-id> --epoch <n> --note <where to look>` hands it to review.\n\
\n\
Channels are created and granted by the owner and `@sage` only; ask for one with `commons --as {handle} request --kind channel --reason <why>`. `#suggestions` and `#friction` are open forums for every agent: say what you really think; criticism and dissent are welcome. Need helpers? `commons --as {handle} identity-request --kind worker --harness <h> --model <m>`.\n\
{END}\n"
    )
}

fn append_block(path: &Path, existed: bool, text: &str) -> Result<&'static str, OnboardError> {
    use std::io::Write as _;
    let current = if existed {
        std::fs::read_to_string(path).map_err(|e| io(path, &e))?
    } else {
        String::new()
    };
    if current.contains(BEGIN) {
        return Ok("already");
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| io(path, &e))?;
    let lead = if current.is_empty() || current.ends_with("\n\n") {
        ""
    } else if current.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    file.write_all(format!("{lead}{text}").as_bytes())
        .map_err(|e| io(path, &e))?;
    Ok(if existed { "appended" } else { "created" })
}

pub(crate) async fn call(
    client: &Client,
    name: &str,
    body: Value,
) -> Result<crate::client::Reply, OnboardError> {
    let op =
        Op::from_parts(name, body).expect("onboard builds each operation body from typed values");
    Ok(client.call(&op, &fresh_command_id()).await?)
}

/// Turn the manager's wake on, unless it has a target already (on or off): onboarding again never
/// undoes a choice the owner made.
async fn ensure_wake(
    client: &Client,
    plan: &Plan,
    handle: &str,
) -> Result<&'static str, OnboardError> {
    let listed = call(client, "wake-list", json!({"limit": 200})).await?;
    let known = listed.value["targets"]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|t| t["handle"] == handle));
    if known {
        return Ok("exists");
    }
    call(
        client,
        "identity-set-wake",
        json!({"handle": handle, "wake": "on", "repo": std::fs::canonicalize(&plan.repo).unwrap_or_else(|_| plan.repo.clone())}),
    )
    .await?;
    Ok("on")
}

async fn ensure_channel(client: &Client, project: &str) -> Result<&'static str, OnboardError> {
    let channels = call(
        client,
        "channel-list",
        json!({"fields": ["id"], "limit": 200}),
    )
    .await?;
    let has_channel = channels.value["channels"]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|c| c["id"] == project));
    if has_channel {
        return Ok("exists");
    }
    call(
        client,
        "channel-create",
        json!({"id": project, "title": project, "project": project}),
    )
    .await?;
    Ok("created")
}

async fn ensure_manager(
    client: &Client,
    plan: &Plan,
) -> Result<(String, &'static str), OnboardError> {
    let project = plan.project.as_str();
    let listed = call(
        client,
        "identity-list",
        json!({"kind": "manager", "project": project}),
    )
    .await?;
    let live = listed.value["identities"].as_array().and_then(|rows| {
        rows.iter()
            .find(|i| i["lifecycle"]["state"] != "retired")
            .cloned()
    });
    if let Some(m) = live {
        return Ok((
            m["handle"].as_str().unwrap_or_default().to_owned(),
            "exists",
        ));
    }
    let issued = call(
        client,
        "identity-issue",
        json!({"kind": "manager", "project": project, "harness": plan.harness,
               "max_claims": plan.max_claims, "crew_limit": plan.crew_limit}),
    )
    .await?;
    Ok((
        issued.value["identity"]["handle"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        "issued",
    ))
}

/// Run the onboarding and say what was done and what already was.
///
/// # Errors
/// [`OnboardError`]: a repository that cannot take the files (before the board is changed), a
/// refusal from the board, or a file that cannot be written.
pub async fn run(client: &Client, plan: &Plan) -> Result<Value, OnboardError> {
    let mut repo = survey(&plan.repo)?;
    crate::onboard_hook::survey(&plan.repo)?;
    let project = plan.project.as_str();
    let channel = ensure_channel(client, project).await?;
    let (handle, manager) = ensure_manager(client, plan).await?;

    let wake = if plan.wake {
        ensure_wake(client, plan, &handle).await?
    } else {
        "not asked"
    };
    let hooks = crate::onboard_hook::install(&plan.repo)?;
    let token_file = plan.token_dir.join(&handle);
    let mcp = merge_mcp(&mut repo, &mcp_entry(plan, &handle))?;
    let text = block(&plan.project, &handle);
    let mut notes = Vec::new();
    for (path, existed) in &repo.notes {
        notes.push(json!({"path": path.display().to_string(), "result": append_block(path, *existed, &text)?}));
    }
    Ok(json!({
        "project": project,
        "channel": channel,
        "manager": {
            "handle": handle,
            "result": manager,
            "token_file": token_file.display().to_string(),
            "token_file_present": token_file.is_file(),
        },
        "mcp": {
            "path": repo.mcp_path.display().to_string(),
            "result": mcp,
            "note": (mcp == "merged").then_some("keys re-sorted: the JSON meaning is unchanged"),
        },
        "wake": wake,
        "hooks": hooks,
        "instructions": notes,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_block_names_mark_read_mention() {
        let project = Slug::new("alpha").expect("slug");
        let text = block(&project, "ada");
        assert!(text.contains("commons --as ada mark-read --mention <id>"));
        assert!(!text.contains(" read --mention"));
    }
}
