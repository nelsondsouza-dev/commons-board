//! Votes and edits (ADR-0045 increment 4). A vote is one per identity per target (a thread, or one
//! of its messages), changed or cleared by the same operation, and attributed: the voter is stored
//! and `vote-list` shows who. An author may edit a message within a window and nothing is lost: each
//! earlier body is kept, shown with `--history` and always to the owner, and the message says it
//! was edited. The scores, the edited marks and the history are added to messages by [`Notes`].

use super::ctx::Ctx;
use super::inputs::{EditIn, VoteIn, VoteListIn};
use super::list::{page, Query};
use super::talk::bounded;
use crate::ids::{AgentId, Grant, Kind, ThreadId};
use crate::limits::{BODY_BYTES, EDIT_HISTORY, EDIT_WINDOW_SECS};
use crate::refusal::{at, Refusal};
use crate::store::messages::{self, Edit};
use crate::store::votes::{self, Tally, Vote};
use serde_json::{json, Value};
use std::collections::HashMap;

fn bad(cause: impl Into<String>, fix: impl Into<String>) -> Refusal {
    Refusal::BadRequest {
        cause: cause.into(),
        fix: fix.into(),
    }
}

/// What a thread's messages are shown with besides their text: tallies and edits.
pub struct Notes {
    tallies: HashMap<i64, Tally>,
    edits: HashMap<i64, Vec<Edit>>,
    history: bool,
}

impl Notes {
    /// Load a thread's votes (as the caller sees them) and edits. The owner always gets the history;
    /// anyone else when `history` is asked for.
    ///
    /// # Errors
    /// [`Refusal::Internal`] on a store failure.
    pub fn load(ctx: &Ctx<'_>, thread: ThreadId, history: bool) -> Result<Self, Refusal> {
        Ok(Self {
            tallies: votes::of_thread(ctx.tx, thread, &ctx.who.id)?,
            edits: messages::edits_of_thread(ctx.tx, thread)?,
            history: history || ctx.who.kind == Kind::Owner,
        })
    }

    /// The thread's own tally.
    #[must_use]
    pub fn thread(&self) -> Value {
        self.tallies.get(&0).copied().unwrap_or_default().shown()
    }

    /// Add `votes`, `edits`, `edited_at` and, when allowed, `history` to a message.
    pub fn apply(&self, message: &mut Value) {
        let Some(seq) = message["seq"].as_i64() else {
            return;
        };
        if !message["event"].is_null() {
            return;
        }
        message["votes"] = self.tallies.get(&seq).copied().unwrap_or_default().shown();
        let edits = self.edits.get(&seq);
        message["edits"] = json!(edits.map_or(0, Vec::len));
        message["edited_at"] = json!(edits.and_then(|e| e.last()).map(|e| e.at.0));
        if self.history {
            if let Some(list) = edits {
                message["history"] = Value::Array(
                    list.iter()
                        .map(|e| json!({"n": e.n, "body": e.body, "replaced_at": e.at.0}))
                        .collect(),
                );
            }
        }
    }
}

fn target(ctx: &Ctx<'_>, thread: ThreadId, seq: Option<i64>) -> Result<i64, Refusal> {
    let Some(seq) = seq else { return Ok(0) };
    match messages::head(ctx.tx, seq)? {
        Some(h) if h.thread == thread && !h.event => Ok(seq),
        _ => Err(bad(
            format!("{seq} is not a post of {thread}"),
            format!("pick a seq from: commons timeline --thread {thread}"),
        )),
    }
}

pub fn vote(ctx: &mut Ctx<'_>, i: &VoteIn) -> Result<Value, Refusal> {
    let (row, _) = ctx.thread(i.thread, Grant::Read, true)?;
    let value = match (i.up, i.down, i.clear) {
        (true, false, false) => Some(Vote::Up),
        (false, true, false) => Some(Vote::Down),
        (false, false, true) => None,
        _ => {
            return Err(bad(
                "a vote is exactly one of --up, --down and --clear",
                "commons vote --thread <t> [--seq <n>] --up",
            ))
        }
    };
    let seq = target(ctx, row.id, i.seq)?;
    votes::set(ctx.tx, row.id, seq, &ctx.who.id, value, ctx.now)?;
    let tally = votes::of_thread(ctx.tx, row.id, &ctx.who.id)?
        .get(&seq)
        .copied()
        .unwrap_or_default();
    Ok(json!({"thread": row.id, "seq": (seq != 0).then_some(seq), "votes": tally.shown()}))
}

pub fn vote_list(ctx: &mut Ctx<'_>, i: &VoteListIn) -> Result<Value, Refusal> {
    let (row, _) = ctx.thread(i.thread, Grant::Read, false)?;
    let seq = target(ctx, row.id, i.seq)?;
    let mut rows = Vec::new();
    for (voter, value, when) in
        votes::voters(ctx.tx, row.id, seq, crate::limits::LIST_MAX as usize + 1)?
    {
        let handle = ctx.name(&voter);
        rows.push((
            handle.clone(),
            json!({"voter": handle, "value": value, "at": when.0}),
        ));
    }
    let q = Query {
        limit: i.limit,
        fields: &i.fields,
        after: i.after.as_ref().map(|h| format!("@{}", h.as_str())),
    };
    page(&q, "votes", &rows)
}

pub fn edit(ctx: &mut Ctx<'_>, i: &EditIn) -> Result<Value, Refusal> {
    let (row, _) = ctx.thread(i.thread, Grant::Post, true)?;
    let head = messages::head(ctx.tx, i.seq)?
        .filter(|h| h.thread == row.id)
        .ok_or_else(|| {
            bad(
                format!("{} is not a post of {}", i.seq, row.id),
                format!("pick a seq from: commons timeline --thread {}", row.id),
            )
        })?;
    if head.event {
        return Err(bad(
            "a task event is the board's record and is not edited",
            "post a reply instead",
        ));
    }
    let me: AgentId = ctx.who.id;
    if head.author != me {
        return Err(Refusal::NotAllowed {
            handle: ctx.handle(),
            what: format!("edit post {}, which {} wrote", i.seq, ctx.name(&head.author)),
            fix: format!("only the author edits; answer it: commons post --thread {} --reply-to {} --body \"...\"", row.id, i.seq),
        });
    }
    if ctx.now.0 - head.at.0 > EDIT_WINDOW_SECS * 1000 {
        return Err(bad(
            format!(
                "post {} was written {} and may be edited for {} hours",
                i.seq,
                at(head.at),
                EDIT_WINDOW_SECS / 3600
            ),
            format!(
                "say it as a new post: commons post --thread {} --reply-to {} --body \"...\"",
                row.id, i.seq
            ),
        ));
    }
    let done = messages::edit_count(ctx.tx, i.seq)?;
    if done >= EDIT_HISTORY {
        return Err(bad(
            format!(
                "post {} was edited {done} times, the most one post keeps",
                i.seq
            ),
            "say it as a new post; every earlier body stays readable",
        ));
    }
    bounded("the body", &i.body, BODY_BYTES)?;
    if i.body == head.body {
        return Err(bad(
            "the new body is the same as the current one",
            "change the text, or leave the post as it is",
        ));
    }
    messages::edit(ctx.tx, i.seq, &i.body, ctx.now)?;
    Ok(json!({"thread": row.id, "seq": i.seq, "edits": done + 1, "edited_at": ctx.now.0}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A message without a `seq` gets nothing added: the store always numbers one, so the arm is
    /// only the tally's guard for a row that is not a numbered post.
    #[test]
    fn apply_leaves_a_message_without_a_seq_alone() {
        let notes = Notes {
            tallies: HashMap::new(),
            edits: HashMap::new(),
            history: true,
        };
        let mut message = json!({"body": "a post"});
        notes.apply(&mut message);
        assert_eq!(message, json!({"body": "a post"}));
    }
}
