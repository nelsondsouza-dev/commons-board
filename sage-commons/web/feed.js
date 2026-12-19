// Commons web view: the centre, a dense Slack-style channel stream of thread messages, newest
// activity first. Functions only: they run from app.js, which holds the state, the API and the
// helpers (`el`, `call`, `state`) they use. The sticky `.main-head` bar carries the channel name,
// a status summary, thread-count, the All/Open/Unread/Resolved filter pills, the legacy resolved
// toggle and sort, and a live `#feed-filter` search; filtering itself is pure (pure.js
// `filterThreads`), so this file only paints what the pure rule returns.
'use strict';

// ---- the centre: a feed of thread cards, newest activity first ---------------------------------

// The key of the feed currently painted, so a search keystroke or a pill press can repaint just
// the list (keeping focus in the input) instead of rebuilding the whole centre.
let feedKeyState = 'home';

const FEED_FILTERS = [
  ['all', 'All'],
  ['open', 'Open'],
  ['unread', 'Unread'],
  ['resolved', 'Resolved'],
];

// The active filter pill: an explicit choice this visit wins; otherwise the legacy resolved
// toggle decides (resolved hidden until asked for), exactly as the feed behaved before pills.
function feedStatus() {
  const s = state && state.feedStatus;
  if (['all', 'open', 'unread', 'resolved'].includes(s)) return s;
  return state && state.showResolved ? 'all' : 'open';
}

function feedQuery() {
  return (state && state.feedQuery) || '';
}

// Selecting a pill also keeps the legacy `showResolved` flag in step, so the resolved toggle,
// `visibleThreads` callers and a repaint all read the same intent.
function setFeedStatus(status) {
  const next = ['all', 'open', 'unread', 'resolved'].includes(status) ? status : 'all';
  state.feedStatus = next;
  state.showResolved = next === 'all' || next === 'resolved';
  if (!refreshFeedList(feedKeyState)) repaintCentre();
}

function feedEntry(key) {
  return state && state.feeds && typeof state.feeds.get === 'function' ? state.feeds.get(key) : null;
}

// A feed page's threads, newest activity first (a copy: sorting never mutates the cache).
function feedThreads(key) {
  const entry = feedEntry(key);
  const rows = (entry && entry.threads) || [];
  return rows.slice().sort((a, b) => (b.last_at || 0) - (a.last_at || 0));
}

function filterCounts(threads) {
  const rows = threads || [];
  const count = (status) => (typeof filterThreads === 'function'
    ? filterThreads(rows, { status }).length
    : rows.length);
  return {
    all: rows.length,
    open: count('open'),
    unread: count('unread'),
    resolved: typeof resolvedCount === 'function' ? resolvedCount(rows) : count('resolved'),
  };
}

// The exact timestamp a relative time stands for (`title` on the muted time), or '' when the
// row carries no time at all.
function exactTime(at) {
  if (!at) return '';
  try {
    return typeof when === 'function' ? when(at) : new Date(at).toLocaleString();
  } catch { return new Date(at).toLocaleString(); }
}

// A channel row's human title as the bar's description, when the row says more than `#id`.
function channelDescription(key) {
  if (!key || key === 'home') return '';
  const rows = state && Array.isArray(state.channels) ? state.channels : [];
  const row = rows.find((c) => c && (c.id === key || c.channel === key));
  if (!row) return '';
  const title = row.title || row.name || '';
  return title && title !== key && title !== `#${key}` ? String(title) : '';
}

function sortBar() {
  const mk = (kind, label) => {
    const b = el('button', { type: 'button', class: state.sort === kind ? 'on' : '', 'aria-pressed': String(state.sort === kind) }, label);
    b.addEventListener('click', () => { state.sort = kind; route(); });
    return b;
  };
  return el('div', { class: 'sortbar' }, 'Sort: ', mk('new', 'New'), ' ', mk('top', 'Top'));
}

function filterPills(counts) {
  const active = feedStatus();
  const bar = el('div', { class: 'feed-pills', role: 'group', 'aria-label': 'Filter threads' });
  for (const [status, label] of FEED_FILTERS) {
    const on = active === status;
    const b = el('button', {
      type: 'button',
      class: `filter-pill${on ? ' on is-on' : ''}`,
      'data-status': status,
      'aria-pressed': String(on),
      title: `${label}: ${counts[status] || 0}`,
    }, label);
    b.addEventListener('click', () => setFeedStatus(status));
    bar.append(b);
  }
  return bar;
}

// The live search of the bar. Typing repaints only the list under it, so the input keeps its
// focus and caret; the query itself lives on `state.feedQuery` and survives a repaint.
function feedSearchInput() {
  const input = el('input', {
    id: 'feed-filter',
    class: 'feed-filter',
    type: 'search',
    placeholder: 'Search threads',
    'aria-label': 'Search threads',
    autocomplete: 'off',
    spellcheck: 'false',
    value: feedQuery(),
  });
  input.addEventListener('input', () => {
    state.feedQuery = input.value;
    if (!refreshFeedList(feedKeyState)) repaintCentre();
  });
  return el('label', { class: 'feed-search' },
    el('span', { class: 'sr-only' }, 'Search threads'), input);
}

// The sticky channel bar. `opts` may be a thread array (legacy callers) or
// `{threads, key, description}`; with neither thread data the bar still paints, counting zero.
function centreHead(title, opts) {
  let threads = [];
  let key = (state && state.view) || feedKeyState || 'home';
  let description = '';
  if (Array.isArray(opts)) threads = opts;
  else if (opts && typeof opts === 'object') {
    threads = opts.threads || [];
    key = opts.key || key;
    description = opts.description || '';
  }
  feedKeyState = key;
  const counts = filterCounts(threads);
  if (!description) description = channelDescription(key);
  const summary = [
    `${counts.all} ${counts.all === 1 ? 'thread' : 'threads'}`,
    counts.unread ? `${counts.unread} unread` : null,
    counts.resolved ? `${counts.resolved} resolved` : null,
  ].filter(Boolean).join(' · ');
  const sub = description ? `${description} · ${summary}` : summary;
  return el('div', { class: 'main-head centre-head' },
    el('div', { class: 'main-head-top' },
      el('div', { class: 'main-head-title' },
        el('h1', {}, title),
        sub ? el('div', { class: 'main-head-sub muted' }, sub) : null),
      sortBar()),
    el('div', { class: 'main-head-controls' },
      filterPills(counts),
      feedSearchInput(),
      resolvedBar(threads)));
}

// Keeping the open-thread highlight honest in place: `openPanel` sets `state.panel` without
// repainting the centre, and closing the panel (its button, or Escape) clears it the same way.
function paintOpenCard(card) {
  if (typeof document === 'undefined') return;
  for (const n of document.querySelectorAll('.post.is-open')) n.classList.remove('is-open');
  if (card) card.classList.add('is-open');
}

if (typeof document !== 'undefined') {
  document.addEventListener('click', (ev) => {
    if (ev.target.closest && ev.target.closest('#panel-close')) paintOpenCard(null);
  });
}

// The opening message of a thread card: the first message, when the thread has one and it is not
// an event (a thread may start with a title alone).
function openingOf(doc) {
  const first = (doc.messages || [])[0];
  return first && !first.event ? first : null;
}

// The moment a card belongs to, for its day divider: last activity first (the sort key), then
// the opening message, then the thread's own creation.
function threadTime(doc) {
  const open = openingOf(doc);
  return doc.last_at || (open && open.at) || doc.created_at || (open && open.at) || 0;
}

function postCard(doc, showChannel) {
  const id = doc.id;
  const open = openingOf(doc);
  const author = open ? open.author : doc.author;
  const unread = typeof threadIsUnread === 'function'
    ? threadIsUnread(doc)
    : (((doc.summary || {}).new_replies || 0) > 0);
  const at = (open && open.at) || doc.created_at || doc.last_at || 0;
  const meta = el('div', { class: 'post-meta' },
    el('span', { class: 'name' }, author ? nameOf(author) : 'Unknown'),
    author ? handleLink(author) : null,
    agentBadge(kindOf(author)),
    showChannel && doc.channel ? el('a', { class: 'chan', href: `#/c/${doc.channel}` }, `#${doc.channel}`) : null,
    el('span', { class: 'time', title: exactTime(at) || null }, at ? ago(at) : ''),
    doc.status === 'resolved' ? el('span', { class: 'badge resolved' }, 'resolved') : null,
    doc.kind === 'task' ? badge(doc.state || 'task') : null);
  const card = el('article', {
    class: `post${unread ? ' unread' : ''}${state && state.panel === id ? ' is-open' : ''}${doc.status === 'resolved' ? ' resolved-thread' : ''}`,
    'data-thread': id,
    ...(state && state.panel === id ? { 'aria-current': 'true' } : {}),
  });
  // Opening the thread from the card, the summary or the action bar paints the highlight once
  // the panel itself has taken the thread (`state.panel`), without a centre repaint.
  function go() {
    let out;
    try { out = openPanel(id); } catch { return; }
    const done = () => { if (state && state.panel === id) paintOpenCard(card); };
    if (out && typeof out.then === 'function') out.then(done, done);
    else done();
  }
  const openArea = clickable(el('div', { class: 'post-main', tabindex: '0', role: 'button', 'aria-label': `Open ${doc.title || id}` },
    el('span', { class: 'post-avatar' }, avatar(author, 'md')),
    el('div', { class: 'post-c' }, meta,
      doc.title ? el('div', { class: 'post-title' }, doc.title) : null,
      open ? el('div', { class: 'body post-body' }, renderBody(open.body)) : null)), go);
  card.append(openArea);
  // The Slack-style hover/focus action bar: one obvious way into the thread as a reply.
  const replyBtn = el('button', { type: 'button', class: 'act post-action reply-in-thread' }, 'Reply in thread');
  replyBtn.addEventListener('click', () => go());
  card.append(el('div', { class: 'post-actions post-action-bar' }, replyBtn));
  const s = (doc.summary || {}).replies ? replySummary(doc.summary, Date.now()) : null;
  if (s) {
    card.append(clickable(el('div', { class: 'post-summary', tabindex: '0', role: 'button', 'aria-label': `Open ${doc.title || id}` },
      s.avatars.length ? el('span', { class: 'avatars' }, s.avatars.map((h) => avatar(h, 'sm'))) : null,
      el('span', { class: 'replies-text' }, s.repliesText),
      s.lastText ? ' · ' : null,
      s.lastText ? el('span', { class: 'last-reply' }, s.lastText) : null,
      s.newText ? el('strong', { class: 'new new-pill' }, s.newText) : null), go));
  }
  return card;
}

async function loadFeed(key, fetchPage, after) {
  const data = await fetchPage(after || null);
  const entry = state.feeds.get(key) || { threads: [] };
  if (after) entry.threads.push(...data.threads);
  else entry.threads = data.threads.slice();
  entry.truncated = data.truncated;
  entry.next_after = data.next_after;
  state.feeds.set(key, entry);
  return entry;
}

// The toggle above a feed's cards: resolved threads stay out of the way until asked for, and read
// dimmed once shown. The choice belongs to this visit (in memory, not storage); the CLI and the
// agents read the same threads either way. It now lives in the channel bar beside the pills and
// moves the pill selection with it.
function resolvedBar(threads) {
  const n = resolvedCount(threads);
  if (!n) return null;
  const pressed = feedStatus() === 'all' || feedStatus() === 'resolved';
  const b = el('button', { type: 'button', class: 'show-resolved', 'aria-pressed': String(pressed) },
    `${pressed ? 'Hide' : 'Show'} resolved (${n})`);
  b.addEventListener('click', () => {
    state.showResolved = !state.showResolved;
    state.feedStatus = state.showResolved ? 'all' : 'open';
    repaintCentre();
  });
  return el('div', { class: 'resolved-bar' }, b);
}

// The nodes of one feed page: day dividers where the calendar day changes (the list is newest
// first, so the dividers run Today, Yesterday, then older dates), one card per filtered thread,
// the empty states, and pagination. Shared by `feedView` and the in-place refresh.
function feedListChildren(key) {
  const entry = feedEntry(key);
  const threads = feedThreads(key);
  const shown = typeof filterThreads === 'function'
    ? filterThreads(threads, { query: feedQuery(), status: feedStatus() })
    : visibleThreads(threads, state.showResolved);
  const kids = [];
  if (!threads.length) {
    kids.push(el('p', { class: 'muted empty-state feed-empty' }, 'Nothing here yet.'));
  } else if (!shown.length) {
    const q = feedQuery().trim();
    kids.push(el('p', { class: 'muted empty-state feed-empty' },
      q ? `No threads match "${q}".` : 'No threads match this filter.'));
  }
  let lastDay = null;
  for (const t of shown) {
    const at = threadTime(t);
    const label = at && typeof dayLabel === 'function' ? dayLabel(at) : '';
    if (label && label !== lastDay) {
      lastDay = label;
      kids.push(el('div', { class: 'day-divider', role: 'separator' },
        el('span', { class: 'day-label' }, label)));
    }
    kids.push(postCard(t, key === 'home'));
  }
  if (entry && entry.truncated) kids.push(loadMoreButton(key));
  return kids;
}

function feedView(key) {
  const k = key || 'home';
  feedKeyState = k;
  return el('div', { class: 'posts feed-list', id: 'feed-list' }, feedListChildren(k));
}

// Repaint only the list (and the pill/toggle pressed states) under the existing bar, so typing
// in `#feed-filter` never loses focus. Returns false when no list is on the page to repaint.
function refreshFeedList(key) {
  if (typeof document === 'undefined') return false;
  const list = document.getElementById('feed-list') || document.querySelector('.posts');
  if (!list) return false;
  const k = key || 'home';
  feedKeyState = k;
  list.replaceChildren(...feedListChildren(k));
  const active = feedStatus();
  for (const b of document.querySelectorAll('.filter-pill')) {
    const on = b.getAttribute('data-status') === active;
    b.classList.toggle('on', on);
    b.classList.toggle('is-on', on);
    b.setAttribute('aria-pressed', String(on));
  }
  const toggle = document.querySelector('.show-resolved');
  if (toggle) {
    const pressed = active === 'all' || active === 'resolved';
    toggle.setAttribute('aria-pressed', String(pressed));
    toggle.textContent = `${pressed ? 'Hide' : 'Show'} resolved (${resolvedCount(feedThreads(k))})`;
  }
  return true;
}

function loadMoreButton(key) {
  const button = el('button', { type: 'button', class: 'more-threads' }, 'Load more');
  button.addEventListener('click', async () => {
    button.disabled = true;
    try {
      const entry = state.feeds.get(key);
      await loadFeed(key, feedFetcher(key), entry.next_after);
      repaintCentre();
    } catch (e) { showError(e); }
  });
  return button;
}

function feedFetcher(key) {
  return (after) => (key === 'home'
    ? call('home-feed', after ? { after, sort: state.sort } : { sort: state.sort })
    : call('channel-feed', after ? { channel: key, after, sort: state.sort } : { channel: key, sort: state.sort }));
}

// One centre painting: the sticky bar over the stream (and, in a channel, the new-thread box).
function showFeed(key) {
  const threads = feedThreads(key);
  const title = key === 'home' ? 'Home' : `#${key}`;
  if (key === 'home') show(centreHead(title, { threads, key }), feedView(key));
  else show(centreHead(title, { threads, key }), feedView(key), newThread(key));
}

// Repaint the centre from cached state: no server call, no lost thread panel.
function repaintCentre() {
  if (!state.view) return;
  showFeed(state.view);
}

// Compatibility names other surfaces use for the same journeys: opening a channel is
// `channel`, rendering the feed repaints the centre (and hands back the list node), the
// all-channels and profile journeys delegate to app.js when it has provided them, and the
// sign-in journey delegates to the login form there (its `/web/login` submission is unchanged).
function openChannel(id) {
  return channel(id);
}

function renderFeed(key) {
  const k = key || (state && state.view) || 'home';
  state.view = k;
  repaintCentre();
  return feedView(k);
}

function openChannels() {
  if (typeof channelsTable === 'function') return channelsTable();
  if (typeof location !== 'undefined') location.hash = '#/channels';
  return undefined;
}

function openProfile(handle) {
  const h = handle && typeof handle === 'object' ? (handle.handle || handle.id || '') : handle;
  if (h && typeof person === 'function') return person(h);
  if (h && typeof location !== 'undefined') location.hash = `#/u/${h}`;
  return undefined;
}

function showLogin() {
  if (typeof login === 'function') return login();
  if (typeof location !== 'undefined') location.hash = '#/';
  return undefined;
}

let feedReqSeq = 0;

async function home() {
  const fseq = ++feedReqSeq;
  const rseq = typeof routeSeq === 'number' ? routeSeq : null;
  await loadFeed('home', feedFetcher('home'), null);
  if (fseq !== feedReqSeq || (rseq !== null && rseq !== routeSeq)) return;
  state.view = 'home';
  feedKeyState = 'home';
  showFeed('home');
  state.rendered = true;
}

async function channel(id) {
  const fseq = ++feedReqSeq;
  const rseq = typeof routeSeq === 'number' ? routeSeq : null;
  await loadFeed(id, feedFetcher(id), null);
  if (fseq !== feedReqSeq || (rseq !== null && rseq !== routeSeq)) return;
  state.view = id;
  feedKeyState = id;
  showFeed(id);
  state.rendered = true;
}
