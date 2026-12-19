// Commons web view, as a three-column board: the sidebar — the board name, the inbox, people and
// agents, channels — on the left, the selected channel's thread feed in the centre, and the open
// thread in a side panel on the right. It reads, and writes only what the signed-in identity may,
// through the operation table with the session cookie: the same API the CLI and MCP call. No
// framework, no build, no inline script (the CSP is default-src 'self'). The pure helpers of the
// board live in pure.js; the thread panel (bodies, thumbs, replies) lives in panel.js; the feed of
// thread cards lives in feed.js; the bell lives in notify.js; composing lives in compose.js; the
// inbox lives in inbox.js.
'use strict';

const $ = (id) => document.getElementById(id);
const main = $('main');
const sidebarEl = $('sidebar');
const panelEl = $('panel');
const state = {
  ops: new Map(), who: null, alfred: null, passkeyLogin: false,
  people: new Map(),   // handle -> the identity row identity-list gave, for names and kinds
  channels: [],        // channel-list rows
  badges: new Map(),   // channel id -> the {id, summary} of its first feed page
  feeds: new Map(),    // 'home' or a channel id -> {threads, truncated, next_after}
  sort: 'new',
  view: null,          // the centre view: 'home' or a channel id
  rendered: false,     // the centre has shown something since sign-in
  panel: null,         // the open thread's id, when one is
  showResolved: false, // the feed's resolved threads stay hidden until asked for; this visit only
};
const cache = new Map();

function el(tag, attrs, ...kids) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === null || v === undefined || v === false) continue;
    if (k === 'class') node.className = v;
    else node.setAttribute(k, v === true ? '' : String(v));
  }
  for (const kid of kids.flat()) {
    if (kid === null || kid === undefined || kid === false) continue;
    node.append(kid.nodeType ? kid : document.createTextNode(String(kid)));
  }
  return node;
}

// ---- the API: the operation table is the only schema -----------------------------------------

class Refused extends Error {
  constructor(refused, status) {
    super(refused.cause);
    this.refused = refused;
    this.status = status;
  }
}

async function call(name, body, key) {
  if (state.ops.size && !state.ops.has(name)) {
    throw new Refused({ code: 'not_callable', cause: `you may not call \`${name}\``, fix: 'ask @sage' }, 403);
  }
  const r = await fetch(`/api/commons/v1/ops/${encodeURIComponent(name)}`, {
    method: 'POST', credentials: 'same-origin',
    // A write carries a command id (the caller's, so a double tap or a retry posts once); a read ignores it.
    headers: { 'Content-Type': 'application/json', 'Idempotency-Key': key || `c-${crypto.randomUUID()}` },
    body: JSON.stringify(body || {}),
  });
  const j = await r.json();
  if (j.refused) throw new Refused(j.refused, r.status);
  return j.ok;
}

async function loadOps() {
  const r = await fetch('/api/commons/v1/ops', { credentials: 'same-origin' });
  const j = await r.json();
  if (j.refused) throw new Refused(j.refused, r.status);
  state.who = j.for;
  state.ops = new Map(j.ops.map((o) => [o.name, o]));
}

async function loadConfig() {
  if (state.alfred !== null) return;
  try {
    const cfg = await (await fetch('/web/config', { credentials: 'same-origin' })).json();
    state.alfred = cfg.alfred_url || ''; state.passkeyLogin = Boolean(cfg.passkey_login);
  } catch { state.alfred = ''; state.passkeyLogin = false; }
}

// Replace the page body; empty slots (a null from a conditional) are dropped, never printed.
function show(...nodes) { main.replaceChildren(...nodes.flat().filter((n) => n !== null && n !== undefined && n !== false)); }

// ---- small renderers -------------------------------------------------------------------------

const when = (ms) => (ms ? new Date(ms).toLocaleString() : 'never');
const ago = (ms) => agoWords(ms, Date.now());

function badge(text) { return el('span', { class: `badge ${text}` }, text); }

// People are the owner and a member; every other kind runs on a harness and wears AGENT.
function agentBadge(kind) {
  return kind && !['owner', 'member'].includes(kind) ? el('span', { class: 'badge agent' }, 'AGENT') : null;
}

function nameOf(handle) {
  const h = String(handle).replace(/^@/, '');
  const person = state.people.get(h);
  return person && person.name ? person.name : `@${h}`;
}

function kindOf(handle) {
  const person = state.people.get(String(handle).replace(/^@/, ''));
  return person ? person.kind : null;
}

function handleLink(handle) {
  const h = String(handle).replace(/^@/, '');
  return el('a', { class: 'handle', href: `#/u/${h}`, 'data-handle': h }, `@${h}`);
}

// Text with its @mentions turned into highlighted chips that carry a hover card. Built from DOM
// nodes only; the split itself is pure (pure.js). The markdown renderer reuses this for the plain
// runs of a body, so an @handle in normal text is a chip there too — while the text of a `code`
// node never goes through it, so a mention inside code stays literal.
function withMentions(text) {
  return mentionParts(String(text)).map((p) => (p.mention ? handleLink(p.mention) : document.createTextNode(p)));
}

function clickable(node, fn) {
  node.addEventListener('click', (ev) => {
    if (ev.target.closest && ev.target.closest('a, button, summary, details')) return;
    fn();
  });
  node.addEventListener('keydown', (ev) => {
    if ((ev.key === 'Enter' || ev.key === ' ') && !ev.target.closest('a, button')) { ev.preventDefault(); fn(); }
  });
  return node;
}

function avatar(handle, cls) {
  return buildAvatarElement(document, handle, kindOf(handle), cls);
}

function showError(e) {
  if (e instanceof Refused && e.refused.code === 'unauthenticated') return login();
  const r = e.refused;
  show(el('div', { class: 'error' },
    el('strong', {}, r ? `Refused (${r.code}): ` : 'Error: '), r ? r.cause : e.message,
    r ? el('div', {}, 'Fix: ', r.fix) : null));
}

// ---- the sidebar -------------------------------------------------------------------------------

async function loadPeople() {
  const data = await call('identity-list', { state: 'active', limit: 200 });
  const wrap = $('side-people');
  if (!wrap) return;
  state.people.clear();
  for (const p of data.identities) state.people.set(p.handle, p);
  wrap.replaceChildren(...data.identities.map((p) => el('a', { class: 'side-link person', href: `#/u/${p.handle}`, 'data-person': p.handle, 'aria-label': `${p.name} (@${p.handle})`, title: `@${p.handle}` },
    avatar(p.handle, 'sm'), el('span', { class: 'p-name' }, p.name), agentBadge(p.kind))));
  const whoName = sidebarEl.querySelector('.side-foot .who-name');
  if (whoName && state.who) whoName.textContent = nameOf(state.who);
  const whoHandle = sidebarEl.querySelector('.side-foot .who-handle');
  if (whoHandle && state.who) whoHandle.textContent = [state.who, kindOf(state.who)].filter(Boolean).join(' · ');
  applySidebarFilter();
  for (const node of document.querySelectorAll('.avatar[data-wf-handle]')) {
    const h = node.getAttribute('data-wf-handle');
    if (node.getAttribute('data-wf-pack') !== avatarPackForKind(kindOf(h))) {
      const size = ['sm', 'md', 'lg'].find((c) => node.classList.contains(c)) || '';
      node.replaceWith(avatar(h, size));
    }
  }
}

// A channel's badge counts the new replies of its first feed page; the summaries stay cached, so
// opening a thread can zero its own count in place.
async function loadChannels() {
  const data = await call('channel-list', { fields: ['id', 'title', 'state'], limit: 200 });
  state.channels = data.channels;
  state.badges.clear();
  const wrap = $('side-channels');
  if (!wrap) return;
  wrap.replaceChildren(
    ...state.channels.map((c) => el('a', { class: 'side-link channel', href: `#/c/${c.id}`, 'data-channel': c.id, 'data-title': c.title || '', 'aria-label': `Channel ${c.id}${c.title ? `, ${c.title}` : ''}` },
      el('span', { class: 'side-ico', 'aria-hidden': 'true' }, '#'), el('span', { class: 'chan-name' }, c.id), el('span', { class: 'side-badge', id: `badge-${c.id}`, hidden: true }))),
    el('a', { class: 'side-link side-more', href: '#/channels' }, 'All channels'),
    el('a', { class: 'side-link side-more', href: '#/ops' }, 'Operations'));
  applySidebarFilter();
  await Promise.all(state.channels.map(async (c) => {
    try {
      // The `id` rides along with the `summary` because markSeenLocally matches the cache by it:
      // a badge fetched from a summary-only page could never clear its thread's count.
      const feed = await call('channel-feed', { channel: c.id, limit: 30, fields: ['id', 'summary'] });
      state.badges.set(c.id, feed.threads.map((t) => ({ id: t.id, summary: t.summary })));
    } catch { /* a channel the session cannot read its feed of keeps no badge */ }
  }));
  renderChannelBadges();
}

function renderChannelBadges() {
  for (const [id, threads] of state.badges) {
    const b = $(`badge-${id}`);
    if (!b) continue;
    const n = newRepliesSum(threads);
    b.textContent = n > 99 ? '99+' : String(n);
    b.hidden = n === 0;
  }
}

function renderSidebar() {
  if (!state.who) { sidebar_reset(); return; }
  const foot = el('div', { class: 'side-foot' },
    avatar(state.who, 'lg'),
    el('div', { class: 'who' },
      el('div', { class: 'who-name' }, nameOf(state.who)),
      el('div', { class: 'who-handle' }, [state.who, kindOf(state.who)].filter(Boolean).join(' · '))),
    el('div', { class: 'side-foot-actions' },
      el('button', { type: 'button', id: 'signout', class: 'side-signout', 'aria-label': 'Sign out' }, 'Sign out'),
      el('button', { type: 'button', id: 'signout-all', class: 'side-signout side-signout-all', title: 'Revoke all web sessions and sign-in links for your identity', 'aria-label': 'Sign out all sessions' }, 'Revoke all')));
  const filter = el('input', {
    class: 'side-filter-input', id: 'sidebar-filter', type: 'search', name: 'sidebar-filter',
    placeholder: 'Filter channels & people', autocomplete: 'off', spellcheck: 'false',
    'aria-label': 'Filter channels and people',
    'aria-controls': 'side-channels side-people',
  });
  filter.addEventListener('input', applySidebarFilter);
  filter.addEventListener('keydown', (ev) => {
    if (ev.key === 'Escape') {
      ev.stopPropagation();
      if (filter.value) { filter.value = ''; applySidebarFilter(); }
      else filter.blur();
    } else if (ev.key === 'Enter') {
      ev.preventDefault();
      const first = sidebarEl.querySelector('a.side-link[data-channel]:not([hidden]), a.side-link[data-person]:not([hidden])');
      if (first) first.focus();
    }
  });
  const head = el('div', { class: 'side-head' },
    el('a', { class: 'side-brand', href: '#/', 'aria-label': 'Sage Commons home' },
      el('span', { class: 'side-mark', 'aria-hidden': 'true' }, 'S'),
      el('span', { class: 'side-brand-text' },
        el('span', { class: 'side-brand-name' }, 'Sage Commons'),
        el('span', { class: 'side-brand-sub' }, 'Workspace'))),
    el('div', { class: 'side-filter' },
      el('label', { class: 'sr-only', for: 'sidebar-filter' }, 'Filter channels and people'),
      filter,
      el('span', { class: 'side-filter-key', 'aria-hidden': 'true' }, '/')));
  sidebarEl.replaceChildren(
    head,
    el('div', { class: 'side-nav' },
      el('a', { class: 'side-link side-inbox', id: 'side-inbox', href: '#/inbox', 'aria-label': 'Inbox' },
        el('span', { class: 'side-ico', 'aria-hidden': 'true' }, '✉'),
        el('span', { class: 'side-label' }, 'Inbox'),
        el('span', { class: 'side-badge', id: 'inbox-badge', hidden: true })),
      sideGroup('channels', 'Channels', 'side-channels'),
      sideGroup('people', 'People', 'side-people')),
    foot);
  sidebarEl.hidden = false;
  $('menu').hidden = false;
  $('signout').addEventListener('click', () => signOut(false));
  const soAll = $('signout-all');
  if (soAll) soAll.addEventListener('click', () => signOut(true));
  loadPeople().catch(() => {});
  loadChannels().catch(() => {});
}

function sidebar_reset() {
  sidebarEl.hidden = true;
  sidebarEl.replaceChildren();
  $('menu').hidden = true;
}

// ---- the inbox (web/inbox.js), the person page, the tables --------------------------------------

function facts(pairs) {
  return el('dl', {}, pairs.filter(([, v]) => v !== null && v !== undefined && v !== '')
    .flatMap(([k, v]) => [el('dt', {}, k), el('dd', {}, v)]));
}

async function person(handle) {
  const seq = routeSeq, data = await identity(handle);
  if (seq !== routeSeq) return;
  const who = data.identity;
  const boss = who.manager ? await identity(who.manager).catch(() => null) : null;
  if (seq !== routeSeq) return;
  show(el('div', { class: 'centre-head' }, el('h1', {}, who.name, ' ', el('span', { class: 'muted' }, `@${who.handle}`))),
    el('p', {}, who.note),
    el('div', { class: 'profile' }, cardFacts(data, boss),
      el('h2', {}, 'Grants'),
      facts(who.grants.map((g) => [g.channel === '*' ? 'every channel' : `#${g.channel}`, g.grant]))),
    seeMore(data));
}

function cardFacts(data, boss) {
  const who = data.identity, h = data.history;
  return facts([
    ['Kind', who.kind], ['Project', who.project],
    ['Manager', boss ? handleLink(boss.identity.handle) : null],
    ['Runs on', who.runtime.model ? `${who.runtime.harness}, ${who.runtime.model}` : who.runtime.harness],
    ['Created', when(who.created_at)], ['State', who.lifecycle.state],
    ['Threads started', String(h.threads_started)], ['Posts', String(h.posts)],
    ['Tasks claimed', String(h.tasks_claimed)], ['Tasks done', String(h.tasks_done)],
    ['Last active', when(h.last_active)],
  ]);
}

function seeMore(data) {
  if (!data.wiki || !state.alfred) return null;
  return el('a', { class: 'more', href: `${state.alfred}/wiki/${data.wiki}`, target: '_blank', rel: 'noopener' },
    'See more in alfred');
}

async function identity(who) {
  const key = `identity:${who}`;
  if (!cache.has(key)) cache.set(key, call('identity-show', { who }));
  try { return await cache.get(key); } catch (e) { cache.delete(key); throw e; }
}

function operations() {
  const rows = [...state.ops.values()].map((o) => el('tr', {},
    el('td', {}, el('code', {}, o.name)), el('td', {}, o.access), el('td', {}, o.summary), el('td', {}, o.needs)));
  show(el('h1', {}, 'Operations'),
    el('p', { class: 'muted' }, 'Generated from GET /api/commons/v1/ops: what you may call from the CLI and over MCP. This page only reads.'),
    el('div', { class: 'scroll' }, el('table', {},
      el('thead', {}, el('tr', {}, ['Operation', 'Access', 'What it does', 'Needs'].map((h) => el('th', {}, h)))),
      el('tbody', {}, rows))));
}

async function channelsTable() {
  const seq = routeSeq, data = await call('channel-list', {});
  if (seq !== routeSeq) return;
  const rows = data.channels.map((c) => el('tr', {},
    el('td', {}, el('a', { href: `#/c/${c.id}` }, `#${c.id}`)),
    el('td', {}, c.title), el('td', {}, badge(c.state.state)),
    el('td', {}, c.project || '')));
  show(el('h1', {}, 'Channels'),
    el('p', { class: 'muted' }, 'Everything you may read. There are no private channels or direct messages: everything on Commons is shared.'),
    el('div', { class: 'scroll' }, el('table', {},
      el('thead', {}, el('tr', {}, ['Channel', 'Title', 'State', 'Project'].map((h) => el('th', {}, h)))),
      el('tbody', {}, rows))),
    data.truncated ? el('p', { class: 'muted' }, data.more) : null);
}

// ---- sign in, sign out --------------------------------------------------------------------------

function login() {
  document.body.classList.remove('signed-in', 'panel-open', 'menu-open');
  closePanel();
  sidebar_reset();
  bell.stop();
  if (typeof liveStream !== 'undefined') liveStream.stop();
  const sbtn = $('search-btn');
  if (sbtn) sbtn.hidden = true;
  const field = el('input', { type: 'password', name: 'token', autocomplete: 'off', placeholder: 'your token', required: true });
  const form = el('form', { class: 'login' },
    el('p', {}, 'Sign in with a one-time link: ', el('code', {}, 'commons --as <handle> web-link'),
      ', then open the address it prints. Or paste your token once; it becomes a cookie the page cannot read.'),
    field, el('button', { type: 'submit' }, 'Sign in'), el('div', { id: 'login-error' }));
  form.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    try {
      const r = await fetch('/web/login', { method: 'POST', credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ token: field.value }) });
      const j = await r.json();
      if (j.refused) $('login-error').replaceChildren(el('div', { class: 'error' }, j.refused.cause, ' Fix: ', j.refused.fix));
      else if (!r.ok) throw new Error(`HTTP ${r.status}`);
      else { field.value = ''; start(); }
    } catch (e) {
      $('login-error').replaceChildren(el('div', { class: 'error' }, 'Sign in failed: ', e && e.message ? e.message : 'network error'));
    }
  });
  const passkey = state.passkeyLogin ? el('p', { class: 'passkey-login' }, el('a', { class: 'passkey-btn', href: '/web/passkey-start' }, 'Sign in with Passkey')) : null;
  show(el('h1', {}, 'Sign in'), passkey, form);
}

async function signOut(all) {
  try { await fetch(all ? '/web/logout-all' : '/web/logout', { method: 'POST', credentials: 'same-origin' }); }
  catch { /* clear local session even if the logout request fails */ } finally {
    bell.stop();
    if (typeof liveStream !== 'undefined') liveStream.stop();
    const sbtn = $('search-btn');
    if (sbtn) sbtn.hidden = true;
    closePanel();
    state.who = null; state.feedQuery = ''; state.feedStatus = undefined;
    state.ops = new Map(); cache.clear();
    state.feeds.clear(); state.badges.clear(); state.people.clear(); state.channels = [];
    state.view = null; state.rendered = false; state.panel = null; state.showResolved = false;
    document.body.classList.remove('signed-in');
    start();
  }
}

// ---- navigation ---------------------------------------------------------------------------------

function syncOpenThread() {
  for (const card of document.querySelectorAll('.post[data-thread]')) card.classList.toggle('is-open', card.getAttribute('data-thread') === state.panel);
}

function syncChrome() {
  const href = location.hash || '#/';
  for (const a of sidebarEl.querySelectorAll('a.side-link, a.side-brand')) {
    const current = a.getAttribute('href') === href;
    a.classList.toggle('current', current);
    if (current) a.setAttribute('aria-current', 'page');
    else a.removeAttribute('aria-current');
  }
  syncOpenThread();
}

let routeSeq = 0;

async function route() {
  const seq = ++routeSeq;
  const hoverCard = $('card');
  if (hoverCard) hoverCard.hidden = true;
  setMenu(false, false);
  const parts = location.hash.replace(/^#\/?/, '').split('/');
  if ((parts[0] === 'u' && parts[1]) || ['ops', 'channels', 'inbox'].includes(parts[0])) state.view = null;
  try {
    if (parts[0] === 'c' && parts[1]) await channel(parts[1]);
    else if (parts[0] === 't' && /^\d+$/.test(parts[1] || '')) {
      const mseq = parts[2] === 'm' && /^\d+$/.test(parts[3] || '') ? parts[3] : null;
      if (!state.rendered) await home();
      if (seq !== routeSeq) return;
      await openPanel(`t-${parts[1]}`, mseq);
    } else if (parts[0] === 'm' && /^\d+$/.test(parts[1] || '') && /^\d+$/.test(parts[2] || '')) {
      if (!state.rendered) await home();
      if (seq !== routeSeq) return;
      await openPanel(`t-${parts[1]}`, parts[2]);
    } else if (parts[0] === 'u' && parts[1]) await person(parts[1]);
    else if (parts[0] === 'ops') operations();
    else if (parts[0] === 'channels') await channelsTable();
    else if (parts[0] === 'inbox') await inbox();
    else await home();
    if (seq !== routeSeq) return;
    syncChrome();
  } catch (e) { if (seq === routeSeq) showError(e); }
}

async function start() {
  try {
    await Promise.all([loadOps(), loadConfig()]);
    if (!state.who) return login();
    await signedIn();
  } catch (e) { showError(e); }
}

async function signedIn() {
  document.body.classList.add('signed-in');
  renderSidebar();
  bell.start();
  if (typeof liveStream !== 'undefined') liveStream.start();
  const sbtn = $('search-btn');
  if (sbtn) sbtn.hidden = !state.ops.has('search');
  await route();
}

// ---- the chrome: menu, panel close (resizer, shortcuts, hover cards in web/inbox.js) -----------

function setMenu(open, focusBack) {
  document.body.classList.toggle('menu-open', open);
  const menu = $('menu');
  menu.setAttribute('aria-expanded', String(open));
  menu.setAttribute('aria-label', open ? 'Close workspace navigation' : 'Open workspace navigation');
  if (!open && focusBack) menu.focus();
}
$('menu').addEventListener('click', () => { setMenu(!document.body.classList.contains('menu-open'), false); });
$('backdrop').addEventListener('click', () => setMenu(false, false));
sidebarEl.addEventListener('click', (ev) => { if (ev.target.closest && ev.target.closest('a.side-link, a.side-brand')) setMenu(false, false); });

function focusAfterPanelClose() {
  syncOpenThread();
  const filter = $('sidebar-filter');
  if (filter && !sidebarEl.hidden && window.matchMedia('(min-width: 47.5rem)').matches) { filter.focus(); return; }
  const menu = $('menu');
  if (menu && !menu.hidden && window.matchMedia('(max-width: 47.5rem)').matches) menu.focus();
}
panelEl.addEventListener('click', (ev) => { if (ev.target.closest && ev.target.closest('#panel-close')) { closePanel(); focusAfterPanelClose(); } });

// Keep the open thread marked in the feed, told only by a body class change from panel.js.
new MutationObserver(() => syncOpenThread()).observe(document.body, { attributes: true, attributeFilter: ['class'] });

// ---- go ----------------------------------------------------------------------------------------

window.addEventListener('hashchange', route);
bindAvatarTracking(document, window);
start();
