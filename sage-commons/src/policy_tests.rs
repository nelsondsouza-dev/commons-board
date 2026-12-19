use super::*;
use crate::ids::{Grant, Kind, Millis};
use crate::request::{RequestState, Requester};

fn slug(s: &str) -> Slug {
    Slug::new(s).expect("slug")
}

fn good() -> RepoFacts {
    RepoFacts {
        canonical: true,
        direct_child_of_projects: true,
        owned_by_nelson: true,
        git_checkout: true,
        origin: Some("git@github.com:example-org/alfred.git".into()),
    }
}

fn orgs() -> Vec<String> {
    owner_github_orgs_from(Some("example-org, other-example-org"))
}

#[test]
fn every_verdict_reports_the_rule_that_made_it() {
    assert_eq!(
        Verdict::Approve {
            rule: "onboard-own-repo"
        }
        .rule(),
        "onboard-own-repo"
    );
    assert_eq!(
        Verdict::Reject {
            rule: "req-over-ceiling",
            reason: "a worker may never hold `manage`".into(),
        }
        .rule(),
        "req-over-ceiling"
    );
    assert_eq!(
        Verdict::Escalate {
            rule: "req-other",
            why: "not the chief's to decide".into(),
        }
        .rule(),
        "req-other"
    );
    assert_eq!(Verdict::Approve { rule: rules::OWNER }.rule(), rules::OWNER);
}

#[test]
fn every_rule_name_is_a_slug_and_unique() {
    let mut seen = std::collections::BTreeSet::new();
    for r in rules::ALL {
        assert_eq!(rule_slug(r).as_str(), *r);
        assert!(seen.insert(*r), "{r} twice");
    }
}

#[test]
fn owner_github_orgs_parses_comma_separated_values_and_defaults_empty() {
    assert!(owner_github_orgs_from(None).is_empty());
    assert!(owner_github_orgs_from(Some("  ,  ")).is_empty());
    assert_eq!(
        owner_github_orgs_from(Some(" Example-Org , other-example-org , ")),
        vec!["example-org".to_owned(), "other-example-org".to_owned()]
    );
    assert_eq!(
        github_org("https://github.com/example-org/sage.git").as_deref(),
        Some("example-org")
    );
    // When unset, onboarding fails closed (escalates rather than approving).
    assert_eq!(
        onboarding_with_orgs(&slug("alpha"), &good(), &[]).rule(),
        "onboard-origin-not-nelsons-org"
    );
}

#[test]
fn github_org_reads_the_three_url_forms_and_refuses_the_rest() {
    for (url, org) in [
        ("git@github.com:Example-Org/alfred.git", Some("example-org")),
        ("https://github.com/example-org/sage", Some("example-org")),
        (
            "https://user:tok@github.com/example-org/sage.git",
            Some("example-org"),
        ),
        (
            "ssh://git@github.com/example-org/sage.git",
            Some("example-org"),
        ),
        ("https://gitlab.com/example-org/sage.git", None),
        ("https://github.com.evil.example/example-org/sage.git", None),
        ("https://evil.example/github.com/example-org/sage.git", None),
        ("git@github.com.evil.example:example-org/sage.git", None),
        ("https://github.com/example-org", None),
        ("https://github.com//sage", None),
        ("git@github.com:example-org/.git", None),
        ("https://github.com/example-org/.git", None),
        ("/home/example/elsewhere", None),
        ("", None),
    ] {
        assert_eq!(github_org(url).as_deref(), org, "{url}");
    }
}

#[test]
fn origin_url_reads_only_the_origin_remote() {
    let config = "[core]\n\turl = nope\n[remote \"upstream\"]\n\turl = https://github.com/x/y\n[remote \"origin\"]\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n\turl = https://github.com/example-org/a.git\n[branch \"main\"]\n\turl = also-nope\n";
    assert_eq!(
        origin_url(config).as_deref(),
        Some("https://github.com/example-org/a.git")
    );
    assert_eq!(origin_url("[remote \"upstream\"]\nurl = u\n"), None);
    assert_eq!(origin_url("[remote \"origin\" extra]\nurl = u\n"), None);
}

#[test]
fn a_repository_that_passes_every_check_is_approved_by_the_named_rule() {
    assert_eq!(
        onboarding_with_orgs(&slug("alpha"), &good(), &orgs()),
        Onboarding::Approve {
            rule: "onboard-own-repo"
        }
    );
}

#[test]
fn each_failed_check_escalates_under_its_own_rule() {
    let cases: Vec<(&str, RepoFacts, Slug)> = vec![
        ("onboard-reserved-project", good(), slug("sage")),
        ("onboard-reserved-project", good(), slug("lounge")),
        (
            "onboard-repo-moved",
            RepoFacts {
                canonical: false,
                ..good()
            },
            slug("a"),
        ),
        (
            "onboard-outside-projects-dir",
            RepoFacts {
                direct_child_of_projects: false,
                ..good()
            },
            slug("a"),
        ),
        (
            "onboard-not-owned-by-nelson",
            RepoFacts {
                owned_by_nelson: false,
                ..good()
            },
            slug("a"),
        ),
        (
            "onboard-not-a-git-checkout",
            RepoFacts {
                git_checkout: false,
                ..good()
            },
            slug("a"),
        ),
        (
            "onboard-origin-not-nelsons-org",
            RepoFacts {
                origin: Some("https://github.com/someone/x.git".into()),
                ..good()
            },
            slug("a"),
        ),
        (
            "onboard-origin-not-nelsons-org",
            RepoFacts {
                origin: None,
                ..good()
            },
            slug("a"),
        ),
        (
            "onboard-origin-not-nelsons-org",
            RepoFacts {
                origin: Some("https://gitlab.com/example-org/x.git".into()),
                ..good()
            },
            slug("a"),
        ),
    ];
    for (rule, facts, project) in cases {
        match onboarding_with_orgs(&project, &facts, &orgs()) {
            Onboarding::Escalate { rule: got, why } => {
                assert_eq!(got, rule, "{facts:?}");
                assert!(!why.is_empty());
            }
            other => panic!("{facts:?} gave {other:?}"),
        }
    }
}

/// A scratch directory under the build's target directory, never `/tmp` (a RAM disk here).
fn scratch() -> tempfile::TempDir {
    let exe = std::env::current_exe().expect("test binary path");
    let target = exe.ancestors().nth(3).expect("<target>/<profile>/deps");
    let root = target.join("sage-commons-scratch");
    std::fs::create_dir_all(&root).expect("scratch root");
    tempfile::tempdir_in(root).expect("scratch")
}

fn my_uid(p: &Path) -> u32 {
    std::fs::metadata(p).expect("meta").uid()
}

fn git_repo(at: &Path, origin: Option<&str>) {
    std::fs::create_dir_all(at.join(".git")).expect("git dir");
    let config = origin.map_or(String::new(), |o| {
        format!("[remote \"origin\"]\n\turl = {o}\n")
    });
    std::fs::write(at.join(".git").join("config"), config).expect("config");
}

#[test]
fn gather_reads_a_real_repository_directly_under_the_projects_directory() {
    let home = scratch();
    let projects = projects_root(home.path());
    let repo = projects.join("alpha");
    git_repo(&repo, Some("https://github.com/example-org/alpha.git"));
    let canon = std::fs::canonicalize(&repo).expect("canon");
    let facts = RepoFacts::gather(&canon, &projects, my_uid(home.path()));
    assert_eq!(
        facts,
        RepoFacts {
            canonical: true,
            direct_child_of_projects: true,
            owned_by_nelson: true,
            git_checkout: true,
            origin: Some("https://github.com/example-org/alpha.git".into()),
        }
    );
    assert_eq!(
        onboarding_with_orgs(&slug("alpha"), &facts, &orgs()),
        Onboarding::Approve {
            rule: "onboard-own-repo"
        }
    );
}

#[test]
fn gather_refuses_the_look_alikes_a_repository_outside_a_deeper_one_a_foreign_uid_a_link_and_a_worktree(
) {
    let home = scratch();
    let projects = projects_root(home.path());
    let uid = my_uid(home.path());
    let other = home.path().join("elsewhere").join("beta");
    git_repo(&other, Some("https://github.com/example-org/beta.git"));
    let canon_other = std::fs::canonicalize(&other).expect("canon");
    assert!(
        !RepoFacts::gather(&canon_other, &projects, uid).direct_child_of_projects,
        "outside the projects directory"
    );
    let deep = projects.join("alpha").join("sub");
    git_repo(&deep, Some("https://github.com/example-org/sub.git"));
    let canon_deep = std::fs::canonicalize(&deep).expect("canon");
    assert!(
        !RepoFacts::gather(&canon_deep, &projects, uid).direct_child_of_projects,
        "a grandchild is not a project root"
    );
    let repo = projects.join("gamma");
    git_repo(&repo, Some("https://github.com/example-org/gamma.git"));
    let canon = std::fs::canonicalize(&repo).expect("canon");
    assert!(
        !RepoFacts::gather(&canon, &projects, uid.wrapping_add(1)).owned_by_nelson,
        "another user's uid"
    );
    // a symlink in the projects directory is not its own canonical path
    std::os::unix::fs::symlink(&canon_other, projects.join("link")).expect("link");
    let linked = RepoFacts::gather(&projects.join("link"), &projects, uid);
    assert!(
        !linked.canonical && !linked.direct_child_of_projects,
        "{linked:?}"
    );
    // a worktree has a `.git` file, not a directory
    let wt = projects.join("wt");
    std::fs::create_dir_all(&wt).expect("wt");
    std::fs::write(wt.join(".git"), "gitdir: /elsewhere\n").expect("gitfile");
    let facts = RepoFacts::gather(&std::fs::canonicalize(&wt).expect("c"), &projects, uid);
    assert!(!facts.git_checkout && facts.origin.is_none(), "{facts:?}");
    // a config that is a link to somewhere is not read
    let sly = projects.join("sly");
    std::fs::create_dir_all(sly.join(".git")).expect("sly");
    std::os::unix::fs::symlink(
        repo.join(".git").join("config"),
        sly.join(".git").join("config"),
    )
    .expect("cfg link");
    let facts = RepoFacts::gather(&std::fs::canonicalize(&sly).expect("c"), &projects, uid);
    assert_eq!(facts.origin, None, "{facts:?}");
}

#[test]
fn a_git_config_is_read_up_to_its_size_ceiling_and_not_one_byte_over() {
    assert_eq!(CONFIG_MAX_BYTES, 65_536);
    let home = scratch();
    let projects = projects_root(home.path());
    let uid = my_uid(home.path());
    let origin = "https://github.com/example-org/padded.git";
    let repo = projects.join("padded");
    git_repo(&repo, Some(origin));
    let canon = std::fs::canonicalize(&repo).expect("canon");
    let config = repo.join(".git").join("config");
    let base = std::fs::read_to_string(&config).expect("base config");
    let padded = |bytes: u64| {
        let target = usize::try_from(bytes).expect("fits");
        format!("{base}{}", "#".repeat(target - base.len()))
    };
    std::fs::write(&config, padded(65_536)).expect("exactly the ceiling");
    assert_eq!(
        RepoFacts::gather(&canon, &projects, uid).origin.as_deref(),
        Some(origin),
        "a config of exactly the ceiling is read"
    );
    std::fs::write(&config, padded(65_537)).expect("one byte over");
    assert_eq!(
        RepoFacts::gather(&canon, &projects, uid).origin,
        None,
        "a config one byte over the ceiling is not read"
    );
}

#[test]
fn a_repository_without_its_own_git_config_is_not_nelsons() {
    let home = scratch();
    let projects = projects_root(home.path());
    let repo = projects.join("no-config");
    std::fs::create_dir_all(repo.join(".git")).expect("git dir");
    let canon = std::fs::canonicalize(&repo).expect("canon");
    let facts = RepoFacts::gather(&canon, &projects, my_uid(home.path()));
    assert!(!facts.owned_by_nelson, "{facts:?}");
    assert_eq!(
        onboarding_with_orgs(&slug("no-config"), &facts, &orgs()).rule(),
        "onboard-not-owned-by-nelson"
    );
}

fn view(detail: RequestDetail, kind: Kind) -> RequestView {
    RequestView {
        id: 1,
        thread: 1,
        channel: slug("alpha"),
        requester: Requester {
            handle: "tycho".into(),
            kind,
            project: Some(slug("alpha")),
            crew_limit: 2,
        },
        detail,
        reason: "r".into(),
        state: RequestState::Pending { escalated: false },
        created_at: Millis(0),
        target_exists: false,
        target_project: None,
        already_held: false,
    }
}

fn own_channel(mut v: RequestView) -> RequestView {
    v.target_exists = true;
    v.target_project = Some(slug("alpha"));
    v
}

#[test]
fn routine_requests_are_approved_each_under_its_rule() {
    let channel = view(
        RequestDetail::Channel {
            name: slug("alpha-research"),
        },
        Kind::Manager,
    );
    assert_eq!(
        request(&channel),
        Verdict::Approve {
            rule: "req-channel-own-project"
        }
    );
    let grant = own_channel(view(
        RequestDetail::Grant {
            channel: slug("alpha"),
            grant: Grant::Review,
        },
        Kind::Manager,
    ));
    assert_eq!(
        request(&grant),
        Verdict::Approve {
            rule: "req-grant-own-project"
        }
    );
    for limit in [0, 2] {
        assert_eq!(
            request(&view(RequestDetail::CrewLimit { limit }, Kind::Manager)),
            Verdict::Approve {
                rule: "req-crew-within-limit"
            }
        );
    }
}

#[test]
fn what_is_not_routine_goes_to_nelson_with_its_rule_and_what_can_never_be_goes_back_with_a_reason()
{
    let esc = |v: &RequestView| match request(v) {
        Verdict::Escalate { rule, .. } => rule,
        other => panic!("{other:?}"),
    };
    assert_eq!(esc(&view(RequestDetail::Other, Kind::Manager)), "req-other");
    assert_eq!(
        esc(&view(RequestDetail::CrewLimit { limit: 3 }, Kind::Manager)),
        "req-raise-limit"
    );
    assert_eq!(
        esc(&view(
            RequestDetail::Channel { name: slug("sage") },
            Kind::Manager
        )),
        "req-touches-sage"
    );
    assert_eq!(
        esc(&view(
            RequestDetail::Channel {
                name: slug("lounge")
            },
            Kind::Manager
        )),
        "req-touches-sage"
    );
    let sage = own_channel(view(
        RequestDetail::Grant {
            channel: slug("sage"),
            grant: Grant::Read,
        },
        Kind::Manager,
    ));
    assert_eq!(esc(&sage), "req-touches-sage");
    let mut cross = own_channel(view(
        RequestDetail::Grant {
            channel: slug("beta"),
            grant: Grant::Read,
        },
        Kind::Manager,
    ));
    cross.target_project = Some(slug("beta"));
    assert_eq!(esc(&cross), "req-cross-project");
    let mut noproject = view(RequestDetail::Channel { name: slug("x") }, Kind::Session);
    noproject.requester.project = None;
    assert_eq!(esc(&noproject), "req-no-project");
    // the ceiling of a worker has no claim: it can never be granted, so it is not the owner's to approve
    let claim = own_channel(view(
        RequestDetail::Grant {
            channel: slug("alpha"),
            grant: Grant::Claim,
        },
        Kind::Worker,
    ));
    assert!(matches!(
        request(&claim),
        Verdict::Reject {
            rule: "req-over-ceiling",
            ..
        }
    ));
    let mut exists = view(
        RequestDetail::Channel {
            name: slug("alpha"),
        },
        Kind::Manager,
    );
    exists.target_exists = true;
    assert!(matches!(
        request(&exists),
        Verdict::Reject {
            rule: "req-channel-exists",
            ..
        }
    ));
    let unknown = view(
        RequestDetail::Grant {
            channel: slug("nope"),
            grant: Grant::Read,
        },
        Kind::Manager,
    );
    assert!(matches!(
        request(&unknown),
        Verdict::Reject {
            rule: "req-channel-unknown",
            ..
        }
    ));
}
