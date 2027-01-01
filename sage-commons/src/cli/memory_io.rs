//! Client-side JSONL export/import for shared project memory (`ADR-0070` Slices 3–4).
//! All filesystem reads/writes happen strictly on the client; the server never touches local paths.

use super::{client_for_cli, Cli};
use crate::client::ClientError;
use crate::ids::{fresh_command_id, Slug};
use crate::limits::{
    LIST_MAX, MEMORY_EXPORT_MAX_PAGES, MEMORY_IMPORT_BATCH_BYTES, MEMORY_IMPORT_BATCH_MAX,
    MEMORY_IMPORT_FILE_MAX_BYTES, MEMORY_IMPORT_LINE_MAX_BYTES, MEMORY_PER_CHANNEL_MAX,
};
use crate::ops::inputs::{MemoryExportIn, MemoryImportEntry, MemoryImportIn};
use crate::ops::Op;
use crate::store::memory::{MemoryKind, MemoryStatus};
use clap::Args;
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[path = "memory_io_file.rs"]
mod file;

#[derive(Args)]
pub struct ExportArgs {
    /// Channel to export.
    #[arg(long)]
    channel: Slug,
    /// Include superseded and retracted entries.
    #[arg(long)]
    include_inactive: bool,
    /// Write JSONL atomically to this local file instead of stdout.
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(Args)]
pub struct ImportArgs {
    /// Channel to import into.
    #[arg(long)]
    channel: Slug,
    /// Local JSONL file to read and upload in bounded atomic batches.
    #[arg(long)]
    file: PathBuf,
    /// Skip any key that already exists (active, retracted, or superseded).
    #[arg(long)]
    skip_existing: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonlLine {
    #[serde(default)]
    schema_version: Option<u32>,
    #[serde(default)]
    channel: Option<String>,
    key: Slug,
    #[serde(default)]
    rev: Option<u32>,
    kind: MemoryKind,
    #[serde(default)]
    status: Option<MemoryStatus>,
    #[serde(default)]
    pinned: bool,
    title: String,
    body: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    evidence: Option<String>,
    #[serde(default)]
    superseded_by: Option<String>,
    #[serde(default)]
    retract_reason: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    created_at: Option<i64>,
    #[serde(default)]
    updated_at: Option<i64>,
    #[serde(default)]
    head_seq: Option<i64>,
}

impl JsonlLine {
    fn into_import_entry(self, line_no: usize) -> Result<MemoryImportEntry, String> {
        let _ = (
            self.channel,
            self.rev,
            self.superseded_by,
            self.retract_reason,
            self.author,
            self.created_at,
            self.updated_at,
            self.head_seq,
        );
        if self.schema_version.is_some_and(|v| v != 1) {
            return Err(format!("line {line_no}: unsupported schema_version"));
        }
        if self.status.is_some_and(|s| s != MemoryStatus::Active) {
            return Err(format!(
                "line {line_no}: only active entries may be imported (key `{}`)",
                self.key
            ));
        }
        Ok(MemoryImportEntry {
            schema_version: self.schema_version,
            key: self.key,
            kind: self.kind,
            status: self.status,
            title: self.title,
            body: self.body,
            tags: self.tags,
            evidence: self.evidence,
            pinned: self.pinned,
        })
    }
}

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn finish_atomic(tmp: &Path, path: &Path, res: std::io::Result<()>) -> Result<(), String> {
    if let Err(e) = res {
        let _ = fs::remove_file(tmp);
        return Err(format!("cannot write `{}`: {e}", path.display()));
    }
    Ok(())
}

fn write_atomic_jsonl(path: &Path, lines: &[String]) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.file_type().is_file() {
            return Err(format!("`{}` is not a regular file", path.display()));
        }
    }
    let tmp = parent_dir(path).join(format!(
        ".commons-export-{}.tmp",
        fresh_command_id().as_str()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| format!("cannot create `{}`: {e}", tmp.display()))?;
    let mut body = lines.join("\n");
    if !lines.is_empty() {
        body.push('\n');
    }
    let res = file
        .write_all(body.as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&tmp, path));
    finish_atomic(&tmp, path, res)
}

fn check_export_pages(pages: usize, max_pages: usize) -> Result<(), String> {
    if pages >= max_pages {
        return Err(format!(
            "export exceeded page ceiling ({max_pages}); refusing truncated output"
        ));
    }
    Ok(())
}

fn next_export_cursor(page: &Value, prev: Option<&Slug>) -> Result<Option<Slug>, String> {
    if page["truncated"].as_bool() != Some(true) {
        return Ok(None);
    }
    let next = page["next_after"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "export page reported truncated=true without next_after".to_owned())?;
    let slug = Slug::new(next).map_err(|_| format!("invalid export cursor `{next}`"))?;
    if prev == Some(&slug) {
        return Err(format!("export cursor repeated `{next}`"));
    }
    Ok(Some(slug))
}

fn fail_client(e: ClientError) -> (u8, String) {
    match e {
        ClientError::Refused(r) => (
            1,
            format!("refused ({}): {}\nfix: {}", r.code, r.cause, r.fix),
        ),
        other => (2, other.to_string()),
    }
}

fn run_exit(res: Result<(), (u8, String)>) -> ExitCode {
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, msg)) => {
            eprintln!("{msg}");
            ExitCode::from(code)
        }
    }
}

async fn export_jsonl_inner(cli: &Cli, dir: &Path, args: &ExportArgs) -> Result<(), (u8, String)> {
    let client = client_for_cli(cli, dir).map_err(|e| (2, e.to_string()))?;
    let mut after: Option<Slug> = None;
    let mut lines = Vec::new();
    let mut head_seq = 0i64;
    for page_no in 0..=MEMORY_EXPORT_MAX_PAGES {
        check_export_pages(page_no, MEMORY_EXPORT_MAX_PAGES).map_err(|e| (2, e))?;
        let op = Op::MemoryExport(MemoryExportIn {
            channel: args.channel.clone(),
            include_inactive: args.include_inactive,
            limit: Some(LIST_MAX),
            fields: Vec::new(),
            after: after.clone(),
        });
        let page = client
            .call(&op, &fresh_command_id())
            .await
            .map_err(fail_client)?
            .value;
        head_seq = page["head_seq"].as_i64().unwrap_or(head_seq);
        lines.extend(
            page["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .map(Value::to_string),
        );
        match next_export_cursor(&page, after.as_ref()).map_err(|e| (2, e))? {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    if let Some(out) = &args.out {
        write_atomic_jsonl(out, &lines).map_err(|e| (2, e))?;
        println!(
            "{:#}",
            json!({
                "channel": args.channel.as_str(),
                "exported": lines.len(),
                "head_seq": head_seq,
                "out": out.display().to_string(),
            })
        );
    } else {
        for line in &lines {
            println!("{line}");
        }
    }
    Ok(())
}

pub async fn export_jsonl(cli: &Cli, dir: &Path, args: &ExportArgs) -> ExitCode {
    run_exit(export_jsonl_inner(cli, dir, args).await)
}

#[derive(Default, Debug, PartialEq, Eq)]
struct ImportTotals {
    created: u64,
    updated: u64,
    reactivated: u64,
    unchanged: u64,
    skipped: u64,
}

impl ImportTotals {
    fn add(&mut self, val: &Value) {
        self.created += val["created"].as_u64().unwrap_or(0);
        self.updated += val["updated"].as_u64().unwrap_or(0);
        self.reactivated += val["reactivated"].as_u64().unwrap_or(0);
        self.unchanged += val["unchanged"].as_u64().unwrap_or(0);
        self.skipped += val["skipped"].as_u64().unwrap_or(0);
    }
}

fn format_batch_error(
    err: ClientError,
    batch_no: usize,
    batch_count: usize,
    committed_batches: usize,
    totals: &ImportTotals,
) -> (u8, String) {
    let is_transport = matches!(err, ClientError::Transport { .. });
    let (code, msg) = fail_client(err);
    let counts = format!(
        "(created={}, updated={}, reactivated={}, unchanged={}, skipped={})",
        totals.created, totals.updated, totals.reactivated, totals.unchanged, totals.skipped
    );
    if is_transport {
        let earlier = if committed_batches > 0 {
            format!("; {committed_batches} earlier batch(es) already committed {counts}")
        } else {
            String::new()
        };
        return (
            code,
            format!(
                "{msg}\npartial import: batch {batch_no}/{batch_count} hit a transport error and may have committed on the server (safe to retry; memory-import is content-idempotent){earlier}"
            ),
        );
    }
    if committed_batches == 0 {
        return (code, msg);
    }
    (
        code,
        format!(
            "{msg}\npartial import: batch {batch_no}/{batch_count} failed; {committed_batches} earlier batch(es) already committed {counts}"
        ),
    )
}

fn format_read_error(
    err: String,
    batch_count: usize,
    committed_batches: usize,
    totals: &ImportTotals,
) -> (u8, String) {
    if committed_batches == 0 {
        return (2, err);
    }
    (
        2,
        format!(
            "{err}\npartial import: {committed_batches}/{batch_count} batch(es) already committed (created={}, updated={}, reactivated={}, unchanged={}, skipped={}) (safe to retry after fixing the file; memory-import is content-idempotent)",
            totals.created, totals.updated, totals.reactivated, totals.unchanged, totals.skipped
        ),
    )
}

async fn import_jsonl_inner(cli: &Cli, dir: &Path, args: &ImportArgs) -> Result<(), (u8, String)> {
    let mut handle = file::open_regular_file(&args.file).map_err(|e| (2, e))?;
    let limits = file::StreamLimits {
        max_file_bytes: MEMORY_IMPORT_FILE_MAX_BYTES,
        max_batch_entries: MEMORY_IMPORT_BATCH_MAX,
        max_batch_bytes: MEMORY_IMPORT_BATCH_BYTES,
        max_line_bytes: MEMORY_IMPORT_LINE_MAX_BYTES,
        max_total_entries: MEMORY_PER_CHANNEL_MAX,
    };
    let plan = file::validate_jsonl_file(&mut handle, &args.file, limits).map_err(|e| (2, e))?;
    let client = client_for_cli(cli, dir).map_err(|e| (2, e.to_string()))?;
    let mut iter = file::JsonlBatchIter::new(&handle, limits, plan);
    let mut totals = ImportTotals::default();
    let mut head_seq = 0i64;
    let mut idx = 0usize;
    while let Some(batch) = iter
        .next_batch()
        .map_err(|e| format_read_error(e, plan.batches, idx, &totals))?
    {
        let op = Op::MemoryImport(MemoryImportIn {
            channel: args.channel.clone(),
            entries: batch,
            skip_existing: args.skip_existing,
        });
        let val = client
            .call(&op, &fresh_command_id())
            .await
            .map_err(|e| format_batch_error(e, idx + 1, plan.batches, idx, &totals))?
            .value;
        totals.add(&val);
        head_seq = val["head_seq"].as_i64().unwrap_or(head_seq);
        idx += 1;
    }
    println!(
        "{:#}",
        json!({
            "channel": args.channel.as_str(),
            "batches": plan.batches,
            "created": totals.created,
            "updated": totals.updated,
            "reactivated": totals.reactivated,
            "unchanged": totals.unchanged,
            "skipped": totals.skipped,
            "head_seq": head_seq,
        })
    );
    Ok(())
}

pub async fn import_jsonl(cli: &Cli, dir: &Path, args: &ImportArgs) -> ExitCode {
    run_exit(import_jsonl_inner(cli, dir, args).await)
}

#[cfg(test)]
#[path = "memory_io_tests.rs"]
mod tests;
