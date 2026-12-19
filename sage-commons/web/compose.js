// Commons web view: composing, replying and editing your own post, in the shape of a Slack
// composer. Each is the operation of the same name the CLI and MCP call (`post --reply-to`,
// `start-thread`, `edit`), authorised as the signed-in identity; the page shows what the server
// answered. A double tap or a retry carries the same `Idempotency-Key`, so it posts once.
// A draft survives a reload in localStorage, keyed by channel or thread, and is cleared the moment
// the server takes it. Plain DOM, no inline markup, no inline script (the CSP allows none).
'use strict';

// The body ceiling is the server's (16 KiB); the box stops a little short of it in characters.
const COMPOSE_MAX = 16000;

// The box grows with its text, but never past this many rows; the scroll takes over beyond it.
const COMPOSE_MAX_ROWS = 12;

// ---- drafts: keyed by channel or thread, and never allowed to break the page --------------------

const DRAFT_PREFIX = 'commons.draft:';

function draftKey(kind, id) {
  if (id === null || id === undefined || id === '') return null;
  return `${DRAFT_PREFIX}${kind}:${id}`;
}

function draftLoad(key) {
  if (!key) return '';
  try { return localStorage.getItem(key) || ''; } catch { return ''; }
}

function draftSave(key, text) {
  if (!key) return;
  try {
    if (text) localStorage.setItem(key, text);
    else localStorage.removeItem(key);
  } catch { /* a private window or a full quota: the draft lives in the box alone */ }
}

function draftClear(key) {
  if (!key) return;
  try { localStorage.removeItem(key); } catch { /* nothing to clear */ }
}

// ---- the identities the mention menu offers -----------------------------------------------------

// The rows `app.js` gathered from `identity-list`, as `{handle, name, kind}` without the `@`. It
// reads `state.identities` when the page carries it and falls back to `state.people` (the map the
// sidebar fills), tolerating a map, an array of rows or an array of handles.
function identityRows() {
  const out = [];
  const seen = new Set();
  const add = (handle, name, kind) => {
    const h = String(handle == null ? '' : handle).replace(/^@+/, '').trim().toLowerCase();
    if (!h || seen.has(h)) return;
    seen.add(h);
    out.push({ handle: h, name: name ? String(name) : '', kind: kind || null });
  };
  const absorb = (item) => {
    if (item === null || item === undefined) return;
    if (typeof item === 'string') { add(item); return; }
    if (Array.isArray(item)) { if (typeof item[0] === 'string') add(item[0]); return; }
    add(item.handle || item.id, item.name, item.kind);
  };
  const src = state.identities;
  if (src instanceof Map) for (const row of src.values()) absorb(row);
  else if (Array.isArray(src)) for (const row of src) absorb(row);
  else if (src && typeof src === 'object') for (const row of Object.values(src)) absorb(row);
  if (!out.length && state.people instanceof Map) for (const row of state.people.values()) absorb(row);
  out.sort((a, b) => a.handle.localeCompare(b.handle));
  return out;
}

// A handle as the page's own mention chip, with a plain fallback for a page that has none.
function composeHandle(handle) {
  const h = String(handle == null ? '' : handle).replace(/^@+/, '');
  return typeof handleLink === 'function' ? handleLink(h) : el('span', { class: 'handle' }, `@${h}`);
}

function composeBadge(kind) {
  return typeof agentBadge === 'function' ? agentBadge(kind) : null;
}

function composeInline(text) {
  if (typeof renderInlineBody === 'function') return renderInlineBody(text);
  return [document.createTextNode(String(text == null ? '' : text))];
}

// The sentence a failed send reads: the server's cause and fix when it refused, and a plain
// retry line otherwise — the box keeps the text, and the same key, so pressing again posts once.
function composeFailure(e, label) {
  if (e && e.refused) return `Not sent (${e.refused.code}): ${e.refused.cause} Fix: ${e.refused.fix}`;
  const why = e && e.message ? e.message : 'the request failed';
  return `Not sent: ${why}. Check the connection and press ${label} again; it will not post twice.`;
}

// ---- the composer -------------------------------------------------------------------------------

// A compact composer with a growing textarea, quick formatting, an @mention menu over
// `state.identities`, Enter to send (Shift+Enter for a new line, Cmd/Ctrl+Enter too) and a status
// line that says sending, sent or what failed. `onSend(body, key, title)` calls the operation;
// `draftKey` names its localStorage entry; `preview`/`quoteAuthor` carry the replied-to message.
let composeUid = 0;

function composer(opts) {
  const placeholder = opts.placeholder || 'Write a reply…';
  const label = opts.label || 'Send';
  const draft = opts.draftKey || null;
  const uid = ++composeUid;
  let key = null, keyBody = null;

  const area = el('textarea', {
    class: 'compose-text', rows: String(opts.minRows || 2), maxlength: String(COMPOSE_MAX),
    placeholder, 'aria-label': placeholder, 'aria-autocomplete': 'list',
    'aria-expanded': 'false', 'aria-controls': `compose-menu-${uid}`,
  });
  area.value = opts.initial || draftLoad(draft);
  const title = opts.titleField
    ? el('input', { class: 'compose-title', type: 'text', maxlength: '180', placeholder: 'Title', 'aria-label': 'Title', required: true })
    : null;
  const status = el('span', { class: 'compose-status', role: 'status', 'aria-live': 'polite' });
  const send = el('button', { type: 'submit', class: 'compose-send' }, label);
  const cancel = opts.onCancel ? el('button', { type: 'button', class: 'compose-cancel' }, 'Cancel') : null;
  const menu = el('ul', { class: 'mention-menu', role: 'listbox', id: `compose-menu-${uid}`, hidden: true, 'aria-label': 'Mention an identity' });
  const field = el('div', { class: 'compose-field' }, area, menu);

  // ---- the mention menu ----
  let rows = [], active = 0, anchor = -1;

  const hideMenu = () => {
    rows = []; active = 0; anchor = -1;
    menu.hidden = true;
    menu.replaceChildren();
    area.setAttribute('aria-expanded', 'false');
    area.removeAttribute('aria-activedescendant');
  };

  const optionOf = (row, i) => {
    const oid = `compose-menu-${uid}-${i}`;
    const node = el('li', {
      class: `mention-option${i === active ? ' active' : ''}`, id: oid, role: 'option',
      'aria-selected': String(i === active),
    }, el('span', { class: 'mention-handle' }, `@${row.handle}`),
      row.name && row.name !== `@${row.handle}` ? el('span', { class: 'mention-name' }, row.name) : null,
      composeBadge(row.kind));
    node.addEventListener('mousedown', (ev) => { ev.preventDefault(); choose(i); });
    return node;
  };

  const paintMenu = (list) => {
    rows = list;
    active = 0;
    menu.replaceChildren(...list.map(optionOf));
    menu.hidden = false;
    area.setAttribute('aria-expanded', 'true');
    area.setAttribute('aria-activedescendant', `compose-menu-${uid}-0`);
  };

  const choose = (i) => {
    const row = rows[i];
    if (!row) { hideMenu(); return; }
    const value = area.value;
    const caret = area.selectionEnd;
    const start = anchor >= 0 ? anchor : caret;
    const insert = `@${row.handle} `;
    area.value = value.slice(0, start) + insert + value.slice(caret);
    const at = start + insert.length;
    hideMenu();
    area.focus();
    area.setSelectionRange(at, at);
    grow();
    queueSave();
  };

  // The `@` run before the caret, when there is one: where it starts and what follows the `@`.
  const mentionAt = () => {
    if (area.selectionStart !== area.selectionEnd) return null;
    const m = /(^|[\s([{])@([A-Za-z0-9_-]{0,20})$/.exec(area.value.slice(0, area.selectionStart));
    if (!m) return null;
    return { start: area.selectionStart - m[2].length - 1, prefix: m[2].toLowerCase() };
  };

  const reveal = () => {
    const at = mentionAt();
    if (!at) { if (!menu.hidden) hideMenu(); return; }
    const pool = identityRows();
    const list = pool.filter((r) => r.handle.startsWith(at.prefix)).slice(0, 8);
    if (!list.length) { if (!menu.hidden) hideMenu(); return; }
    anchor = at.start;
    paintMenu(list);
  };

  const move = (step) => {
    if (!rows.length) return;
    active = (active + step + rows.length) % rows.length;
    for (const [i, node] of [...menu.children].entries()) {
      node.classList.toggle('active', i === active);
      node.setAttribute('aria-selected', String(i === active));
    }
    const now = menu.children[active];
    if (now) {
      area.setAttribute('aria-activedescendant', now.id);
      try { now.scrollIntoView({ block: 'nearest' }); } catch { /* a detached menu has nothing to show */ }
    }
  };

  const menuKey = (ev) => {
    if (menu.hidden || !rows.length) return false;
    if (ev.key === 'ArrowDown') { ev.preventDefault(); move(1); return true; }
    if (ev.key === 'ArrowUp') { ev.preventDefault(); move(-1); return true; }
    if (ev.key === 'Enter' || ev.key === 'Tab') { ev.preventDefault(); choose(active); return true; }
    if (ev.key === 'Escape') { ev.preventDefault(); ev.stopPropagation(); hideMenu(); return true; }
    return false;
  };

  // ---- growing, drafts and formatting ----
  const grow = () => {
    area.rows = '1';
    let line = 20, pad = 0;
    if (typeof getComputedStyle === 'function') {
      const cs = getComputedStyle(area);
      line = parseFloat(cs.lineHeight) || 20;
      pad = (parseFloat(cs.paddingTop) || 0) + (parseFloat(cs.paddingBottom) || 0);
    }
    const need = Math.ceil(Math.max(0, area.scrollHeight - pad) / line) || 1;
    area.rows = String(Math.min(COMPOSE_MAX_ROWS, Math.max(opts.minRows || 2, need)));
  };

  // A draft is written as it is typed: a repaint of the centre must never lose a word from a box
  // it rebuilds, and a reload must find the words just typed.
  const queueSave = () => { draftSave(draft, area.value); };

  const wrap = (before, after, fallback) => {
    const start = area.selectionStart, end = area.selectionEnd;
    const value = area.value;
    const picked = value.slice(start, end) || fallback;
    area.value = value.slice(0, start) + before + picked + after + value.slice(end);
    const from = start + before.length;
    area.focus();
    area.setSelectionRange(from, from + picked.length);
    grow();
    queueSave();
    reveal();
  };

  const fence = () => {
    const start = area.selectionStart, end = area.selectionEnd;
    const value = area.value;
    const picked = value.slice(start, end);
    area.value = value.slice(0, start) + '```\n' + picked + '\n```' + value.slice(end);
    area.focus();
    const from = start + 4;
    area.setSelectionRange(from, from + picked.length);
    grow();
    queueSave();
    reveal();
  };

  const tool = (text, titleText, fn) => {
    const b = el('button', { type: 'button', class: 'compose-tool', title: titleText, 'aria-label': titleText }, text);
    // The press keeps the selection in the textarea; the click applies it.
    b.addEventListener('mousedown', (ev) => ev.preventDefault());
    b.addEventListener('click', fn);
    return b;
  };
  const tools = el('div', { class: 'compose-tools' },
    tool('Bold', 'Bold, wraps the selection in **', () => wrap('**', '**', 'bold text')),
    tool('Code', 'Inline code, wraps the selection in `', () => wrap('`', '`', 'code')),
    tool('Code block', 'Code block, fences the selection', fence));

  const quote = opts.preview && String(opts.preview).trim()
    ? el('div', { class: 'compose-quote' },
      el('div', { class: 'compose-quote-head' }, 'Replying to ', composeHandle(opts.quoteAuthor)),
      el('div', { class: 'body compose-quote-body' }, ...composeInline(opts.preview)))
    : null;

  const form = el('form', { class: 'compose' }, title, quote, field, tools,
    el('div', { class: 'compose-row' }, send, cancel, status,
      opts.hint ? el('span', { class: 'compose-hint' }, opts.hint) : null));

  area.addEventListener('input', () => { grow(); queueSave(); reveal(); });
  area.addEventListener('click', reveal);
  area.addEventListener('keydown', (ev) => {
    if (menuKey(ev)) return;
    if (ev.key === 'Escape' && opts.onCancel) {
      // An inline box folds away here; a docked composer lets the key bubble so the panel closes.
      ev.stopPropagation();
      opts.onCancel();
      return;
    }
    if (ev.key === 'Enter' && !ev.isComposing && (ev.metaKey || ev.ctrlKey)) {
      ev.preventDefault();
      form.requestSubmit();
      return;
    }
    if (ev.key === 'Enter' && !ev.shiftKey && !ev.isComposing) {
      ev.preventDefault();
      form.requestSubmit();
    }
  });
  if (cancel) cancel.addEventListener('click', opts.onCancel);
  form.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    if (send.disabled) return;
    hideMenu();
    const body = area.value.trim();
    const heading = title ? title.value.trim() : null;
    if (!body && !heading) {
      status.className = 'compose-status';
      status.textContent = title ? 'Write a title and a message first.' : 'Write something first.';
      area.focus();
      return;
    }
    // The same text keeps its key, so tapping again after a failure cannot post twice.
    const signature = `${heading || ''}\n${body}`;
    if (keyBody !== signature) { key = `c-${crypto.randomUUID()}`; keyBody = signature; }
    draftSave(draft, area.value);
    send.disabled = true; area.readOnly = true;
    status.className = 'compose-status sending'; status.textContent = 'Sending…';
    let out;
    try {
      out = await opts.onSend(body, key, heading);
    } catch (e) {
      status.className = 'compose-status failed';
      status.textContent = composeFailure(e, label);
      send.disabled = false; area.readOnly = false;
      return;
    }
    // The server took it: the draft goes at once, and the box empties for the next message.
    draftClear(draft);
    status.className = 'compose-status sent'; status.textContent = 'Sent';
    area.value = ''; if (title) title.value = '';
    key = null; keyBody = null;
    grow();
    send.disabled = false; area.readOnly = false;
    if (opts.onDone) {
      try { await opts.onDone(out, body); }
      catch (e) {
        status.className = 'compose-status failed';
        status.textContent = `Sent, but the view could not refresh: ${e && e.message ? e.message : 'reload to see it'}`;
      }
    }
  });

  grow();
  // The box may still be detached here: measure again once the caller has mounted it.
  setTimeout(() => { grow(); if (opts.autoFocus !== false) { try { area.focus(); } catch { /* a hidden box takes no focus */ } } }, 0);
  return form;
}

// Where the read-back of a write starts: the server's answer names the new message, and the event
// a resolve or reopen may have written rides just before it.
function freshAfter(out) {
  const seq = out && Number(out.seq);
  return Number.isFinite(seq) ? Math.max(0, seq - 2) : 0;
}

// The buttons under a message in the panel: Reply for any post, Edit for your own, each folded
// away again by pressing the same button a second time. The box a button opens lives below the
// message it answers, after its own row.
function replyControls(m, tid) {
  if (!state.ops.has('post')) return null;
  const node = () => document.querySelector(`article[data-thread="${tid}"] li.node[data-seq="${m.seq}"]`);
  const openBox = (cls, build) => {
    const li = node();
    if (!li) return null;
    const old = li.querySelector(`:scope > .${cls}`);
    if (old) { old.remove(); return null; }
    const box = build();
    if (!box) return null;
    const msg = li.querySelector(':scope > .msg');
    if (msg) msg.after(box);
    else li.append(box);
    return box;
  };
  const reply = el('button', { type: 'button', class: 'act', 'aria-expanded': 'false' }, 'Reply');
  reply.addEventListener('click', () => {
    const box = openBox('reply-box', () => replyBox(tid, m.seq, m.author, m.body));
    reply.setAttribute('aria-expanded', String(!!box));
  });
  const mine = m.author === state.who && state.ops.has('edit');
  const edit = mine ? el('button', { type: 'button', class: 'act', 'aria-expanded': 'false' }, 'Edit') : null;
  if (edit) {
    edit.addEventListener('click', () => {
      const box = openBox('edit-box', () => editBox(tid, m));
      edit.setAttribute('aria-expanded', String(!!box));
    });
  }
  return [reply, edit];
}

// ---- replying, editing and starting a thread ----------------------------------------------------

// The reply box of one message: the message quoted above the composer, the post made as a reply to
// it (`post --reply-to`), and the box folded away once the server takes it. The thread's draft is
// shared by every reply box of that thread, so a reload never loses words.
function replyBox(threadId, seq, authorHandle, preview, onSent) {
  const box = el('div', { class: 'reply-box' });
  const draft = draftKey('thread', threadId);
  box.append(composer({
    placeholder: `Reply to @${String(authorHandle == null ? '' : authorHandle).replace(/^@+/, '')}`,
    label: 'Reply',
    hint: 'Enter to send · Shift+Enter for a new line · @ to mention',
    preview, quoteAuthor: authorHandle,
    draftKey: draft,
    minRows: 2,
    onSend: (body, key) => call('post', { thread: threadId, body, reply_to: seq }, key),
    onDone: async (out) => {
      // The server's answer decides: read the stored message back — with the event a resolved
      // thread's reply may carry — and place under its parent what the panel does not show yet.
      try { await appendFresh(threadId, freshAfter(out)); }
      finally {
        // Slack brings your own reply into view; the drawer's own scroller does the moving.
        try {
          const li = document.querySelector(`article[data-thread="${threadId}"] li.node[data-seq="${out && out.seq}"]`);
          const scroll = panelEl.querySelector('.panel-scroll');
          if (li && scroll && typeof scrollPanelTo === 'function') scrollPanelTo(scroll, li);
        } catch { /* a closed drawer has nothing to scroll */ }
        box.remove();
        if (onSent) onSent(out);
      }
    },
    onCancel: () => { box.remove(); },
  }));
  return box;
}

// The edit box of your own message: the stored body, saved through `edit`, and the message repainted
// in place with the new body and an "edited" mark.
function editBox(threadId, m, onSaved) {
  let box = null;
  box = el('div', { class: 'edit-box' });
  box.append(composer({
    placeholder: 'Edit your post',
    label: 'Save',
    initial: m.body,
    hint: 'Enter to save · Shift+Enter for a new line',
    minRows: 3,
    onSend: (body, key) => call('edit', { thread: threadId, seq: m.seq, body }, key),
    onDone: async (out) => {
      const read = await call('thread-feed', { thread: threadId, after: m.seq - 1, limit: 1, history: true });
      const fresh = (read.messages || [])[0];
      const li = document.querySelector(`article[data-thread="${threadId}"] li.node[data-seq="${m.seq}"]`);
      if (fresh && li) {
        const bodyEl = li.querySelector(':scope > .msg .body');
        if (bodyEl) bodyEl.replaceChildren(...renderBody(fresh.body));
        const meta = li.querySelector(':scope > .msg .meta');
        if (meta) {
          meta.querySelectorAll('details.edited, .edited-note').forEach((n) => n.remove());
          const folded = meta.querySelector('.folded');
          const note = el('span', { class: 'edited-note muted', title: `edited ${when(fresh.edited_at)}` }, ' · edited');
          if (folded) folded.before(note);
          else meta.append(note);
        }
        m.body = fresh.body;
      }
      box.remove();
      if (onSaved) onSaved(out, fresh);
    },
    onCancel: () => { box.remove(); },
  }));
  return box;
}

// The composer at the bottom of a channel: a title and a body start a new thread, and the feed
// reloads onto it. The body is kept per channel until the server takes it.
function newThreadForm(channel) {
  if (!state.ops.has('start-thread')) return null;
  const draft = draftKey('channel', channel);
  return el('div', { class: 'new-thread' },
    el('div', { class: 'new-thread-head' },
      el('span', { class: 'compose-eyebrow' }, 'New thread'),
      el('span', { class: 'muted' }, `in #${channel}`)),
    composer({
      placeholder: 'Start a new thread…', label: 'Post', titleField: true,
      hint: 'Enter to send · Shift+Enter for a new line · @ to mention',
      draftKey: draft,
      minRows: 3,
      onSend: (body, key, heading) => call('start-thread', { channel: channel, title: heading, body }, key),
      onDone: async (out) => { await route(); if (out && out.thread) openPanel(out.thread); },
    }));
}

// The feed's name for it (feed.js calls `newThread`); the same form, under the documented name.
function newThread(channelId) {
  return newThreadForm(channelId);
}

