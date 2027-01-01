//! Single-fd non-blocking JSONL reader and two-pass bounded streaming batcher (`COMMONS-MEMORY-4`).

use super::JsonlLine;
use crate::ops::inputs::MemoryImportEntry;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

fn ensure_regular_file(file: &File) -> std::io::Result<()> {
    if !file.metadata()?.file_type().is_file() {
        return Err(std::io::Error::other("must be a regular file"));
    }
    Ok(())
}

pub(super) fn open_regular_file(path: &Path) -> Result<File, String> {
    let flags = [libc::O_NOFOLLOW, libc::O_NONBLOCK]
        .into_iter()
        .fold(0, std::ops::BitOr::bitor);
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)
        .map_err(|e| {
            if e.raw_os_error() == Some(libc::ELOOP) {
                format!(
                    "cannot open `{}`: must be a regular file (symlinks are refused)",
                    path.display()
                )
            } else {
                format!("cannot open `{}`: {e}", path.display())
            }
        })?;
    ensure_regular_file(&file).map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
    Ok(file)
}

fn strip_line_ending(buf: &[u8]) -> &[u8] {
    match buf.strip_suffix(b"\n") {
        Some(rest) => rest.strip_suffix(b"\r").unwrap_or(rest),
        None => buf,
    }
}

fn read_line_raw(
    reader: &mut BufReader<&File>,
    buf: &mut Vec<u8>,
    max_line_bytes: usize,
) -> std::io::Result<usize> {
    buf.clear();
    let n = reader
        .by_ref()
        .take((max_line_bytes as u64).saturating_add(3))
        .read_until(b'\n', buf)?;
    if n == 0 {
        return Ok(0);
    }
    if strip_line_ending(buf).len() > max_line_bytes {
        return Err(std::io::Error::other(format!(
            "exceeds line limit {max_line_bytes} bytes"
        )));
    }
    Ok(n)
}

fn read_line_bounded(
    reader: &mut BufReader<&File>,
    buf: &mut Vec<u8>,
    max_line_bytes: usize,
    line_no: usize,
    hasher: &mut Sha256,
) -> Result<Option<(usize, String)>, String> {
    let n =
        read_line_raw(reader, buf, max_line_bytes).map_err(|e| format!("line {line_no}: {e}"))?;
    if n == 0 {
        return Ok(None);
    }
    hasher.update(buf.as_slice());
    let content = strip_line_ending(buf);
    let s = std::str::from_utf8(content)
        .map_err(|e| format!("line {line_no}: is not valid UTF-8: {e}"))?;
    Ok(Some((n, s.to_owned())))
}

fn parse_entry_line(raw: &str, line_no: usize) -> Result<Option<MemoryImportEntry>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let parsed: JsonlLine =
        serde_json::from_str(trimmed).map_err(|e| format!("line {line_no}: invalid JSON: {e}"))?;
    parsed.into_import_entry(line_no).map(Some)
}

fn entry_wire_bytes(entry: &MemoryImportEntry) -> usize {
    serde_json::to_vec(entry).expect("serialize entry").len() + 1
}

#[derive(Clone, Copy)]
pub(super) struct StreamLimits {
    pub(super) max_file_bytes: u64,
    pub(super) max_batch_entries: usize,
    pub(super) max_batch_bytes: usize,
    pub(super) max_line_bytes: usize,
    pub(super) max_total_entries: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StreamPlan {
    pub(super) batches: usize,
    pub(super) entries: usize,
    pub(super) bytes: u64,
    pub(super) digest: [u8; 32],
}

struct BatchCursor {
    count: usize,
    bytes: usize,
    keys: BTreeSet<String>,
}

impl BatchCursor {
    fn new() -> Self {
        Self {
            count: 0,
            bytes: 2,
            keys: BTreeSet::new(),
        }
    }

    fn reset(&mut self) {
        self.count = 0;
        self.bytes = 2;
        self.keys.clear();
    }

    fn would_split(
        &self,
        item_bytes: usize,
        key: &str,
        max_entries: usize,
        max_bytes: usize,
    ) -> bool {
        self.count >= max_entries
            || (self.count > 0 && self.bytes.saturating_add(item_bytes) > max_bytes)
            || self.keys.contains(key)
    }

    fn push(&mut self, item_bytes: usize, key: String) {
        self.count += 1;
        self.bytes = self.bytes.saturating_add(item_bytes);
        self.keys.insert(key);
    }
}

/// Pass 1 over an already-open regular file: validates UTF-8, JSON schema, bounds, hashes raw
/// bytes with SHA-256, counts exact batches and entries, and rewinds to byte 0.
pub(super) fn validate_jsonl_file(
    file: &mut File,
    path: &Path,
    limits: StreamLimits,
) -> Result<StreamPlan, String> {
    let mut reader = BufReader::new(&*file);
    let mut buf = Vec::new();
    let mut hasher = Sha256::new();
    let (mut total_bytes, mut entries, mut batches, mut line_no) = (0u64, 0usize, 0usize, 0usize);
    let mut cur = BatchCursor::new();
    while let Some((raw_len, raw)) = read_line_bounded(
        &mut reader,
        &mut buf,
        limits.max_line_bytes,
        line_no + 1,
        &mut hasher,
    )? {
        line_no += 1;
        total_bytes = total_bytes.saturating_add(raw_len as u64);
        if total_bytes > limits.max_file_bytes {
            return Err(format!(
                "`{}` exceeds limit {} bytes",
                path.display(),
                limits.max_file_bytes
            ));
        }
        let Some(entry) = parse_entry_line(&raw, line_no)? else {
            continue;
        };
        entries += 1;
        if entries > limits.max_total_entries {
            return Err(format!(
                "`{}` exceeds entry limit {}",
                path.display(),
                limits.max_total_entries
            ));
        }
        let item_bytes = entry_wire_bytes(&entry);
        let key = entry.key.as_str();
        if cur.would_split(
            item_bytes,
            key,
            limits.max_batch_entries,
            limits.max_batch_bytes,
        ) {
            batches += 1;
            cur.reset();
        }
        cur.push(item_bytes, key.to_owned());
    }
    if entries == 0 {
        return Err("JSONL file contains no memory entries".to_owned());
    }
    file.seek(SeekFrom::Start(0))
        .expect("validated regular file is seekable");
    Ok(StreamPlan {
        batches: batches + 1,
        entries,
        bytes: total_bytes,
        digest: hasher.finalize().into(),
    })
}

/// Pass 2 iterator enforcing all bounds and verifying raw SHA-256, byte count, entry count,
/// and batch count against Pass 1 so mid-import edits fail cleanly instead of drifting.
pub(super) struct JsonlBatchIter<'a> {
    reader: BufReader<&'a File>,
    buf: Vec<u8>,
    line_no: usize,
    limits: StreamLimits,
    plan: StreamPlan,
    total_bytes: u64,
    total_entries: usize,
    batches_emitted: usize,
    hasher: Sha256,
    pending: Option<(MemoryImportEntry, usize)>,
}

impl<'a> JsonlBatchIter<'a> {
    pub(super) fn new(file: &'a File, limits: StreamLimits, plan: StreamPlan) -> Self {
        Self {
            reader: BufReader::new(file),
            buf: Vec::new(),
            line_no: 0,
            limits,
            plan,
            total_bytes: 0,
            total_entries: 0,
            batches_emitted: 0,
            hasher: Sha256::new(),
            pending: None,
        }
    }

    fn emit_batch(
        &mut self,
        batch: Vec<MemoryImportEntry>,
    ) -> Result<Vec<MemoryImportEntry>, String> {
        self.batches_emitted += 1;
        if self.batches_emitted > self.plan.batches {
            return Err("JSONL file changed during import: batch count exceeded pass 1".to_owned());
        }
        Ok(batch)
    }

    fn verify_eof(&self) -> Result<(), String> {
        let actual: [u8; 32] = self.hasher.clone().finalize().into();
        if (
            self.total_bytes,
            self.total_entries,
            self.batches_emitted,
            actual,
        ) != (
            self.plan.bytes,
            self.plan.entries,
            self.plan.batches,
            self.plan.digest,
        ) {
            return Err("JSONL file changed during import: pass 2 did not match pass 1".to_owned());
        }
        Ok(())
    }

    fn check_bytes(&self) -> Result<(), String> {
        if self.total_bytes > self.limits.max_file_bytes {
            return Err(format!(
                "JSONL file changed during import: exceeds limit {} bytes",
                self.limits.max_file_bytes
            ));
        }
        if self.total_bytes > self.plan.bytes {
            return Err("JSONL file changed during import: byte count exceeded pass 1".to_owned());
        }
        Ok(())
    }

    fn check_entries(&self) -> Result<(), String> {
        if self.total_entries > self.limits.max_total_entries {
            return Err(format!(
                "JSONL file changed during import: exceeds entry limit {}",
                self.limits.max_total_entries
            ));
        }
        if self.total_entries > self.plan.entries {
            return Err("JSONL file changed during import: entry count exceeded pass 1".to_owned());
        }
        Ok(())
    }

    pub(super) fn next_batch(&mut self) -> Result<Option<Vec<MemoryImportEntry>>, String> {
        let mut batch = Vec::new();
        let mut cur = BatchCursor::new();
        if let Some((entry, item_bytes)) = self.pending.take() {
            cur.push(item_bytes, entry.key.as_str().to_owned());
            batch.push(entry);
        }
        while let Some((raw_len, raw)) = read_line_bounded(
            &mut self.reader,
            &mut self.buf,
            self.limits.max_line_bytes,
            self.line_no + 1,
            &mut self.hasher,
        )? {
            self.line_no += 1;
            self.total_bytes = self.total_bytes.saturating_add(raw_len as u64);
            self.check_bytes()?;
            let Some(entry) = parse_entry_line(&raw, self.line_no)? else {
                continue;
            };
            self.total_entries += 1;
            self.check_entries()?;
            let item_bytes = entry_wire_bytes(&entry);
            let key = entry.key.as_str();
            if cur.would_split(
                item_bytes,
                key,
                self.limits.max_batch_entries,
                self.limits.max_batch_bytes,
            ) {
                self.pending = Some((entry, item_bytes));
                return self.emit_batch(batch).map(Some);
            }
            cur.push(item_bytes, key.to_owned());
            batch.push(entry);
        }
        if batch.is_empty() {
            self.verify_eof()?;
            return Ok(None);
        }
        let out = self.emit_batch(batch)?;
        self.verify_eof()?;
        Ok(Some(out))
    }
}
