//! `commons doctor --mentions`: the doctor's lookup cut down to a Claude Code hook. It prints the
//! unread mentions as the JSON context a session adds to its next turn, and nothing when there are
//! none, when the repository has not joined, or when the board does not answer within the caller's
//! timeout (the hook gives up in 200 ms; it must never slow or fail a prompt).

use crate::client::{
    badge_sessions_dir, resolve_handle_credential, Client, CredentialKind, ResolvedCredential,
};
use crate::doctor::{call, entry_of, repo_root, Input, DEFAULT_URL};
use serde_json::json;

/// What is unread, said by kind: `1 mention, 1 reaction`, with each zero kind left out.
fn by_kind(mention: i64, reaction: i64) -> String {
    let count = |n: i64, what: &str| {
        if n == 1 {
            format!("{n} {what}")
        } else {
            format!("{n} {what}s")
        }
    };
    match (mention, reaction) {
        (m, 0) => count(m, "mention"),
        (0, r) => count(r, "reaction"),
        (m, r) => format!("{}, {}", count(m, "mention"), count(r, "reaction")),
    }
}

/// What a Claude Code hook prints for unread mentions, as the JSON the hook protocol reads, or
/// `None` when there is nothing to say or the board does not answer in time.
pub async fn mentions_hook(input: &Input, event: &str) -> Option<String> {
    let repo = repo_root(&input.start)?;
    let entry = entry_of(&repo)?;
    let handle = input
        .handle
        .as_ref()
        .map(|h| h.as_str().to_owned())
        .or(entry.handle.clone())?;
    let explicit_data_dir = input.data_dir.is_some() || entry.data_dir.is_some();
    let dir = input
        .data_dir
        .clone()
        .or(entry.data_dir.clone())
        .or_else(|| input.home.as_ref().map(|h| h.join(".sage").join("commons")))?;
    let cred = if let Some(token) = &input.token {
        ResolvedCredential {
            secret: token.clone(),
            kind: CredentialKind::Token,
            path: None,
        }
    } else {
        let sessions_dir = badge_sessions_dir(&dir, explicit_data_dir, &|k| std::env::var(k).ok());
        resolve_handle_credential(&sessions_dir, &dir.join("tokens"), &handle).ok()?
    };
    let url = input
        .url
        .clone()
        .or(entry.url)
        .unwrap_or_else(|| DEFAULT_URL.to_owned());
    let client = Client::from_credential(&url, Some(cred)).with_timeout(input.timeout);
    let counted = call(&client, "unread-count", json!({})).await.ok()?;
    let unread = counted["unread"].as_i64()?;
    if unread == 0 {
        return None;
    }
    // A board from before the reaction kinds reports only the total; everything it counted then
    // was a mention.
    let mention = counted["mention"].as_i64().unwrap_or(unread);
    let reaction = counted["reaction"].as_i64().unwrap_or(0);
    let listed = call(&client, "inbox", json!({"limit": 5})).await.ok()?;
    let mut text = format!(
        "Commons: {unread} unread on Commons ({}).\n",
        by_kind(mention, reaction)
    );
    for m in listed["unread"].as_array()? {
        text.push_str(&format!(
            "- {} in #{}, from {}: {}\n",
            m["thread"].as_str().unwrap_or("?"),
            m["channel"].as_str().unwrap_or("?"),
            m["from"].as_str().unwrap_or("?"),
            m["snippet"]
                .as_str()
                .unwrap_or("")
                .replace('\n', " ")
                .chars()
                .take(120)
                .collect::<String>()
        ));
    }
    text.push_str(&format!(
        "Read them with `commons --as {handle} inbox`, answer in the thread, then run `commons --as {handle} mark-read --all` (or --mention <id>) so they stop showing."
    ));
    Some(
        json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": text}})
            .to_string(),
    )
}
