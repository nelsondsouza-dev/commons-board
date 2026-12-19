use super::*;
use crate::ids::Kind;
use std::os::unix::fs::PermissionsExt as _;

fn scratch() -> tempfile::TempDir {
    let exe = std::env::current_exe().expect("test binary path");
    let target = exe.ancestors().nth(3).expect("<target>/<profile>/deps");
    let root = target.join("sage-commons-scratch");
    std::fs::create_dir_all(&root).expect("scratch root");
    tempfile::tempdir_in(root).expect("scratch")
}

fn repo(under: &Path, name: &str) -> PathBuf {
    let r = under.join(name);
    std::fs::create_dir_all(r.join(".git")).expect("repo");
    r
}

fn slug(s: &str) -> Slug {
    Slug::new(s).expect("slug")
}

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).expect("meta").permissions().mode() & 0o777
}

#[test]
fn a_request_is_written_privately_one_per_repository_and_a_repeat_updates_it() {
    let tmp = scratch();
    let dir = dir_of(&tmp.path().join("commons"));
    let a = repo(tmp.path(), "a");
    let (first, how) =
        submit(&dir, &slug("alpha"), &a, "need the board", Millis(10)).expect("submit");
    assert_eq!(how, Submitted::Created);
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&path_of(&dir, &first.id)), 0o600);
    assert_eq!(first.repo, std::fs::canonicalize(&a).expect("canon"));
    let (again, how) =
        submit(&dir, &slug("alpha"), &a, "a better reason", Millis(20)).expect("repeat");
    assert_eq!(
        (how, again.id.clone()),
        (Submitted::Updated, first.id.clone())
    );
    assert_eq!(
        (again.created_at, again.updated_at, again.why.as_str()),
        (Millis(10), Millis(20), "a better reason")
    );
    assert_eq!(list(&dir).len(), 1, "still one file for the repository");
    // the same repository by another spelling is the same request
    let spelled = a.join("..").join("a");
    assert_eq!(
        submit(&dir, &slug("alpha"), &spelled, "x", Millis(30))
            .expect("same")
            .1,
        Submitted::Updated
    );
    // a new project name on a pending request resets an escalation: it asks something else now
    decide(&dir, &first.id, &RequestEvent::Escalate).expect("escalate");
    let (renamed, _) = submit(&dir, &slug("beta"), &a, "x", Millis(40)).expect("rename");
    assert_eq!(renamed.state, RequestState::Pending { escalated: false });
}

#[test]
fn the_repository_must_exist_be_a_git_repository_and_the_reason_be_bounded() {
    let tmp = scratch();
    let dir = dir_of(tmp.path());
    let plain = tmp.path().join("plain");
    std::fs::create_dir_all(&plain).expect("plain");
    let refused = |r: Result<_, AccessError>| match r {
        Err(AccessError::Refused(m)) => m,
        other => panic!("{other:?}"),
    };
    let m = refused(submit(
        &dir,
        &slug("p"),
        &tmp.path().join("missing"),
        "x",
        Millis(1),
    ));
    assert!(
        m.contains("cannot be used as a repository") && m.contains("--repo <path>"),
        "{m}"
    );
    let m = refused(submit(&dir, &slug("p"), &plain, "x", Millis(1)));
    assert!(
        m.contains("not a git repository") && m.contains("git init"),
        "{m}"
    );
    let r = repo(tmp.path(), "r");
    assert!(refused(submit(&dir, &slug("p"), &r, "  ", Millis(1))).contains("`--why` is empty"));
    let long = "x".repeat(REQUEST_REASON_BYTES + 1);
    assert!(refused(submit(&dir, &slug("p"), &r, &long, Millis(1))).contains("the most is 512"));
    assert!(!dir.exists(), "a refused request leaves nothing behind");
    // a worktree (`.git` is a file) is a git checkout for the purpose of asking
    let wt = tmp.path().join("wt");
    std::fs::create_dir_all(&wt).expect("wt");
    std::fs::write(wt.join(".git"), "gitdir: /x\n").expect("file");
    submit(&dir, &slug("p"), &wt, "x", Millis(1)).expect("a worktree may ask");
}

#[test]
fn the_ceiling_of_pending_requests_holds_but_an_update_and_a_decided_one_do_not_count() {
    let tmp = scratch();
    let dir = dir_of(tmp.path());
    for n in 0..PENDING_ACCESS_REQUESTS {
        let r = repo(tmp.path(), &format!("r{n}"));
        submit(
            &dir,
            &slug("p"),
            &r,
            "x",
            Millis(i64::try_from(n).expect("n")),
        )
        .expect("under the ceiling");
    }
    let one_more = repo(tmp.path(), "one-more");
    let Err(AccessError::Refused(m)) = submit(&dir, &slug("p"), &one_more, "x", Millis(99)) else {
        panic!("over the ceiling was accepted");
    };
    assert!(
        m.contains("the most there may be") && m.contains("commons reject"),
        "{m}"
    );
    // a repeat for a repository already waiting is an update, not a new one
    let first = tmp.path().join("r0");
    assert_eq!(
        submit(&dir, &slug("p"), &first, "again", Millis(100))
            .expect("update")
            .1,
        Submitted::Updated
    );
    // deciding one frees a place
    let id = id_of(&std::fs::canonicalize(&first).expect("canon"));
    decide(
        &dir,
        &id,
        &RequestEvent::Reject {
            by: Kind::Owner,
            rule: slug("owner"),
            reason: "no".into(),
            at: Millis(101),
        },
    )
    .expect("reject");
    submit(&dir, &slug("p"), &one_more, "x", Millis(102)).expect("a place is free");
}

#[test]
fn an_approved_request_is_not_asked_again_and_a_rejected_one_may_be() {
    let tmp = scratch();
    let dir = dir_of(tmp.path());
    let r = repo(tmp.path(), "r");
    let (req, _) = submit(&dir, &slug("p"), &r, "x", Millis(1)).expect("submit");
    decide(
        &dir,
        &req.id,
        &RequestEvent::Reject {
            by: Kind::Owner,
            rule: slug("owner"),
            reason: "later".into(),
            at: Millis(2),
        },
    )
    .expect("reject");
    let (second, how) =
        submit(&dir, &slug("p"), &r, "I need it now", Millis(3)).expect("ask again");
    assert_eq!(
        (how, second.state.clone(), second.created_at),
        (
            Submitted::Created,
            RequestState::Pending { escalated: false },
            Millis(3)
        )
    );
    decide(
        &dir,
        &req.id,
        &RequestEvent::Approve {
            by: Kind::Chief,
            rule: slug("onboard-own-repo"),
            at: Millis(4),
        },
    )
    .expect("approve");
    let Err(AccessError::Refused(m)) = submit(&dir, &slug("p"), &r, "x", Millis(5)) else {
        panic!("an approved request was asked again");
    };
    assert!(
        m.contains("was approved already") && m.contains("commons doctor"),
        "{m}"
    );
}

#[test]
fn a_decision_is_made_once_under_the_lock_and_the_chief_cannot_decide_an_escalated_request() {
    let tmp = scratch();
    let dir = dir_of(tmp.path());
    let r = repo(tmp.path(), "r");
    let (req, _) = submit(&dir, &slug("p"), &r, "x", Millis(1)).expect("submit");
    decide(&dir, &req.id, &RequestEvent::Escalate).expect("escalate");
    let approve = |by| RequestEvent::Approve {
        by,
        rule: slug("owner"),
        at: Millis(2),
    };
    let Err(AccessError::Machine(m)) = decide(&dir, &req.id, &approve(Kind::Chief)) else {
        panic!("the chief decided an escalated request");
    };
    assert!(
        m.contains("sent to Nelson") && m.contains("commons approve"),
        "{m}"
    );
    decide(&dir, &req.id, &approve(Kind::Owner)).expect("the owner decides");
    let Err(AccessError::Machine(m)) = decide(
        &dir,
        &req.id,
        &RequestEvent::Reject {
            by: Kind::Owner,
            rule: slug("owner"),
            reason: "x".into(),
            at: Millis(3),
        },
    ) else {
        panic!("a decided request changed");
    };
    assert!(m.contains("already approved"), "{m}");
    // two threads deciding at once: exactly one wins
    let (req2, _) =
        submit(&dir, &slug("q"), &repo(tmp.path(), "r2"), "x", Millis(4)).expect("second");
    let wins: usize = std::thread::scope(|s| {
        let handles: Vec<_> = (0..8)
            .map(|n| {
                let (dir, id) = (dir.clone(), req2.id.clone());
                s.spawn(move || {
                    decide(
                        &dir,
                        &id,
                        &RequestEvent::Approve {
                            by: Kind::Owner,
                            rule: slug("owner"),
                            at: Millis(10 + n),
                        },
                    )
                    .is_ok()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| usize::from(h.join().expect("join")))
            .sum()
    });
    assert_eq!(wins, 1);
}

#[test]
fn a_pending_access_request_expires_after_exactly_one_week() {
    assert_eq!(crate::limits::REQUEST_TTL_SECS, 604_800);
}

#[test]
fn a_reason_of_exactly_the_ceiling_is_accepted_and_one_byte_more_is_refused() {
    let tmp = scratch();
    let dir = dir_of(tmp.path());
    let r = repo(tmp.path(), "r");
    let at = "x".repeat(REQUEST_REASON_BYTES);
    let (req, how) = submit(&dir, &slug("p"), &r, &at, Millis(1)).expect("exactly the ceiling");
    assert_eq!(
        (how, req.why.len()),
        (Submitted::Created, REQUEST_REASON_BYTES)
    );
    let over = "x".repeat(REQUEST_REASON_BYTES + 1);
    let Err(AccessError::Refused(m)) = submit(&dir, &slug("p"), &r, &over, Millis(2)) else {
        panic!("one byte over the ceiling was accepted");
    };
    assert!(
        m.contains(&format!(
            "`--why` is {} bytes; the most is {REQUEST_REASON_BYTES}",
            REQUEST_REASON_BYTES + 1
        )),
        "{m}"
    );
}

#[test]
fn a_directory_without_the_read_bit_lists_nothing_but_one_request_is_still_readable() {
    let tmp = scratch();
    let dir = dir_of(tmp.path());
    let (req, _) =
        submit(&dir, &slug("p"), &repo(tmp.path(), "r"), "x", Millis(1)).expect("submit");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o300)).expect("chmod");
    assert!(list(&dir).is_empty(), "read_dir fails without the read bit");
    assert!(
        get(&dir, &req.id).is_some(),
        "the file itself is still readable through the execute bit"
    );
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("restore");
}

#[test]
fn a_directory_that_cannot_take_the_lock_refuses_to_ask_and_names_the_directory() {
    let tmp = scratch();
    let dir = dir_of(tmp.path());
    std::fs::create_dir_all(&dir).expect("the requests directory, empty, without a lock file");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).expect("chmod");
    let Err(e) = submit(&dir, &slug("p"), &repo(tmp.path(), "r"), "x", Millis(1)) else {
        panic!("a directory nobody may write to took a request");
    };
    let m = e.to_string();
    assert!(
        m.contains("cannot open the lock") && m.contains(&dir.display().to_string()),
        "{m}"
    );
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("restore");
    let (req, _) = submit(&dir, &slug("p"), &repo(tmp.path(), "r"), "x", Millis(2))
        .expect("the same request once writable");
    // and the lock file it made is what a second decision holds while it decides
    let second = decide(&dir, &req.id, &RequestEvent::Escalate).expect("decide");
    assert_eq!(second.state, RequestState::Pending { escalated: true });
}

#[test]
fn a_decision_that_cannot_write_the_file_refuses_and_changes_nothing() {
    let tmp = scratch();
    let dir = dir_of(tmp.path());
    let (req, _) =
        submit(&dir, &slug("p"), &repo(tmp.path(), "r"), "x", Millis(1)).expect("submit");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).expect("chmod");
    let Err(e) = decide(&dir, &req.id, &RequestEvent::Escalate) else {
        panic!("a directory nobody may write to accepted a decision");
    };
    let m = e.to_string();
    assert!(
        m.contains("cannot write the request") && m.contains(&dir.display().to_string()),
        "{m}"
    );
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("restore");
    let decided = decide(&dir, &req.id, &RequestEvent::Escalate).expect("decide once writable");
    assert_eq!(decided.state, RequestState::Pending { escalated: true });
}

#[test]
fn a_decision_refuses_an_unknown_id_and_words_each_machine_refusal() {
    let tmp = scratch();
    let dir = dir_of(tmp.path());
    let (req, _) =
        submit(&dir, &slug("p"), &repo(tmp.path(), "r"), "x", Millis(1)).expect("submit");
    let Err(e) = decide(&dir, "ar-000000000000", &RequestEvent::Escalate) else {
        panic!("an unknown id was decided");
    };
    assert!(
        e.to_string()
            .contains("no access request `ar-000000000000`")
            && e.to_string().contains("commons doctor --requests"),
        "{e}"
    );
    decide(&dir, &req.id, &RequestEvent::Escalate).expect("escalate");
    let Err(e) = decide(&dir, &req.id, &RequestEvent::Escalate) else {
        panic!("an escalated request was escalated again");
    };
    assert!(e.to_string().contains("already with Nelson"), "{e}");
    let Err(e) = decide(
        &dir,
        &req.id,
        &RequestEvent::Approve {
            by: Kind::Manager,
            rule: slug("owner"),
            at: Millis(2),
        },
    ) else {
        panic!("a non-decider decided a request");
    };
    assert!(
        e.to_string().contains("a manager may not decide a request")
            && e.to_string().contains("only the owner and the chief do"),
        "{e}"
    );
}

#[test]
fn a_request_file_at_the_size_ceiling_is_read_and_one_byte_over_is_ignored() {
    assert_eq!(FILE_MAX_BYTES, 16_384);
    let tmp = scratch();
    let dir = dir_of(tmp.path());
    let (req, _) =
        submit(&dir, &slug("p"), &repo(tmp.path(), "r"), "x", Millis(1)).expect("submit");
    let path = path_of(&dir, &req.id);
    let text = std::fs::read_to_string(&path).expect("read the written request");
    assert!(text.len() < 16_384);
    let padded = |bytes: u64| {
        let target = usize::try_from(bytes).expect("fits");
        format!("{text}{}", " ".repeat(target - text.len()))
    };
    std::fs::write(&path, padded(16_384)).expect("exactly the ceiling");
    assert!(
        get(&dir, &req.id).is_some(),
        "a file of exactly the ceiling is read"
    );
    std::fs::write(&path, padded(16_385)).expect("one byte over");
    assert!(
        get(&dir, &req.id).is_none(),
        "a file one byte over the ceiling is ignored"
    );
    assert!(list(&dir).is_empty());
}

#[test]
fn a_symlink_named_like_a_request_is_not_read_even_when_it_points_at_one() {
    let tmp = scratch();
    let dir = dir_of(tmp.path());
    let (req, _) =
        submit(&dir, &slug("p"), &repo(tmp.path(), "r"), "x", Millis(1)).expect("submit");
    let linked = "ar-111111111111";
    std::os::unix::fs::symlink(path_of(&dir, &req.id), path_of(&dir, linked)).expect("symlink");
    assert!(get(&dir, linked).is_none());
    assert_eq!(
        list(&dir).iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        [req.id.as_str()]
    );
}

#[test]
fn only_ar_and_twelve_lowercase_hex_digits_name_a_request_file() {
    let tmp = scratch();
    let dir = dir_of(tmp.path());
    let (req, _) =
        submit(&dir, &slug("p"), &repo(tmp.path(), "r"), "x", Millis(1)).expect("submit");
    let good = std::fs::read_to_string(path_of(&dir, &req.id)).expect("read the written request");
    let lookalikes = [
        "ar-ABCDEF012345",
        "xx-abcdef012345",
        "ar-zzzzzzzzzzzz",
        "ar-abcdef01234",
        "ar-abcdef0123456",
        "abcdef012345",
    ];
    for bad in lookalikes {
        std::fs::write(path_of(&dir, bad), &good).expect("a look-alike file");
    }
    assert_eq!(
        list(&dir).iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        [req.id.as_str()]
    );
    for bad in lookalikes {
        assert!(get(&dir, bad).is_none(), "{bad} named a request");
    }
}

#[test]
fn files_that_are_not_requests_are_ignored_and_ids_are_checked_before_they_name_a_path() {
    let tmp = scratch();
    let dir = dir_of(tmp.path());
    let r = repo(tmp.path(), "r");
    let (req, _) = submit(&dir, &slug("p"), &r, "x", Millis(1)).expect("submit");
    std::fs::write(dir.join("ar-000000000000.json"), "{not json").expect("junk");
    std::fs::write(dir.join("notes.json"), "{}").expect("other");
    std::fs::write(
        dir.join("ar-ffffffffffff.json"),
        "x".repeat(usize::try_from(FILE_MAX_BYTES).expect("n") + 1),
    )
    .expect("big");
    assert_eq!(
        list(&dir).iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        [req.id.as_str()]
    );
    assert!(get(&dir, "../../etc/passwd").is_none());
    assert!(get(&dir, "ar-ZZZZZZZZZZZZ").is_none());
    assert!(get(&dir, &req.id).is_some());
    record_onboarded(&dir, &req.id, &serde_json::json!({"channel": "created"})).expect("record");
    assert_eq!(
        get(&dir, &req.id).expect("req").onboarded,
        Some(serde_json::json!({"channel": "created"}))
    );
}
