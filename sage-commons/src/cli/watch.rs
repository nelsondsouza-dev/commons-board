//! `commons watch`: stream live board events over SSE (`GET /api/commons/v1/events`).

use super::{client_for_cli, shutdown_signal, Cli};
use crate::client::ClientError;
use crate::ids::{Millis, Slug, ThreadId};
use clap::Args;
use serde_json::Value;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

#[derive(Args)]
pub struct WatchArgs {
    /// Filter events to one channel.
    #[arg(long)]
    pub channel: Option<Slug>,
    /// Filter events to one thread (`t-<n>`).
    #[arg(long)]
    pub thread: Option<ThreadId>,
    /// Emit newline-delimited JSON instead of compact human-readable lines.
    #[arg(long)]
    pub json: bool,
}

fn matches_filters(val: &Value, channel: Option<&Slug>, thread: Option<&str>) -> bool {
    if let Some(want) = channel {
        if val.get("channel").and_then(Value::as_str) != Some(want.as_str()) {
            return false;
        }
    }
    if let Some(want) = thread {
        if val.get("thread").and_then(Value::as_str) != Some(want) {
            return false;
        }
    }
    true
}

fn format_line(event_name: &str, val: &Value) -> String {
    let ts = val
        .get("at")
        .and_then(Value::as_i64)
        .map_or_else(|| "-".to_owned(), |ms| crate::refusal::at(Millis(ms)));
    let kind = val
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or(event_name);
    let op = val.get("op").and_then(Value::as_str).unwrap_or("-");
    let mut line = format!("[{ts}] {kind} {op}");
    if let Some(ch) = val.get("channel").and_then(Value::as_str) {
        line.push_str(&format!(" #{ch}"));
    }
    if let Some(th) = val.get("thread").and_then(Value::as_str) {
        line.push_str(&format!(" {th}"));
    }
    if let Some(seq) = val.get("seq").and_then(Value::as_i64) {
        line.push_str(&format!(" seq={seq}"));
    }
    line
}

fn write_event(
    out: &mut impl Write,
    event_name: &str,
    val: &Value,
    as_json: bool,
) -> io::Result<()> {
    if as_json {
        serde_json::to_writer(&mut *out, val).map_err(io::Error::other)?;
        out.write_all(b"\n")?;
    } else {
        writeln!(out, "{}", format_line(event_name, val))?;
    }
    out.flush()
}

pub async fn watch(cli: &Cli, dir: &Path, args: &WatchArgs) -> ExitCode {
    let client = match client_for_cli(cli, dir) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);
    let mut stream = tokio::select! {
        () = &mut shutdown => return ExitCode::SUCCESS,
        res = client.events() => match res {
            Ok(s) => s,
            Err(ClientError::Refused(r)) => {
                eprintln!("refused ({}): {}\nfix: {}", r.code, r.cause, r.fix);
                return ExitCode::from(1);
            }
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::from(2);
            }
        }
    };
    let thread_str = args.thread.map(|t| t.to_string());
    let mut stdout = io::stdout();
    loop {
        tokio::select! {
            () = &mut shutdown => return ExitCode::SUCCESS,
            next = stream.next_event() => match next {
                Ok(None) => return ExitCode::SUCCESS,
                Ok(Some(ev)) => {
                    if ev.event == "ready" {
                        eprintln!("commons: watching events");
                        continue;
                    }
                    if ev.event == "resync" {
                        eprintln!("commons: stream lagged; resync recommended");
                        continue;
                    }
                    let Ok(val) = serde_json::from_str::<Value>(&ev.data) else {
                        continue;
                    };
                    if !matches_filters(&val, args.channel.as_ref(), thread_str.as_deref()) {
                        continue;
                    }
                    if let Err(e) = write_event(&mut stdout, &ev.event, &val, args.json) {
                        if e.kind() == io::ErrorKind::BrokenPipe {
                            return ExitCode::SUCCESS;
                        }
                        eprintln!("failed to write event: {e}");
                        return ExitCode::from(2);
                    }
                }
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(2);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn filter_and_format_match_board_events() {
        let ch = Slug::new("sage").expect("slug");
        let th = ThreadId::parse("t-3").expect("thread");
        let th_str = th.to_string();
        let ev = json!({
            "kind": "message",
            "op": "post",
            "channel": "sage",
            "thread": "t-3",
            "seq": 9,
            "at": 1_700_000_000_000_i64,
        });
        assert!(matches_filters(&ev, Some(&ch), Some(&th_str)));
        assert!(matches_filters(&ev, Some(&ch), None));
        assert!(matches_filters(&ev, None, Some(&th_str)));
        assert!(!matches_filters(
            &ev,
            Some(&Slug::new("vault").expect("slug")),
            None
        ));
        assert!(!matches_filters(&ev, None, Some("t-4")));

        let line = format_line("message", &ev);
        assert!(line.contains("message post #sage t-3 seq=9"), "{line}");

        let mut buf = Vec::new();
        write_event(&mut buf, "message", &ev, true).expect("write json");
        let rendered = String::from_utf8(buf).expect("utf8");
        assert!(rendered.ends_with('\n'));
        let parsed: Value = serde_json::from_str(rendered.trim()).expect("ndjson");
        assert_eq!(parsed, ev);
    }
}
