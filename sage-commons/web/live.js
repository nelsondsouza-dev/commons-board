// Real-time SSE updates (/api/commons/v1/events), live unread title badge, and a unified
// Slack-style Cmd+K / Ctrl+K command palette (0ms channel/person jump + sub-ms FTS5 search
// with inline `in:#channel` / `from:@handle` filters and CSP-safe <mark> highlighting).
'use strict';

const liveStream = (() => {
  let es = null;
  let flushTimer = 0;
  let titleObserver = null;
  let pending = { feed: false, panel: false, channels: false, inbox: false };
  const BASE_TITLE = 'Sage Commons';

  function syncTitle() {
    const badge = $('bell-count');
    const n = badge && !badge.hidden ? parseInt(badge.textContent || '0', 10) : 0;
    document.title = n > 0 ? `(${n}) ${BASE_TITLE}` : BASE_TITLE;
  }

  function watchTitle() {
    if (titleObserver) return;
    const badge = $('bell-count');
    if (!badge || typeof MutationObserver === 'undefined') return;
    titleObserver = new MutationObserver(syncTitle);
    titleObserver.observe(badge, { childList: true, characterData: true, attributes: true, subtree: true });
    syncTitle();
  }

  function setDot(status) {
    const dot = $('live-dot');
    if (!dot) return;
    dot.hidden = !state.who;
    dot.dataset.state = status;
    const label = status === 'live'
      ? 'Live updates connected'
      : status === 'reconnecting'
        ? 'Reconnecting live updates'
        : 'Live updates disconnected';
    dot.setAttribute('aria-label', label);
    dot.setAttribute('title', label);
  }

  async function flush() {
    flushTimer = 0;
    const work = pending;
    pending = { feed: false, panel: false, channels: false, inbox: false };
    if (!state.who) return;
    try {
      if (work.channels) await loadChannels();
      if (work.feed) {
        if (state.view === 'home') await home();
        else if (state.view) await channel(state.view);
      }
      if (work.panel && state.panel) await openPanel(state.panel, null);
      if (work.inbox && typeof bell !== 'undefined' && typeof bell.tick === 'function') {
        bell.tick();
      }
    } catch { /* transient refresh failure recovers on next event or navigation */ }
  }

  function schedule(ev) {
    if (ev.kind === 'channel' || ev.kind === 'resync') pending.channels = true;
    if (!ev.channel || state.view === 'home' || state.view === ev.channel) pending.feed = true;
    if (state.panel && (!ev.thread || ev.thread === state.panel)) pending.panel = true;
    pending.inbox = true;
    if (!flushTimer) flushTimer = setTimeout(flush, 120);
  }

  function onFrame(kind, raw) {
    let ev = { kind };
    try { ev = { kind, ...JSON.parse(raw || '{}') }; } catch { /* ignore malformed frame */ }
    schedule(ev);
  }

  function start() {
    stop();
    if (!state.who) return;
    watchTitle();
    if (typeof EventSource === 'undefined') return;
    setDot('reconnecting');
    es = new EventSource('/api/commons/v1/events', { withCredentials: true });
    es.addEventListener('ready', () => setDot('live'));
    es.onopen = () => setDot('live');
    es.onerror = () => setDot('reconnecting');
    for (const kind of ['message', 'thread', 'vote', 'channel', 'resync']) {
      es.addEventListener(kind, (m) => onFrame(kind, m.data));
    }
  }

  function stop() {
    if (flushTimer) { clearTimeout(flushTimer); flushTimer = 0; }
    if (es) { es.close(); es = null; }
    document.title = BASE_TITLE;
    setDot('off');
  }

  return { start, stop };
})();

const searchModal = (() => {
  let prevFocus = null;
  let debounceTimer = 0;
  let reqSeq = 0;
  let items = [];
  let active = -1;

  function modal() { return $('search-modal'); }
  function input() { return $('search-input'); }
  function list() { return $('search-results'); }
  function status() { return $('search-status'); }

  function isOpen() {
    const m = modal();
    return Boolean(m && !m.hidden);
  }

  // Parse inline Slack-style filters: `in:#channel` and `from:@handle`.
  function parseQuery(raw) {
    let channel = null;
    let author = null;
    const rest = [];
    for (const tok of raw.trim().split(/\s+/)) {
      if (!tok) continue;
      if (/^in:#?[a-z0-9][a-z0-9_-]*$/i.test(tok)) {
        channel = tok.slice(3).replace(/^#/, '').toLowerCase();
      } else if (/^from:@?[a-z0-9][a-z0-9_-]*$/i.test(tok)) {
        author = tok.slice(5).replace(/^@/, '').toLowerCase();
      } else {
        rest.push(tok);
      }
    }
    return { channel, author, query: rest.join(' ') };
  }

  // Render FTS5 `[term]` snippet markers as CSP-safe DOM <mark> nodes (zero innerHTML).
  function highlightSnippet(text) {
    const parts = String(text || '').split(/(\[[^\[\]]+\])/g);
    const out = [];
    for (const part of parts) {
      if (!part) continue;
      if (part.length > 2 && part.startsWith('[') && part.endsWith(']')) {
        out.push(el('mark', { class: 'search-mark' }, part.slice(1, -1)));
      } else {
        out.push(document.createTextNode(part));
      }
    }
    return out;
  }

  function localJumps(raw) {
    const needle = raw.trim().toLowerCase().replace(/^[#@]/, '');
    const out = [];
    for (const c of state.channels || []) {
      const hay = `${c.id} ${c.title || ''}`.toLowerCase();
      if (!needle || hay.includes(needle)) {
        out.push({
          kind: 'channel',
          hash: `#/c/${c.id}`,
          primary: `#${c.id}`,
          secondary: c.title || 'Channel',
        });
      }
      if (out.length >= 5) break;
    }
    let peopleCount = 0;
    for (const p of (state.people && state.people.values ? state.people.values() : [])) {
      const hay = `${p.handle} ${p.name || ''}`.toLowerCase();
      if (!needle || hay.includes(needle)) {
        out.push({
          kind: 'person',
          hash: `#/u/${p.handle}`,
          primary: `@${p.handle}`,
          secondary: p.name || p.kind || 'Identity',
        });
        peopleCount += 1;
      }
      if (peopleCount >= 4) break;
    }
    return out;
  }

  function open() {
    if (!state.who) return;
    const m = modal();
    const inp = input();
    if (!m || !inp) return;
    if (!isOpen()) prevFocus = document.activeElement;
    m.hidden = false;
    inp.focus();
    inp.select();
    renderAll(inp.value, []);
    if (inp.value.trim()) runQuery(inp.value);
  }

  function close() {
    const m = modal();
    if (!m || m.hidden) return;
    m.hidden = true;
    clearTimeout(debounceTimer);
    if (prevFocus && typeof prevFocus.focus === 'function') {
      try { prevFocus.focus(); } catch { /* ignore detached target */ }
    }
    prevFocus = null;
  }

  function activate(entry) {
    if (!entry) return;
    close();
    if (entry.hash) {
      location.hash = entry.hash;
      return;
    }
    const tid = String(entry.thread || '').replace(/^t-/, '');
    if (tid && entry.seq) location.hash = `#/t/${tid}/m/${entry.seq}`;
    else if (tid) location.hash = `#/t/${tid}`;
  }

  function paintSelection() {
    const nodes = list().querySelectorAll('.search-hit');
    nodes.forEach((node, idx) => {
      const selected = idx === active;
      node.classList.toggle('is-active', selected);
      node.setAttribute('aria-selected', String(selected));
      if (selected) node.scrollIntoView({ block: 'nearest' });
    });
  }

  function renderAll(raw, msgHits, statusMsg) {
    const jumps = localJumps(raw);
    const nodes = [];
    items = [];

    if (jumps.length) {
      nodes.push(el('div', { class: 'search-section' }, raw.trim() ? 'Jump to' : 'Channels & People'));
      for (const j of jumps) {
        const idx = items.length;
        items.push(j);
        const btn = el('button', {
          type: 'button',
          class: idx === 0 ? 'search-hit search-jump is-active' : 'search-hit search-jump',
          role: 'option',
          'aria-selected': String(idx === 0),
        },
        el('div', { class: 'search-hit-meta' },
          el('span', { class: 'search-hit-chan' }, j.primary),
          el('span', { class: 'search-hit-title' }, j.secondary)));
        btn.addEventListener('click', () => activate(j));
        btn.addEventListener('mouseenter', () => { active = idx; paintSelection(); });
        nodes.push(btn);
      }
    }

    if (msgHits.length) {
      nodes.push(el('div', { class: 'search-section' }, 'Messages'));
      for (const h of msgHits) {
        const idx = items.length;
        items.push(h);
        const btn = el('button', {
          type: 'button',
          class: idx === 0 ? 'search-hit is-active' : 'search-hit',
          role: 'option',
          'aria-selected': String(idx === 0),
        },
        el('div', { class: 'search-hit-meta' },
          el('span', { class: 'search-hit-chan' }, `#${h.channel}`),
          el('span', { class: 'search-hit-title' }, h.thread_title || h.thread),
          el('span', { class: 'search-hit-author' }, `@${h.author}`),
          el('span', { class: 'search-hit-time' }, ago(h.at))),
        el('div', { class: 'search-hit-snippet' }, ...highlightSnippet(h.snippet || h.body)));
        btn.addEventListener('click', () => activate(h));
        btn.addEventListener('mouseenter', () => { active = idx; paintSelection(); });
        nodes.push(btn);
      }
    }

    active = items.length ? 0 : -1;
    list().replaceChildren(...nodes);
    if (statusMsg !== undefined) {
      status().textContent = statusMsg;
    } else if (!raw.trim()) {
      status().textContent = 'Jump to #channel, @person, or search messages (supports in:#channel and from:@handle).';
    }
  }

  async function runQuery(raw) {
    const parsed = parseQuery(raw);
    const mySeq = ++reqSeq;
    if (!parsed.query) {
      renderAll(raw, []);
      return;
    }
    if (!state.ops.has('search')) {
      renderAll(raw, [], 'Full-text message search is not enabled for this identity.');
      return;
    }
    renderAll(raw, [], 'Searching messages...');
    try {
      const payload = { query: parsed.query, limit: 20 };
      if (parsed.channel) payload.channel = parsed.channel;
      if (parsed.author) payload.author = parsed.author;
      const res = await call('search', payload);
      if (mySeq !== reqSeq) return;
      const found = res.hits || [];
      const scope = [
        parsed.channel ? `in #${parsed.channel}` : null,
        parsed.author ? `from @${parsed.author}` : null,
      ].filter(Boolean).join(' ');
      const msg = found.length
        ? `${found.length} message${found.length === 1 ? '' : 's'} matching "${parsed.query}"${scope ? ` ${scope}` : ''}`
        : `No messages matching "${parsed.query}"${scope ? ` ${scope}` : ''}.`;
      renderAll(raw, found, msg);
    } catch (e) {
      if (mySeq !== reqSeq) return;
      const msg = e && e.refused ? e.refused.cause : (e && e.message) || 'Search failed';
      renderAll(raw, [], msg);
    }
  }

  function init() {
    const btn = $('search-btn');
    const m = modal();
    const inp = input();
    const closeBtn = $('search-close');
    if (btn) btn.addEventListener('click', open);
    if (closeBtn) closeBtn.addEventListener('click', close);
    if (m) {
      m.addEventListener('click', (ev) => { if (ev.target === m) close(); });
    }
    if (inp) {
      inp.addEventListener('input', () => {
        renderAll(inp.value, []);
        clearTimeout(debounceTimer);
        debounceTimer = setTimeout(() => runQuery(inp.value), 100);
      });
      inp.addEventListener('keydown', (ev) => {
        if (ev.key === 'ArrowDown' && items.length) {
          ev.preventDefault();
          active = (active + 1) % items.length;
          paintSelection();
        } else if (ev.key === 'ArrowUp' && items.length) {
          ev.preventDefault();
          active = (active - 1 + items.length) % items.length;
          paintSelection();
        } else if (ev.key === 'Enter' && active >= 0 && items[active]) {
          ev.preventDefault();
          activate(items[active]);
        } else if (ev.key === 'Escape') {
          ev.preventDefault();
          close();
        }
      });
    }
  }

  init();
  return { open, close, isOpen };
})();
