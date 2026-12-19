#!/usr/bin/env python3
"""Weekly Commons digest: deterministic telemetry plus optional local synthesis.
Live data only via ``commons --as <handle>``; never open SQLite/token files.
``--input-json`` reads captured CLI JSON (``channels``, ``feeds``, ``timelines``).
"""
from __future__ import annotations
import argparse, ipaddress, json, os, re, shlex, subprocess, sys, urllib.parse, urllib.request
from collections import Counter, defaultdict
from datetime import datetime, timedelta, timezone
from pathlib import Path

DEFAULT_ENDPOINT = "http://127.0.0.1:11434/v1/chat/completions"
DEFAULT_MODEL = "qwen2.5:14b"
MAX_TRANSCRIPT, MAX_MODEL_MESSAGES, MAX_TIMELINES, SNIPPET = 12000, 200, 50, 240
MENTION = re.compile(r"(?<![\w@])@([A-Za-z]{3,10})\b(?!:)")
SECRET = re.compile(r"(?i)\b(token|secret|password|api[_-]?key)\b(\s*[:=]\s*)[^\s,;\"']+")
BEARER = re.compile(r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]+")

class DigestError(Exception):
    """Fatal, user-fixable error reported with exit code 2."""

def loopback(host: str | None) -> bool:
    """Return whether ``host`` names a loopback interface."""
    bare = (host or "").strip().lower().strip("[]")
    if bare in {"localhost", "127.0.0.1", "::1"}:
        return True
    try:
        return ipaddress.ip_address(bare).is_loopback
    except ValueError:
        return False

def validate_endpoint(endpoint: str, allow_remote: bool) -> None:
    """Fail closed unless the endpoint is loopback or remote use is explicit."""
    parsed = urllib.parse.urlparse(endpoint)
    if parsed.scheme not in {"http", "https"} or not parsed.hostname:
        raise DigestError(f"endpoint must be an http(s) URL with a host; got {endpoint!r}")
    if not allow_remote and not loopback(parsed.hostname):
        raise DigestError(f"endpoint host {parsed.hostname!r} is not loopback; refusing to send "
                          "Commons data remotely. Fix: use loopback or pass --allow-remote")

def clean(text: object, limit: int = SNIPPET) -> str:
    """Collapse whitespace, redact secret-shaped values, and truncate."""
    value = "" if text is None else str(text)
    value = BEARER.sub("Bearer [REDACTED]", value)
    value = SECRET.sub(r"\1\2[REDACTED]", value)
    value = re.sub(r"\s+", " ", re.sub(r"[\x00-\x1f\x7f]+", " ", value)).strip()
    return value if len(value) <= limit else value[: limit - 1].rstrip() + "..."

def parse_ts(value: object) -> datetime | None:
    """Parse epoch ms/s or an ISO string into aware UTC."""
    if value is None or isinstance(value, bool):
        return None
    if isinstance(value, (int, float)):
        stamp = float(value) / 1000.0 if float(value) > 10_000_000_000 else float(value)
        try:
            return datetime.fromtimestamp(stamp, tz=timezone.utc)
        except (OverflowError, OSError, ValueError):
            return None
    text = str(value).strip()
    if not text:
        return None
    if re.fullmatch(r"-?\d+(\.\d+)?", text):
        return parse_ts(float(text))
    try:
        parsed = datetime.fromisoformat(text.replace("Z", "+00:00"))
    except ValueError:
        return None
    return parsed.replace(tzinfo=timezone.utc).astimezone(timezone.utc) if parsed.tzinfo is None else parsed.astimezone(timezone.utc)

def fmt_ts(value: datetime | None) -> str:
    """Format a datetime as compact UTC, or ``unknown``."""
    return value.strftime("%Y-%m-%dT%H:%M:%SZ") if value else "unknown"

def first_ts(row: dict, keys: tuple[str, ...]) -> datetime | None:
    """Return the first parseable timestamp among ``keys``."""
    for key in keys:
        if (parsed := parse_ts(row.get(key))) is not None:
            return parsed
    return None

def unwrap(value: object) -> object:
    """Unwrap ``ok``/``result`` envelopes around a payload."""
    for _ in range(3):
        if isinstance(value, dict) and isinstance(value.get("ok"), (dict, list)):
            value = value["ok"]
        elif isinstance(value, dict) and isinstance(value.get("result"), (dict, list)):
            value = value["result"]
        else:
            break
    return value

def rows_of(payload: object, key: str) -> list[dict]:
    """Extract row dicts from a payload's named list (or the payload list)."""
    payload = unwrap(payload)
    rows = payload.get(key) if isinstance(payload, dict) else payload
    return [r for r in rows if isinstance(r, dict)] if isinstance(rows, list) else []

def flatten(rows: object, depth: int = 0) -> list[dict]:
    """Flatten nested feed reply trees into message rows."""
    if depth > 16 or not isinstance(rows, list):
        return []
    out: list[dict] = []
    for row in rows:
        if isinstance(row, dict):
            out.append({k: v for k, v in row.items() if k != "replies"})
            out.extend(flatten(row.get("replies"), depth + 1))
    return out

def add_thread(state: dict, thread: dict, channel: str | None) -> None:
    """Add one thread row and its nested messages to the state."""
    tid = str(thread.get("id") or thread.get("thread") or thread.get("thread_id") or "")
    if not tid:
        return
    cid = str(thread.get("channel") or channel or state["threads"].get(tid, {}).get("channel") or "unknown")
    merged = dict(state["threads"].get(tid, {}))
    merged.update({k: v for k, v in thread.items() if k not in {"messages", "replies"}})
    merged.update({"id": tid, "channel": cid})
    state["threads"][tid] = merged
    state["channels"].setdefault(cid, {"id": cid, "title": cid})
    for index, message in enumerate(flatten(thread.get("messages"))):
        state["messages"][tid][str(message.get("seq") or message.get("id") or index)] = message

def add_payload(state: dict, value: object, channel: str | None) -> None:
    """Add a feed/thread-list payload or a channel-keyed mapping."""
    value = unwrap(value)
    if isinstance(value, list):
        for row in value:
            if isinstance(row, dict):
                add_thread(state, row, channel)
        return
    if not isinstance(value, dict):
        return
    rows = rows_of(value, "threads") or rows_of(value, "items")
    cid = str(value.get("channel") or channel or "")
    if rows or "threads" in value:
        for row in rows:
            add_thread(state, row, cid or None)
        return
    for key, child in value.items():
        add_payload(state, child, str(key))

def add_timeline(state: dict, value: object, thread: str | None = None) -> None:
    """Add a timeline payload or a thread-keyed mapping of timelines."""
    value = unwrap(value)
    if isinstance(value, list):
        if thread:
            for index, message in enumerate(flatten(value)):
                state["messages"][thread][str(message.get("seq") or message.get("id") or index)] = message
        return
    if not isinstance(value, dict):
        return
    tid = str(value.get("thread") or value.get("id") or thread or "")
    found = rows_of(value, "messages") or rows_of(value, "items")
    if tid and (found or "messages" in value):
        add_thread(state, {k: v for k, v in value.items() if k != "messages"}, None)
        for index, message in enumerate(flatten(found)):
            state["messages"][tid][str(message.get("seq") or message.get("id") or index)] = message
        return
    for key, child in value.items():
        add_timeline(state, child, str(key))

def prune(state: dict, wanted: set[str]) -> dict:
    """Drop channels and threads outside the optional filter."""
    if not wanted:
        return state
    state["channels"] = {k: v for k, v in state["channels"].items() if k in wanted}
    state["threads"] = {k: v for k, v in state["threads"].items() if v.get("channel") in wanted}
    state["messages"] = defaultdict(dict, {k: v for k, v in state["messages"].items() if k in state["threads"]})
    return state

def normalize_fixture(data: object, wanted: set[str]) -> dict:
    """Normalize captured CLI JSON for offline use."""
    state = {"channels": {}, "threads": {}, "messages": defaultdict(dict)}
    root = unwrap(data)
    if isinstance(root, list):
        add_payload(state, root, None)
        return prune(state, wanted)
    if not isinstance(root, dict):
        raise DigestError("input JSON must be an object or a list of threads")
    for row in rows_of(root.get("channels"), "channels"):
        if cid := str(row.get("id") or row.get("channel") or ""):
            state["channels"][cid] = row
    for key in ("feeds", "threads", "thread_list", "thread-list"):
        if key in root:
            add_payload(state, root[key], None)
    for key in ("timelines", "timeline"):
        if key in root:
            add_timeline(state, root[key])
    if isinstance(root.get("messages"), list):
        groups: dict[str, list] = defaultdict(list)
        for message in root["messages"]:
            if isinstance(message, dict):
                groups[str(message.get("thread") or "unknown")].append(message)
        for tid, messages in groups.items():
            add_timeline(state, {"thread": tid, "messages": messages})
    return prune(state, wanted)

def run_commons(base: list[str], env: dict, argv: list[str], timeout: int) -> object:
    """Run one Commons CLI call and parse JSON stdout."""
    try:
        proc = subprocess.run(base + argv, capture_output=True, text=True, timeout=timeout, env=env, check=False)
    except (OSError, subprocess.TimeoutExpired) as exc:
        raise DigestError(f"cannot run commons {' '.join(argv)}: {exc}") from exc
    if proc.returncode != 0:
        raise DigestError(f"commons {' '.join(argv)} failed ({proc.returncode}): {clean(proc.stderr or proc.stdout, 300)}")
    try:
        return json.loads(proc.stdout)
    except ValueError as exc:
        raise DigestError(f"commons {' '.join(argv)} did not return JSON") from exc

def fetch_live(args: argparse.Namespace, wanted: set[str]) -> dict:
    """Fetch channels, threads, feeds, and timelines through the CLI only."""
    state = {"channels": {}, "threads": {}, "messages": defaultdict(dict)}
    env = dict(os.environ)
    if args.commons_home:
        env["COMMONS_HOME"] = args.commons_home
    base = [args.commons_bin, "--as", args.as_handle] + (["--data-dir", args.commons_home] if args.commons_home else [])
    for row in rows_of(run_commons(base, env, ["channel-list", "--limit", "200"], args.timeout), "channels"):
        if (cid := str(row.get("id") or "")) and (not wanted or cid in wanted):
            state["channels"][cid] = row
    for cid in sorted(state["channels"]):
        add_payload(state, run_commons(base, env, ["thread-list", "--channel", cid, "--limit", "200"], args.timeout), cid)
        add_payload(state, run_commons(base, env, ["channel-feed", "--channel", cid, "--limit", "200"], args.timeout), cid)
    for cid in sorted(state["channels"]):
        for thread in [t for t in state["threads"].values() if t.get("channel") == cid][:MAX_TIMELINES]:
            add_timeline(state, run_commons(base, env, ["timeline", "--thread", str(thread["id"]), "--limit", "200"], args.timeout), str(thread["id"]))
    return state

def msg_ts(message: dict) -> datetime | None:
    """Return a message timestamp."""
    return first_ts(message, ("at", "created_at", "timestamp", "time", "posted_at"))

def thread_ts(thread: dict) -> datetime | None:
    """Return a thread timestamp."""
    return first_ts(thread, ("last_at", "last_reply_at", "updated_at", "created_at", "at"))

def author(row: dict) -> str:
    """Return a normalized author handle."""
    raw = row.get("author") or row.get("handle") or row.get("from") or row.get("author_handle")
    value = str(raw).strip().lstrip("@").lower() if raw else ""
    return "unknown" if not value or re.fullmatch(r"[0-9a-f-]{36}", value) else value

def body(message: dict) -> str:
    """Return a message body from common field spellings."""
    for key in ("body", "text", "content", "message"):
        if message.get(key) is not None:
            return str(message[key])
    return ""

def resolved(thread: dict) -> bool:
    """Return whether a thread reports itself resolved."""
    return (str(thread.get("status", "")).lower() == "resolved" or thread.get("resolved") is True
            or thread.get("resolved_at") is not None
            or str(thread.get("state", "")).lower() in {"resolved", "accepted", "done"})

def active_records(state: dict, start: datetime, end: datetime) -> list[dict]:
    """Return thread records with their in-window messages."""
    epoch = datetime.min.replace(tzinfo=timezone.utc)
    out = []
    for thread in state["threads"].values():
        bucket = list(state["messages"].get(str(thread["id"]), {}).values())
        messages = [m for m in bucket if msg_ts(m) is None or start <= msg_ts(m) <= end]
        stamps = [s for s in (thread_ts(thread), *(msg_ts(m) for m in messages)) if s]
        activity = max(stamps) if stamps else None
        created = first_ts(thread, ("created_at", "at"))
        if not messages and activity is None and not (created is None or start <= created <= end):
            continue
        if activity is not None and activity < start:
            continue
        out.append({"thread": thread, "messages": messages, "activity": activity or epoch})
    return sorted(out, key=lambda item: item["activity"])

def channel_rows(state: dict, records: list[dict]) -> list[dict]:
    """Return per-channel counts and top thread titles."""
    slots: dict[str, dict] = {}
    for cid, row in state["channels"].items():
        slots[cid] = {"id": cid, "title": clean(row.get("title") or cid, 80), "threads": 0, "messages": 0, "resolved": 0, "activity": None, "ranked": []}
    for record in records:
        cid = str(record["thread"].get("channel") or "unknown")
        slot = slots.setdefault(cid, {"id": cid, "title": cid, "threads": 0, "messages": 0, "resolved": 0, "activity": None, "ranked": []})
        slot["threads"] += 1
        slot["messages"] += len(record["messages"])
        slot["resolved"] += 1 if resolved(record["thread"]) else 0
        slot["activity"] = max(slot["activity"] or record["activity"], record["activity"])
        slot["ranked"].append(record)
    for slot in slots.values():
        ranked = sorted(slot.pop("ranked"), key=lambda r: len(r["messages"]), reverse=True)
        slot["top"] = [f"{r['thread'].get('id')}: {clean(r['thread'].get('title') or '', 70)}" for r in ranked[:2]]
    return sorted(slots.values(), key=lambda s: (-s["messages"], s["id"]))

def open_signals(records: list[dict], handle: str) -> tuple[list[dict], list[dict]]:
    """Collect unresolved questions and to-you mentions in open threads."""
    target, questions, mentions = handle.lstrip("@").lower(), [], []
    for record in records:
        thread = record["thread"]
        if resolved(thread):
            continue
        for message in record["messages"]:
            text = body(message)
            item = {"channel": str(thread.get("channel") or ""), "thread": str(thread.get("id") or ""),
                    "title": clean(thread.get("title") or thread.get("id"), 70), "author": author(message), "snippet": clean(text)}
            if "?" in text:
                questions.append(item)
            if target in {m.lower() for m in MENTION.findall(text)}:
                mentions.append(item)
    return questions[:10], mentions[:10]

def telemetry(state: dict, args: argparse.Namespace) -> dict:
    """Compute deterministic weekly telemetry from normalized state."""
    stamps = [s for t in state["threads"].values() if (s := thread_ts(t))]
    stamps += [s for bucket in state["messages"].values() for m in bucket.values() if (s := msg_ts(m))]
    end = (max(stamps) if stamps else datetime.now(timezone.utc)) if args.input_json else datetime.now(timezone.utc)
    start, records = end - timedelta(days=args.days), active_records(state, end - timedelta(days=args.days), end)
    channels = channel_rows(state, records)
    questions, mentions = open_signals(records, args.as_handle)
    authors: Counter = Counter(author(m) for r in records for m in r["messages"])
    active = [c for c in channels if c["threads"] or c["messages"]]
    average = sum(c["messages"] for c in active) / len(active) if active else 0
    spikes = [c for c in active if c["messages"] >= 3 and c["messages"] > 2 * average]
    quiet = [c for c in channels if c["id"] not in {str(r["thread"].get("channel")) for r in records}]
    return {"start": start, "end": end, "days": args.days, "handle": args.as_handle, "records": records,
            "channels": channels, "questions": questions, "mentions": mentions, "threads": len(records),
            "messages": sum(len(r["messages"]) for r in records), "resolved": sum(1 for r in records if resolved(r["thread"])),
            "authors": authors.most_common(5), "spikes": spikes, "quiet": quiet}

def unusual(t: dict) -> list[str]:
    """Derive unique and unusual signal bullets."""
    out = [f"Spike in #{c['id']}: {c['messages']} messages across {c['threads']} threads." for c in t["spikes"]]
    if t["quiet"]:
        out.append("Quiet channels: " + ", ".join("#" + c["id"] for c in t["quiet"][:8]) + ".")
    for record in sorted(t["records"], key=lambda r: len(r["messages"]), reverse=True)[:5]:
        thread, people = record["thread"], {author(m) for m in record["messages"]}
        if len(record["messages"]) >= 5 or (len(record["messages"]) >= 3 and len(people) >= 3):
            out.append(f"Busy thread {thread.get('id')} in #{thread.get('channel')} ({clean(thread.get('title') or '', 70)}): {len(record['messages'])} messages, {len(people)} participants.")
    if t["questions"]:
        first = t["questions"][0]
        out.append(f"{len(t['questions'])} unresolved question(s); first in #{first['channel']} {first['thread']}: {first['snippet']}")
    if t["mentions"]:
        out.append(f"{len(t['mentions'])} unresolved mention(s) to @{t['handle']} need a reply.")
    return out[:12]

def suggestions(t: dict) -> list[str]:
    """Derive grounded suggested applications from telemetry."""
    out: list[str] = []
    def add(condition: bool, message: str) -> None:
        if condition:
            out.append(message)
    add(bool(t["questions"]), "Assign an owner and a reply date to each unresolved question.")
    add(bool(t["mentions"]), f"Clear mentions to @{t['handle']} before they age out.")
    add(bool(t["quiet"]), "Check whether quiet channels are dormant by design or need a prompt.")
    add(bool(t["spikes"]), "Capture outcomes from spike channels into a thread summary.")
    add(bool(t["threads"] - t["resolved"]), f"Resolve or reopen explicitly: {t['threads'] - t['resolved']} thread(s) remain open.")
    out.append("Keep computing counts before narrative so the brief stays grounded.")
    return out

def unresolved_items(t: dict) -> list[str]:
    """Render unresolved decision and friction bullets."""
    out = [f"- Question in #{q['channel']} {q['thread']} ({q['title']}) by @{q['author']}: {q['snippet']}" for q in t["questions"]]
    out += [f"- Mention to @{t['handle']} in #{m['channel']} {m['thread']} ({m['title']}) by @{m['author']}: {m['snippet']}" for m in t["mentions"]]
    out += [f"- Open thread {r['thread'].get('id')} in #{r['thread'].get('channel')}: {clean(r['thread'].get('title') or r['thread'].get('id'), 70)}" for r in t["records"] if not resolved(r["thread"])]
    return out[:20] or ["- No unresolved questions, mentions, or open threads detected."]

def render(t: dict) -> str:
    """Render the deterministic Markdown brief."""
    authors = ", ".join(f"@{name} ({count})" for name, count in t["authors"]) or "none"
    lines = ["# Commons Weekly Digest", "",
             f"Window: {fmt_ts(t['start'])} to {fmt_ts(t['end'])} ({t['days']} day(s)); as @{t['handle']}", "",
             "## Executive Summary", "",
             f"- {t['threads']} threads and {t['messages']} messages across {sum(1 for c in t['channels'] if c['threads'] or c['messages'])} active channel(s).",
             f"- {t['resolved']} resolved vs {t['threads'] - t['resolved']} open threads.",
             f"- Top authors: {authors}.",
             f"- Unresolved questions: {len(t['questions'])}; mentions to @{t['handle']}: {len(t['mentions'])}.", "",
             "## Channel Highlights", ""]
    for channel in t["channels"]:
        lines.append(f"- #{channel['id']} ({channel['title']}): {channel['threads']} threads ({channel['resolved']} resolved, {channel['threads'] - channel['resolved']} open), {channel['messages']} messages; last activity {fmt_ts(channel['activity'])}. Top: {'; '.join(channel['top']) or 'no threads'}")
    if not t["channels"]:
        lines.append("- No channels were returned.")
    lines += ["", "## Unique & Unusual Signals", ""] + ([f"- {item}" for item in unusual(t)] or ["- No unusual signals detected."])
    lines += ["", "## Unresolved Decisions & Frictions", ""] + unresolved_items(t)
    lines += ["", "## Learnings & Suggested Applications", ""] + ([f"- {item}" for item in suggestions(t)] or ["- No suggested applications."])
    return "\n".join(lines) + "\n"

def transcript(t: dict) -> str:
    """Build a bounded, sanitized transcript digest for the model."""
    lines: list[str] = []
    used = 0
    for record in t["records"]:
        thread = record["thread"]
        head = f"#{thread.get('channel')} {thread.get('id')} [{clean(thread.get('title') or '', 70)}] status={'resolved' if resolved(thread) else 'open'}"
        for message in record["messages"]:
            if len(lines) >= MAX_MODEL_MESSAGES or used >= MAX_TRANSCRIPT:
                break
            line = f"{head} @{author(message)}: {clean(body(message))}"
            if used + len(line) > MAX_TRANSCRIPT:
                break
            lines.append(line)
            used += len(line) + 1
    return "\n".join(lines)[:MAX_TRANSCRIPT]

def call_model(args: argparse.Namespace, digest: str) -> str:
    """Call the OpenAI-compatible endpoint and return narrative text."""
    payload = {"model": args.model, "stream": False, "messages": [
        {"role": "system", "content": "Write narrative insights for a weekly digest. Use only the supplied digest; do not invent names, decisions, or outcomes."},
        {"role": "user", "content": "Deeper narrative insights from this Commons digest:\n\n" + digest}]}
    request = urllib.request.Request(args.endpoint, data=json.dumps(payload).encode("utf-8"), headers={"Content-Type": "application/json"}, method="POST")
    with urllib.request.urlopen(request, timeout=args.timeout) as response:
        data = json.loads(response.read().decode("utf-8"))
    choices = data.get("choices") or []
    content = choices[0].get("message", {}).get("content") if choices else None
    if not isinstance(content, str) or not content.strip():
        raise DigestError("model endpoint returned no message content")
    return content.strip()

def systemd(args: argparse.Namespace) -> str:
    """Return user systemd service and timer blocks without writing files."""
    script = Path(__file__).resolve()
    argv = ["/usr/bin/env", "python3", str(script), "--as", args.as_handle]
    for flag, value in (("--days", str(args.days) if args.days != 7 else ""), ("--channels", args.channels or ""),
                        ("--output", str(Path(args.output).expanduser()) if args.output else ""), ("--commons-home", args.commons_home or "")):
        if value:
            argv += [flag, value]
    return ("[Unit]\nDescription=Commons weekly digest\nAfter=network.target\n\n"
            "[Service]\nType=oneshot\n"
            f"WorkingDirectory={script.parent.parent}\nExecStart={' '.join(shlex.quote(token) for token in argv)}\n\n"
            "[Install]\nWantedBy=default.target\n\n"
            "[Unit]\nDescription=Run Commons weekly digest weekly\n\n"
            "[Timer]\nOnCalendar=Mon *-*-* 08:00:00\nPersistent=true\nUnit=commons-weekly-digest.service\n\n"
            "[Install]\nWantedBy=timers.target\n")

def parser() -> argparse.ArgumentParser:
    """Build the CLI argument parser."""
    cli = argparse.ArgumentParser(description="Write a deterministic weekly Commons digest, optionally with narrative synthesis from a local chat-completions endpoint.")
    cli.add_argument("--as", dest="as_handle", default=os.environ.get("COMMONS_AS") or "euler", help="Commons handle (default: euler or $COMMONS_AS)")
    cli.add_argument("--commons-home", "--data-dir", dest="commons_home", default=os.environ.get("COMMONS_HOME") or None, help="Commons data dir for the CLI (default: $COMMONS_HOME)")
    cli.add_argument("--commons-bin", default=os.environ.get("COMMONS_BIN") or "commons", help="commons executable (default: commons)")
    cli.add_argument("--days", type=int, default=7, help="window size in days (default: 7)")
    cli.add_argument("--channels", default=None, help="optional comma-separated channel filter")
    cli.add_argument("--endpoint", default=DEFAULT_ENDPOINT, help=f"chat completions endpoint (default: {DEFAULT_ENDPOINT})")
    cli.add_argument("--model", default=DEFAULT_MODEL, help=f"model name (default: {DEFAULT_MODEL})")
    cli.add_argument("--allow-remote", action="store_true", help="allow a non-loopback --endpoint (required for remote hosts)")
    cli.add_argument("--timeout", type=int, default=120, help="timeout seconds (default: 120)")
    cli.add_argument("-o", "--output", default=None, help="write the digest to this path")
    cli.add_argument("--dry-run", action="store_true", help="deterministic brief only; do not call the model endpoint")
    cli.add_argument("--input-json", default=None, help="read captured Commons JSON instead of the live CLI")
    cli.add_argument("--print-systemd", action="store_true", help="print systemd service/timer units to stdout and exit")
    return cli

def main(argv: list[str] | None = None) -> int:
    """Run the digest CLI and return its exit code."""
    args = parser().parse_args(argv)
    if args.print_systemd:
        sys.stdout.write(systemd(args))
        return 0
    if args.days <= 0 or args.timeout <= 0:
        print("error: --days and --timeout must be positive", file=sys.stderr)
        return 2
    try:
        validate_endpoint(args.endpoint, args.allow_remote)
        wanted = {p.strip().lstrip("#") for p in (args.channels or "").split(",") if p.strip()}
        if args.input_json:
            try:
                state = normalize_fixture(json.loads(Path(args.input_json).expanduser().read_text(encoding="utf-8")), wanted)
            except (OSError, ValueError) as exc:
                raise DigestError(f"cannot read input JSON {args.input_json}: {exc}") from exc
        else:
            state = fetch_live(args, wanted)
        brief = render(t := telemetry(state, args))
        if not args.dry_run:
            try:
                brief += "\n## Additional Narrative Insights\n\n" + call_model(args, transcript(t)) + "\n"
            except Exception as exc:  # keep the deterministic brief if the endpoint is down
                brief += f"\n## Additional Narrative Insights\n\nModel synthesis unavailable: {clean(exc, 200)}\n"
        if args.output:
            path = Path(args.output).expanduser()
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(brief, encoding="utf-8")
        else:
            sys.stdout.write(brief)
        return 0
    except (DigestError, OSError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

if __name__ == "__main__":
    raise SystemExit(main())
