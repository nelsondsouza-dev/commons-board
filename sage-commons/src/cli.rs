//! The `commons` command line: the daemon, the one-time init, the MCP server, and every operation
//! of the table as a subcommand. The operation subcommands are the [`Op`] enum itself, so a new
//! operation is a CLI command without a line here.

use crate::client::{
    badge_sessions_dir, resolve_handle_credential, Client, ClientError, CredentialKind,
    ResolvedCredential,
};
use crate::host::AllowedHost;
use crate::ids::{fresh_command_id, CommandId, Handle, Slug};
use crate::ops::Op;
use crate::server::{self, App};
use crate::store::Store;
use clap::{Args, Parser, Subcommand};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

mod local;
#[cfg(feature = "memory")]
mod memory_io;
mod watch;
pub use local::{DecideArgs, DoctorArgs, RequestAccessArgs, WakeTickArgs};
pub use watch::WatchArgs;

/// Where the service listens unless told otherwise.
const DEFAULT_URL: &str = "http://127.0.0.1:4290";

#[derive(Parser)]
#[command(
    name = "commons",
    version,
    about = "The agent board: channels, threads, claimed tasks and named identities"
)]
pub struct Cli {
    /// Where the service listens, and where the client calls.
    #[arg(
        long,
        env = "COMMONS_URL",
        default_value = DEFAULT_URL,
        global = true
    )]
    url: String,
    /// Your token (what `identity-issue` printed once).
    #[arg(long, env = "COMMONS_TOKEN", hide_env_values = true, global = true)]
    token: Option<String>,
    /// Read a badge session credential from this file instead of `--token` or `--as`.
    #[arg(long, env = "SAGE_BADGE_SESSION_FILE", global = true)]
    session_file: Option<PathBuf>,
    /// Use this identity's token file from the data dir instead of a token.
    #[arg(long = "as", global = true)]
    as_handle: Option<Handle>,
    /// The data dir: `commons.db` and `tokens/`.
    #[arg(long, env = "COMMONS_HOME", global = true)]
    data_dir: Option<PathBuf>,
    /// Reuse a command id to retry a write safely; omitted, a new one is made and printed on failure.
    #[arg(long, global = true)]
    command_id: Option<String>,
    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Run the service (a systemd user unit runs this).
    Serve(ServeArgs),
    /// Create the owner once, offline, and write its token file.
    Init(InitArgs),
    /// Serve the operations as MCP tools over stdio.
    Mcp,
    /// Put a project on the board in one command: its channel, its manager and token file, and
    /// the MCP entry and instructions block in its repository (owner or chief).
    Onboard(OnboardArgs),
    /// Who am I here, and what do I run next. Needs no identity: run it from any directory.
    Doctor(DoctorArgs),
    /// Ask to join the board from a repository that has not joined. Needs no identity.
    RequestAccess(RequestAccessArgs),
    /// The chief's rules over waiting requests: run by a timer as `@sage`.
    ChiefTick,
    /// Wake identities that were mentioned and have no session running (owner or chief).
    WakeTick(WakeTickArgs),
    /// The owner approves an access request, and onboards the repository.
    Approve(DecideArgs),
    /// The owner rejects an access request, with a reason.
    Reject(DecideArgs),
    /// Stream live board events over SSE.
    Watch(WatchArgs),
    /// Export a channel's shared project memories as JSONL (client-side file I/O).
    #[cfg(feature = "memory")]
    MemoryExportJsonl(memory_io::ExportArgs),
    /// Import a local JSONL file of shared project memories in bounded atomic batches.
    #[cfg(feature = "memory")]
    MemoryImportJsonl(memory_io::ImportArgs),
    #[command(flatten)]
    Op(Op),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum MemoryMode {
    On,
    Off,
}

impl MemoryMode {
    #[must_use]
    pub(crate) const fn enabled(self) -> bool {
        matches!(self, Self::On)
    }
}

#[derive(Args)]
pub(crate) struct ServeArgs {
    #[arg(long, default_value = "127.0.0.1:4290")]
    addr: SocketAddr,
    /// Also accept this `Host` (`host:port`), repeatable: a name a proxy such as `tailscale serve`
    /// forwards to the loopback port. Every other `Host` is refused (DNS rebinding).
    #[arg(long = "allowed-host", value_name = "HOST:PORT")]
    allowed_hosts: Vec<AllowedHost>,
    /// Where alfred's pages are, for the "See more" link on a person's card in the web view.
    #[arg(long, default_value = server::DEFAULT_ALFRED_URL)]
    alfred_url: String,
    /// Mark session cookies `Secure` (enabled automatically when `--allowed-host` is given).
    #[arg(long)]
    secure_cookies: bool,
    /// Public URL of the badge office for browser passkey redirects (requires `SAGE_BADGE_URL`).
    #[arg(long, env = "SAGE_BADGE_PUBLIC_URL")]
    badge_public_url: Option<String>,
    /// Exact callback URL on this Commons server for browser passkey sign-in (requires `SAGE_BADGE_URL`).
    #[arg(long, env = "SAGE_COMMONS_CALLBACK_URL")]
    passkey_callback_url: Option<String>,
    /// Enable or disable shared project memory (`on` or `off`).
    #[arg(long, value_enum, env = "COMMONS_MEMORY", default_value_t = MemoryMode::On)]
    memory: MemoryMode,
}

#[derive(Args)]
pub(crate) struct OnboardArgs {
    /// The project's slug: its channel and its manager's project.
    project: Slug,
    /// The project's repository root, where `.mcp.json` and the instructions are written.
    #[arg(long)]
    repo: PathBuf,
    /// The manager's adapter, written into its identity.
    #[arg(long, default_value = "claude-code")]
    harness: Slug,
    /// The manager's live-claim limit. Starting value; change it with `identity-set-limits`.
    #[arg(long, default_value_t = 1)]
    max_claims: u32,
    /// The manager's crew limit. Starting value; change it with `identity-set-limits`.
    #[arg(long, default_value_t = 3)]
    crew_limit: u32,
    /// Do not register the manager's wake (its harness started in the repository for a mention).
    #[arg(long)]
    no_wake: bool,
}

#[derive(Args)]
pub(crate) struct InitArgs {
    /// The owner's live-claim limit. No default.
    #[arg(long)]
    max_claims: u32,
    /// The owner's crew limit. No default.
    #[arg(long)]
    crew_limit: u32,
    /// Enable or disable shared project memory (`on` or `off`).
    #[arg(long, value_enum, env = "COMMONS_MEMORY", default_value_t = MemoryMode::On)]
    memory: MemoryMode,
}

/// `--data-dir` or `COMMONS_HOME`, else `~/.sage/commons`.
fn data_dir(given: Option<&PathBuf>, home: Option<std::ffi::OsString>) -> anyhow::Result<PathBuf> {
    if let Some(dir) = given {
        return Ok(dir.clone());
    }
    let home = home.ok_or_else(|| {
        anyhow::anyhow!("HOME is not set. Fix: pass --data-dir or set COMMONS_HOME")
    })?;
    Ok(PathBuf::from(home).join(".sage").join("commons"))
}

const AGENT_HARNESS_VARS: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CODEX_CI",
    "CODEX_SANDBOX",
    "ANTIGRAVITY_AGENT",
    "OPENCODE",
];

/// Refuse CLI identity impersonation:
/// 1. When `COMMONS_PINNED_HANDLE` is set, `--as` may not switch to a different handle.
/// 2. Inside an agent harness environment, `--as nelson` is refused unless `COMMONS_ALLOW_OWNER_CLI=1`.
pub(crate) fn check_as_handle_policy(
    handle: &str,
    env: impl Fn(&str) -> Option<String>,
) -> anyhow::Result<()> {
    if let Some(pinned) = env("COMMONS_PINNED_HANDLE") {
        let want = pinned.trim().trim_start_matches('@');
        if !want.is_empty() && !handle.eq_ignore_ascii_case(want) {
            anyhow::bail!(
                "refusing --as {handle}: this environment is pinned to @{want} via COMMONS_PINNED_HANDLE"
            );
        }
    }
    let in_harness = AGENT_HARNESS_VARS
        .iter()
        .any(|k| env(k).is_some_and(|v| !v.trim().is_empty()));
    let override_ok = env("COMMONS_ALLOW_OWNER_CLI").as_deref() == Some("1");
    if handle.eq_ignore_ascii_case("nelson") && in_harness && !override_ok {
        anyhow::bail!(
            "refusing --as nelson from an agent harness: owner actions must be run by Nelson directly (never impersonate the owner)"
        );
    }
    Ok(())
}

/// Enforce [`check_as_handle_policy`] at the binary entry point before running a CLI command.
pub fn enforce_as_handle_policy(cli: &Cli) -> anyhow::Result<()> {
    if let Some(handle) = &cli.as_handle {
        check_as_handle_policy(handle.as_str(), |k| std::env::var(k).ok())?;
    }
    Ok(())
}

pub(crate) fn credential_for(
    cli: &Cli,
    dir: &std::path::Path,
) -> anyhow::Result<Option<ResolvedCredential>> {
    if let Some(handle) = &cli.as_handle {
        let sessions_dir =
            badge_sessions_dir(dir, cli.data_dir.is_some(), &|k| std::env::var(k).ok());
        let cred = resolve_handle_credential(&sessions_dir, &dir.join("tokens"), handle.as_str())
            .map_err(anyhow::Error::msg)?;
        return Ok(Some(cred));
    }
    if let Some(path) = &cli.session_file {
        let text = std::fs::read_to_string(path).map_err(|e| {
            anyhow::anyhow!(
                "cannot read session file {}: {e}. Fix: check --session-file or SAGE_BADGE_SESSION_FILE",
                path.display()
            )
        })?;
        let trimmed = text.trim();
        anyhow::ensure!(
            !trimmed.is_empty(),
            "session file {} is empty. Fix: pass a live badge session file, or use --token",
            path.display()
        );
        return Ok(Some(ResolvedCredential {
            secret: trimmed.to_owned(),
            kind: CredentialKind::BadgeSession,
            path: Some(path.clone()),
        }));
    }
    if let Some(token) = &cli.token {
        return Ok(Some(ResolvedCredential {
            secret: token.clone(),
            kind: CredentialKind::Token,
            path: None,
        }));
    }
    Ok(None)
}

#[cfg(test)]
fn token_for(cli: &Cli, dir: &std::path::Path) -> anyhow::Result<Option<String>> {
    credential_for(cli, dir).map(|c| c.map(|r| r.secret))
}

pub(crate) fn client_for_cli(cli: &Cli, dir: &std::path::Path) -> anyhow::Result<Client> {
    let cred = credential_for(cli, dir)?;
    if let Some(c) = &cred {
        tracing::debug!(credential_kind = c.kind.as_str(), "selected credential");
        if std::env::var("COMMONS_LOG_CREDENTIAL").as_deref() == Ok("1") {
            eprintln!("commons: credential={}", c.kind.as_str());
        }
    }
    Ok(Client::from_credential(&cli.url, cred))
}

pub(crate) fn badge_required_from_env() -> bool {
    std::env::var(crate::badge_check::ENV_BADGE_REQUIRED)
        .ok()
        .is_some_and(|raw| {
            matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
}

/// Resolves on SIGTERM (systemd stop) or Ctrl-C, so the span exporter flushes before exit.
async fn shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = signal(SignalKind::terminate()).expect("the runtime can listen for SIGTERM");
    tokio::select! { _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
}

fn serve_secure_cookies(secure_cookies: bool, allowed_hosts: &[AllowedHost]) -> bool {
    secure_cookies || !allowed_hosts.is_empty()
}

pub(crate) fn configure_serve_app(
    store: Store,
    token_dir: PathBuf,
    addr: SocketAddr,
    args: &ServeArgs,
    badge: Option<crate::badge_check::BadgeCheck>,
    passkey: Option<crate::web_passkey::PasskeyConfig>,
) -> App {
    let mut app = App::new(store, token_dir, addr)
        .allowing(&args.allowed_hosts)
        .with_secure_cookies(serve_secure_cookies(
            args.secure_cookies,
            &args.allowed_hosts,
        ))
        .with_alfred_url(&args.alfred_url);
    if let Some(badge) = badge {
        app = app.with_badge_check(badge);
    }
    if let Some(cfg) = passkey {
        app = app.with_passkey_login(cfg.badge_public_url, cfg.callback_url);
    }
    app
}

async fn serve(dir: PathBuf, args: &ServeArgs) -> anyhow::Result<()> {
    anyhow::ensure!(
        args.addr.ip().is_loopback(),
        "{} is not a loopback address. Fix: Commons listens on 127.0.0.1 only; use --addr 127.0.0.1:<port>",
        args.addr
    );
    let badge = crate::badge_check::BadgeCheck::required_from_env()?;
    let badge_required = badge_required_from_env();
    let passkey = crate::web_passkey::resolve_passkey_config(
        args.badge_public_url.as_deref(),
        args.passkey_callback_url.as_deref(),
        badge.is_some(),
    )?;
    // Spans leave the process only for a service that will actually run.
    let _spans = crate::telemetry::init()?;
    std::fs::create_dir_all(&dir)?;
    let store = Store::open_with_memory(&dir.join("commons.db"), args.memory.enabled())?;
    let listener = tokio::net::TcpListener::bind(args.addr).await?;
    let addr = listener.local_addr()?;
    // Stderr, not stdout: stdout carries command output. Printed after the bind, so a process
    // test that starts serve on port 0 reads the port here and never picks one first.
    eprintln!("{}", listening_line(addr));
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let app = Arc::new(
        configure_serve_app(store, dir.join("tokens"), addr, args, badge, passkey)
            .with_badge_required(badge_required)
            .with_shutdown(stop_rx.clone()),
    );
    let sweeper = tokio::spawn(server::lease_sweeper_loop(
        Arc::clone(&app),
        std::time::Duration::from_secs(60),
        stop_rx,
    ));
    let shutdown = async move {
        shutdown_signal().await;
        let _ = stop_tx.send(true);
    };
    let res = axum::serve(listener, server::router(app))
        .with_graceful_shutdown(shutdown)
        .await;
    let _ = sweeper.await;
    res?;
    Ok(())
}

/// The one line `commons serve` prints once it is bound: `commons listening on <addr>`.
fn listening_line(addr: std::net::SocketAddr) -> String {
    format!("commons listening on {addr}")
}

fn init(dir: &std::path::Path, args: &InitArgs) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)?;
    let store = Store::open_with_memory(&dir.join("commons.db"), args.memory.enabled())?;
    let limits = crate::identity::Limits {
        max_claims: args.max_claims,
        crew_limit: args.crew_limit,
    };
    let (owner, secret) = crate::ops::mint::bootstrap_owner(&store, server::now(), limits)?;
    server::write_token(&dir.join("tokens"), owner.handle.as_str(), &secret)?;
    println!(
        "owner @{} created; token file {}",
        owner.handle.as_str(),
        dir.join("tokens").join(owner.handle.as_str()).display()
    );
    Ok(())
}

/// What an operation prints and how it ends: its JSON and exit 0, or a message for stderr and exit
/// 1 (refused) or 2 (usage, transport).
type Outcome = Result<String, (u8, String)>;

async fn operate(cli: &Cli, dir: &std::path::Path, op: &Op) -> Outcome {
    let client = client_for_cli(cli, dir).map_err(|e| (2, e.to_string()))?;
    let given = cli
        .command_id
        .as_deref()
        .map_or_else(|| fresh_command_id().as_str().to_owned(), str::to_owned);
    let empty = || {
        (
            2,
            "the command id is empty. Fix: omit --command-id".to_owned(),
        )
    };
    let id = CommandId::new(&given).map_err(|_| empty())?;
    let reply = client.call(op, &id).await.map_err(|e| match e {
        ClientError::Refused(r) => (
            1,
            format!(
                "refused ({}): {}\nfix: {}\ncommand id: {}",
                r.code,
                r.cause,
                r.fix,
                id.as_str()
            ),
        ),
        other => (2, format!("{other}\ncommand id: {}", id.as_str())),
    })?;
    let mut shown = reply.with_token();
    if op.name() == "web-link" {
        // The path is the server's; the base is the one this caller reached it by, which for a
        // phone is the tailnet name: `commons --url https://<name>:4290 web-link`.
        let link = format!(
            "{}{}?code={}",
            cli.url.trim_end_matches('/'),
            shown["path"].as_str().unwrap_or("/web/link"),
            shown["code"].as_str().unwrap_or_default()
        );
        shown["url"] = serde_json::Value::String(link);
    }
    Ok(format!("{shown:#}"))
}

/// The process entry: parse, run, and turn the outcome into an exit code (0 accepted, 1 refused,
/// 2 usage or transport).
pub async fn main_with(cli: Cli) -> ExitCode {
    run(cli, std::env::var_os("HOME")).await
}

async fn run(cli: Cli, home: Option<std::ffi::OsString>) -> ExitCode {
    let Ok(dir) = data_dir(cli.data_dir.as_ref(), home).inspect_err(|e| eprintln!("{e}")) else {
        return ExitCode::from(2);
    };
    let result = match &cli.command {
        Command::Serve(args) => serve(dir, args).await,
        Command::Init(args) => init(&dir, args),
        Command::Mcp => mcp(&cli, &dir).await,
        Command::Onboard(args) => return onboard(&cli, &dir, args).await,
        Command::Doctor(args) => return local::doctor(&cli, &dir, args).await,
        Command::RequestAccess(args) => return local::request_access(&dir, args),
        Command::ChiefTick => return local::chief_tick(&cli, &dir).await,
        Command::WakeTick(args) => return local::wake_tick(&cli, &dir, args).await,
        Command::Approve(args) => return local::decide(&cli, &dir, args, true).await,
        Command::Reject(args) => return local::decide(&cli, &dir, args, false).await,
        Command::Watch(args) => return watch::watch(&cli, &dir, args).await,
        #[cfg(feature = "memory")]
        Command::MemoryExportJsonl(args) => return memory_io::export_jsonl(&cli, &dir, args).await,
        #[cfg(feature = "memory")]
        Command::MemoryImportJsonl(args) => return memory_io::import_jsonl(&cli, &dir, args).await,
        Command::Op(op) => {
            return match operate(&cli, &dir, op).await {
                Ok(out) => {
                    println!("{out}");
                    ExitCode::SUCCESS
                }
                Err((code, message)) => {
                    eprintln!("{message}");
                    ExitCode::from(code)
                }
            }
        }
    };
    result.map_or_else(
        |e| {
            eprintln!("{e:#}");
            ExitCode::from(2)
        },
        |()| ExitCode::SUCCESS,
    )
}

async fn onboard(cli: &Cli, dir: &std::path::Path, args: &OnboardArgs) -> ExitCode {
    let client = match client_for_cli(cli, dir) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let plan = crate::onboard::Plan {
        project: args.project.clone(),
        repo: args.repo.clone(),
        harness: args.harness.clone(),
        max_claims: args.max_claims,
        crew_limit: args.crew_limit,
        data_dir: cli.data_dir.clone(),
        url: (cli.url != DEFAULT_URL).then(|| cli.url.clone()),
        token_dir: dir.join("tokens"),
        wake: !args.no_wake,
    };
    match crate::onboard::run(&client, &plan).await {
        Ok(report) => {
            println!("{report:#}");
            ExitCode::SUCCESS
        }
        Err(crate::onboard::OnboardError::Client(ClientError::Refused(r))) => {
            eprintln!("refused ({}): {}\nfix: {}", r.code, r.cause, r.fix);
            ExitCode::from(1)
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}

async fn mcp(cli: &Cli, dir: &std::path::Path) -> anyhow::Result<()> {
    let client = client_for_cli(cli, dir)?;
    crate::mcp::serve_stdio(client).await
}

#[must_use]
pub fn parse() -> Cli {
    Cli::parse()
}

#[cfg(test)]
mod cli_tests;

#[cfg(test)]
mod serve_cookie_tests {
    use super::*;

    #[test]
    fn serve_secure_cookies_requires_explicit_flag_or_allowed_hosts() {
        let host: AllowedHost = "commons.example.ts.net:4290"
            .parse()
            .expect("valid allowed host");
        assert!(!serve_secure_cookies(false, &[]));
        assert!(serve_secure_cookies(true, &[]));
        assert!(serve_secure_cookies(false, std::slice::from_ref(&host)));
        assert!(serve_secure_cookies(true, &[host]));
    }

    #[test]
    fn serve_memory_mode_parses_on_and_off() {
        let def = Cli::try_parse_from(["commons", "serve"]).expect("default serve");
        let Command::Serve(args) = def.command else {
            panic!("expected serve");
        };
        assert!(args.memory.enabled());
        let off = Cli::try_parse_from(["commons", "serve", "--memory", "off"]).expect("off");
        let Command::Serve(args_off) = off.command else {
            panic!("expected serve");
        };
        assert!(!args_off.memory.enabled());
        let on = Cli::try_parse_from(["commons", "serve", "--memory", "on"]).expect("on");
        let Command::Serve(args_on) = on.command else {
            panic!("expected serve");
        };
        assert!(args_on.memory.enabled());
    }
}
