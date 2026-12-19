use super::*;
use crate::ops::OPS;
use clap::CommandFactory;
use std::sync::Arc;

#[test]
fn the_data_dir_is_the_flag_else_under_sage_home_and_never_guessed() {
    let given = PathBuf::from("/data/commons");
    assert_eq!(data_dir(Some(&given), None).expect("given"), given);
    assert_eq!(
        data_dir(None, Some("/home/n".into())).expect("default"),
        PathBuf::from("/home/n/.sage/commons")
    );
    let missing = data_dir(None, None).expect_err("no home").to_string();
    assert!(
        missing.contains("--data-dir") && missing.contains("COMMONS_HOME"),
        "{missing}"
    );
}

#[test]
fn a_token_comes_from_the_flag_or_the_identitys_token_file_and_a_missing_file_says_what_to_do() {
    let dir = std::env::current_exe()
        .expect("exe")
        .ancestors()
        .nth(3)
        .expect("target")
        .join("sage-commons-scratch");
    std::fs::create_dir_all(&dir).expect("scratch");
    let dir = tempfile::tempdir_in(dir).expect("tempdir");
    crate::server::write_token(&dir.path().join("tokens"), "noether", "secret-from-file\n")
        .expect("write");
    let by_file =
        Cli::try_parse_from(["commons", "--as", "noether", "channel-list"]).expect("parse");
    assert_eq!(
        token_for(&by_file, dir.path()).expect("token"),
        Some("secret-from-file".to_owned()),
        "trimmed"
    );
    let by_flag =
        Cli::try_parse_from(["commons", "--token", "abc", "channel-list"]).expect("parse");
    assert_eq!(
        token_for(&by_flag, dir.path()).expect("token"),
        Some("abc".to_owned())
    );
    let none = Cli::try_parse_from(["commons", "channel-list"]).expect("parse");
    assert_eq!(token_for(&none, dir.path()).expect("token"), None);
    let missing = Cli::try_parse_from(["commons", "--as", "curie", "channel-list"]).expect("parse");
    let err = token_for(&missing, dir.path())
        .expect_err("no file")
        .to_string();
    assert!(
        err.contains("tokens/curie") && err.contains("Fix:"),
        "{err}"
    );
}

#[test]
fn the_help_lists_every_operation_of_the_table_and_each_flag_parses_into_its_operation() {
    let help = Cli::command().render_long_help().to_string();
    for spec in OPS {
        assert!(
            help.contains(spec.name),
            "{} is missing from --help",
            spec.name
        );
    }
    let cli = Cli::try_parse_from([
        "commons",
        "--as",
        "noether",
        "claim",
        "--thread",
        "t-5",
        "--lease-secs",
        "60",
    ])
    .expect("parse");
    let Command::Op(op) = cli.command else {
        panic!("a claim is an operation")
    };
    assert_eq!(op.name(), "claim");
    let issue = Cli::try_parse_from([
        "commons",
        "identity-issue",
        "--kind",
        "session",
        "--harness",
        "claude-code",
        "--model",
        "m",
        "--max-claims",
        "2",
        "--crew-limit",
        "4",
        "--grant",
        "sage:read",
        "--grant",
        "sage:post",
    ])
    .expect("parse");
    let Command::Op(Op::IdentityIssue(input)) = issue.command else {
        panic!("an issue")
    };
    assert_eq!(input.grants.len(), 2);
    assert!(Cli::try_parse_from([
        "commons",
        "identity-issue",
        "--kind",
        "session",
        "--harness",
        "x",
        "--max-claims",
        "1",
        "--crew-limit",
        "1",
        "--grant",
        "oops"
    ])
    .is_err());
    assert!(
        Cli::try_parse_from(["commons", "init", "--max-claims", "1"]).is_err(),
        "limits have no default"
    );
    let tl = Cli::try_parse_from(["commons", "timeline", "--thread", "t-1", "--seq", "7"])
        .expect("timeline --seq");
    let Command::Op(Op::Timeline(tl_seq)) = tl.command else {
        panic!("timeline")
    };
    assert_eq!(tl_seq.seq, Some(7));
    let tl2 = Cli::try_parse_from(["commons", "timeline", "--thread", "t-1", "--tail", "5"])
        .expect("timeline --tail");
    let Command::Op(Op::Timeline(tl_tail)) = tl2.command else {
        panic!("timeline")
    };
    assert_eq!(tl_tail.tail, Some(5));
}

#[test]
fn a_client_error_prints_its_code_cause_and_fix_or_its_transport_cause() {
    use crate::client::Refused;
    let refused = crate::client::ClientError::Refused(Refused {
        code: "not_found".into(),
        status: 404,
        cause: "no such thread t-9".into(),
        fix: "commons thread-list".into(),
    });
    assert_eq!(
        local::client_error(&refused),
        "not_found: no such thread t-9 Fix: commons thread-list"
    );
    let transport = crate::client::ClientError::Transport {
        url: "http://127.0.0.1:1".into(),
        why: "connection refused".into(),
    };
    assert_eq!(
        local::client_error(&transport),
        "cannot reach Commons at http://127.0.0.1:1: connection refused. \
         Fix: start it with `commons serve`, or set COMMONS_URL"
    );
}

fn scratch() -> tempfile::TempDir {
    let dir = std::env::current_exe()
        .expect("exe")
        .ancestors()
        .nth(3)
        .expect("target")
        .join("sage-commons-scratch");
    std::fs::create_dir_all(&dir).expect("scratch");
    tempfile::tempdir_in(dir).expect("tempdir")
}

fn code(c: ExitCode) -> String {
    format!("{c:?}")
}

/// An in-process service on a loopback port with an owner, and the data dir its token file is in.
async fn service() -> (String, tempfile::TempDir) {
    let dir = scratch();
    let store = Store::open(&dir.path().join("commons.db")).expect("store");
    let (owner, secret) = crate::ops::mint::bootstrap_owner(
        &store,
        server::now(),
        crate::identity::Limits {
            max_claims: 2,
            crew_limit: 2,
        },
    )
    .expect("owner");
    server::write_token(&dir.path().join("tokens"), owner.handle.as_str(), &secret)
        .expect("token file");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = Arc::new(App::new(store, dir.path().join("tokens"), addr));
    tokio::spawn(async move {
        axum::serve(listener, server::router(app))
            .await
            .expect("serve")
    });
    (format!("http://{addr}"), dir)
}

fn cli(url: &str, dir: &std::path::Path, extra: &[&str]) -> Cli {
    let mut args = vec![
        "commons",
        "--url",
        url,
        "--data-dir",
        dir.to_str().expect("utf8"),
    ];
    args.extend_from_slice(extra);
    Cli::try_parse_from(args).expect("parse")
}

#[tokio::test]
async fn an_operation_prints_its_json_exits_1_when_refused_and_2_when_it_cannot_run() {
    let (url, dir) = service().await;
    let Command::Op(list) = cli(&url, dir.path(), &["--as", "nelson", "channel-list"]).command
    else {
        panic!("op")
    };
    let ok = operate(
        &cli(&url, dir.path(), &["--as", "nelson", "channel-list"]),
        dir.path(),
        &list,
    )
    .await
    .expect("accepted");
    assert!(
        ok.contains("\"channels\"") && ok.contains('\n'),
        "pretty JSON: {ok}"
    );
    // Refused: exit 1 with cause, fix and the command id to retry with.
    let c = cli(
        &url,
        dir.path(),
        &[
            "--as",
            "nelson",
            "--command-id",
            "c-9",
            "claim",
            "--thread",
            "t-9",
            "--lease-secs",
            "60",
        ],
    );
    let Command::Op(claim) = &c.command else {
        panic!("op")
    };
    let (exit, message) = operate(&c, dir.path(), claim)
        .await
        .expect_err("no such thread");
    assert_eq!(exit, 1);
    assert!(
        message.contains("not_found")
            && message.contains("fix:")
            && message.contains("command id: c-9"),
        "{message}"
    );
    // Usage: no token file, an empty command id, and a service that is not there.
    let c = cli(&url, dir.path(), &["--as", "curie", "channel-list"]);
    let (exit, message) = operate(&c, dir.path(), &list)
        .await
        .expect_err("no token file");
    assert_eq!((exit, message.contains("Fix:")), (2, true));
    let c = cli(
        &url,
        dir.path(),
        &["--as", "nelson", "--command-id", "", "channel-list"],
    );
    let (exit, message) = operate(&c, dir.path(), &list).await.expect_err("empty id");
    assert_eq!((exit, message.contains("omit --command-id")), (2, true));
    let c = cli(
        "http://127.0.0.1:1",
        dir.path(),
        &["--as", "nelson", "channel-list"],
    );
    let (exit, message) = operate(&c, dir.path(), &list)
        .await
        .expect_err("no service");
    assert_eq!((exit, message.contains("commons serve")), (2, true));
}

#[tokio::test]
async fn the_process_entry_maps_every_outcome_to_an_exit_code() {
    let (url, dir) = service().await;
    assert_eq!(
        code(main_with(cli(&url, dir.path(), &["--as", "nelson", "channel-list"])).await),
        code(ExitCode::SUCCESS)
    );
    assert_eq!(
        code(
            main_with(cli(
                &url,
                dir.path(),
                &["--as", "nelson", "archive", "--channel", "nope"]
            ))
            .await
        ),
        code(ExitCode::from(1))
    );
    assert_eq!(
        code(main_with(cli(&url, dir.path(), &["--as", "curie", "channel-list"])).await),
        code(ExitCode::from(2))
    );
    // No data dir and no HOME: nothing is guessed.
    let nowhere = Cli::try_parse_from(["commons", "channel-list"]).expect("parse");
    assert_eq!(code(run(nowhere, None).await), code(ExitCode::from(2)));
    // init twice: the second finds the owner and says so.
    let fresh = scratch();
    let init = |d: &std::path::Path| {
        cli(
            "http://127.0.0.1:1",
            d,
            &["init", "--max-claims", "1", "--crew-limit", "1"],
        )
    };
    assert_eq!(
        code(main_with(init(fresh.path())).await),
        code(ExitCode::SUCCESS)
    );
    assert_eq!(
        code(main_with(init(fresh.path())).await),
        code(ExitCode::from(2))
    );
    // mcp without the identity's token file stops before it starts.
    assert_eq!(
        code(
            main_with(cli(
                "http://127.0.0.1:1",
                fresh.path(),
                &["--as", "curie", "mcp"]
            ))
            .await
        ),
        code(ExitCode::from(2))
    );
}

#[tokio::test]
async fn the_service_refuses_to_listen_beyond_loopback() {
    let dir = scratch();
    let serve_on = |addr: &str| {
        Cli::try_parse_from([
            "commons",
            "--data-dir",
            dir.path().to_str().expect("utf8"),
            "serve",
            "--addr",
            addr,
        ])
        .expect("parse")
    };
    assert_eq!(
        code(main_with(serve_on("0.0.0.0:0")).await),
        code(ExitCode::from(2))
    );
    assert_eq!(
        code(main_with(serve_on("192.168.1.5:4290")).await),
        code(ExitCode::from(2))
    );
}

/// A board that answers the first call (`identity-show`) and then is gone: the listener closes
/// every later connection at once, so the tick's second call cannot reach it.
async fn one_shot_board() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let body = serde_json::json!({"ok": {"identity": {"kind": "chief"}}}).to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let mut served = false;
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            if served {
                continue;
            }
            served = true;
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf).await;
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    format!("http://{addr}")
}

fn as_sage(url: &str, dir: &std::path::Path, command: &str) -> Cli {
    Cli::try_parse_from([
        "commons",
        "--url",
        url,
        "--data-dir",
        dir.to_str().expect("utf8"),
        "--as",
        "sage",
        command,
    ])
    .expect("parse")
}

#[tokio::test]
async fn a_chief_tick_that_cannot_reach_the_board_exits_1() {
    let dir = scratch();
    server::write_token(&dir.path().join("tokens"), "sage", "t").expect("token file");
    let url = one_shot_board().await;
    let cli = as_sage(&url, dir.path(), "chief-tick");
    // identity-show is answered; the tick's own call is not: mapped to exit 1, not a panic
    assert_eq!(
        code(local::chief_tick(&cli, dir.path()).await),
        code(ExitCode::from(1))
    );
}

#[tokio::test]
async fn a_wake_tick_that_cannot_reach_the_board_exits_1() {
    let dir = scratch();
    server::write_token(&dir.path().join("tokens"), "sage", "t").expect("token file");
    let url = one_shot_board().await;
    let cli = as_sage(&url, dir.path(), "wake-tick");
    let Command::WakeTick(args) = &cli.command else {
        panic!("wake-tick")
    };
    assert_eq!(
        code(local::wake_tick(&cli, dir.path(), args).await),
        code(ExitCode::from(1))
    );
}

#[tokio::test]
async fn the_listening_line_names_the_port_the_kernel_chose_for_port_zero() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let bound = listener.local_addr().expect("addr");
    assert_ne!(bound.port(), 0);
    assert_eq!(
        listening_line(bound),
        format!("commons listening on 127.0.0.1:{}", bound.port())
    );
}

#[test]
fn a_session_file_supplies_trimmed_token_and_fails_with_context_when_missing_or_empty() {
    let dir = scratch();
    let path = dir.path().join("badge-session");
    std::fs::write(&path, "  badge-cred-123\n").expect("write");
    let parsed = Cli::try_parse_from([
        "commons",
        "--session-file",
        path.to_str().expect("utf8"),
        "channel-list",
    ])
    .expect("parse");
    assert_eq!(
        token_for(&parsed, dir.path()).expect("token"),
        Some("badge-cred-123".to_owned())
    );

    std::fs::write(&path, "   \n").expect("write empty");
    let empty_err = token_for(&parsed, dir.path())
        .expect_err("empty file")
        .to_string();
    assert!(
        empty_err.contains("empty") && empty_err.contains("badge-session"),
        "{empty_err}"
    );

    let missing_path = dir.path().join("missing-session");
    let missing = Cli::try_parse_from([
        "commons",
        "--session-file",
        missing_path.to_str().expect("utf8"),
        "channel-list",
    ])
    .expect("parse");
    let missing_err = token_for(&missing, dir.path())
        .expect_err("missing file")
        .to_string();
    assert!(
        missing_err.contains("missing-session") && missing_err.contains("--session-file"),
        "{missing_err}"
    );
}

#[test]
fn post_with_bare_digit_thread_id_suggests_t_prefix() {
    let err = Cli::try_parse_from(["commons", "post", "--thread", "1", "--body", "hi"])
        .err()
        .expect("invalid thread id")
        .to_string();
    assert!(err.contains("did you mean 't-1'?"), "{err}");
}

#[test]
fn wake_tick_accepts_codex_and_opencode_program_flags() {
    let parsed = Cli::try_parse_from([
        "commons",
        "wake-tick",
        "--codex",
        "/usr/local/bin/codex-stub",
        "--opencode",
        "/usr/local/bin/opencode-stub",
    ])
    .expect("wake-tick flags");
    let Command::WakeTick(args) = parsed.command else {
        panic!("expected wake-tick");
    };
    assert_eq!(args.codex, PathBuf::from("/usr/local/bin/codex-stub"));
    assert_eq!(args.opencode, PathBuf::from("/usr/local/bin/opencode-stub"));
}
