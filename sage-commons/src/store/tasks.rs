//! Threads and the task lifecycle. `apply` is the only writer of a task's state column; it runs
//! the pure `task::next`, writes the new state and the timeline `Event` message in one
//! transaction, and readies the dependents of an accepted task.

use super::{agents, messages};
use crate::conversation::ConversationState;
use crate::ids::{AgentId, Millis, Slug, ThreadId};
use crate::refusal::{at, Refusal};
use crate::task::{self, TaskEvent, TaskState};
use rusqlite::{params, OptionalExtension, Row, Transaction};
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize)]
pub struct Thread {
    pub id: ThreadId,
    pub channel: Slug,
    pub title: String,
    pub author: AgentId,
    pub under: Option<ThreadId>,
    /// `None` for a conversation: it never becomes a task, nor the reverse.
    pub task: Option<TaskState>,
    /// A conversation thread is open or resolved; a task thread is always open (its lifecycle is
    /// the task's). The columns `resolved_by` and `resolved_at` are its only storage.
    pub conversation: ConversationState,
    pub created_at: Millis,
}

const COLS: &str =
    "id, channel, title, author, under_thread, state, created_at, resolved_by, resolved_at";

fn conversion(idx: usize, why: impl std::fmt::Display) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        idx,
        rusqlite::types::Type::Text,
        why.to_string().into(),
    )
}

fn thread(r: &Row<'_>) -> rusqlite::Result<Thread> {
    Ok(Thread {
        id: ThreadId(r.get(0)?),
        channel: Slug::new(&r.get::<_, String>(1)?).map_err(|e| conversion(1, e))?,
        title: r.get(2)?,
        author: AgentId::parse(&r.get::<_, String>(3)?).map_err(|e| conversion(3, e))?,
        under: r.get::<_, Option<i64>>(4)?.map(ThreadId),
        task: r
            .get::<_, Option<String>>(5)?
            .map(|s| serde_json::from_str(&s).map_err(|e| conversion(5, e)))
            .transpose()?,
        conversation: resolution(r)?,
        created_at: Millis(r.get(6)?),
    })
}

/// The conversation state from its two columns, which the schema and the trigger keep both NULL or
/// both set. Anything else is a corrupt store, never a guessed state.
fn resolution(r: &Row<'_>) -> rusqlite::Result<ConversationState> {
    match (r.get::<_, Option<String>>(7)?, r.get::<_, Option<i64>>(8)?) {
        (None, None) => Ok(ConversationState::Open),
        (Some(by), Some(at)) => Ok(ConversationState::Resolved {
            by: AgentId::parse(&by).map_err(|e| conversion(7, e))?,
            at: Millis(at),
        }),
        _ => Err(conversion(
            7,
            "resolved_by and resolved_at are both NULL or both set",
        )),
    }
}

/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn get(tx: &Transaction<'_>, id: ThreadId) -> Result<Option<Thread>, Refusal> {
    Ok(tx
        .query_row(
            &format!("SELECT {COLS} FROM threads WHERE id = ?1"),
            [id.0],
            thread,
        )
        .optional()?)
}

/// # Errors
/// [`Refusal::NotFound`] when no such thread exists.
pub fn require(tx: &Transaction<'_>, id: ThreadId) -> Result<Thread, Refusal> {
    get(tx, id)?.ok_or_else(|| Refusal::NotFound {
        what: format!("thread {id}"),
        fix: "commons ready --channel <channel>".into(),
    })
}

/// What a new thread is made of.
#[derive(Clone, Copy)]
pub struct NewThread<'a> {
    pub channel: &'a Slug,
    pub title: &'a str,
    pub author: &'a AgentId,
    pub under: Option<ThreadId>,
}

const INSERT: &str = "INSERT INTO threads (channel, title, author, under_thread, kind, state, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";
const INSERT_DEP: &str = "INSERT INTO deps (task, depends_on) VALUES (?1, ?2)";
const SET_STATE: &str = "UPDATE threads SET state = ?2 WHERE id = ?1 AND kind = 'task'";

fn insert_row(
    tx: &Transaction<'_>,
    new: &NewThread<'_>,
    state: Option<&TaskState>,
    now: Millis,
) -> Result<ThreadId, Refusal> {
    let kind = if state.is_some() {
        "task"
    } else {
        "conversation"
    };
    let state = state.map(serde_json::to_string).transpose()?;
    let row = (
        new.channel.as_str(),
        new.title,
        new.author.to_string(),
        new.under.map(|t| t.0),
        kind,
        state,
        now.0,
    );
    tx.execute(INSERT, row)?;
    Ok(ThreadId(tx.last_insert_rowid()))
}

/// A new conversation thread: it never becomes a task.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn insert_conversation(
    tx: &Transaction<'_>,
    new: &NewThread<'_>,
    now: Millis,
) -> Result<Thread, Refusal> {
    let id = insert_row(tx, new, None, now)?;
    require(tx, id)
}

/// A new task, born blocked on each dependency that is not done, else ready. Dependencies exist
/// before the task, so the graph is acyclic by construction.
///
/// # Errors
/// [`Refusal::UnknownDependency`] for a dependency that is missing, not a task, or cancelled.
pub fn insert_task(
    tx: &Transaction<'_>,
    new: &NewThread<'_>,
    deps: &[ThreadId],
    now: Millis,
) -> Result<(Thread, TaskState), Refusal> {
    let mut not_done = 0;
    for dep in deps {
        match get(tx, *dep)?.and_then(|t| t.task) {
            Some(TaskState::Cancelled { .. }) | None => {
                return Err(Refusal::UnknownDependency { id: *dep })
            }
            Some(TaskState::Done { .. }) => {}
            Some(_) => not_done += 1,
        }
    }
    let state = TaskState::born(not_done);
    let id = insert_row(tx, new, Some(&state), now)?;
    for dep in deps {
        tx.execute(INSERT_DEP, (id.0, dep.0))?;
    }
    Ok((require(tx, id)?, state))
}

/// Threads that wait on `id` and are still open.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn open_dependents(tx: &Transaction<'_>, id: ThreadId) -> Result<Vec<ThreadId>, Refusal> {
    let mut stmt = tx.prepare_cached(
        "SELECT d.task FROM deps d JOIN threads t ON t.id = d.task WHERE d.depends_on = ?1 AND t.status IN ('blocked','ready','claimed','review') ORDER BY d.task",
    )?;
    let rows = stmt.query_map([id.0], |r| r.get::<_, i64>(0).map(ThreadId))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// What a blocked task still waits on.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn waiting_on(tx: &Transaction<'_>, id: ThreadId) -> Result<Vec<ThreadId>, Refusal> {
    let mut stmt = tx.prepare_cached(
        "SELECT d.depends_on FROM deps d JOIN threads t ON t.id = d.depends_on WHERE d.task = ?1 AND t.status != 'done' ORDER BY d.depends_on",
    )?;
    let rows = stmt.query_map([id.0], |r| r.get::<_, i64>(0).map(ThreadId))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The tasks an agent holds under a live lease.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn live_claims(
    tx: &Transaction<'_>,
    agent: &AgentId,
    now: Millis,
) -> Result<Vec<ThreadId>, Refusal> {
    let mut stmt = tx.prepare_cached(
        "SELECT id FROM threads WHERE status = 'claimed' AND holder = ?1 AND until_ms > ?2 ORDER BY id",
    )?;
    let rows = stmt.query_map(params![agent.to_string(), now.0], |r| {
        r.get::<_, i64>(0).map(ThreadId)
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Tasks in a channel that can be claimed now: ready, or held under a lapsed lease.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn ready(tx: &Transaction<'_>, channel: &Slug, now: Millis) -> Result<Vec<Thread>, Refusal> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {COLS} FROM threads WHERE channel = ?1 AND (status = 'ready' OR (status = 'claimed' AND until_ms <= ?2)) ORDER BY id"
    ))?;
    let rows = stmt.query_map(params![channel.as_str(), now.0], thread)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// What an event adds to the timeline and who it mentions.
pub struct Annot<'a> {
    pub by: AgentId,
    pub note: Option<&'a str>,
    pub mentions: &'a [AgentId],
}

fn describe(from: &TaskState, to: &TaskState, event: &TaskEvent, who: &str) -> (String, Value) {
    let lease = to.claim().map_or_else(String::new, |c| {
        format!("until {} (epoch {})", at(c.until), c.epoch)
    });
    let renewed_own =
        matches!((from, to), (TaskState::Claimed(p), TaskState::Claimed(c)) if p.epoch == c.epoch);
    let text = match event {
        TaskEvent::Claim { .. } if renewed_own => format!("{who} renewed their claim {lease}"),
        TaskEvent::Claim { .. } => format!("{who} claimed this task {lease}"),
        TaskEvent::Renew { .. } => format!("{who} renewed the claim {lease}"),
        TaskEvent::Release { .. } => format!("{who} released this task"),
        TaskEvent::Submit { .. } => format!("{who} submitted this task for review"),
        TaskEvent::Expire => "the lease lapsed; this task is ready again".to_owned(),
        TaskEvent::Revoke { .. } => format!("{who} was retired; this task is ready again"),
        TaskEvent::Accept { .. } => format!("{who} accepted this task"),
        TaskEvent::SendBack { .. } => format!("{who} sent this task back"),
        TaskEvent::Cancel { .. } => format!("{who} cancelled this task"),
        TaskEvent::DepDone if matches!(to, TaskState::Ready { .. }) => {
            "every dependency is accepted; this task is ready".to_owned()
        }
        TaskEvent::DepDone => "a dependency was accepted".to_owned(),
    };
    (
        text,
        json!({"event": event.name(), "from": from.name(), "to": to}),
    )
}

fn write_state(tx: &Transaction<'_>, id: ThreadId, state: &TaskState) -> Result<(), Refusal> {
    let json = serde_json::to_string(state)?;
    tx.execute(SET_STATE, (id.0, json))?;
    Ok(())
}

/// The one writer of a task's state. Returns the state before and after.
///
/// # Errors
/// A [`Refusal`] naming the thread, the people and the fix when the machine refuses the event.
pub fn apply(
    tx: &Transaction<'_>,
    id: ThreadId,
    event: &TaskEvent,
    now: Millis,
    annot: &Annot<'_>,
) -> Result<(TaskState, TaskState), Refusal> {
    let row = require(tx, id)?;
    let from = row.task.ok_or(Refusal::NotATask { thread: id })?;
    let quoted = match event {
        TaskEvent::Renew { epoch, .. }
        | TaskEvent::Release { epoch, .. }
        | TaskEvent::Submit { epoch, .. } => Some(*epoch),
        _ => None,
    };
    let to = task::next(&from, event, now).map_err(|e| {
        Refusal::from_transition(e, id, event.name(), quoted, |a| agents::name_of(tx, a))
    })?;
    write_state(tx, id, &to)?;
    let who = agents::name_of(tx, &annot.by);
    let (mut body, ev) = describe(&from, &to, event, &who);
    if let Some(note) = annot.note.filter(|n| !n.is_empty()) {
        body.push_str(": ");
        body.push_str(note);
    }
    messages::append(tx, id, &annot.by, &body, Some(&ev), annot.mentions, now)?;
    if matches!(event, TaskEvent::Accept { .. }) {
        ready_dependents(tx, id, now, annot)?;
    }
    Ok((from, to))
}

/// Accepting a task decrements the wait of each open dependent, readying those that reach zero.
fn ready_dependents(
    tx: &Transaction<'_>,
    done: ThreadId,
    now: Millis,
    annot: &Annot<'_>,
) -> Result<(), Refusal> {
    for dependent in open_dependents(tx, done)? {
        let quiet = Annot {
            by: annot.by,
            note: None,
            mentions: &[],
        };
        apply(tx, dependent, &TaskEvent::DepDone, now, &quiet)?;
    }
    Ok(())
}

/// Release every claim an agent holds (a retire). Each is an `Event` in its task's timeline.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn revoke_all(
    tx: &Transaction<'_>,
    holder: &AgentId,
    by: AgentId,
    now: Millis,
) -> Result<(), Refusal> {
    let mut stmt = tx.prepare_cached(
        "SELECT id FROM threads WHERE status = 'claimed' AND holder = ?1 ORDER BY id",
    )?;
    let held: Vec<ThreadId> = stmt
        .query_map([holder.to_string()], |r| r.get::<_, i64>(0).map(ThreadId))?
        .collect::<Result<_, _>>()?;
    let note = format!("retired by {}", agents::name_of(tx, &by));
    let annot = Annot {
        by: *holder,
        note: Some(&note),
        mentions: &[],
    };
    for t in held {
        apply(tx, t, &TaskEvent::Revoke { holder: *holder }, now, &annot)?;
    }
    Ok(())
}

/// Release the claims an agent holds in one channel (its `claim` grant was revoked there).
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn revoke_in_channel(
    tx: &Transaction<'_>,
    holder: &AgentId,
    channel: &Slug,
    by: AgentId,
    now: Millis,
) -> Result<(), Refusal> {
    let mut stmt = tx.prepare_cached(
        "SELECT id FROM threads WHERE status = 'claimed' AND holder = ?1 AND channel = ?2 ORDER BY id",
    )?;
    let held: Vec<ThreadId> = stmt
        .query_map(params![holder.to_string(), channel.as_str()], |r| {
            r.get::<_, i64>(0).map(ThreadId)
        })?
        .collect::<Result<_, _>>()?;
    let annot = Annot {
        by,
        note: Some("claim grant revoked"),
        mentions: &[],
    };
    for t in held {
        apply(tx, t, &TaskEvent::Revoke { holder: *holder }, now, &annot)?;
    }
    Ok(())
}

/// A claimed task whose lapsed lease was swept back to `ready`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SweptTask {
    pub thread: ThreadId,
    pub channel: Slug,
}

/// Expire every claimed task whose lease has lapsed (`until_ms <= now`), returning it to `ready`
/// while preserving `last_epoch` and appending the timeline `Expire` event in the same transaction.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn sweep_lapsed_leases(tx: &Transaction<'_>, now: Millis) -> Result<Vec<SweptTask>, Refusal> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {COLS} FROM threads WHERE status = 'claimed' AND until_ms <= ?1 ORDER BY id"
    ))?;
    let lapsed = stmt
        .query_map([now.0], thread)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut swept = Vec::with_capacity(lapsed.len());
    for row in lapsed {
        let Some(TaskState::Claimed(claim)) = row.task else {
            continue;
        };
        let annot = Annot {
            by: claim.holder,
            note: None,
            mentions: &[],
        };
        apply(tx, row.id, &TaskEvent::Expire, now, &annot)?;
        swept.push(SweptTask {
            thread: row.id,
            channel: row.channel,
        });
    }
    Ok(swept)
}

/// Tasks in a channel that are claimed or in review: they block an archive.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn in_flight(tx: &Transaction<'_>, channel: &Slug) -> Result<Vec<ThreadId>, Refusal> {
    let mut stmt = tx.prepare_cached(
        "SELECT id FROM threads WHERE channel = ?1 AND status IN ('claimed','review') ORDER BY id",
    )?;
    let rows = stmt.query_map([channel.as_str()], |r| r.get::<_, i64>(0).map(ThreadId))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// One row of a channel's thread list.
pub struct ThreadRow {
    pub thread: Thread,
    /// Messages people wrote, not the task events.
    pub posts: i64,
    pub last_at: Millis,
}

fn with_counts(r: &Row<'_>) -> rusqlite::Result<ThreadRow> {
    Ok(ThreadRow {
        thread: thread(r)?,
        posts: r.get(9)?,
        last_at: Millis(r.get(10)?),
    })
}

/// Which threads a list returns: `Some(true)` only resolved, `Some(false)` only not resolved (task
/// threads included), `None` every one. A read never hides a resolved thread unless asked.
fn status_filter(resolved: Option<bool>) -> &'static str {
    match resolved {
        Some(true) => " AND resolved_at IS NOT NULL",
        Some(false) => " AND resolved_at IS NULL",
        None => "",
    }
}

/// A channel's threads, newest first, those below `before` (a cursor), at most `limit` of them.
/// `resolved` picks all (`None`), or only the resolved (`Some(true)`), or only the not resolved
/// (`Some(false)`).
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn in_channel(
    tx: &Transaction<'_>,
    channel: &Slug,
    before: Option<ThreadId>,
    limit: usize,
    resolved: Option<bool>,
) -> Result<Vec<ThreadRow>, Refusal> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {COLS}, \
         (SELECT COUNT(*) FROM messages m WHERE m.thread = threads.id AND m.event IS NULL), \
         COALESCE((SELECT MAX(m.at) FROM messages m WHERE m.thread = threads.id), threads.created_at) \
         FROM threads WHERE channel = ?1 AND id < ?2{} ORDER BY id DESC LIMIT ?3",
        status_filter(resolved)
    ))?;
    let ceiling = before.map_or(i64::MAX, |t| t.0);
    let cap = i64::try_from(limit).unwrap_or(i64::MAX);
    let args = params![channel.as_str(), ceiling, cap];
    let rows = stmt.query_map(args, with_counts)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The threads of several channels merged, newest first, those below `before`, at most `limit`:
/// the Home feed over every channel the caller reads.
///
/// # Errors
/// [`Refusal::Internal`] on a store failure.
pub fn in_channels(
    tx: &Transaction<'_>,
    channels: &[Slug],
    before: Option<ThreadId>,
    limit: usize,
) -> Result<Vec<ThreadRow>, Refusal> {
    if channels.is_empty() {
        return Ok(Vec::new());
    }
    let marks = vec!["?"; channels.len()].join(",");
    let mut stmt = tx.prepare(&format!(
        "SELECT {COLS}, \
         (SELECT COUNT(*) FROM messages m WHERE m.thread = threads.id AND m.event IS NULL), \
         COALESCE((SELECT MAX(m.at) FROM messages m WHERE m.thread = threads.id), threads.created_at) \
         FROM threads WHERE channel IN ({marks}) AND id < ? ORDER BY id DESC LIMIT ?"
    ))?;
    let mut args: Vec<rusqlite::types::Value> = channels
        .iter()
        .map(|c| c.as_str().to_owned().into())
        .collect();
    args.push(before.map_or(i64::MAX, |t| t.0).into());
    args.push(i64::try_from(limit).unwrap_or(i64::MAX).into());
    let rows = stmt.query_map(rusqlite::params_from_iter(args), with_counts)?;
    Ok(rows.collect::<Result<_, _>>()?)
}
