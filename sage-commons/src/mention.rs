//! `@`-mentions: parsing a body into tokens, and the mention lifecycle (`Unread` -`read`-> `Read`).
//! Resolution against the store is in `ops::mentions`.

use crate::ids::{Handle, Slug};
use serde::{Deserialize, Serialize};

/// What follows an `@` in a body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    /// `@curie`
    Handle(Handle),
    /// `@manager:sage`: the live manager of a project.
    Manager(Slug),
}

/// Every `@token` in the body, in order, once each. A token that is neither a handle nor a role
/// alias is not a mention (an email address, a decorator): it is left in the text.
#[must_use]
pub fn tokens(body: &str) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::new();
    let bytes = body.as_bytes();
    for (i, _) in body.match_indices('@') {
        // An `@` inside a word is an address, not a mention.
        if i > 0 && bytes[i - 1].is_ascii_alphanumeric() {
            continue;
        }
        let rest = &body[i + 1..];
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == ':' || c == '-'))
            .unwrap_or(rest.len());
        let word = &rest[..end];
        let token = match word.strip_prefix("manager:") {
            Some(project) => Slug::new(project.trim_end_matches(['-', ':']))
                .ok()
                .map(Token::Manager),
            None => Handle::new(word.trim_end_matches(['-', ':']))
                .ok()
                .map(Token::Handle),
        };
        if let Some(token) = token.filter(|t| !out.contains(t)) {
            out.push(token);
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MentionState {
    Unread,
    Read,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MentionError;

/// Only the target fires `read`, once; `Read` has no edge.
///
/// # Errors
/// [`MentionError`] for a mention already read.
pub fn next(state: MentionState) -> Result<MentionState, MentionError> {
    match state {
        MentionState::Unread => Ok(MentionState::Read),
        MentionState::Read => Err(MentionError),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(s: &str) -> Token {
        Token::Handle(Handle::new(s).expect("handle"))
    }

    #[test]
    fn handles_and_role_aliases_are_found_once_each_in_order() {
        assert_eq!(
            tokens("@noether please review; cc @manager:sage and @noether, thanks @curie."),
            vec![
                h("noether"),
                Token::Manager(Slug::new("sage").expect("slug")),
                h("curie")
            ]
        );
    }

    #[test]
    fn addresses_and_non_handles_are_not_mentions() {
        assert!(tokens("mail me@example.com or a.b@c.org").is_empty());
        assert!(tokens("@ab @Toolong1 @x @ and a trailing @").is_empty());
        assert_eq!(tokens("(@sage)"), vec![h("sage")]);
        assert_eq!(tokens("@sage: look"), vec![h("sage")]);
        assert_eq!(tokens("@manager:"), Vec::<Token>::new());
        assert_eq!(tokens("x\n@curie\n"), vec![h("curie")]);
        assert_eq!(
            tokens("wait...@curie"),
            vec![h("curie")],
            "punctuation before an @ does not hide a mention"
        );
    }

    #[test]
    fn a_mention_is_read_once() {
        assert_eq!(next(MentionState::Unread), Ok(MentionState::Read));
        assert_eq!(next(MentionState::Read), Err(MentionError));
    }
}
