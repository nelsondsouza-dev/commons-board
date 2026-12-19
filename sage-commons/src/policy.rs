//! Owner policy for the chief, as deterministic rules: no language model decides anything here.
//! A rule either approves, rejects with a reason, or escalates to the owner, and every verdict
//! names its rule, which becomes the `rule` of the decision event. The inputs are plain facts, so
//! each rule is tested without a store; [`RepoFacts::gather`] reads the facts of a real repository
//! and is tested on real directories.

use crate::access::{CHIEF_CHANNEL, LOUNGE};
use crate::identity::kinds;
use crate::ids::{Grant, Slug};
use crate::request::{RequestDetail, RequestView};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

/// Comma-separated GitHub organisations/accounts whose repositories belong to the owner.
/// Empty (fail-closed) when unset.
pub const ENV_OWNER_GITHUB_ORGS: &str = "COMMONS_OWNER_GITHUB_ORGS";

/// Parse a comma-separated list of owner GitHub organisations, trimmed and lowercased.
#[must_use]
pub fn owner_github_orgs_from(raw: Option<&str>) -> Vec<String> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    raw.split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Owner GitHub organisations from [`ENV_OWNER_GITHUB_ORGS`]. Empty (fail-closed) when unset.
#[must_use]
pub fn owner_github_orgs() -> Vec<String> {
    owner_github_orgs_from(std::env::var(ENV_OWNER_GITHUB_ORGS).ok().as_deref())
}

/// Projects no self-service request may touch: the chief's own and the general channel.
pub const RESERVED_PROJECTS: &[&str] = &[CHIEF_CHANNEL, LOUNGE];

/// What a rule decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Approve {
        rule: &'static str,
    },
    Reject {
        rule: &'static str,
        reason: String,
    },
    /// Not the chief's to decide: Nelson is asked, and told why.
    Escalate {
        rule: &'static str,
        why: String,
    },
}

impl Verdict {
    #[must_use]
    pub fn rule(&self) -> &'static str {
        match self {
            Self::Approve { rule } | Self::Reject { rule, .. } | Self::Escalate { rule, .. } => {
                rule
            }
        }
    }
}

/// The rule names. Each is a slug, so it fits the `rule` field of a decision.
pub mod rules {
    pub const ONBOARD_OWN_REPO: &str = "onboard-own-repo";
    pub const ONBOARD_RESERVED_PROJECT: &str = "onboard-reserved-project";
    pub const ONBOARD_REPO_MOVED: &str = "onboard-repo-moved";
    pub const ONBOARD_OUTSIDE_PROJECTS: &str = "onboard-outside-projects-dir";
    pub const ONBOARD_NOT_NELSONS: &str = "onboard-not-owned-by-nelson";
    pub const ONBOARD_NOT_A_CHECKOUT: &str = "onboard-not-a-git-checkout";
    pub const ONBOARD_ORIGIN: &str = "onboard-origin-not-nelsons-org";
    pub const ONBOARD_EXPIRED: &str = "onboard-expired";
    pub const REQ_CHANNEL_OWN_PROJECT: &str = "req-channel-own-project";
    pub const REQ_CHANNEL_EXISTS: &str = "req-channel-exists";
    pub const REQ_TOUCHES_CHIEF: &str = "req-touches-sage";
    pub const REQ_NO_PROJECT: &str = "req-no-project";
    pub const REQ_GRANT_OWN_PROJECT: &str = "req-grant-own-project";
    pub const REQ_GRANT_UNKNOWN_CHANNEL: &str = "req-channel-unknown";
    pub const REQ_CROSS_PROJECT: &str = "req-cross-project";
    pub const REQ_OVER_CEILING: &str = "req-over-ceiling";
    pub const REQ_CREW_WITHIN_LIMIT: &str = "req-crew-within-limit";
    pub const REQ_RAISE_LIMIT: &str = "req-raise-limit";
    pub const REQ_OTHER: &str = "req-other";
    pub const REQ_EXPIRED: &str = "req-expired";
    pub const OWNER: &str = "owner";
    pub const ALL: &[&str] = &[
        ONBOARD_OWN_REPO,
        ONBOARD_RESERVED_PROJECT,
        ONBOARD_REPO_MOVED,
        ONBOARD_OUTSIDE_PROJECTS,
        ONBOARD_NOT_NELSONS,
        ONBOARD_NOT_A_CHECKOUT,
        ONBOARD_ORIGIN,
        ONBOARD_EXPIRED,
        REQ_CHANNEL_OWN_PROJECT,
        REQ_CHANNEL_EXISTS,
        REQ_TOUCHES_CHIEF,
        REQ_NO_PROJECT,
        REQ_GRANT_OWN_PROJECT,
        REQ_GRANT_UNKNOWN_CHANNEL,
        REQ_CROSS_PROJECT,
        REQ_OVER_CEILING,
        REQ_CREW_WITHIN_LIMIT,
        REQ_RAISE_LIMIT,
        REQ_OTHER,
        REQ_EXPIRED,
        OWNER,
    ];
}

/// The slug of a rule name: every name in [`rules::ALL`] is one (tested).
///
/// # Panics
/// Never for a name of [`rules::ALL`]; a name that is not a slug is a bug the test catches.
#[must_use]
pub fn rule_slug(rule: &str) -> Slug {
    Slug::new(rule).expect("every rule name is a slug")
}

/// What is known about a repository an agent asked to onboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoFacts {
    /// The path asked for is still its own canonical path (nothing moved or was swapped by a link).
    pub canonical: bool,
    /// The repository root is a direct child of the projects directory.
    pub direct_child_of_projects: bool,
    /// The repository root and its git config belong to the owner's uid.
    pub owned_by_nelson: bool,
    /// `.git` is a real directory (not a file or a link): a main checkout, not a worktree.
    pub git_checkout: bool,
    /// The `origin` url of the repository's own git config.
    pub origin: Option<String>,
}

/// The largest git config read: a config is a few lines; one this large is not a repository's.
const CONFIG_MAX_BYTES: u64 = 64 * 1024;

impl RepoFacts {
    /// Read the facts of `repo` (the canonical path recorded with the request). Nothing in the
    /// repository is executed: the config is read as text.
    #[must_use]
    pub fn gather(repo: &Path, projects_root: &Path, nelson_uid: u32) -> Self {
        let canon = std::fs::canonicalize(repo).ok();
        let root = std::fs::canonicalize(projects_root).ok();
        let git = repo.join(".git");
        let config = git.join("config");
        let owned = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.uid() == nelson_uid);
        Self {
            canonical: canon.as_deref() == Some(repo),
            direct_child_of_projects: canon.as_deref().and_then(Path::parent) == root.as_deref()
                && root.is_some(),
            owned_by_nelson: owned(repo) && owned(&config),
            git_checkout: std::fs::symlink_metadata(&git).is_ok_and(|m| m.file_type().is_dir()),
            origin: read_config(&config).and_then(|t| origin_url(&t)),
        }
    }
}

fn read_config(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() > CONFIG_MAX_BYTES {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// The `url` of `[remote "origin"]` in a git config's text.
#[must_use]
pub fn origin_url(config: &str) -> Option<String> {
    let mut in_origin = false;
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            let header = line.trim_start_matches('[').trim_end_matches(']');
            let mut parts = header.split_whitespace();
            in_origin = parts
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case("remote"))
                && parts.next() == Some("\"origin\"")
                && parts.next().is_none();
        } else if in_origin {
            if let Some((key, value)) = line.split_once('=') {
                if key.trim().eq_ignore_ascii_case("url") {
                    return Some(value.trim().to_owned());
                }
            }
        }
    }
    None
}

/// The GitHub account or organisation of a remote url, lowercased: `git@github.com:ORG/repo.git`,
/// `https://github.com/ORG/repo`, `ssh://git@github.com/ORG/repo`. Another host, or a url with no
/// repository after the account, is `None`.
#[must_use]
pub fn github_org(url: &str) -> Option<String> {
    let url = url.trim();
    let (host, path) = match url.split_once("://") {
        Some((_, rest)) => {
            let (authority, path) = rest.split_once('/')?;
            (authority.rsplit('@').next()?, path)
        }
        None => {
            let (authority, path) = url.split_once(':')?;
            (authority.rsplit('@').next()?, path)
        }
    };
    if !host.eq_ignore_ascii_case("github.com") {
        return None;
    }
    let mut segments = path.trim_start_matches('/').split('/');
    let org = segments.next().filter(|s| !s.is_empty())?;
    let repo = segments.next().filter(|s| !s.is_empty() && *s != ".git")?;
    let _ = repo;
    Some(org.to_ascii_lowercase())
}

/// What the chief decides about an onboarding request: approve it, or ask Nelson. No rule rejects one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Onboarding {
    Approve {
        rule: &'static str,
    },
    /// Not the chief's to decide: Nelson is asked, and told why.
    Escalate {
        rule: &'static str,
        why: String,
    },
}

impl Onboarding {
    #[must_use]
    pub fn rule(&self) -> &'static str {
        match self {
            Self::Approve { rule } | Self::Escalate { rule, .. } => rule,
        }
    }
}

/// Whether the chief onboards a repository by itself, or asks the owner. The first rule that fails
/// names the reason; all must hold to approve.
#[must_use]
pub fn onboarding(project: &Slug, facts: &RepoFacts) -> Onboarding {
    onboarding_with_orgs(project, facts, &owner_github_orgs())
}

/// Pure form of [`onboarding`] against an explicit list of owner GitHub organisations.
#[must_use]
pub fn onboarding_with_orgs(
    project: &Slug,
    facts: &RepoFacts,
    owner_orgs: &[String],
) -> Onboarding {
    use rules::{
        ONBOARD_NOT_A_CHECKOUT, ONBOARD_NOT_NELSONS, ONBOARD_ORIGIN, ONBOARD_OUTSIDE_PROJECTS,
        ONBOARD_OWN_REPO, ONBOARD_REPO_MOVED, ONBOARD_RESERVED_PROJECT,
    };
    let ask = |rule, why: &str| Onboarding::Escalate {
        rule,
        why: why.to_owned(),
    };
    if RESERVED_PROJECTS.contains(&project.as_str()) {
        return ask(
            ONBOARD_RESERVED_PROJECT,
            &format!("`{project}` is the chief's own or the general channel"),
        );
    }
    if !facts.canonical {
        return ask(
            ONBOARD_REPO_MOVED,
            "the path is a link, or moved since it was requested",
        );
    }
    if !facts.direct_child_of_projects {
        return ask(
            ONBOARD_OUTSIDE_PROJECTS,
            "the repository is not directly under ~/Documents/projects",
        );
    }
    if !facts.owned_by_nelson {
        return ask(
            ONBOARD_NOT_NELSONS,
            "the repository or its git config is not owned by the owner's user",
        );
    }
    if !facts.git_checkout {
        return ask(
            ONBOARD_NOT_A_CHECKOUT,
            "the path is not the root of a git checkout (a worktree or a plain directory)",
        );
    }
    match facts.origin.as_deref().and_then(github_org) {
        Some(org) if owner_orgs.iter().any(|allowed| allowed == &org) => Onboarding::Approve {
            rule: ONBOARD_OWN_REPO,
        },
        Some(org) => ask(
            ONBOARD_ORIGIN,
            &format!(
                "origin is on GitHub account `{org}`, which is not in {ENV_OWNER_GITHUB_ORGS}"
            ),
        ),
        None => ask(
            ONBOARD_ORIGIN,
            "origin is missing or is not a GitHub repository",
        ),
    }
}

fn touches_reserved(c: &Slug) -> bool {
    RESERVED_PROJECTS.contains(&c.as_str())
}

fn request_channel(v: &RequestView, name: &Slug) -> Verdict {
    if touches_reserved(name) {
        return Verdict::Escalate {
            rule: rules::REQ_TOUCHES_CHIEF,
            why: format!("`{name}` is the chief's own or the general channel"),
        };
    }
    if v.requester.project.is_none() {
        return Verdict::Escalate {
            rule: rules::REQ_NO_PROJECT,
            why: "the requester has no project to create a channel under".into(),
        };
    }
    if v.target_exists {
        return Verdict::Reject {
            rule: rules::REQ_CHANNEL_EXISTS,
            reason: format!("channel `{name}` exists already; ask for a grant on it instead"),
        };
    }
    Verdict::Approve {
        rule: rules::REQ_CHANNEL_OWN_PROJECT,
    }
}

fn request_grant(v: &RequestView, channel: &Slug, grant: Grant) -> Verdict {
    if touches_reserved(channel) {
        return Verdict::Escalate {
            rule: rules::REQ_TOUCHES_CHIEF,
            why: format!("`{channel}` is the chief's own or the general channel"),
        };
    }
    if !v.target_exists {
        return Verdict::Reject {
            rule: rules::REQ_GRANT_UNKNOWN_CHANNEL,
            reason: format!("there is no channel `{channel}`; see: commons channel-list"),
        };
    }
    if v.requester.project.is_none() || v.target_project != v.requester.project {
        return Verdict::Escalate {
            rule: rules::REQ_CROSS_PROJECT,
            why: format!("`{channel}` is not a channel of the requester's own project"),
        };
    }
    if !kinds::ceiling(v.requester.kind).contains(&grant) {
        return Verdict::Reject {
            rule: rules::REQ_OVER_CEILING,
            reason: format!("a {} may never hold `{grant}`", v.requester.kind),
        };
    }
    Verdict::Approve {
        rule: rules::REQ_GRANT_OWN_PROJECT,
    }
}

/// What the chief does with a request from the board. Routine is a new channel under the caller's
/// own project, a grant of a kind's ceiling on the caller's own project's channel, or a crew limit
/// the caller already has; everything else is the owner's.
#[must_use]
pub fn request(v: &RequestView) -> Verdict {
    match &v.detail {
        RequestDetail::Channel { name } => request_channel(v, name),
        RequestDetail::Grant { channel, grant } => request_grant(v, channel, *grant),
        RequestDetail::CrewLimit { limit } if *limit <= v.requester.crew_limit => {
            Verdict::Approve {
                rule: rules::REQ_CREW_WITHIN_LIMIT,
            }
        }
        RequestDetail::CrewLimit { limit } => Verdict::Escalate {
            rule: rules::REQ_RAISE_LIMIT,
            why: format!(
                "a crew limit of {limit} raises it from {}",
                v.requester.crew_limit
            ),
        },
        RequestDetail::Other => Verdict::Escalate {
            rule: rules::REQ_OTHER,
            why: "a request of kind `other`".into(),
        },
    }
}

/// The directory of owner projects under `home`.
#[must_use]
pub fn projects_root(home: &Path) -> PathBuf {
    home.join("Documents").join("projects")
}

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;
