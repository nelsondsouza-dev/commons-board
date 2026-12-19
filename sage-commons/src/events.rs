//! Real-time Server-Sent Events (`GET /api/commons/v1/events`) over a bounded broadcast bus.
//! Every event is filtered per subscriber against live `Grant::Read` permissions (and optional
//! single-agent scoping for private inbox state) so a subscriber never observes an unreadable channel.

use crate::identity::Identity;
use crate::ids::{AgentId, Grant, Millis, Slug, ThreadId};
use crate::ops::{self, Op};
use crate::refusal::Refusal;
use crate::server::{auth_gate, credential, guard, refused, App};
use crate::store::{grants, Store};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, TransactionBehavior};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;

/// Bounded broadcast capacity (no unbounded channels).
pub const BUS_CAPACITY: usize = 256;

/// Bounded per-subscriber queue; lagged clients receive a `resync` frame.
const CLIENT_QUEUE: usize = 64;

#[derive(Debug, Clone, Serialize)]
pub struct BoardEvent {
    pub kind: &'static str,
    pub op: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
    pub at: i64,
    #[serde(skip_serializing)]
    pub only_agent: Option<AgentId>,
}

#[must_use]
pub fn channel_bus() -> broadcast::Sender<BoardEvent> {
    broadcast::channel(BUS_CAPACITY).0
}

fn thread_channel(store: &Store, thread: ThreadId) -> Option<String> {
    store.with_read(|conn, _| {
        conn.query_row(
            "SELECT channel FROM threads WHERE id = ?1",
            [thread.0],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
    })
}

fn thread_from_value(value: &Value) -> Option<String> {
    value
        .get("thread")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

type EventFields = (&'static str, Option<String>, Option<String>, Option<i64>);

fn content_event(store: &Store, op: &Op, value: &Value) -> Option<EventFields> {
    let seq = value.get("seq").and_then(Value::as_i64);
    match op {
        Op::StartThread(s) => Some((
            "message",
            Some(s.channel.to_string()),
            thread_from_value(value),
            seq,
        )),
        Op::Post(p) => Some((
            "message",
            thread_channel(store, p.thread),
            Some(p.thread.to_string()),
            seq,
        )),
        Op::Edit(e) => Some((
            "message",
            thread_channel(store, e.thread),
            Some(e.thread.to_string()),
            Some(e.seq),
        )),
        Op::WakeReply(_) => Some((
            "message",
            value
                .get("channel")
                .and_then(Value::as_str)
                .map(str::to_owned),
            thread_from_value(value),
            seq,
        )),
        Op::Vote(v) => Some((
            "vote",
            thread_channel(store, v.thread),
            Some(v.thread.to_string()),
            v.seq,
        )),
        _ => None,
    }
}

fn lifecycle_event(store: &Store, op: &Op, value: &Value) -> Option<EventFields> {
    let thread_ev = |tid| {
        (
            "thread",
            thread_channel(store, tid),
            Some(tid.to_string()),
            None,
        )
    };
    let ch_ev = |cid: &dyn std::fmt::Display| ("channel", Some(cid.to_string()), None, None);
    match op {
        Op::ThreadResolve(r) => Some(thread_ev(r.thread)),
        Op::ThreadReopen(r) => Some(thread_ev(r.thread)),
        Op::CreateTask(c) => Some((
            "thread",
            Some(c.channel.to_string()),
            thread_from_value(value),
            None,
        )),
        Op::Claim(c) => Some(thread_ev(c.thread)),
        Op::Release(r) => Some(thread_ev(r.thread)),
        Op::Complete(c) => Some(thread_ev(c.thread)),
        Op::Accept(a) => Some(thread_ev(a.thread)),
        Op::SendBack(s) => Some(thread_ev(s.thread)),
        Op::Cancel(c) => Some(thread_ev(c.thread)),
        Op::ChannelCreate(c) => Some(ch_ev(&c.id)),
        Op::ChannelSetCommon(c) => Some(ch_ev(&c.channel)),
        Op::Archive(a) => Some(ch_ev(&a.channel)),
        _ => None,
    }
}

/// Build a [`BoardEvent`] for a committed, non-replayed write operation, if subscribers care.
#[must_use]
pub fn from_op(store: &Store, op: &Op, value: &Value, at: Millis) -> Option<BoardEvent> {
    let (kind, channel, thread, seq) =
        content_event(store, op, value).or_else(|| lifecycle_event(store, op, value))?;
    Some(BoardEvent {
        kind,
        op: op.name(),
        channel,
        thread,
        seq,
        at: at.0,
        only_agent: None,
    })
}

/// Build a [`BoardEvent`] for a task whose lapsed lease was swept back to `ready`.
#[must_use]
pub fn sweep_event(channel: &str, thread: &str, at: Millis) -> BoardEvent {
    BoardEvent {
        kind: "thread",
        op: "task-sweep",
        channel: Some(channel.to_owned()),
        thread: Some(thread.to_owned()),
        seq: None,
        at: at.0,
        only_agent: None,
    }
}

/// Build every [`BoardEvent`] for a committed, non-replayed write operation.
#[must_use]
pub fn events_from_op(store: &Store, op: &Op, value: &Value, at: Millis) -> Vec<BoardEvent> {
    if matches!(op, Op::TaskSweep(_)) {
        return value
            .get("swept")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        let channel = item.get("channel").and_then(Value::as_str)?;
                        let thread = item.get("thread").and_then(Value::as_str)?;
                        Some(sweep_event(channel, thread, at))
                    })
                    .collect()
            })
            .unwrap_or_default();
    }
    from_op(store, op, value, at).into_iter().collect()
}

fn can_see(store: &Store, who: &Identity, event: &BoardEvent) -> bool {
    if let Some(target) = &event.only_agent {
        if target != &who.id {
            return false;
        }
    }
    let Some(ch) = event.channel.as_deref() else {
        return true;
    };
    let Ok(slug) = Slug::new(ch) else {
        return false;
    };
    store.with_read(|conn, _| {
        conn.transaction_with_behavior(TransactionBehavior::Deferred)
            .ok()
            .is_some_and(|tx| grants::holds(&tx, who, &slug, Grant::Read).unwrap_or(false))
    })
}

async fn forward_events(
    mut rx_bus: broadcast::Receiver<BoardEvent>,
    tx: mpsc::Sender<Result<Event, Infallible>>,
    mut shutdown: watch::Receiver<bool>,
    mut visible: impl FnMut(&BoardEvent) -> bool,
) {
    if *shutdown.borrow() {
        return;
    }
    loop {
        tokio::select! {
            () = tx.closed() => break,
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            msg = rx_bus.recv() => match msg {
                Ok(ev) => {
                    if !visible(&ev) {
                        continue;
                    }
                    let _ = Event::default()
                        .event(ev.kind)
                        .json_data(&ev)
                        .map(|frame| tx.try_send(Ok(frame)));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let _ = tx.try_send(Ok(Event::default().event("resync").data("{}")));
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    }
}

/// `GET /api/commons/v1/events`: authenticated SSE stream of live board updates.
pub async fn stream(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    if let Some(refusal) = guard(&app, &headers, false, false) {
        return refusal;
    }
    let (secret, by_cookie) = credential(&headers);
    let (proof, _sliding) = match auth_gate(&app, &headers, secret.as_deref(), by_cookie).await {
        Ok(res) => res,
        Err(resp) => return *resp,
    };
    let Some(token) = secret else {
        return refused(&Refusal::Unauthenticated);
    };
    let worker = Arc::clone(&app);
    let auth = tokio::task::spawn_blocking(move || {
        ops::callable(
            &worker.store,
            if proof.is_some() { "" } else { &token },
            proof.as_ref(),
            worker.now_ms(),
        )
    })
    .await
    .expect("auth does not panic");
    let who = match auth {
        Ok((who, _)) => who,
        Err(r) => return refused(&r),
    };
    let rx_bus = app.events.subscribe();
    let (tx, rx) = mpsc::channel::<Result<Event, Infallible>>(CLIENT_QUEUE);
    let shutdown = app.shutdown.clone();
    if !*shutdown.borrow() {
        let _ = tx.try_send(Ok(Event::default().event("ready").data("{}")));
    }
    let sub_app = Arc::clone(&app);
    const SSE_ACL_TTL: Duration = Duration::from_secs(5);
    let mut read_cache: HashMap<String, (bool, Instant)> = HashMap::new();
    tokio::spawn(forward_events(rx_bus, tx, shutdown, move |ev| {
        if let Some(target) = &ev.only_agent {
            if target != &who.id {
                return false;
            }
        }
        if ev.kind == "channel" {
            read_cache.clear();
        }
        let Some(ch) = ev.channel.as_deref() else {
            return true;
        };
        let now = Instant::now();
        if let Some((allowed, expires_at)) = read_cache.get(ch) {
            if now < *expires_at {
                return *allowed;
            }
        }
        let allowed = can_see(&sub_app.store, &who, ev);
        read_cache.insert(ch.to_owned(), (allowed, now + SSE_ACL_TTL));
        allowed
    }));
    Sse::new(ReceiverStream::new(rx))
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(20))
                .text("ping"),
        )
        .into_response()
}

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;
