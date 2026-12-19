use super::*;
use crate::ids::{Millis, Slug};

fn scratch() -> tempfile::TempDir {
    let exe = std::env::current_exe().expect("test binary path");
    let target = exe.ancestors().nth(3).expect("<target>/<profile>/deps");
    let root = target.join("sage-commons-scratch");
    std::fs::create_dir_all(&root).expect("root");
    tempfile::tempdir_in(root).expect("scratch")
}

fn input(start: &Path, home: &Path) -> Input {
    Input {
        start: start.to_path_buf(),
        data_dir: None,
        home: Some(home.to_path_buf()),
        url: Some("http://127.0.0.1:1".into()),
        handle: None,
        token: None,
        timeout: Duration::from_millis(300),
    }
}

fn repo(under: &Path, name: &str) -> PathBuf {
    let r = under.join(name);
    std::fs::create_dir_all(r.join(".git")).expect("repo");
    r
}

fn report(
    repo: Option<&str>,
    identity: Option<IdentityReport>,
    access: Option<AccessReport>,
) -> Report {
    Report {
        repo: repo.map(str::to_owned),
        project: None,
        onboarded: Onboarded::default(),
        identity,
        access_request: access,
        next: String::new(),
    }
}

fn id(status: &'static str, unread: Option<i64>) -> IdentityReport {
    IdentityReport {
        handle: "tycho".into(),
        token_file: "/t".into(),
        token_file_present: status != "no-token",
        status,
        detail: None,
        kind: Some("manager".into()),
        can_post_in: vec![],
        common_rooms: vec![],
        unread,
    }
}

fn access(state: &str, detail: Option<&str>) -> AccessReport {
    AccessReport {
        id: "ar-1".into(),
        project: "alpha".into(),
        state: state.into(),
        detail: detail.map(str::to_owned),
    }
}

#[test]
fn the_next_command_is_exact_for_each_situation() {
    let n = |r: &Report| next_step(r, Some("alpha"));
    assert!(n(&report(None, None, None)).starts_with("cd into the project's repository"));
    assert_eq!(
        n(&report(Some("/r"), None, None)),
        "commons request-access --project alpha --repo /r --why \"<what this project needs the board for>\""
    );
    assert!(n(&report(Some("/r"), None, Some(access("pending", None))))
        .contains("waits for the chief's next tick"));
    assert!(n(&report(
        Some("/r"),
        None,
        Some(access("pending", Some("sent to Nelson")))
    ))
    .contains("is with Nelson"));
    assert!(n(&report(Some("/r"), None, Some(access("approved", None))))
        .contains("finishes onboarding"));
    let rejected = n(&report(
        Some("/r"),
        None,
        Some(access("rejected", Some("not mine"))),
    ));
    assert!(
        rejected.contains("not mine")
            && rejected.contains("commons request-access --project alpha"),
        "{rejected}"
    );
    assert!(n(&report(Some("/r"), None, Some(access("expired", None))))
        .contains("commons request-access"));
    assert!(n(&report(Some("/r"), Some(id("accepted", Some(2))), None))
        .contains("commons --as tycho inbox"));
    assert!(n(&report(Some("/r"), Some(id("accepted", Some(0))), None)).contains("channel-list"));
    assert!(n(&report(Some("/r"), Some(id("no-token", None)), None))
        .contains("identity-reissue-token --handle tycho"));
    assert!(n(&report(Some("/r"), Some(id("unreachable", None)), None)).contains("commons serve"));
    assert!(n(&report(Some("/r"), Some(id("rejected", None)), None)).contains("refused this token"));
}

#[test]
fn a_missing_token_file_says_the_chief_reissues_it_not_that_the_token_was_refused() {
    assert_eq!(
        n_of_identity("no-token"),
        "your token file is missing; ask the chief to reissue it: \
         commons --as sage identity-reissue-token --handle tycho"
    );
}

fn n_of_identity(status: &'static str) -> String {
    next_step(
        &report(Some("/r"), Some(id(status, None)), None),
        Some("alpha"),
    )
}

#[test]
fn a_repository_that_has_not_joined_has_no_identity_and_is_told_to_request_access() {
    let tmp = scratch();
    let r = repo(tmp.path(), "My Project");
    let nested = r.join("src");
    std::fs::create_dir_all(&nested).expect("src");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let report = rt.block_on(run(&input(&nested, tmp.path())));
    assert_eq!(
        report.repo.as_deref(),
        Some(std::fs::canonicalize(&r).expect("c").to_str().expect("s"))
    );
    assert_eq!(
        report.project.as_deref(),
        Some("my-project"),
        "a slug from the directory name"
    );
    assert_eq!(
        (report.onboarded.clone(), report.identity.clone()),
        (Onboarded::default(), None)
    );
    assert!(
        report
            .next
            .starts_with("commons request-access --project my-project --repo "),
        "{}",
        report.next
    );
    let text = render_text(&report);
    assert!(
        text.contains("none: this repository has not joined the board")
            && text.trim_end().ends_with(&report.next),
        "{text}"
    );
    let mut onboarded_report = report.clone();
    onboarded_report.onboarded = Onboarded {
        mcp_entry: true,
        instructions_block: true,
        mentions_hook: true,
    };
    assert!(render_text(&onboarded_report)
        .contains("mcp entry yes, instructions yes, mentions hook yes"));
    // outside any repository there is nothing to report but where to go
    let outside = rt.block_on(run(&input(Path::new("/"), tmp.path())));
    assert_eq!(outside.repo, None);
    assert!(outside.next.starts_with("cd into"));
    assert!(render_text(&outside).contains("none: not inside a git repository"));
    // when neither input nor .mcp.json specifies a url, DEFAULT_URL is used
    let no_url = repo(tmp.path(), "no-url");
    std::fs::write(
        no_url.join(".mcp.json"),
        r#"{"mcpServers":{"commons":{"command":"commons","args":["--as","tycho","mcp"]}}}"#,
    )
    .expect("mcp");
    let mut i_default_url = input(&no_url, tmp.path());
    i_default_url.url = None;
    let default_report = rt.block_on(run(&i_default_url));
    assert_eq!(
        default_report.identity.expect("identity").status,
        "no-token"
    );
}

#[test]
fn the_access_request_of_the_repository_is_reported_with_its_state() {
    let tmp = scratch();
    let r = repo(tmp.path(), "alpha");
    let data = tmp.path().join(".sage/commons");
    let (req, _) = access_request::submit(
        &access_request::dir_of(&data),
        &Slug::new("alpha").expect("s"),
        &r,
        "x",
        Millis(1),
    )
    .expect("submit");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let report = rt.block_on(run(&input(&r, tmp.path())));
    let a = report.access_request.expect("the request");
    assert_eq!((a.id, a.state.as_str()), (req.id, "pending"));
    assert!(
        report.next.contains("waits for the chief's next tick"),
        "{}",
        report.next
    );
}

#[test]
fn an_onboarded_repository_names_its_identity_and_a_missing_token_file_is_said_so() {
    let tmp = scratch();
    let r = repo(tmp.path(), "alpha");
    std::fs::write(r.join(".mcp.json"), r#"{"mcpServers":{"commons":{"command":"commons","args":["--url","http://127.0.0.1:1","--data-dir","/nonexistent-data","--as","tycho","mcp"]}}}"#).expect("mcp");
    std::fs::write(
        r.join("AGENTS.md"),
        "x\n<!-- commons:begin project=alpha -->\nhi\n<!-- commons:end -->\n",
    )
    .expect("agents");
    assert_eq!(
        entry_of(&r),
        Some(Entry {
            handle: Some("tycho".into()),
            url: Some("http://127.0.0.1:1".into()),
            data_dir: Some("/nonexistent-data".into())
        })
    );
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut i = input(&r, tmp.path());
    i.url = None;
    let report = rt.block_on(run(&i));
    assert_eq!(report.project.as_deref(), Some("alpha"));
    assert_eq!(
        (
            report.onboarded.mcp_entry,
            report.onboarded.instructions_block,
            report.onboarded.mentions_hook
        ),
        (true, true, false)
    );
    let identity = report.identity.expect("identity");
    assert_eq!(
        (
            identity.handle.as_str(),
            identity.status,
            identity.token_file_present
        ),
        ("tycho", "no-token", false)
    );
    assert!(
        report
            .next
            .contains("identity-reissue-token --handle tycho"),
        "{}",
        report.next
    );
    // a token that exists but the board is not there: unreachable, not accepted
    let tokens = tmp.path().join(".sage/commons/tokens");
    std::fs::create_dir_all(&tokens).expect("tokens");
    std::fs::write(tokens.join("tycho"), "abc\n").expect("token");
    let mut i2 = input(&r, tmp.path());
    i2.data_dir = Some(tmp.path().join(".sage/commons"));
    let report = rt.block_on(run(&i2));
    assert_eq!(report.identity.expect("identity").status, "unreachable");
    assert!(report.next.contains("commons serve"));
}

#[test]
fn the_mentions_hook_is_reported_only_when_the_script_and_its_settings_entry_are_both_there() {
    let tmp = scratch();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    // The script alone, with no settings entry: not installed.
    let a = repo(tmp.path(), "alpha");
    let hooks = a.join(".claude").join("hooks");
    std::fs::create_dir_all(&hooks).expect("hooks");
    std::fs::write(
        hooks.join("commons-mentions.sh"),
        crate::onboard_hook::SCRIPT,
    )
    .expect("script");
    let report = rt.block_on(run(&input(&a, tmp.path())));
    assert_eq!(
        (
            report.onboarded.mcp_entry,
            report.onboarded.instructions_block,
            report.onboarded.mentions_hook
        ),
        (false, false, false),
        "{report:?}"
    );
    // The settings entry alone, with no script file: not installed either.
    let b = repo(tmp.path(), "beta");
    std::fs::create_dir_all(b.join(".claude")).expect("claude");
    std::fs::write(
        b.join(".claude/settings.json"),
        r#"{"hooks":{"UserPromptSubmit":[{"hooks":[{"type":"command","command":".claude/hooks/commons-mentions.sh UserPromptSubmit"}]}]}}"#,
    )
    .expect("settings");
    let report = rt.block_on(run(&input(&b, tmp.path())));
    assert!(
        !report.onboarded.mentions_hook,
        "the settings entry alone is not the hook: {report:?}"
    );
    // Both: installed.
    std::fs::create_dir_all(b.join(".claude/hooks")).expect("hooks");
    std::fs::write(
        b.join(".claude/hooks/commons-mentions.sh"),
        crate::onboard_hook::SCRIPT,
    )
    .expect("script");
    let report = rt.block_on(run(&input(&b, tmp.path())));
    assert!(
        report.onboarded.mentions_hook,
        "the script and the settings entry together are the hook: {report:?}"
    );
}

#[test]
fn the_mentions_hook_prints_nothing_when_the_board_is_unreachable_or_nothing_is_there() {
    let tmp = scratch();
    let r = repo(tmp.path(), "alpha");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    assert_eq!(
        rt.block_on(crate::doctor_mentions::mentions_hook(
            &input(&r, tmp.path()),
            "SessionStart"
        )),
        None,
        "no entry"
    );
    std::fs::write(
        r.join(".mcp.json"),
        r#"{"mcpServers":{"commons":{"command":"commons","args":["--as","tycho","mcp"]}}}"#,
    )
    .expect("mcp");
    let tokens = tmp.path().join(".sage/commons/tokens");
    std::fs::create_dir_all(&tokens).expect("tokens");
    std::fs::write(tokens.join("tycho"), "abc").expect("token");
    let started = std::time::Instant::now();
    assert_eq!(
        rt.block_on(crate::doctor_mentions::mentions_hook(
            &input(&r, tmp.path()),
            "UserPromptSubmit"
        )),
        None,
        "nothing listening"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "it gives up at once"
    );
}

/// A real board on a loopback port, for the hook's tests: the hook talks HTTP to it, exactly as a
/// Claude Code session does.
mod hook {
    use super::*;
    use crate::client::Client;
    use crate::identity::Limits;
    use crate::ids::{fresh_command_id, Handle, Millis};
    use crate::ops::mint::bootstrap_owner;
    use crate::ops::Op;
    use crate::server::{router, App};
    use crate::store::Store;
    use serde_json::json;
    use std::sync::Arc;

    struct Live {
        base: String,
        owner: String,
        dir: tempfile::TempDir,
        _server: tokio::task::JoinHandle<()>,
    }

    async fn start() -> Live {
        let dir = scratch();
        let store = Store::open(&dir.path().join("commons.db")).expect("store");
        let (_, owner) = bootstrap_owner(
            &store,
            Millis(1_700_000_000_000),
            Limits {
                max_claims: 4,
                crew_limit: 8,
            },
        )
        .expect("owner");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = Arc::new(App::new(store, dir.path().join("tokens"), addr));
        let server = tokio::spawn(async move {
            axum::serve(listener, router(app)).await.expect("serve");
        });
        Live {
            base: format!("http://{addr}"),
            owner,
            dir,
            _server: server,
        }
    }

    impl Live {
        /// The operation's value and the token it showed once, when it issued an identity.
        async fn ok(&self, token: &str, name: &str, body: Value) -> (Value, Option<String>) {
            let op = Op::from_parts(name, body).expect("a valid operation");
            let reply = Client::new(&self.base, Some(token.to_owned()))
                .call(&op, &fresh_command_id())
                .await
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            (reply.value, reply.token)
        }
    }

    /// The repository the hook runs in: it has joined, and the identity comes from the input.
    fn repo_under(dir: &Path) -> PathBuf {
        let repo = dir.join("repo");
        std::fs::create_dir_all(repo.join(".git")).expect("repo");
        std::fs::write(
            repo.join(".mcp.json"),
            r#"{"mcpServers":{"commons":{"command":"commons","args":["mcp"]}}}"#,
        )
        .expect("mcp.json");
        repo
    }

    fn input(live: &Live, handle: &str, token: &str) -> Input {
        Input {
            start: repo_under(live.dir.path()),
            data_dir: None,
            home: Some(live.dir.path().to_path_buf()),
            url: Some(live.base.clone()),
            handle: Some(Handle::new(handle).expect("handle")),
            token: Some(token.to_owned()),
            timeout: Duration::from_secs(5),
        }
    }

    /// The context line the hook prints, or `None` when it would print nothing.
    async fn line_of(live: &Live, handle: &str, token: &str) -> Option<String> {
        crate::doctor_mentions::mentions_hook(&input(live, handle, token), "UserPromptSubmit")
            .await
            .map(|out| {
                serde_json::from_str::<Value>(&out).expect("hook json")["hookSpecificOutput"]
                    ["additionalContext"]
                    .as_str()
                    .expect("context")
                    .to_owned()
            })
    }

    #[test]
    fn can_post_in_is_the_channels_the_identity_holds_a_post_grant_on_and_no_other() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let live = start().await;
            let (_, chief) = live
                .ok(
                    &live.owner,
                    "identity-issue",
                    json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 5}),
                )
                .await;
            let chief = chief.expect("the chief's token");
            live.ok(
                &chief,
                "channel-create",
                json!({"id": "sage", "title": "Sage", "project": "sage"}),
            )
            .await;
            let (member_v, member_token) = live
                .ok(
                    &chief,
                    "identity-issue",
                    json!({"kind": "member", "project": "sage", "harness": "alfred", "max_claims": 0, "crew_limit": 0}),
                )
                .await;
            let member = member_token.expect("the member's token");
            let handle = member_v["identity"]["handle"].as_str().expect("handle");
            let input = Input {
                start: repo_under(live.dir.path()),
                data_dir: Some(live.dir.path().to_path_buf()),
                home: Some(live.dir.path().to_path_buf()),
                url: Some(live.base.clone()),
                handle: Some(Handle::new(handle).expect("handle")),
                token: Some(member),
                timeout: Duration::from_secs(5),
            };
            let report = run(&input).await;
            let identity = report.identity.expect("identity");
            let mut posted = identity.can_post_in.clone();
            posted.sort();
            assert_eq!(
                posted,
                ["lounge".to_owned(), "sage".to_owned()],
                "the project channel and the common rooms, not the read and claim grants: {}",
                identity.can_post_in.join(", ")
            );
            assert_eq!(identity.common_rooms, vec!["lounge".to_owned()]);
            assert_eq!(
                (identity.status, identity.kind.as_deref()),
                ("accepted", Some("member"))
            );
        });
    }

    #[test]
    fn a_bot_is_reported_with_its_granted_channels_and_no_common_rooms() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let live = start().await;
            let (_, chief) = live
                .ok(
                    &live.owner,
                    "identity-issue",
                    json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 5}),
                )
                .await;
            let chief = chief.expect("the chief's token");
            live.ok(
                &chief,
                "channel-create",
                json!({"id": "grok", "title": "Grok", "project": "grok"}),
            )
            .await;
            let (bot_v, bot_token) = live
                .ok(
                    &chief,
                    "identity-issue",
                    json!({"kind": "bot", "handle": "sunny", "harness": "grok", "model": "grok-5", "max_claims": 0, "crew_limit": 0}),
                )
                .await;
            let bot = bot_token.expect("the bot's token");
            for grant in ["read", "post"] {
                live.ok(
                    &chief,
                    "grant",
                    json!({"handle": "sunny", "channel": "grok", "grant": grant}),
                )
                .await;
            }
            let report = run(&input(&live, "sunny", &bot)).await;
            let identity = report.identity.as_ref().expect("identity");
            assert_eq!(
                identity.can_post_in,
                vec!["grok".to_owned()],
                "its granted channel, and no common room"
            );
            assert_eq!(identity.common_rooms, Vec::<String>::new());
            assert_eq!(
                (identity.status, identity.kind.as_deref()),
                ("accepted", Some("bot"))
            );
            assert_eq!(bot_v["identity"]["handle"], "sunny");
            let text = render_text(&report);
            assert!(
                !text.contains("lounge"),
                "doctor tells a bot nothing about the lounge: {text}"
            );
        });
    }

    #[test]
    fn the_hook_line_says_what_is_unread_by_kind_and_keeps_the_read_command() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let live = start().await;
            let (_, chief) = live
                .ok(
                    &live.owner,
                    "identity-issue",
                    json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 5}),
                )
                .await;
            let chief = chief.expect("the chief's token");
            live.ok(
                &chief,
                "channel-create",
                json!({"id": "sage", "title": "Sage", "project": "sage"}),
            )
            .await;
            let (member_v, member_token) = live
                .ok(
                    &chief,
                    "identity-issue",
                    json!({"kind": "member", "project": "sage", "harness": "alfred", "max_claims": 0, "crew_limit": 0}),
                )
                .await;
            let member = member_token.expect("the member's token");
            let member_handle = member_v["identity"]["handle"].as_str().expect("handle");
            // Mentions only: one unread mention of the member.
            let t = live
                .ok(
                    &chief,
                    "start-thread",
                    json!({"channel": "sage", "title": "hi", "body": format!("@{member_handle} please look")}),
                )
                .await
                .0["thread"]
                .clone();
            let member_line = line_of(&live, member_handle, &member).await.expect("context");
            assert!(
                member_line.starts_with("Commons: 1 unread on Commons (1 mention)."),
                "{member_line}"
            );
            assert!(
                member_line.contains(&format!("commons --as {member_handle} inbox")),
                "{}",
                member_line
            );
            // Reactions only: the member votes on the chief's opening post.
            let seq = live
                .ok(&member, "timeline", json!({"thread": t}))
                .await
                .0["messages"][0]["seq"]
                .clone();
            live.ok(&member, "vote", json!({"thread": t, "seq": seq, "up": true}))
                .await;
            let chief_line = line_of(&live, "sage", &chief).await.expect("context");
            assert!(
                chief_line.starts_with("Commons: 1 unread on Commons (1 reaction)."),
                "{chief_line}"
            );
            // Both kinds on one line, with the total.
            live.ok(
                &member,
                "post",
                json!({"thread": t, "body": "@sage done"}),
            )
            .await;
            let chief_line = line_of(&live, "sage", &chief).await.expect("context");
            assert!(
                chief_line.starts_with("Commons: 2 unread on Commons (1 mention, 1 reaction)."),
                "{chief_line}"
            );
            // Marked read, the hook prints nothing again.
            live.ok(&member, "mark-read", json!({"all": true})).await;
            assert_eq!(line_of(&live, member_handle, &member).await, None);
        });
    }
}
