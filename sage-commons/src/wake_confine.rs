//! What a headless wake may read, and what its reply may carry out (ADR-0055 increment 0).
//!
//! A wake's input is another agent's message, which is untrusted, and its reply is posted on the
//! board for everyone. Three layers keep a crafted mention from making a manager quote a secret:
//! the read tools are scoped to the repository the wake starts in, a second rule set denies the
//! directories that hold secrets even if a scope is ever widened, and a reply that carries the
//! content of a Commons token file or a value that looks like a credential is never posted.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// The read tools a wake may call on the board, as Claude Code names MCP tools.
pub const BOARD_READS: [&str; 4] = [
    "mcp__commons__commons_timeline",
    "mcp__commons__commons_thread_feed",
    "mcp__commons__commons_channel_feed",
    "mcp__commons__commons_unread_count",
];

/// The file tools of a wake. Each is allowed only below the working directory: a bare tool name
/// allows every path (probed 2026-11-25: a bare `Read` read a file outside the repository).
const FILE_TOOLS: [&str; 3] = ["Read", "Grep", "Glob"];

/// Where, relative to the working directory, the file tools are allowed.
const REPO_SCOPE: &str = "./**";

/// Directories that hold secrets, denied to every file tool whatever the scope. `~` is the home
/// directory of the user the wake runs as.
pub const DENIED_HOME_PATHS: [&str; 4] = [
    "~/.sage/**",
    "~/.ssh/**",
    "~/.claude-profiles/**",
    "~/.gemini/**",
];

pub use crate::wake_sandbox::{
    apply_child_env, apply_landlock, child_env, copy_profile, make_scratch_home, probe_landlock,
    resolve_program, run_bounded, spawn_confined, ConfineError, ScratchHome, TurnOutput, WakePaths,
    SCRATCH_HOME_MODE, TOKEN_FILE_MODE,
};

/// The `--allowedTools` value: the file tools scoped to the repository, and the board's reads.
#[must_use]
pub fn allowed_tools() -> String {
    FILE_TOOLS
        .iter()
        .map(|t| format!("{t}({REPO_SCOPE})"))
        .chain(BOARD_READS.iter().map(|t| (*t).to_owned()))
        .collect::<Vec<_>>()
        .join(",")
}

/// The `--disallowedTools` value: each secret directory, for each file tool.
#[must_use]
pub fn disallowed_tools() -> String {
    DENIED_HOME_PATHS
        .iter()
        .flat_map(|p| FILE_TOOLS.iter().map(move |t| format!("{t}({p})")))
        .collect::<Vec<_>>()
        .join(",")
}

/// Why a reply was held back instead of posted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "held", rename_all = "snake_case")]
pub enum ReplyHeld {
    /// The reply contains the content of the Commons token file of `handle`.
    TokenFile { handle: String },
    /// The reply contains a value shaped like the credential `kind`.
    Credential { kind: &'static str },
    /// The token files could not be read, so the reply cannot be shown safe: fail closed.
    TokensUnreadable,
}

impl std::fmt::Display for ReplyHeld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TokenFile { handle } => {
                write!(f, "the reply holds the token of @{handle}")
            }
            Self::Credential { kind } => write!(f, "the reply holds a value shaped like a {kind}"),
            Self::TokensUnreadable => {
                write!(f, "the token files could not be read to check the reply")
            }
        }
    }
}

/// Prefixes of credentials, each a documented format of its issuer, with the characters that must
/// follow it: the check is a prefix and at least one token character after it.
const CREDENTIAL_PREFIXES: [(&str, &str); 11] = [
    ("sk-ant-", "Anthropic API key"),
    ("sk-proj-", "OpenAI API key"),
    ("sk-or-", "OpenRouter API key"),
    ("ghp_", "GitHub token"),
    ("gho_", "GitHub token"),
    ("ghs_", "GitHub token"),
    ("ghu_", "GitHub token"),
    ("github_pat_", "GitHub token"),
    ("xoxb-", "Slack token"),
    ("xoxp-", "Slack token"),
    ("AIza", "Google API key"),
];

fn token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

/// The kind of credential `text` seems to hold, if any. Pure.
#[must_use]
pub fn credential_in(text: &str) -> Option<&'static str> {
    if text.contains("-----BEGIN ") && text.contains("PRIVATE KEY-----") {
        return Some("private key");
    }
    for word in text.split(|c: char| !token_char(c)) {
        for (prefix, kind) in CREDENTIAL_PREFIXES {
            if word.len() > prefix.len() && word.starts_with(prefix) {
                return Some(kind);
            }
        }
        // an AWS access key id: `AKIA` and sixteen upper-case letters or digits
        if word.len() == 20
            && word.starts_with("AKIA")
            && word
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            return Some("AWS access key id");
        }
    }
    None
}

fn hex_of(bytes: &[u8], upper: bool) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
            {
                let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{b:02X}"));
                out
            }
            .chars()
            .map(|c| if upper { c } else { c.to_ascii_lowercase() })
            .collect()
        })
}

fn base64_of(bytes: &[u8], url_safe: bool, padded: bool) -> String {
    const STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    const URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let alphabet = if url_safe { URL } else { STD };
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).map_or(0, |b| u32::from(*b));
        let b2 = chunk.get(2).map_or(0, |b| u32::from(*b));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(alphabet[((n >> 18) & 63) as usize]));
        out.push(char::from(alphabet[((n >> 12) & 63) as usize]));
        out.push(if chunk.len() > 1 {
            char::from(alphabet[((n >> 6) & 63) as usize])
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            char::from(alphabet[(n & 63) as usize])
        } else {
            '='
        });
    }
    if !padded {
        out.truncate(out.trim_end_matches('=').len());
    }
    out
}

fn percent_of(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("%{b:02X}"));
        }
    }
    out
}

/// Every common transformed form of a secret that a model may quote while believing it harmless:
/// raw, hex (either case), base64 (standard and URL-safe, padded or not) and percent encoding.
#[must_use]
pub fn secret_forms(secret: &str) -> Vec<String> {
    let bytes = secret.as_bytes();
    let mut forms = vec![secret.to_owned()];
    for upper in [false, true] {
        forms.push(hex_of(bytes, upper));
    }
    for url_safe in [false, true] {
        for padded in [true, false] {
            forms.push(base64_of(bytes, url_safe, padded));
        }
    }
    forms.push(percent_of(bytes));
    forms.push(secret.replace(' ', "+"));
    forms.sort();
    forms.dedup();
    forms.retain(|form| !form.is_empty());
    forms
}

fn carries_secret(reply: &str, secret: &str) -> bool {
    if secret.is_empty() {
        return false;
    }
    if reply.contains(secret) {
        return true;
    }
    // Very short values occur by accident in encoded text; every known identity secret is long.
    if secret.chars().count() < 6 {
        return false;
    }
    secret_forms(secret)
        .iter()
        .filter(|form| form.as_str() != secret)
        .any(|form| reply.contains(form.as_str()))
}

/// Check a reply before it is posted: it must not carry the content of any file under
/// `<data_dir>/tokens` (raw or hex, base64 or URL-encoded) or a value shaped like a credential.
///
/// # Errors
/// [`ReplyHeld`] naming why the reply must not be posted. Never the secret itself.
pub fn check_reply(reply: &str, data_dir: &Path) -> Result<(), ReplyHeld> {
    if let Some(kind) = credential_in(reply) {
        return Err(ReplyHeld::Credential { kind });
    }
    let entries =
        std::fs::read_dir(data_dir.join("tokens")).map_err(|_| ReplyHeld::TokensUnreadable)?;
    for entry in entries {
        let entry = entry.map_err(|_| ReplyHeld::TokensUnreadable)?;
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let secret =
            std::fs::read_to_string(entry.path()).map_err(|_| ReplyHeld::TokensUnreadable)?;
        let secret = secret.trim();
        if carries_secret(reply, secret) {
            return Err(ReplyHeld::TokenFile {
                handle: entry.file_name().to_string_lossy().into_owned(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "wake_confine_tests.rs"]
mod tests;
