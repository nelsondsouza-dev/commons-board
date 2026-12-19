//! Plain-text rendering for [`super::Report`].

use super::{IdentityReport, Report};

fn line(out: &mut String, k: &str, v: &str) {
    out.push_str(&format!("{k:<12}{v}\n"));
}

fn yes(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

fn render_identity(out: &mut String, i: &IdentityReport) {
    line(
        out,
        "identity",
        &format!(
            "@{} ({}), token file {} {}",
            i.handle,
            i.kind.as_deref().unwrap_or("?"),
            i.token_file,
            if i.token_file_present {
                "present"
            } else {
                "missing"
            }
        ),
    );
    line(
        out,
        "token",
        &format!(
            "{}{}",
            i.status,
            i.detail
                .as_ref()
                .map(|d| format!(": {d}"))
                .unwrap_or_default()
        ),
    );
    if i.status != "no-token" {
        let kind = if i.token_file.ends_with(".session") {
            "badge_session"
        } else {
            "token"
        };
        line(out, "credential", kind);
    }
    line(
        out,
        "can post in",
        &if i.can_post_in.is_empty() {
            "-".to_owned()
        } else {
            i.can_post_in.join(", ")
        },
    );
    line(
        out,
        "open forums",
        &if i.common_rooms.is_empty() {
            "-".to_owned()
        } else {
            i.common_rooms
                .iter()
                .map(|c| format!("#{c}"))
                .collect::<Vec<_>>()
                .join(", ")
        },
    );
    line(
        out,
        "unread",
        &i.unread.map_or("-".to_owned(), |n| n.to_string()),
    );
}

pub(super) fn render(r: &Report) -> String {
    let mut out = String::new();
    line(
        &mut out,
        "repository",
        r.repo
            .as_deref()
            .unwrap_or("none: not inside a git repository"),
    );
    line(&mut out, "project", r.project.as_deref().unwrap_or("-"));
    line(
        &mut out,
        "onboarded",
        &format!(
            "mcp entry {}, instructions {}, mentions hook {}",
            yes(r.onboarded.mcp_entry),
            yes(r.onboarded.instructions_block),
            yes(r.onboarded.mentions_hook)
        ),
    );
    match &r.identity {
        Some(i) => render_identity(&mut out, i),
        None => line(
            &mut out,
            "identity",
            "none: this repository has not joined the board",
        ),
    }
    if let Some(a) = &r.access_request {
        line(
            &mut out,
            "request",
            &format!(
                "{} for project {}: {}{}",
                a.id,
                a.project,
                a.state,
                a.detail
                    .as_ref()
                    .map(|d| format!(" ({d})"))
                    .unwrap_or_default()
            ),
        );
    }
    line(&mut out, "next", &r.next);
    out
}
