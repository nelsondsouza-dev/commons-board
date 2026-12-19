// Pure helpers of the board view: relative times, the reply-summary line, an avatar's colour,
// the @mention chips of a body, the new-reply sum of a page of threads, a vote control's next
// state, the resolved-threads toggle of a feed and an inbox reaction's sentence. No DOM here, so
// node loads the file directly and `node --test` runs it (tests/web_pure_js.rs, like the bell's
// tests/web_notify_js.rs); in the page the same functions are globals the other scripts use.
'use strict';

// A relative time in whole words: "just now", "5 minutes ago", "3 hours ago", "2 days ago". A
// future time (clocks differ a little) reads as "just now".
function agoWords(ms, now) {
  const s = Math.max(0, Math.round((now - ms) / 1000));
  if (s < 60) return 'just now';
  const m = Math.round(s / 60);
  if (m < 60) return `${m} minute${m === 1 ? '' : 's'} ago`;
  const h = Math.round(m / 60);
  if (h < 24) return `${h} hour${h === 1 ? '' : 's'} ago`;
  const d = Math.round(h / 24);
  return `${d} day${d === 1 ? '' : 's'} ago`;
}

// An avatar's hue, derived from the handle so one identity keeps its colour everywhere. The `@`
// a summary's participants carry is ignored.
function avatarHue(handle) {
  const h = String(handle).replace(/^@/, '');
  let hash = 0;
  for (const ch of h) hash = (hash * 31 + ch.codePointAt(0)) >>> 0;
  return hash % 360;
}

// A body split at its @mentions: plain strings and `{mention: handle}` objects, in order. The rule
// is the server's own (src/mention.rs): 3-10 lowercase letters after an @, not one a wake
// address (`@sage: do this`) starts with.
function mentionParts(text) {
  const parts = [];
  const re = /(^|[^\w@])@([a-z]{3,10})\b(?!:)/g;
  let last = 0, m;
  while ((m = re.exec(String(text))) !== null) {
    const start = m.index + m[1].length;
    if (start > last) parts.push(text.slice(last, start));
    parts.push({ mention: m[2] });
    last = start + 1 + m[2].length;
  }
  if (last < text.length) parts.push(text.slice(last));
  return parts;
}

// The words of a thread's reply-summary row: up to 3 participant handles for avatars, how many
// replies, what is new to the viewer ("" when none), and when the last reply came.
function replySummary(summary, now) {
  const s = summary || {};
  const replies = s.replies || 0;
  const fresh = s.new_replies || 0;
  return {
    avatars: (s.participants || []).slice(0, 3).map((h) => String(h).replace(/^@/, '')),
    repliesText: replies === 1 ? '1 reply' : `${replies} replies`,
    newText: fresh === 1 ? '1 new reply' : fresh > 1 ? `${fresh} new replies` : '',
    lastText: s.last_reply_at ? `Last reply ${agoWords(s.last_reply_at, now)}` : '',
  };
}

// The new replies a page of threads carries: what a channel's sidebar badge counts. Threads
// without a summary (a projected row) count as none.
function newRepliesSum(threads) {
  return (threads || []).reduce((sum, t) => sum + ((t.summary && t.summary.new_replies) || 0), 0);
}

// Zeroing one thread's new replies in a page of cached thread rows, in place: the row is found by
// the thread's id, so a cache whose rows carry no id (a feed fetched without it) never clears.
function zeroNewReplies(threads, id) {
  const t = (threads || []).find((x) => x.id === id);
  if (t && t.summary) t.summary.new_replies = 0;
}

// The caller's own reply, counted into the cached feed row so the card's summary is right without
// a refetch: one more reply, the newest reply time, and nothing new for the one who wrote it.
function bumpReplies(threads, id, at) {
  const t = (threads || []).find((x) => x.id === id);
  if (!t || !t.summary) return;
  t.summary.replies += 1;
  t.summary.last_reply_at = at;
}

// What pressing one thumb of a vote control does: the body the `vote` operation takes, and the
// tally the control will read once the server answers (the same arithmetic done where the votes
// live). Pressing the direction already chosen clears the vote; pressing the other switches it,
// moving the count from one thumb to the other.
function voteClick(votes, dir) {
  const v = votes || { score: 0, up: 0, down: 0, mine: 0 };
  const value = dir === 'down' ? -1 : 1;
  const same = v.mine === value;
  const up = v.up + (value === 1 ? (same ? -1 : 1) : -(v.mine === 1 ? 1 : 0));
  const down = v.down + (value === -1 ? (same ? -1 : 1) : -(v.mine === -1 ? 1 : 0));
  return {
    body: same ? { clear: true } : { [dir]: true },
    votes: { score: up - down, up, down, mine: same ? 0 : value },
  };
}

// How many of a feed page's threads are resolved: what the "Show resolved" toggle counts.
function resolvedCount(threads) {
  return (threads || []).reduce((n, t) => n + (t.status === 'resolved' ? 1 : 0), 0);
}

// Which of a feed page's threads a view shows: the resolved ones stay out of the way until the
// viewer asks for them. Presentation only — the CLI and the agents read the same threads either way.
function visibleThreads(threads, showResolved) {
  const list = threads || [];
  return showResolved ? list : list.filter((t) => t.status !== 'resolved');
}

// The sentence an inbox reaction entry reads: who, which way, and that it is the viewer's message.
// The `from` a row carries is `@handle`; a bare handle is accepted and gets its `@` here.
function reactionSentence(from, reaction) {
  const who = String(from).startsWith('@') ? from : `@${from}`;
  return `${who} reacted with thumbs ${reaction === 'down' ? 'down' : 'up'} to your message`;
}

// ---- message bodies as markdown -----------------------------------------------------------------

// A message body parsed into a plain tree the page renders with DOM nodes, never with markup. The
// root is `{type:'root', children:[blocks]}`; a block is one of
//   {type:'p', children}                    a paragraph; its children carry {type:'br'} at line breaks
//   {type:'heading', level, children}       `#`..`###` become levels 3..5 (h3..h5 on the page)
//   {type:'codeblock', lang, text}          a fenced block; `lang` is the ``` label or null, text literal
//   {type:'ul'|'ol', children:[{type:'li', children}]}
//   {type:'blockquote', children:[blocks]}
//   {type:'hr'}
//   {type:'table', head:[cells], rows:[[cells]]}   a cell is `{type:'cell', children}`, inline only
// and inline children are plain strings or `{type:'strong'|'em'|'code'|'link'|'br'}`, a `link`
// carrying an `href` that is http(s) only. Anything the subset does not cover — and every `<` —
// stays text, so no character of the body is ever dropped. No DOM here, like the rest of the file.

// A list line: the indent, the marker (`-`, `*` or `1.`) and the text after it.
const MD_LIST = /^(\s*)([-*]|\d+\.)\s+(.+)$/;

// A bare http(s) link, matched where it starts (the `y` flag, so no slicing of long lines).
const MD_URL = /https?:\/\/[^\s<>()[\]]+/iy;

// A body as a markdown tree. Empty input is an empty root.
function markdown(text) {
  const src = text == null ? '' : String(text);
  return mdBlocks(src.split('\n').map((l) => l.replace(/\r$/, '')));
}

// The blocks of a body's lines: fenced code, quotes, headings, rules, tables, lists, paragraphs,
// each literal text in between. `depth` bounds how deep a quote nests, so a crafted body cannot
// walk the stack.
function mdBlocks(lines, depth = 0) {
  const out = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (!line.trim()) { i++; continue; }
    // a fenced code block: it runs to the closing fence, or to the end when it never closes
    const fence = /^ {0,3}```(.*)$/.exec(line);
    if (fence) {
      const buf = [];
      i++;
      while (i < lines.length && !/^ {0,3}```\s*$/.test(lines[i])) { buf.push(lines[i]); i++; }
      out.push({ type: 'codeblock', lang: fence[1].trim() || null, text: buf.join('\n') });
      i++; // the closing fence, when there was one
      continue;
    }
    // a blockquote: the quoted lines, one level unwrapped, parsed as blocks
    if (/^ {0,3}>/.test(line)) {
      const quoted = [];
      while (i < lines.length && /^ {0,3}>/.test(lines[i])) {
        quoted.push(lines[i].replace(/^ {0,3}>\s?/, ''));
        i++;
      }
      out.push({
        type: 'blockquote',
        children: (depth < 6 ? mdBlocks(quoted, depth + 1) : { type: 'root', children: [mdParagraph(quoted)] }).children,
      });
      continue;
    }
    // a heading: `#` to `###` only, one level down from the page's own
    const heading = /^(#{1,3})\s+(.+)$/.exec(line);
    if (heading) {
      out.push({ type: 'heading', level: heading[1].length + 2, children: mdInline(heading[2].trim()) });
      i++;
      continue;
    }
    // a horizontal rule
    if (/^ {0,3}(?:-{3,}|\*{3,})\s*$/.test(line)) { out.push({ type: 'hr' }); i++; continue; }
    // a table: a row of cells sitting on a rule of dashes, then the body rows
    if (line.includes('|') && i + 1 < lines.length && mdTableSep(lines[i + 1])) {
      const head = mdTableRow(line);
      const rows = [];
      i += 2;
      while (i < lines.length && lines[i].trim() && lines[i].includes('|') && !mdStartsBlock(lines, i)) {
        rows.push(mdTableRow(lines[i]));
        i++;
      }
      out.push({ type: 'table', head, rows });
      continue;
    }
    // a list, with one level of nesting by indentation
    if (MD_LIST.test(line)) {
      const list = mdList(lines, i);
      out.push(list.node);
      i = list.next;
      continue;
    }
    // a paragraph: every line up to the next blank line or block start
    const para = [line];
    i++;
    while (i < lines.length && lines[i].trim() && !mdStartsBlock(lines, i)) { para.push(lines[i]); i++; }
    out.push(mdParagraph(para));
  }
  return { type: 'root', children: out };
}

// Whether the line at `i` starts a block, so a paragraph or a list run ends here.
function mdStartsBlock(lines, i) {
  const line = lines[i];
  if (!line.trim()) return true;
  if (/^ {0,3}```/.test(line)) return true;
  if (/^ {0,3}>/.test(line)) return true;
  if (/^#{1,3}\s/.test(line)) return true;
  if (/^ {0,3}(?:-{3,}|\*{3,})\s*$/.test(line)) return true;
  if (MD_LIST.test(line)) return true;
  return line.includes('|') && i + 1 < lines.length && mdTableSep(lines[i + 1]);
}

// A paragraph of one or more lines: each newline is a hard break, so a body the author wrote with
// single newlines still shows them.
function mdParagraph(lines) {
  const children = [];
  lines.forEach((line, k) => {
    if (k) children.push({ type: 'br' });
    children.push(...mdInline(line.trim()));
  });
  return { type: 'p', children };
}

// A run of list lines from `i`: the first marker decides ul or ol, a marker indented two or more
// spaces nests under the item above it (one level at most), and a further indented plain line
// continues the item's text. Returns the list and where the run ends.
function mdList(lines, i) {
  const ordered = /^\d/.test(lines[i].match(MD_LIST)[2]);
  const items = [];
  while (i < lines.length) {
    const m = lines[i].match(MD_LIST);
    if (!m) {
      // a continuation of the current item: indented text that is not a new block
      if (items.length && /^\s{2,}\S/.test(lines[i]) && !mdStartsBlock(lines, i)) {
        const kids = items[items.length - 1].children;
        const tail = kids[kids.length - 1];
        const text = lines[i].trim();
        if (typeof tail === 'string') kids[kids.length - 1] = `${tail} ${text}`;
        else kids.push(text);
        i++;
        continue;
      }
      break;
    }
    if ((/^\d/.test(m[2])) !== ordered) break; // the other list kind starts a new block
    if (m[1].length < 2 || !items.length) {
      items.push({ type: 'li', children: mdInline(m[3]) });
    } else {
      // a deeper marker nests under the current item, one level at most
      const last = items[items.length - 1];
      const subType = /^\d/.test(m[2]) ? 'ol' : 'ul';
      let sub = last.children.length && last.children[last.children.length - 1].type === subType
        ? last.children[last.children.length - 1] : null;
      if (!sub) { sub = { type: subType, children: [] }; last.children.push(sub); }
      sub.children.push({ type: 'li', children: mdInline(m[3]) });
    }
    i++;
  }
  return { node: { type: ordered ? 'ol' : 'ul', children: items }, next: i };
}

// A table's separator row: one or more cells, each of dashes with optional colons.
function mdTableSep(line) {
  const cells = mdRowCells(line);
  return cells.length > 0 && cells.every((c) => /^\s*:?-+:?\s*$/.test(c));
}

// A table row split at its pipes: the outer ones dropped, the cells between them literal.
function mdRowCells(line) {
  let s = line.trim();
  if (s.startsWith('|')) s = s.slice(1);
  if (s.endsWith('|')) s = s.slice(0, -1);
  return s.split('|');
}

function mdTableRow(line) {
  return mdRowCells(line).map((c) => ({ type: 'cell', children: mdInline(c.trim()) }));
}

// The inline content of one line: bold, emphasis, inline code, links and bare http(s) links.
// `depth` bounds the nesting the recursion follows, so a crafted body cannot walk the stack.
function mdInline(text, depth = 0) {
  if (depth > 24) return [String(text)];
  const out = [];
  let buf = '';
  let i = 0;
  const flush = () => { if (buf) { out.push(buf); buf = ''; } };
  while (i < text.length) {
    const ch = text[i];
    // inline code: a run of backticks closes with a run of the same length
    if (ch === '`') {
      let run = '`';
      while (text[i + run.length] === '`') run += '`';
      const close = text.indexOf(run, i + run.length);
      if (close !== -1) {
        flush();
        out.push({ type: 'code', text: text.slice(i + run.length, close) });
        i = close + run.length;
        continue;
      }
      buf += run; i += run.length; continue;
    }
    // bold
    if (ch === '*' && text[i + 1] === '*') {
      const close = text.indexOf('**', i + 2);
      if (close !== -1) {
        flush();
        out.push({ type: 'strong', children: mdInline(text.slice(i + 2, close), depth + 1) });
        i = close + 2;
        continue;
      }
      buf += '**'; i += 2; continue;
    }
    // emphasis: `*` opens anywhere a marker may; `_` not inside a word, so snake_case stays whole
    if ((ch === '*' || ch === '_') && !(text[i + 1] === undefined || /\s/.test(text[i + 1]))
      && (ch === '*' || i === 0 || !/\w/.test(text[i - 1]))) {
      const close = mdEmClose(text, i + 1, ch);
      if (close !== -1) {
        flush();
        out.push({ type: 'em', children: mdInline(text.slice(i + 1, close), depth + 1) });
        i = close + 1;
        continue;
      }
    }
    // a link `[text](url)`: http(s) only, everything else stays text, brackets included
    if (ch === '[') {
      const close = text.indexOf(']', i + 1);
      if (close !== -1 && text[close + 1] === '(') {
        const end = text.indexOf(')', close + 2);
        if (end !== -1) {
          const href = text.slice(close + 2, end);
          if (/^https?:\/\//i.test(href)) {
            flush();
            out.push({ type: 'link', href, children: mdInline(text.slice(i + 1, close), depth + 1) });
            i = end + 1;
            continue;
          }
          buf += text.slice(i, end + 1);
          i = end + 1;
          continue;
        }
      }
      buf += '['; i++; continue;
    }
    // a bare http(s) link
    if (ch === 'h' || ch === 'H') {
      MD_URL.lastIndex = i;
      const m = MD_URL.exec(text);
      if (m) {
        let u = m[0];
        let tail = '';
        while (u && /[.,;:!?]/.test(u[u.length - 1])) { tail = u[u.length - 1] + tail; u = u.slice(0, -1); }
        if (u) {
          flush();
          out.push({ type: 'link', href: u, children: [u] });
          buf = tail;
          i += m[0].length;
          continue;
        }
      }
    }
    buf += ch; i++;
  }
  flush();
  return out;
}

// The index of the next `ch` from `from` that may close emphasis: not right after a space, and —
// for `_` — not followed by a word character, so snake_case never pairs its underscores.
function mdEmClose(text, from, ch) {
  for (let j = text.indexOf(ch, from); j !== -1; j = text.indexOf(ch, j + 1)) {
    if (/\s/.test(text[j - 1])) continue;
    if (ch === '_' && /\w/.test(text[j + 1] || '')) continue;
    return j;
  }
  return -1;
}

// ---- feed filtering and day grouping ------------------------------------------------------------

// Whether a thread row carries anything new for the viewer. The feed summary is the source the
// page already trusts; a bare `unread`/`new_replies` on a row is accepted too, so a projected
// row still filters sensibly.
function threadIsUnread(t) {
  if (!t) return false;
  return ((t.summary && t.summary.new_replies) || 0) > 0 || t.unread === true || (t.new_replies || 0) > 0;
}

// The searchable text of a thread row: title, body, authors and channel, plus the opening and
// nested messages the row already carries. Every field is read defensively — a row may be a
// summary-only projection with none of them — and only ever as text.
function threadHaystack(t) {
  const parts = [];
  const push = (v) => { if (v !== null && v !== undefined) parts.push(String(v)); };
  if (!t) return '';
  push(t.title); push(t.body); push(t.author); push(t.channel); push(t.status);
  const fromMsg = (m) => { if (!m) return; push(m.author); push(m.body); };
  fromMsg((t.messages || [])[0]);
  const walk = (msgs) => { for (const m of msgs || []) { fromMsg(m); walk(m.replies); } };
  walk(t.messages);
  if (t.summary) for (const p of t.summary.participants || []) push(p);
  return parts.join('\n').toLowerCase();
}

// Which threads a feed shows for a search query and a status pill. `opts` is `{query, status}`
// (the positional `filterThreads(threads, query, status)` form is accepted too, as are the
// aliases `q`/`mode`/`filter` and a legacy boolean `showResolved`). Status is one of
// 'all' | 'open' | 'unread' | 'resolved'; anything else reads as 'all'. A row with no status
// counts as open (the same rule `visibleThreads` uses). The query matches, case-insensitively,
// against the title/body/author/channel text of the row. Pure: the input array is not mutated.
function filterThreads(threads, opts, statusArg) {
  const list = threads || [];
  let query = '';
  let status = 'all';
  if (typeof opts === 'string') {
    query = opts;
    if (typeof statusArg === 'string') status = statusArg;
  } else if (opts && typeof opts === 'object') {
    query = opts.query ?? opts.q ?? opts.search ?? '';
    status = opts.status ?? opts.mode ?? opts.filter ?? statusArg ?? 'all';
    if (opts.showResolved !== undefined && opts.status === undefined && opts.mode === undefined) {
      status = opts.showResolved ? 'all' : 'open';
    }
  } else if (typeof statusArg === 'string') {
    status = statusArg;
  }
  status = String(status || 'all').toLowerCase();
  if (status === 'show-resolved') status = 'all';
  if (!['all', 'open', 'unread', 'resolved'].includes(status)) status = 'all';
  const q = String(query || '').trim().toLowerCase();
  return list.filter((t) => {
    if (!t) return false;
    if (status === 'resolved' && t.status !== 'resolved') return false;
    if (status === 'open' && t.status === 'resolved') return false;
    if (status === 'unread' && !threadIsUnread(t)) return false;
    if (q && !threadHaystack(t).includes(q)) return false;
    return true;
  });
}

// A compact day heading for a timestamp: 'Today', 'Yesterday', or a formatted date such as
// 'Mon, Dec 14, 2026'. Calendar days are local, like the clock the reader sees. An empty or
// invalid time has no day: ''. `now` is injectable so the rule is testable deterministically.
function dayLabel(ms, now) {
  const at = ms instanceof Date ? ms.getTime() : Number(ms);
  if (!ms && ms !== 0) return '';
  if (!Number.isFinite(at)) return '';
  const ref = now === undefined || now === null ? Date.now() : (now instanceof Date ? now.getTime() : Number(now));
  if (!Number.isFinite(ref)) return '';
  const startOf = (v) => { const d = new Date(v); d.setHours(0, 0, 0, 0); return d.getTime(); };
  const day = startOf(at);
  const today = startOf(ref);
  if (day === today) return 'Today';
  if (day === today - 86400000) return 'Yesterday';
  return new Date(at).toLocaleDateString('en-US', { weekday: 'short', month: 'short', day: 'numeric', year: 'numeric' });
}

if (typeof module !== 'undefined') {
  module.exports = {
    agoWords, avatarHue, mentionParts, replySummary, newRepliesSum, zeroNewReplies, bumpReplies,
    voteClick, resolvedCount, visibleThreads, reactionSentence, markdown,
    filterThreads, dayLabel, threadIsUnread,
  };
}
