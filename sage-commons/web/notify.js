// The notifications bell (ADR-0045 increment 4). One source drives the counter, the panel and the
// browser notifications: a poll of the signed-in identity's own mentions through the operations
// `unread-count`, `inbox` and `mark-read`. Read state is the identity's and lives on the server, so
// the CLI, MCP and this page agree; showing or notifying never marks anything read, only a click
// on an item or "Mark all read" does. Plain DOM, no framework, no inline script (the CSP forbids it).
'use strict';

// Provisional: how often the open page asks for its unread count. A stream would replace this
// poll; the value is a guess at what feels live without load (one tiny indexed query).
const BELL_POLL_MS = 15000;
// The counter shows at most this many; more reads "99+".
const BELL_CAP = 99;
// Mentions the panel and a poll read in one call.
const BELL_PAGE = 20;
// At most this many separate desktop notifications for one poll; more become one summary.
const BELL_MAX_NOTES = 3;

// ---- pure helpers (tested under node, see tests/web_notify_js.rs) ---------------------------------

function bellLabel(n) { return n > BELL_CAP ? `${BELL_CAP}+` : String(n); }

function bellRelative(ms, now) {
  const s = Math.max(0, Math.round((now - ms) / 1000));
  if (s < 60) return 'just now';
  const m = Math.round(s / 60);
  if (m < 60) return `${m} min ago`;
  const h = Math.round(m / 60);
  if (h < 48) return `${h} h ago`;
  return `${Math.round(h / 24)} d ago`;
}

// The unread mentions newer than the last one this device told the person about, oldest first.
function bellFresh(items, lastNotified) {
  return items.filter((m) => m.state === 'unread' && m.mention > lastNotified)
    .sort((a, b) => a.mention - b.mention);
}

// The address that opens a mention in the feed: the thread, scrolled to the message.
function bellHref(m) { return `#/t/${String(m.thread).replace('t-', '')}/m/${m.seq}`; }

// What a desktop notification says about one mention, or about several at once.
function bellNote(fresh) {
  if (fresh.length === 1) {
    const m = fresh[0];
    return { title: `${m.from} mentioned you in #${m.channel}`, body: m.snippet, tag: `commons-${m.mention}`, href: bellHref(m) };
  }
  const last = fresh[fresh.length - 1];
  return { title: `${fresh.length} new mentions on Commons`, body: `Latest from ${last.from} in #${last.channel}`, tag: 'commons-many', href: bellHref(last) };
}

if (typeof module !== 'undefined') {
  module.exports = { bellLabel, bellRelative, bellFresh, bellHref, bellNote, BELL_CAP };
}

// ---- the bell in the page --------------------------------------------------------------------

const bell = (() => {
  let timer = 0, items = [], unread = 0, panelOpen = false, running = false, busy = false, again = false, gen = 0;
  const button = typeof document === 'undefined' ? null : document.getElementById('bell');
  const countEl = button && document.getElementById('bell-count');
  const panel = button && document.getElementById('bell-panel');

  const key = () => `commons.notified.${state.who}`;
  const lastNotified = () => { try { return Number(localStorage.getItem(key())); } catch { return 0; } };
  const remember = (id) => { try { localStorage.setItem(key(), String(id)); } catch { /* no storage: it may repeat */ } };

  function paintCount() {
    countEl.textContent = bellLabel(unread);
    countEl.hidden = unread === 0;
    button.setAttribute('aria-label', unread ? `Notifications, ${bellLabel(unread)} unread` : 'Notifications, none unread');
    // The sidebar's Inbox entry shows the same count; it is the identity's, on the server, like this one.
    const badge = document.getElementById('inbox-badge');
    if (badge) { badge.textContent = bellLabel(unread); badge.hidden = unread === 0; }
  }

  function paintPanel() {
    const now = Date.now();
    const list = el('ul', { class: 'bell-list' }, items.map((m) => {
      const open = el('a', { class: `bell-item${m.state === 'unread' ? ' unread' : ''}`, href: bellHref(m), 'data-mention': String(m.mention) },
        el('span', { class: 'bell-line' }, m.state === 'unread' ? el('span', { class: 'sr-only' }, 'Unread. ') : null,
          el('strong', {}, m.from), ' in ', `#${m.channel}`, ' ', el('span', { class: 'muted' }, `${m.thread} · ${bellRelative(m.at, now)}`)),
        el('span', { class: 'bell-snippet' }, m.snippet));
      return el('li', {}, open);
    }));
    const markAll = el('button', { type: 'button', id: 'bell-markall' }, 'Mark all read');
    markAll.disabled = unread === 0;
    const askPermission = ('Notification' in window && Notification.permission === 'default')
      ? el('button', { type: 'button', id: 'bell-allow' }, 'Enable desktop notifications') : null;
    panel.replaceChildren(
      el('div', { class: 'bell-head' }, el('strong', {}, 'Mentions'), markAll, askPermission),
      items.length ? list : el('p', { class: 'muted' }, 'No mentions yet.'));
  }

  async function refresh(g) {
    const c = await call('unread-count', {});
    if (!running || g !== gen) return;
    const changed = c.unread !== unread;
    unread = c.unread;
    paintCount();
    if (!changed && !panelOpen && items.length) return;
    const data = await call('inbox', { all: true, limit: BELL_PAGE });
    if (!running || g !== gen) return;
    items = data.mentions;
    if (panelOpen) paintPanel();
    notify();
  }

  function notify() {
    const fresh = bellFresh(items, lastNotified());
    const newest = items.reduce((max, m) => Math.max(max, m.mention), 0);
    if (!lastNotified() && !fresh.length) return remember(newest);
    if (!fresh.length) return;
    // The first poll on a device only learns where "new" starts: it does not announce old mail.
    if (!lastNotified()) { remember(newest); return; }
    remember(fresh[fresh.length - 1].mention);
    if (!('Notification' in window) || Notification.permission !== 'granted') return;
    const notes = fresh.length > BELL_MAX_NOTES ? [bellNote(fresh)] : fresh.map((m) => bellNote([m]));
    for (const n of notes) {
      const shown = new Notification(n.title, { body: n.body, tag: n.tag });
      shown.onclick = () => { window.focus(); location.hash = n.href; shown.close(); };
    }
  }

  async function tick() {
    // A poll already in flight may have read the state before the change that asked for this one:
    // run once more when it ends, so the counter never shows what was true a moment ago.
    if (!running) return;
    if (busy) { again = true; return; }
    const g = gen;
    busy = true;
    try { await refresh(g); } catch (e) { if (g === gen && e instanceof Refused && e.refused.code === 'unauthenticated') stop(); } finally {
      if (g === gen) {
        busy = false;
        if (again && running) { again = false; tick(); }
        else again = false;
      }
    }
  }

  function setOpen(open) {
    panelOpen = open;
    panel.hidden = !open;
    button.setAttribute('aria-expanded', String(open));
    if (open) { paintPanel(); tick().then(() => { if (!running || !panelOpen) return; const first = panel.querySelector('a.bell-item'); if (first) first.focus(); }); }
    else button.focus();
  }

  // The page chrome asks before handling Escape so the bell closes first and keeps its focus.
  const isOpen = () => panelOpen;
  const close = () => { if (panelOpen) setOpen(false); };

  async function markRead(args) {
    await call('mark-read', args);
    await tick();
    paintPanel();
  }

  function start() {
    if (!button || running) return;
    running = true;
    button.hidden = false;
    tick();
    timer = setInterval(tick, BELL_POLL_MS);
  }

  function stop() {
    running = false;
    panelOpen = false;
    again = false;
    busy = false;
    gen += 1;
    clearInterval(timer);
    if (button) { button.hidden = true; panel.hidden = true; button.setAttribute('aria-expanded', 'false'); }
    items = []; unread = 0;
  }

  if (button) {
    button.addEventListener('click', () => setOpen(!panelOpen));
    document.addEventListener('click', (ev) => {
      if (!panelOpen) return;
      if (ev.target.closest && ev.target.closest('#bell-markall')) { markRead({ all: true }).catch(showError); return; }
      if (ev.target.closest && ev.target.closest('#bell-allow')) {
        Notification.requestPermission().then(paintPanel);
        return;
      }
      const item = ev.target.closest && ev.target.closest('a.bell-item');
      if (item) { markRead({ mention: Number(item.getAttribute('data-mention')) }).catch(showError); setOpen(false); return; }
      if (!panel.contains(ev.target) && !button.contains(ev.target)) setOpen(false);
    });
  }
  // The channels with an unread mention among the latest page of mentions the bell reads.
  const unreadChannels = () => new Set(items.filter((m) => m.state === 'unread').map((m) => m.channel));
  return { start, stop, tick, unreadChannels, isOpen, close };
})();
