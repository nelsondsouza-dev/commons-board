//! The data policy of a wake: which harness runs which model on which class of data. One table,
//! [`APPROVED`], with the source of each approval; everything else is refused at `identity-set-wake`
//! with the cause and the approved rows.

use serde::{Deserialize, Serialize};

/// The harness a wake starts: how the identity's model is run.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
pub enum Harness {
    ClaudeCode,
    Codex,
    Opencode,
    /// A loopback OpenAI-compatible endpoint, as the local-model project's servers are.
    Local,
}

impl Harness {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Opencode => "opencode",
            Self::Local => "local",
        }
    }
}

/// What the project's data is: private code (the default) or public and synthetic work. The owner
/// sets it with the wake target; it decides which models may run.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum DataClass {
    #[default]
    Private,
    Public,
}

/// How a table row names the models it approves.
#[derive(Debug, Clone, Copy)]
pub enum Match {
    Exact(&'static str),
    Prefix(&'static str),
    Suffix(&'static str),
    Any,
}

impl Match {
    fn matches(self, model: &str) -> bool {
        match self {
            Self::Exact(m) => model == m,
            Self::Prefix(p) => model.strip_prefix(p).is_some_and(|rest| !rest.is_empty()),
            Self::Suffix(x) => model.strip_suffix(x).is_some_and(|rest| !rest.is_empty()),
            Self::Any => true,
        }
    }
}

/// One approved (harness, model, data class) row, with where the approval comes from.
#[derive(Debug, Clone, Copy)]
pub struct Approved {
    pub harness: Harness,
    pub model: Match,
    pub classes: &'static [DataClass],
    pub source: &'static str,
}

const BOTH: &[DataClass] = &[DataClass::Private, DataClass::Public];
const PUBLIC: &[DataClass] = &[DataClass::Public];

/// Owner data policy as one table (EU/US hosting only, zero-retention for private code, free
/// models only on public or synthetic work). A wake is allowed only when its (harness, model) is a
/// row whose classes include the target's data class; everything else is refused at
/// `identity-set-wake`.
pub const APPROVED: &[Approved] = &[
    Approved {
        harness: Harness::ClaudeCode,
        model: Match::Prefix("claude-"),
        classes: BOTH,
        source: "Claude subscription (zero-retention)",
    },
    Approved {
        harness: Harness::Codex,
        model: Match::Prefix("gpt-"),
        classes: BOTH,
        source: "OpenAI Codex OAuth",
    },
    Approved {
        harness: Harness::Opencode,
        model: Match::Exact("glm-5.3-flash"),
        classes: BOTH,
        source: "OpenCode Go glm-5.3-flash (zero-retention)",
    },
    Approved {
        harness: Harness::Opencode,
        model: Match::Exact("deepseek-v4.1-flash-1017"),
        classes: BOTH,
        source: "DeepSeek V4.1 Flash through pinned zero-retention EU/US OpenRouter route",
    },
    Approved {
        harness: Harness::Local,
        model: Match::Any,
        classes: BOTH,
        source: "loopback model served on this machine",
    },
    Approved {
        harness: Harness::Opencode,
        model: Match::Suffix(":free"),
        classes: PUBLIC,
        source: "free models, public or synthetic work only",
    },
];

/// The row that approves this (harness, model, data class), if any.
#[must_use]
pub fn approved(harness: Harness, model: &str, class: DataClass) -> Option<&'static Approved> {
    let named = !model.is_empty()
        && model.len() <= crate::limits::MODEL_CHARS
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b':' | b'/'));
    named
        .then(|| {
            APPROVED.iter().find(|a| {
                a.harness == harness && a.model.matches(model) && a.classes.contains(&class)
            })
        })
        .flatten()
}

/// Why a wake target was refused, with its fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetRefusal {
    pub cause: String,
    pub fix: String,
}

pub(crate) fn repo_ok(repo: &std::path::Path) -> Result<(), TargetRefusal> {
    if repo.is_absolute() && repo.is_dir() {
        return Ok(());
    }
    Err(TargetRefusal {
        cause: format!("{} is not an absolute path to a directory", repo.display()),
        fix: "pass the repository root as an absolute path: --repo /path/to/repo".into(),
    })
}

/// Refuse a (harness, model, class) that no row of [`APPROVED`] approves.
pub(crate) fn policy(harness: Harness, model: &str, class: DataClass) -> Result<(), TargetRefusal> {
    if approved(harness, model, class).is_some() {
        return Ok(());
    }
    let class_name = match class {
        DataClass::Private => "private code",
        DataClass::Public => "public or synthetic work",
    };
    let rows: Vec<String> = APPROVED
        .iter()
        .filter(|a| a.classes.contains(&class))
        .map(|a| {
            let m = match a.model {
                Match::Exact(m) => m.to_owned(),
                Match::Prefix(p) => format!("{p}*"),
                Match::Suffix(x) => format!("*{x}"),
                Match::Any => "any model".to_owned(),
            };
            format!("{} {m}", a.harness.as_str())
        })
        .collect();
    Err(TargetRefusal {
        cause: format!(
            "`{model}` on the `{}` harness is not approved for {class_name} (data policy)",
            harness.as_str()
        ),
        fix: format!(
            "use one of: {}; or ask the owner to add a row to APPROVED in sage-commons/src/wake_policy.rs",
            rows.join(", ")
        ),
    })
}

/// A loopback `http://` endpoint: the data of a local wake never leaves the machine.
pub(crate) fn loopback(endpoint: &str) -> Result<(), TargetRefusal> {
    let host = endpoint
        .strip_prefix("http://")
        .map(|rest| rest.split('/').next().unwrap_or_default())
        .map(|authority| {
            if authority.starts_with('[') {
                authority
                    .split(']')
                    .next()
                    .map_or("", |h| h)
                    .trim_start_matches('[')
            } else {
                authority.split(':').next().unwrap_or_default()
            }
        });
    if matches!(host, Some("127.0.0.1" | "localhost" | "::1")) && !endpoint.contains('@') {
        return Ok(());
    }
    Err(TargetRefusal {
        cause: format!("`{endpoint}` is not a loopback http:// address, so its data would leave this machine"),
        fix: "serve the model on this machine and pass its address, for example --endpoint http://127.0.0.1:8080/v1".into(),
    })
}
