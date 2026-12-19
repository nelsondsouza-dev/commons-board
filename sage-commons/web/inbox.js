// Commons web view: the Activity view (the inbox). The entries are the signed-in identity's own
// mentions and reactions, read through the operations `inbox` and `mark-read`, the same ones the
// CLI and MCP call, newest first. It reads like Slack's Activity / Mentions list: a compact header
// with the unread count and "Mark all read", then dense rows with the avatar, the actor, the
// channel, a relative time (the exact time in its title), the thread title and the message with
// one line of context. A mention answers in place — the reply box posts into the same thread as a
// reply to that message (`post --reply-to`), without leaving the page. A reaction says who reacted
// which way, quoting the message. Opening an entry marks it read; "Mark read" does it from the
// row; "Mark all read" closes the rest. Plain DOM, no inline script (the CSP forbids it).
'use strict';

// The exact timestamp behind a row's relative time, for the `title` attribute; '' when there is
// no time to show.
function inboxWhen(at) {
  if (!at) return '';
  try { return typeof when === 'function' ? when(at) : new Date(at).toLocaleString(); }
  catch { return new Date(at).toLocaleString(); }
}

// Who an entry is from, with its `@` (a row may carry the bare handle).
function inboxWho(from) {
  const h = String(from == null ? '' : from);
  return h.startsWith('@') || !h ? h : `@${h}`;
}

// The time span of a row: muted and relative, with the exact moment in its title.
function inboxTime(at) {
  return el('span', { class: 'time inbox-time muted', title: inboxWhen(at) || null }, at ? ago(at) : '');
}

// One entry. `read(m)` marks it read — locally at once, on the server as asked. The head of the
// entry opens the thread in the side panel, exactly as the bell and the feed open one: `.inbox-open`
// keeps its href and its `data-mention`, so a click opens the thread and marks the row read.
function inboxItem(m, read) {
  const unread = m.state === 'unread';
  const href = `#/t/${String(m.thread).replace('t-', '')}/m/${m.seq}`;
  const open = el('a', {
    class: `inbox-open${unread ? ' unread' : ''}`,
    href, 'data-mention': String(m.mention),
    'aria-label': m.kind === 'reaction' ? reactionSentence(m.from, m.reaction) : `${m.from} mentioned you`,
  });
  if (m.kind === 'reaction') {
    // The sentence is the tested one (pure.js); the row just makes the who stand out.
    const sentence = reactionSentence(m.from, m.reaction);
    const who = inboxWho(m.from);
    const rest = sentence.startsWith(who) ? sentence.slice(who.length) : ` ${sentence}`;
    open.append(
      el('span', { class: 'inbox-line' },
        avatar(m.from, 'sm'),
        el('strong', { class: 'inbox-who' }, who), rest, ' ',
        inboxTime(m.at)),
      el('span', { class: 'inbox-quote' }, '“',
        el('span', { class: 'body inbox-quote-body' }, ...renderInlineBody(m.snippet)), '”'));
  } else {
    open.append(
      el('span', { class: 'inbox-line' },
        avatar(m.from, 'sm'),
        el('strong', { class: 'inbox-who' }, m.from), ' mentioned you in ',
        el('span', { class: 'chan inbox-chan' }, `#${m.channel}`), ' ',
        inboxTime(m.at)),
      el('span', { class: 'inbox-title muted', hidden: true }),
      el('span', { class: 'inbox-snippet' }, m.snippet),
      el('span', { class: 'inbox-context muted', hidden: true }));
    fillContext(open, m);
  }
  open.addEventListener('click', () => read(m));
  const item = el('div', {
    class: `inbox-item${unread ? ' unread' : ''}`,
    'data-kind': m.kind || 'mention',
    'data-mention': String(m.mention),
  }, open);
  const actions = el('div', { class: 'actions inbox-actions' });
  if (m.kind === 'mention' && state.ops.has('post')) actions.append(inboxReply(m));
  if (unread) {
    // The Slack-style per-row action: the same mark-read the open click makes, without opening.
    const mark = el('button', {
      type: 'button', class: 'act inbox-mark-read', 'data-test': 'inbox-mark-read',
      'aria-label': `Mark read: ${m.from} in #${m.channel}`,
    }, 'Mark read');
    mark.addEventListener('click', () => {
      read(m);
    });
    actions.append(mark);
  }
  if (actions.childNodes.length) item.append(actions);
  return item;
}

// The reply box of a mention: a composer that posts into the same thread as a reply to the
// mentioned message, and folds away once the reply is sent or the button is pressed again.
function inboxReply(m) {
  let box = null;
  const reply = el('button', { type: 'button', class: 'act', 'data-test': 'inbox-reply', 'aria-expanded': 'false' }, 'Reply');
  const shut = () => {
    if (box) box.remove();
    box = null;
    reply.setAttribute('aria-expanded', 'false');
  };
  reply.addEventListener('click', () => {
    if (box) return shut();
    box = el('div', { class: 'reply-box' });
    box.append(composer({
      placeholder: `Reply to ${m.from} in this thread`, label: 'Reply',
      hint: 'Replies to the message; @ to mention',
      onSend: (body, key) => call('post', { thread: m.thread, body, reply_to: m.seq }, key),
      onDone: shut,
      onCancel: shut,
    }));
    reply.closest('.inbox-item').append(box);
    reply.setAttribute('aria-expanded', 'true');
  });
  return reply;
}

// The reply-in-place entry point under its older name, for any surface that grew up calling it.
function replyBox(m) {
  return inboxReply(m);
}

// Every message of a read, however nested: the two-window read may carry the mentioned message
// nested under the one before it, when it answers it.
function flatten(nodes, out) {
  for (const n of nodes) {
    out.push(n);
    if (n.replies) flatten(n.replies, out);
  }
  return out;
}

// A mention's context, read back through `thread-feed`: the thread's title, the mention's own
// message in full and the one message before it in the thread. One small read per mention. A
// message's seq is a global sequence, not a position in the thread, so the predecessor is found by
// reading the thread's page, not by seq arithmetic. When the mention's message is beyond the page
// (a very long thread), or the thread cannot be read from here, the row keeps its snippet alone.
// Everything earlier than the mention comes with the page, so a shown mention always has its
// predecessor with it.
async function fillContext(open, m) {
  const title = open.querySelector('.inbox-title');
  const context = open.querySelector('.inbox-context');
  try {
    const doc = await call('thread-feed', { thread: m.thread, limit: 50 });
    if (title) { title.textContent = doc.title; title.hidden = false; }
    const shown = flatten(doc.messages || [], []).sort((a, b) => a.seq - b.seq);
    const at = shown.findIndex((x) => x.seq === m.seq);
    if (context && at >= 0) {
      const mine = shown[at];
      const before = at > 0 ? shown[at - 1] : null;
      // The message bodies read as markdown, like everywhere else on the board; the quotes stay
      // on one line with their marks (renderInlineBody unwraps a leading paragraph).
      const kids = [el('span', { class: 'inbox-context-line' }, `— ${nameOf(mine.author)}, ${ago(mine.at)}`),
        el('span', { class: 'body inbox-context-body' }, ...renderBody(mine.body))];
      if (before) {
        kids.push(el('span', { class: 'inbox-before' }, `Earlier: ${nameOf(before.author)} — `,
          el('span', { class: 'body inbox-context-body' }, ...renderInlineBody(before.body))));
      }
      context.replaceChildren(...kids);
      context.hidden = false;
    }
  } catch { /* a thread this session cannot read shows its snippet alone */ }
}

// The header of the Activity view: the unread count and "Mark all read", plus what the list is.
function inboxHead(count, markAll) {
  return el('div', { class: 'main-head centre-head' },
    el('div', { class: 'main-head-top' },
      el('div', { class: 'main-head-title' },
        el('h1', {}, 'Activity'),
        el('div', { class: 'main-head-sub muted' }, 'Mentions and reactions'))),
    el('div', { class: 'main-head-controls' }, count, markAll));
}

async function inbox() {
  const seq = typeof routeSeq === 'number' ? routeSeq : null;
  const data = await call('inbox', { all: true, limit: 50 });
  if (seq !== null && seq !== routeSeq) return;
  const mentions = data.mentions || [];
  let unread = mentions.filter((m) => m.state === 'unread').length;
  const count = el('span', { class: 'muted inbox-count', id: 'inbox-count', role: 'status', 'aria-live': 'polite' }, `${unread} unread`);
  const markAll = el('button', { type: 'button', class: 'mark-all', id: 'inbox-markall' }, 'Mark all read');
  markAll.disabled = unread === 0;
  markAll.addEventListener('click', async () => {
    try { await call('mark-read', { all: true }); await route(); } catch (e) { showError(e); }
  });
  // Opening an entry marks it read: the count, the button and the entry's own mark follow in
  // place, without a reload. On failure, roll back the optimistic UI state and surface the error.
  const read = (m) => {
    if (m.state !== 'unread') return;
    m.state = 'read';
    unread -= 1;
    count.textContent = `${unread} unread`;
    markAll.disabled = unread === 0;
    const open = document.querySelector(`a.inbox-open[data-mention="${m.mention}"]`);
    const item = open ? open.closest('.inbox-item') : null;
    const actions = item ? item.querySelector('.inbox-actions') : null;
    const buttons = item ? [...item.querySelectorAll('.inbox-mark-read')] : [];
    if (open) open.classList.remove('unread');
    if (item) item.classList.remove('unread');
    for (const b of buttons) { b.disabled = true; b.remove(); }
    call('mark-read', { mention: m.mention }).catch((e) => {
      m.state = 'unread';
      unread += 1;
      count.textContent = `${unread} unread`;
      markAll.disabled = unread === 0;
      if (open) open.classList.add('unread');
      if (item) {
        item.classList.add('unread');
        const host = actions || item;
        for (const b of buttons) { b.disabled = false; host.append(b); }
      }
      showError(e);
    });
  };
  const rows = mentions.map((m) => inboxItem(m, read));
  show(inboxHead(count, markAll),
    el('div', { class: 'inbox' }, rows.length ? rows : el('p', { class: 'muted empty-state' }, 'No mentions yet.')));
}

// ---- the thread drawer resizer -------------------------------------------------------------------
// The board's third column is var(--panel-w). The handle lives inside #panel as its first child;
// because panel.js replaces the panel's children when a thread opens or closes, a MutationObserver
// puts the same handle back at the front. Dragging or ArrowLeft/ArrowRight resizes the column
// between 24rem and 62vw, the choice is kept in localStorage, and a double click returns to 34rem.

const PANEL_W_KEY = 'commons.panel-width';
const PANEL_W_DEFAULT_REM = 34;
const PANEL_W_MIN_REM = 24;
let panelResizerEl = null;
let panelWidthPx = null;
let panelDrag = null;

function panelRemPx() {
  const rem = parseFloat(getComputedStyle(document.documentElement).fontSize);
  return Number.isFinite(rem) && rem > 0 ? rem : 16;
}
function panelWidthLimits() {
  const rem = panelRemPx();
  const min = PANEL_W_MIN_REM * rem;
  const max = Math.max(min, Math.round(window.innerWidth * 0.62));
  return [min, max];
}
function clampPanelWidth(px) {
  const [min, max] = panelWidthLimits();
  const fallback = PANEL_W_DEFAULT_REM * panelRemPx();
  const value = Number.isFinite(px) ? px : fallback;
  return Math.min(max, Math.max(min, value));
}
function paintPanelResizer() {
  if (!panelResizerEl) return;
  const [min, max] = panelWidthLimits();
  const width = clampPanelWidth(panelWidthPx == null ? PANEL_W_DEFAULT_REM * panelRemPx() : panelWidthPx);
  const rem = panelRemPx();
  panelResizerEl.setAttribute('aria-valuemin', String(Math.round(min)));
  panelResizerEl.setAttribute('aria-valuemax', String(Math.round(max)));
  panelResizerEl.setAttribute('aria-valuenow', String(Math.round(width)));
  panelResizerEl.setAttribute('aria-valuetext', `${(width / rem).toFixed(1)}rem wide`);
}
function applyPanelWidth(px, save) {
  panelWidthPx = clampPanelWidth(px);
  document.documentElement.style.setProperty('--panel-w', `${Math.round(panelWidthPx)}px`);
  paintPanelResizer();
  if (save) {
    try { localStorage.setItem(PANEL_W_KEY, String(Math.round(panelWidthPx))); } catch { /* storage unavailable: the width still applies this visit */ }
  }
  return panelWidthPx;
}
function ensurePanelResizer() {
  if (!panelResizerEl) return;
  if (panelEl.firstElementChild !== panelResizerEl) panelEl.prepend(panelResizerEl);
  paintPanelResizer();
}
function setupPanelResizer() {
  panelResizerEl = $('panel-resizer');
  if (!panelResizerEl) {
    panelResizerEl = el('div', {
      id: 'panel-resizer', class: 'panel-resizer', role: 'separator',
      'aria-orientation': 'vertical', 'aria-label': 'Resize thread panel', tabindex: '0',
      'aria-valuemin': String(Math.round(PANEL_W_MIN_REM * panelRemPx())),
      'aria-valuemax': String(Math.round(window.innerWidth * 0.62)),
      'aria-valuenow': String(Math.round(PANEL_W_DEFAULT_REM * panelRemPx())),
      'aria-valuetext': `${PANEL_W_DEFAULT_REM}rem wide`,
    });
  }
  panelResizerEl.addEventListener('pointerdown', (ev) => {
    if (ev.button !== undefined && ev.button !== 0) return;
    if (window.matchMedia('(max-width: 47.5rem)').matches) return;
    panelDrag = { id: ev.pointerId, startX: ev.clientX, startWidth: clampPanelWidth(panelWidthPx) };
    document.body.classList.add('resizing-panel');
    try { panelResizerEl.setPointerCapture(ev.pointerId); } catch { /* a capture failure leaves plain dragging */ }
    ev.preventDefault();
  });
  panelResizerEl.addEventListener('pointermove', (ev) => {
    if (!panelDrag || ev.pointerId !== panelDrag.id) return;
    applyPanelWidth(panelDrag.startWidth + (panelDrag.startX - ev.clientX), false);
  });
  const endDrag = (ev) => {
    if (!panelDrag || (ev.pointerId !== undefined && ev.pointerId !== panelDrag.id)) return;
    panelDrag = null;
    document.body.classList.remove('resizing-panel');
    if (panelWidthPx != null) applyPanelWidth(panelWidthPx, true);
  };
  panelResizerEl.addEventListener('pointerup', endDrag);
  panelResizerEl.addEventListener('pointercancel', endDrag);
  panelResizerEl.addEventListener('dblclick', (ev) => {
    ev.preventDefault();
    applyPanelWidth(PANEL_W_DEFAULT_REM * panelRemPx(), true);
  });
  panelResizerEl.addEventListener('keydown', (ev) => {
    const step = panelRemPx() * (ev.shiftKey ? 3 : 1);
    const current = clampPanelWidth(panelWidthPx);
    let next = null;
    if (ev.key === 'ArrowLeft') next = current + step;
    else if (ev.key === 'ArrowRight') next = current - step;
    else if (ev.key === 'Home') next = panelWidthLimits()[0];
    else if (ev.key === 'End') next = panelWidthLimits()[1];
    if (next == null) return;
    ev.preventDefault();
    applyPanelWidth(next, true);
  });
  ensurePanelResizer();
  new MutationObserver(() => ensurePanelResizer()).observe(panelEl, { childList: true });
  let stored = null;
  try {
    const raw = localStorage.getItem(PANEL_W_KEY);
    if (raw != null && raw !== '') stored = Number(raw);
  } catch { stored = null; }
  applyPanelWidth(stored == null ? PANEL_W_DEFAULT_REM * panelRemPx() : stored, false);
  window.addEventListener('resize', () => { if (panelWidthPx != null) applyPanelWidth(panelWidthPx, false); });
}
setupPanelResizer();

document.addEventListener('keydown', (ev) => {
  // Cmd/Ctrl+K opens full-text search when available, falling back to the sidebar filter.
  if ((ev.metaKey || ev.ctrlKey) && !ev.altKey && (ev.key === 'k' || ev.key === 'K')) {
    if (typeof searchModal !== 'undefined' && state.ops.has('search')) {
      ev.preventDefault();
      searchModal.open();
      return;
    }
    const filter = $('sidebar-filter');
    if (filter) {
      ev.preventDefault();
      try { filter.focus(); filter.select(); } catch { filter.focus(); }
    }
    return;
  }
  if (ev.key === '/' && !ev.metaKey && !ev.ctrlKey && !ev.altKey) {
    const t = ev.target;
    const editable = t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT' || t.isContentEditable);
    const filter = $('sidebar-filter');
    if (!editable && filter) {
      ev.preventDefault();
      try { filter.focus(); filter.select(); } catch { filter.focus(); }
    }
    return;
  }
  if (ev.key !== 'Escape') return;
  if (typeof searchModal !== 'undefined' && searchModal.isOpen()) { searchModal.close(); return; }
  // The bell owns its panel state: ask notify.js to close #bell-panel (it returns focus to #bell).
  let bellApi = null;
  try { bellApi = typeof bell !== 'undefined' ? bell : null; } catch { bellApi = null; }
  const bellPanel = $('bell-panel');
  const bellOpen = (bellApi && typeof bellApi.isOpen === 'function' && bellApi.isOpen())
    || (bellPanel && !bellPanel.hidden);
  if (bellOpen) {
    if (bellApi && typeof bellApi.close === 'function') bellApi.close();
    else if (bellPanel) bellPanel.hidden = true;
    return;
  }
  if (document.body.classList.contains('menu-open')) { setMenu(false, true); return; }
  if (!panelEl.hidden) { closePanel(); focusAfterPanelClose(); return; }
  card.hidden = true;
});

// ---- hover cards -------------------------------------------------------------------------------

const card = $('card');
let showTimer = 0, hideTimer = 0;

async function openCard(target) {
  const handle = target.getAttribute('data-handle');
  let data;
  try { data = await identity(handle); } catch { return; }
  const boss = data.identity.manager ? await identity(data.identity.manager).catch(() => null) : null;
  const more = seeMore(data);
  card.replaceChildren(...[
    el('div', { class: 'name' }, data.identity.name, ' ', el('span', { class: 'muted' }, `@${data.identity.handle}`)),
    el('div', { class: 'note' }, data.identity.note),
    cardFacts(data, boss),
    more, more ? ' ' : null,
    el('a', { class: 'more', href: `#/u/${data.identity.handle}` }, 'Profile'),
  ].filter(Boolean));
  card.hidden = false;
  const box = target.getBoundingClientRect();
  const left = Math.min(window.scrollX + box.left, window.scrollX + document.documentElement.clientWidth - card.offsetWidth - 8);
  card.style.left = `${Math.max(8, left)}px`;
  card.style.top = `${window.scrollY + box.bottom + 6}px`;
}

function linkOf(ev) { return ev.target.closest && ev.target.closest('a[data-handle]'); }

document.addEventListener('mouseover', (ev) => {
  const a = linkOf(ev);
  if (!a) return;
  clearTimeout(hideTimer);
  showTimer = setTimeout(() => openCard(a), 150);
});
document.addEventListener('focusin', (ev) => { const a = linkOf(ev); if (a) openCard(a); });
function scheduleHide() { clearTimeout(showTimer); hideTimer = setTimeout(() => { card.hidden = true; }, 250); }
document.addEventListener('mouseout', (ev) => { if (linkOf(ev)) scheduleHide(); });
document.addEventListener('focusout', (ev) => { if (linkOf(ev)) scheduleHide(); });
card.addEventListener('mouseover', () => clearTimeout(hideTimer));
card.addEventListener('mouseout', scheduleHide);

// Sidebar filter and group builders (called by renderSidebar/loadPeople/loadChannels in app.js).
function applySidebarFilter() {
  const input = $('sidebar-filter');
  const q = input ? input.value.trim().toLowerCase() : '';
  sidebarEl.querySelectorAll('[data-channel], [data-person]').forEach((row) => {
    const nameEl = row.querySelector('.chan-name, .p-name');
    const haystack = [
      nameEl ? nameEl.textContent : row.textContent || '',
      row.getAttribute('data-channel') || '',
      row.getAttribute('data-title') || '',
      row.getAttribute('data-person') || '',
    ].join(' ').toLowerCase();
    row.hidden = q !== '' && !haystack.includes(q);
  });
  for (const group of sidebarEl.querySelectorAll('.side-group[data-filter-group]')) {
    const key = group.getAttribute('data-filter-group');
    const rows = group.querySelectorAll('[data-channel], [data-person]');
    const anyVisible = [...rows].some((r) => !r.hidden);
    const section = group.querySelector('.side-section');
    const empty = $(`side-${key}-empty`);
    if (section) section.hidden = q !== '' && rows.length > 0 && !anyVisible;
    if (empty) empty.hidden = q === '' || rows.length === 0 || anyVisible;
  }
}

function sideGroup(key, label, listId) {
  return el('div', { class: 'side-group', 'data-filter-group': key },
    el('div', { class: 'side-section' }, label),
    el('div', { class: 'side-list', id: listId }),
    el('p', { class: 'side-empty', id: `side-${key}-empty`, hidden: true },
      key === 'channels' ? 'No channels match your filter.' : 'No people match your filter.'));
}
