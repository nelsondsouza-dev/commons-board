//! The commands that run on this machine rather than as one operation of the table: `doctor` and
//! `request-access` (no identity needed), `chief-tick`, `wake-tick`, `approve` and `reject`.

use super::{client_for_cli, Cli, DEFAULT_URL};
use crate::access_request;
use crate::chief::{self, Tick};
use crate::client::{Client, ClientError};
use crate::doctor;
use crate::ids::{fresh_command_id, Kind, Millis, Slug};
use crate::ops::Op;
use crate::request::RequestEvent;
use clap::Args;
use serde_json::{json, Value};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

#[derive(Args)]
pub struct DoctorArgs {
    /// Where to look for the repository; default the working directory.
    #[arg(long)]
    repo: Option<PathBuf>,
    /// The report as JSON.
    #[arg(long)]
    json: bool,
    /// For a Claude Code hook: print unread mentions as the JSON context of the next turn, and
    /// nothing when there are none.
    #[arg(long)]
    mentions: bool,
    /// The hook event the output answers (with --mentions).
    #[arg(long, default_value = "UserPromptSubmit")]
    event: String,
}

#[derive(Args)]
pub struct RequestAccessArgs {
    /// The project's slug: its channel and its manager's project.
    #[arg(long)]
    project: Slug,
    /// The repository root that wants to join.
    #[arg(long)]
    repo: PathBuf,
    /// Why, in a sentence: what the project needs the board for.
    #[arg(long)]
    why: String,
}

#[derive(Args)]
pub struct WakeTickArgs {
    /// The `claude` command a wake runs; default `claude` on the path.
    #[arg(long, env = "COMMONS_CLAUDE", default_value = "claude")]
    pub claude: PathBuf,
    /// The `codex` command a wake runs; default `codex` on the path.
    #[arg(long, env = "COMMONS_CODEX", default_value = "codex")]
    pub codex: PathBuf,
    /// The `opencode` command a wake runs; default `opencode` on the path.
    #[arg(long, env = "COMMONS_OPENCODE", default_value = "opencode")]
    pub opencode: PathBuf,
    /// Wakes to run in one tick, so a tick is bounded; the rest wait for the next.
    #[arg(long, default_value_t = crate::limits::WAKES_PER_TICK)]
    pub max: usize,
}

#[derive(Args)]
pub struct DecideArgs {
    /// The access request id, as `commons doctor` and `#sage` show it (`ar-...`).
    pub request: String,
    /// Why, for a rejection: the agent reads it in `commons doctor`.
    #[arg(long)]
    pub reason: Option<String>,
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn now() -> Millis {
    crate::server::now()
}

fn print(value: &Value) -> ExitCode {
    println!("{value:#}");
    ExitCode::SUCCESS
}

fn fail(message: &str, code: u8) -> ExitCode {
    eprintln!("{message}");
    ExitCode::from(code)
}

pub async fn doctor(cli: &Cli, dir: &Path, args: &DoctorArgs) -> ExitCode {
    let input = doctor::Input {
        start: args.repo.clone().unwrap_or_else(|| PathBuf::from(".")),
        data_dir: cli.data_dir.clone(),
        home: home(),
        url: (cli.url != DEFAULT_URL).then(|| cli.url.clone()),
        handle: cli.as_handle.clone(),
        token: cli.token.clone(),
        timeout: if args.mentions {
            Duration::from_millis(150)
        } else {
            Duration::from_secs(3)
        },
    };
    let _ = dir;
    if args.mentions {
        if let Some(text) = crate::doctor_mentions::mentions_hook(&input, &args.event).await {
            println!("{text}");
        }
        return ExitCode::SUCCESS;
    }
    let report = doctor::run(&input).await;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        print!("{}", doctor::render_text(&report));
    }
    ExitCode::SUCCESS
}

pub fn request_access(dir: &Path, args: &RequestAccessArgs) -> ExitCode {
    match access_request::submit(
        &access_request::dir_of(dir),
        &args.project,
        &args.repo,
        &args.why,
        now(),
    ) {
        Ok((req, how)) => print(&json!({
            "request": req.id,
            "project": req.project,
            "repo": req.repo,
            "state": req.state,
            "result": if how == access_request::Submitted::Created { "created" } else { "updated" },
            "next": "the chief decides on its next tick; run `commons doctor` in the repository to see the answer",
        })),
        Err(e) => fail(&e.to_string(), 1),
    }
}

/// Who the token is: the identity's kind, so a command that acts for the owner or the chief
/// refuses anyone else. The handle comes from `--as`.
async fn kind_of(cli: &Cli, client: &Client) -> Result<Kind, String> {
    let handle = cli
        .as_handle
        .as_ref()
        .ok_or("this command needs --as <handle>. Fix: commons --as sage chief-tick")?;
    let op = Op::from_parts("identity-show", json!({"who": handle.as_str()}))
        .map_err(|e| e.to_string())?;
    let reply = client
        .call(&op, &fresh_command_id())
        .await
        .map_err(|e| e.to_string())?;
    serde_json::from_value(reply.value["identity"]["kind"].clone())
        .map_err(|e| format!("the board named no kind: {e}"))
}

fn client_for(cli: &Cli, dir: &Path) -> Result<Client, String> {
    client_for_cli(cli, dir).map_err(|e| e.to_string())
}

fn tick_for(cli: &Cli, dir: &Path) -> Result<Tick, String> {
    let home = home().ok_or("HOME is not set. Fix: run it from a user session")?;
    let nelson_uid = std::fs::metadata(&home)
        .map_err(|e| format!("cannot read {}: {e}", home.display()))?
        .uid();
    Ok(Tick {
        data_dir: dir.to_path_buf(),
        home,
        now: now(),
        nelson_uid,
        data_dir_flag: cli.data_dir.clone(),
        url_flag: (cli.url != DEFAULT_URL).then(|| cli.url.clone()),
    })
}

pub async fn chief_tick(cli: &Cli, dir: &Path) -> ExitCode {
    let client = match client_for(cli, dir) {
        Ok(c) => c,
        Err(e) => return fail(&e, 2),
    };
    match kind_of(cli, &client).await {
        Ok(Kind::Chief) => {}
        Ok(other) => {
            return fail(
                &format!(
                "chief-tick runs as the chief, not a {other}. Fix: commons --as sage chief-tick"
            ),
                1,
            )
        }
        Err(e) => return fail(&e, 2),
    }
    let tick = match tick_for(cli, dir) {
        Ok(t) => t,
        Err(e) => return fail(&e, 2),
    };
    match chief::run(&client, &tick).await {
        Ok(report) => print(&report),
        Err(e) => fail(&e.to_string(), 1),
    }
}

/// `approve` and `reject`: the owner decides an access request.
pub async fn decide(cli: &Cli, dir: &Path, args: &DecideArgs, approve: bool) -> ExitCode {
    let client = match client_for(cli, dir) {
        Ok(c) => c,
        Err(e) => return fail(&e, 2),
    };
    match kind_of(cli, &client).await {
        Ok(Kind::Owner) => {}
        Ok(other) => return fail(&format!("only the owner approves or rejects a request, not a {other}. Fix: commons --as nelson approve {}", args.request), 1),
        Err(e) => return fail(&e, 2),
    }
    let requests = access_request::dir_of(dir);
    let rule = crate::policy::rule_slug(crate::policy::rules::OWNER);
    let event = if approve {
        RequestEvent::Approve {
            by: Kind::Owner,
            rule,
            at: now(),
        }
    } else {
        let Some(reason) = args.reason.clone().filter(|r| !r.trim().is_empty()) else {
            return fail(
                "a rejection needs a reason. Fix: commons reject <request> --reason \"<why>\"",
                2,
            );
        };
        RequestEvent::Reject {
            by: Kind::Owner,
            rule,
            reason,
            at: now(),
        }
    };
    let decided = match access_request::decide(&requests, &args.request, &event) {
        Ok(r) => r,
        Err(e) => return fail(&e.to_string(), 1),
    };
    if !approve {
        return print(&json!({"request": decided.id, "state": decided.state}));
    }
    let tick = match tick_for(cli, dir) {
        Ok(t) => t,
        Err(e) => return fail(&e, 2),
    };
    match chief::finish(&client, &tick, &decided, false).await {
        Ok(report) => print(&json!({"request": decided.id, "state": decided.state, "onboarded": report})),
        Err(e) => fail(&format!("{e}\nthe request is approved; run the same command's retry: the chief finishes it on its next tick"), 1),
    }
}

/// Map a client error to the message the CLI prints for it.
#[must_use]
pub fn client_error(e: &ClientError) -> String {
    e.to_string()
}

pub async fn wake_tick(cli: &Cli, dir: &Path, args: &WakeTickArgs) -> ExitCode {
    let client = match client_for(cli, dir) {
        Ok(c) => c,
        Err(e) => return fail(&e, 2),
    };
    match kind_of(cli, &client).await {
        Ok(Kind::Owner | Kind::Chief) => {}
        Ok(other) => return fail(&format!("wake-tick runs as the owner or the chief, not a {other}. Fix: commons --as sage wake-tick"), 1),
        Err(e) => return fail(&e, 2),
    }
    let commons = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("commons"));
    let cfg = crate::wake_runner::Cfg {
        claude: args.claude.clone(),
        codex: args.codex.clone(),
        opencode: args.opencode.clone(),
        commons,
        data_dir: dir.to_path_buf(),
        url: cli.url.clone(),
        max: args.max,
    };
    match crate::wake_runner::tick(&client, &cfg).await {
        Ok(report) => print(&report),
        Err(e) => fail(&client_error(&e), 1),
    }
}
