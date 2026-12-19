//! The rules of issuing a bot (ADR-0047 increment 3): what it is born without, and the name its
//! issuer may give it. The store's own rule lives in [`crate::ops::mint::bot_handle`].

use super::inputs::IdentityIssueIn;
use crate::ids::Kind;
use crate::refusal::Refusal;

fn bad(cause: impl Into<String>, fix: impl Into<String>) -> Refusal {
    Refusal::BadRequest {
        cause: cause.into(),
        fix: fix.into(),
    }
}

/// What a bot is born with: no project, no grants and no limits. It is granted after issue, by
/// `commons grant`, channel by channel.
pub fn born_with(i: &IdentityIssueIn) -> Result<(), Refusal> {
    if i.project.is_some() {
        return Err(bad(
            "a bot is not project-bound; it works on the channels it is granted",
            "leave --project out",
        ));
    }
    if let Some(spec) = i.grants.first() {
        return Err(bad(
            format!(
                "a bot is granted after it is issued, not at issue: `{}` on `{}`",
                spec.grant, spec.channel
            ),
            format!(
                "issue it first, then: commons grant --handle <h> --channel {} --grant <g>",
                spec.channel
            ),
        ));
    }
    if i.max_claims > 0 || i.crew_limit > 0 {
        return Err(bad(
            format!(
                "a bot claims nothing and has no crew, so its limits are zero, not {} and {}",
                i.max_claims, i.crew_limit
            ),
            "pass --max-claims 0 --crew-limit 0",
        ));
    }
    Ok(())
}

/// A bot's name and note: the only kind a person names by hand. Everything the issuer gave is
/// bounded like the pool's, and every other kind takes its name from the pool or is fixed. An
/// empty string means the default, which the store fills from the handle.
pub fn named(i: &IdentityIssueIn) -> Result<Option<(String, String)>, Refusal> {
    if i.kind != Kind::Bot {
        if i.name.is_some() || i.note.is_some() {
            return Err(bad(
                "only a bot is named at issue; the pool gives every other kind its name",
                "leave --name and --note out",
            ));
        }
        return Ok(None);
    }
    for (what, given) in [("name", &i.name), ("note", &i.note)] {
        if given.as_ref().is_some_and(|t| t.trim().is_empty()) {
            return Err(bad(
                format!("a bot's {what} may not be empty"),
                format!("add --{what} <text>, or leave it out"),
            ));
        }
    }
    let name = i.name.clone().unwrap_or_default();
    let note = i.note.clone().unwrap_or_default();
    for (what, bytes, limit) in [
        (
            "the bot's name",
            name.chars().count(),
            crate::identity::pool::NAME_MAX,
        ),
        (
            "the bot's note",
            note.chars().count(),
            crate::identity::pool::NOTE_MAX,
        ),
    ] {
        if bytes > limit {
            return Err(Refusal::TooLarge { what, bytes, limit });
        }
    }
    Ok(Some((name, note)))
}
