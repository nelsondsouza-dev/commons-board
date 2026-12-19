import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import vm from 'node:vm';

const WEB_DIR = path.dirname(fileURLToPath(import.meta.url));
const SCRIPTS = ['pure.js', 'avatar.js', 'panel.js', 'feed.js', 'app.js', 'notify.js', 'compose.js', 'inbox.js'];

function createHarness({ fetchHandler }) {
  const listeners = new Map();
  const elementsById = new Map();

  function makeClassList(node) {
    const set = new Set();
    const sync = () => { node._className = [...set].join(' '); };
    return {
      add(...cls) { for (const c of cls) if (c) set.add(c); sync(); },
      remove(...cls) { for (const c of cls) set.delete(c); sync(); },
      toggle(c, force) {
        const on = force === undefined ? !set.has(c) : Boolean(force);
        if (on) set.add(c); else set.delete(c);
        sync();
        return on;
      },
      contains(c) { return set.has(c); },
      _reset(str) {
        set.clear();
        for (const c of String(str || '').split(/\s+/).filter(Boolean)) set.add(c);
        node._className = [...set].join(' ');
      },
    };
  }

  function makeNode(tag, id = null) {
    const attrs = new Map();
    const nodeListeners = new Map();
    const node = {
      nodeType: 1,
      tagName: String(tag).toUpperCase(),
      childNodes: [],
      children: [],
      parentNode: null,
      parentElement: null,
      hidden: false,
      disabled: false,
      value: '',
      _textContent: '',
      _className: '',
      style: { setProperty() {} },
      classList: null,
      setAttribute(k, v) {
        const val = String(v);
        attrs.set(k, val);
        if (k === 'id') elementsById.set(val, node);
        if (k === 'class') node.classList._reset(val);
        if (k === 'hidden') node.hidden = true;
      },
      getAttribute(k) {
        if (k === 'class') return node._className || null;
        return attrs.has(k) ? attrs.get(k) : null;
      },
      removeAttribute(k) {
        attrs.delete(k);
        if (k === 'hidden') node.hidden = false;
      },
      append(...items) {
        for (const it of items) {
          if (!it) continue;
          const child = typeof it === 'string' ? makeText(it) : it;
          child.parentNode = node;
          child.parentElement = node;
          node.childNodes.push(child);
          if (child.nodeType === 1) node.children.push(child);
        }
      },
      appendChild(child) { node.append(child); return child; },
      prepend(...items) {
        for (let i = items.length - 1; i >= 0; i--) {
          const child = typeof items[i] === 'string' ? makeText(items[i]) : items[i];
          child.parentNode = node;
          child.parentElement = node;
          node.childNodes.unshift(child);
          if (child.nodeType === 1) node.children.unshift(child);
        }
      },
      replaceChildren(...items) {
        node.childNodes = [];
        node.children = [];
        node.append(...items);
      },
      remove() {
        const p = node.parentNode;
        if (!p) return;
        p.childNodes = p.childNodes.filter((c) => c !== node);
        p.children = p.children.filter((c) => c !== node);
        node.parentNode = null;
        node.parentElement = null;
      },
      after(...items) {
        const p = node.parentNode;
        if (!p) return;
        for (const it of items) p.append(it);
      },
      addEventListener(type, fn) {
        if (!nodeListeners.has(type)) nodeListeners.set(type, []);
        nodeListeners.get(type).push(fn);
      },
      removeEventListener(type, fn) {
        const list = nodeListeners.get(type);
        if (list) nodeListeners.set(type, list.filter((f) => f !== fn));
      },
      dispatchEvent(ev) {
        ev.target ??= node;
        ev.currentTarget = node;
        ev.preventDefault ??= () => {};
        ev.stopPropagation ??= () => {};
        for (const fn of nodeListeners.get(ev.type) || []) fn(ev);
      },
      click() { node.dispatchEvent({ type: 'click', target: node }); },
      focus() { doc.activeElement = node; },
      select() {},
      contains(other) {
        let cur = other;
        while (cur) { if (cur === node) return true; cur = cur.parentNode; }
        return false;
      },
      matches(sel) { return matchesSelector(node, sel); },
      closest(sel) {
        let cur = node;
        while (cur && cur.nodeType === 1) {
          if (matchesSelector(cur, sel)) return cur;
          cur = cur.parentNode;
        }
        return null;
      },
      querySelector(sel) { return node.querySelectorAll(sel)[0] || null; },
      querySelectorAll(sel) {
        const out = [];
        const parts = sel.split(',').map((s) => s.trim()).filter(Boolean);
        const walk = (cur) => {
          for (const ch of cur.children || []) {
            if (parts.some((p) => matchesSelector(ch, p))) out.push(ch);
            walk(ch);
          }
        };
        walk(node);
        return out;
      },
      get firstElementChild() { return node.children[0] || null; },
      get className() { return node._className; },
      set className(v) { node.classList._reset(v); },
      get textContent() {
        if (node.childNodes.length === 0) return node._textContent;
        return node.childNodes.map((c) => c.textContent).join('');
      },
      set textContent(v) { node.childNodes = []; node.children = []; node._textContent = String(v); },
      scrollTo() {},
      getBoundingClientRect() { return { top: 0, bottom: 10, left: 0, right: 10, width: 10, height: 10 }; },
    };
    node.classList = makeClassList(node);
    if (id) {
      attrs.set('id', id);
      elementsById.set(id, node);
    }
    return node;
  }

  function makeText(text) {
    return { nodeType: 3, textContent: String(text), parentNode: null, parentElement: null };
  }

  function matchesSelector(node, sel) {
    if (!node || node.nodeType !== 1) return false;
    const clean = sel.replace(/^:scope\s*>\s*/, '').trim();
    const tokens = clean.split(/\s+/);
    const tail = tokens[tokens.length - 1];
    if (!matchesSimple(node, tail)) return false;
    if (tokens.length === 1) return true;
    let anc = node.parentNode;
    for (let i = tokens.length - 2; i >= 0; i--) {
      while (anc && !matchesSimple(anc, tokens[i])) anc = anc.parentNode;
      if (!anc) return false;
      anc = anc.parentNode;
    }
    return true;
  }

  function matchesSimple(node, simple) {
    let rest = simple;
    const attrMatches = [];
    rest = rest.replace(/\[([^\]=]+)(?:="([^"]*)")?\]/g, (_, k, v) => {
      attrMatches.push([k, v]);
      return '';
    });
    const idMatch = rest.match(/#([A-Za-z0-9_-]+)/);
    if (idMatch) {
      if (node.getAttribute('id') !== idMatch[1]) return false;
      rest = rest.replace(/#[A-Za-z0-9_-]+/, '');
    }
    const classes = [...rest.matchAll(/\.([A-Za-z0-9_-]+)/g)].map((m) => m[1]);
    rest = rest.replace(/\.[A-Za-z0-9_-]+/g, '');
    if (rest && node.tagName.toLowerCase() !== rest.toLowerCase()) return false;
    for (const c of classes) if (!node.classList.contains(c)) return false;
    for (const [k, v] of attrMatches) {
      const got = node.getAttribute(k);
      if (v === undefined ? got === null : got !== v) return false;
    }
    return true;
  }

  const body = makeNode('body');
  const docElement = makeNode('html');
  const menu = makeNode('button', 'menu');
  const backdrop = makeNode('div', 'backdrop');
  const sidebar = makeNode('nav', 'sidebar');
  const main = makeNode('main', 'main');
  const panel = makeNode('aside', 'panel');
  panel.hidden = true;
  const bellBtn = makeNode('button', 'bell');
  bellBtn.hidden = true;
  const bellCount = makeNode('span', 'bell-count');
  bellCount.hidden = true;
  const bellPanel = makeNode('div', 'bell-panel');
  bellPanel.hidden = true;
  const card = makeNode('div', 'card');
  card.hidden = true;
  body.append(menu, backdrop, sidebar, main, panel, bellBtn, bellCount, bellPanel, card);
  docElement.append(body);

  const storage = new Map();
  const location = { hash: '#/' };
  const doc = {
    body,
    documentElement: docElement,
    activeElement: null,
    getElementById(id) { return elementsById.get(id) || null; },
    createElement(tag) { return makeNode(tag); },
    createElementNS(_ns, tag) { return makeNode(tag); },
    createTextNode(text) { return makeText(text); },
    querySelector(sel) { return body.querySelector(sel); },
    querySelectorAll(sel) { return body.querySelectorAll(sel); },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    removeEventListener(type, fn) {
      const list = listeners.get(type);
      if (list) listeners.set(type, list.filter((f) => f !== fn));
    },
    dispatchEvent(ev) {
      ev.target ??= body;
      ev.preventDefault ??= () => {};
      ev.stopPropagation ??= () => {};
      for (const fn of listeners.get(ev.type) || []) fn(ev);
    },
  };

  const timers = [];
  const win = {
    location,
    scrollX: 0,
    scrollY: 0,
    innerWidth: 1280,
    matchMedia: () => ({ matches: true }),
    addEventListener() {},
    removeEventListener() {},
    requestAnimationFrame(cb) { return setTimeout(cb, 0); },
    cancelAnimationFrame(id) { clearTimeout(id); },
    focus() {},
  };

  const context = vm.createContext({
    console,
    document: doc,
    window: win,
    location,
    navigator: {},
    localStorage: {
      getItem: (k) => (storage.has(k) ? storage.get(k) : null),
      setItem: (k, v) => storage.set(k, String(v)),
      removeItem: (k) => storage.delete(k),
    },
    getComputedStyle: () => ({ fontSize: '16px' }),
    MutationObserver: class { observe() {} disconnect() {} },
    crypto: { randomUUID: () => '00000000-0000-0000-0000-000000000000' },
    fetch: (url, opts) => fetchHandler(url, opts),
    setTimeout,
    clearTimeout,
    setInterval: (fn, ms) => { const id = { fn, ms }; timers.push(id); return id; },
    clearInterval: (id) => { const i = timers.indexOf(id); if (i >= 0) timers.splice(i, 1); },
    Date,
    Math,
    Number,
    String,
    Boolean,
    Array,
    Object,
    Map,
    Set,
    Error,
    Promise,
  });

  for (const name of SCRIPTS) {
    const code = fs.readFileSync(path.join(WEB_DIR, name), 'utf8');
    vm.runInContext(code, context, { filename: name });
  }

  return {
    ctx: context,
    doc,
    win,
    location,
    main,
    panel,
    bellBtn,
    bellCount,
    bellPanel,
    body,
    timers,
    flush: () => new Promise((r) => setTimeout(r, 0)),
    getState: () => vm.runInContext('state', context),
    eval: (expr) => vm.runInContext(expr, context),
  };
}

function deferred() {
  let resolve, reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

function jsonResp(obj, status = 200) {
  return { ok: status >= 200 && status < 300, status, json: async () => obj };
}

function baseOpsFetch(extra) {
  return async (url, opts) => {
    const custom = extra ? await extra(url, opts) : null;
    if (custom) return custom;
    if (url === '/api/commons/v1/ops') {
      return jsonResp({
        for: 'nelson',
        ops: [
          { name: 'home-feed', access: 'read', summary: '', needs: '' },
          { name: 'channel-feed', access: 'read', summary: '', needs: '' },
          { name: 'thread-feed', access: 'read', summary: '', needs: '' },
          { name: 'identity-list', access: 'read', summary: '', needs: '' },
          { name: 'identity-show', access: 'read', summary: '', needs: '' },
          { name: 'channel-list', access: 'read', summary: '', needs: '' },
          { name: 'inbox', access: 'read', summary: '', needs: '' },
          { name: 'unread-count', access: 'read', summary: '', needs: '' },
          { name: 'mark-read', access: 'write', summary: '', needs: '' },
          { name: 'post', access: 'write', summary: '', needs: '' },
        ],
      });
    }
    if (url === '/web/config') return jsonResp({ alfred_url: '' });
    if (url.endsWith('/identity-list')) return jsonResp({ ok: { identities: [{ handle: 'nelson', name: 'Nelson', kind: 'owner' }] } });
    if (url.endsWith('/channel-list')) return jsonResp({ ok: { channels: [{ id: 'alpha', title: 'Alpha', state: { state: 'open' } }, { id: 'beta', title: 'Beta', state: { state: 'open' } }] } });
    if (url.endsWith('/unread-count')) return jsonResp({ ok: { unread: 0 } });
    if (url.endsWith('/inbox')) return jsonResp({ ok: { mentions: [] } });
    return jsonResp({ ok: {} });
  };
}

const threadDoc = (id, channel, title) => ({
  id, channel, title, author: 'nelson', created_at: 1000, last_at: 2000, status: 'open',
  kind: 'note', max_depth: 4, votes: { score: 0, up: 0, down: 0, mine: 0 },
  messages: [{ seq: 1, author: 'nelson', body: `body for ${title}`, at: 1000, replies: [] }],
  next_after: null,
});

test('1. stale-fetch race on rapid channel/route switching discards stale DOM and errors', async () => {
  const slowFeed = deferred();
  const fastFeed = deferred();
  const h = createHarness({
    fetchHandler: baseOpsFetch((url, opts) => {
      if (url.endsWith('/home-feed')) return jsonResp({ ok: { threads: [], truncated: false, next_after: null } });
      if (url.endsWith('/channel-feed')) {
        const body = JSON.parse(opts.body);
        if (body.fields) return jsonResp({ ok: { threads: [] } });
        if (body.channel === 'alpha') return slowFeed.promise;
        if (body.channel === 'beta') return fastFeed.promise;
      }
    }),
  });
  await h.flush();
  h.eval('bell.stop()');

  h.location.hash = '#/c/alpha';
  const r1 = h.eval('route()');
  h.location.hash = '#/c/beta';
  const r2 = h.eval('route()');

  fastFeed.resolve(jsonResp({ ok: { threads: [threadDoc('t-2', 'beta', 'Fast thread')], truncated: false, next_after: null } }));
  await r2;
  assert.equal(h.getState().view, 'beta');
  assert.match(h.main.textContent, /#beta/);

  slowFeed.resolve(jsonResp({ ok: { threads: [threadDoc('t-1', 'alpha', 'Slow thread')], truncated: false, next_after: null } }));
  await r1;
  assert.equal(h.getState().view, 'beta');
  assert.match(h.main.textContent, /#beta/);
  assert.doesNotMatch(h.main.textContent, /Slow thread/);

  // Stale rejection must not overwrite #main with an error.
  const errFeed = deferred();
  h.ctx.fetch = baseOpsFetch((url, opts) => {
    if (url.endsWith('/channel-feed')) {
      const body = JSON.parse(opts.body);
      if (body.channel === 'alpha') return errFeed.promise;
      return jsonResp({ ok: { threads: [threadDoc('t-3', 'beta', 'Fresh beta')], truncated: false, next_after: null } });
    }
  });
  h.location.hash = '#/c/alpha';
  const r3 = h.eval('route()');
  h.location.hash = '#/c/beta';
  const r4 = h.eval('route()');
  await r4;
  errFeed.reject(new Error('alpha boom'));
  await r3;
  assert.doesNotMatch(h.main.textContent, /alpha boom/);
  assert.match(h.main.textContent, /Fresh beta/);
});

test('2. stale-fetch race on rapid openPanel and closePanel discards stale thread', async () => {
  const t1 = deferred();
  const t2 = deferred();
  const t3 = deferred();
  const h = createHarness({
    fetchHandler: baseOpsFetch((url, opts) => {
      if (url.endsWith('/home-feed')) return jsonResp({ ok: { threads: [], truncated: false, next_after: null } });
      if (url.endsWith('/channel-feed')) return jsonResp({ ok: { threads: [] } });
      if (url.endsWith('/thread-feed')) {
        const body = JSON.parse(opts.body);
        if (body.thread === 't-1') return t1.promise;
        if (body.thread === 't-2') return t2.promise;
        if (body.thread === 't-3') return t3.promise;
      }
    }),
  });
  await h.flush();
  h.eval('bell.stop()');

  const p1 = h.eval("openPanel('t-1')");
  const p2 = h.eval("openPanel('t-2')");
  t2.resolve(jsonResp({ ok: threadDoc('t-2', 'alpha', 'Second Thread') }));
  await p2;
  assert.equal(h.getState().panel, 't-2');
  assert.match(h.panel.textContent, /Second Thread/);

  t1.resolve(jsonResp({ ok: threadDoc('t-1', 'alpha', 'First Stale Thread') }));
  await p1;
  assert.equal(h.getState().panel, 't-2');
  assert.doesNotMatch(h.panel.textContent, /First Stale Thread/);

  const p3 = h.eval("openPanel('t-3')");
  h.eval('closePanel()');
  t3.reject(new Error('t-3 failed late'));
  await p3;
  assert.equal(h.getState().panel, null);
  assert.equal(h.panel.hidden, true);
  assert.equal(h.body.classList.contains('panel-open'), false);
  assert.doesNotMatch(h.main.textContent, /t-3 failed late/);
});

test('3. #/t/<id> and #/m/<id>/<seq> preserve state.view when feed is rendered; non-feed routes clear it', async () => {
  const h = createHarness({
    fetchHandler: baseOpsFetch((url, opts) => {
      if (url.endsWith('/home-feed')) return jsonResp({ ok: { threads: [], truncated: false, next_after: null } });
      if (url.endsWith('/channel-feed')) {
        const body = JSON.parse(opts.body);
        return jsonResp({ ok: { threads: body.fields ? [] : [threadDoc('t-7', 'alpha', 'Alpha Thread')], truncated: false, next_after: null } });
      }
      if (url.endsWith('/thread-feed')) return jsonResp({ ok: threadDoc('t-7', 'alpha', 'Alpha Thread') });
      if (url.endsWith('/identity-show')) return jsonResp({ ok: { identity: { handle: 'nelson', name: 'Nelson', kind: 'owner', note: '', grants: [], runtime: { harness: 'cli' }, created_at: 1, lifecycle: { state: 'active' } }, history: { threads_started: 0, posts: 0, tasks_claimed: 0, tasks_done: 0, last_active: 0 } } });
    }),
  });
  await h.flush();
  h.eval('bell.stop()');

  h.location.hash = '#/c/alpha';
  await h.eval('route()');
  assert.equal(h.getState().rendered, true);
  assert.equal(h.getState().view, 'alpha');

  h.location.hash = '#/t/7';
  await h.eval('route()');
  assert.equal(h.getState().view, 'alpha');
  assert.equal(h.getState().panel, 't-7');

  h.location.hash = '#/m/7/1';
  await h.eval('route()');
  assert.equal(h.getState().view, 'alpha');

  h.eval('repaintCentre()');
  assert.match(h.main.textContent, /#alpha/);

  for (const nonFeed of ['#/u/nelson', '#/ops', '#/channels', '#/inbox']) {
    h.location.hash = '#/c/alpha';
    await h.eval('route()');
    assert.equal(h.getState().view, 'alpha');
    h.location.hash = nonFeed;
    await h.eval('route()');
    assert.equal(h.getState().view, null, `${nonFeed} clears state.view`);
  }
});

test('4. single Escape coordinator closes bell first, then panel on second Escape', async () => {
  const h = createHarness({
    fetchHandler: baseOpsFetch((url) => {
      if (url.endsWith('/home-feed')) return jsonResp({ ok: { threads: [threadDoc('t-1', 'alpha', 'One')], truncated: false, next_after: null } });
      if (url.endsWith('/channel-feed')) return jsonResp({ ok: { threads: [] } });
      if (url.endsWith('/thread-feed')) return jsonResp({ ok: threadDoc('t-1', 'alpha', 'One') });
    }),
  });
  await h.flush();

  await h.eval("openPanel('t-1')");
  assert.equal(h.panel.hidden, false);
  assert.equal(h.getState().panel, 't-1');

  h.bellBtn.click();
  await h.flush();
  assert.equal(h.eval('bell.isOpen()'), true);
  assert.equal(h.bellPanel.hidden, false);

  h.doc.dispatchEvent({ type: 'keydown', key: 'Escape' });
  assert.equal(h.eval('bell.isOpen()'), false);
  assert.equal(h.bellPanel.hidden, true);
  assert.equal(h.panel.hidden, false, 'panel must stay open when bell closes');
  assert.equal(h.getState().panel, 't-1');
  const openCard = h.main.querySelector('.post[data-thread="t-1"]');
  assert.equal(openCard.classList.contains('is-open'), true, 'open card highlight stays on first Escape');

  h.doc.dispatchEvent({ type: 'keydown', key: 'Escape' });
  assert.equal(h.panel.hidden, true);
  assert.equal(h.getState().panel, null);
  assert.equal(openCard.classList.contains('is-open'), false);
  h.eval('bell.stop()');
});

test('5. failed mark-read rolls back inbox row state and surfaces bell mark-read error', async () => {
  let failMarkRead = true;
  const mentions = [{
    mention: 42, state: 'unread', kind: 'mention', from: '@sage', channel: 'alpha',
    thread: 't-42', seq: 3, snippet: 'look here', at: 1000,
  }];
  const h = createHarness({
    fetchHandler: baseOpsFetch((url) => {
      if (url.endsWith('/home-feed')) return jsonResp({ ok: { threads: [], truncated: false, next_after: null } });
      if (url.endsWith('/channel-feed')) return jsonResp({ ok: { threads: [] } });
      if (url.endsWith('/unread-count')) return jsonResp({ ok: { unread: 1 } });
      if (url.endsWith('/inbox')) return jsonResp({ ok: { mentions } });
      if (url.endsWith('/thread-feed')) return jsonResp({ ok: threadDoc('t-42', 'alpha', 'Thread 42') });
      if (url.endsWith('/mark-read') && failMarkRead) {
        return jsonResp({ refused: { code: 'bad_req', cause: 'write failed', fix: 'retry' } }, 500);
      }
    }),
  });
  await h.flush();

  h.location.hash = '#/inbox';
  await h.eval('route()');

  const countEl = h.doc.getElementById('inbox-count');
  const markAllBtn = h.doc.getElementById('inbox-markall');
  const openLink = h.main.querySelector('a.inbox-open[data-mention="42"]');
  const itemEl = h.main.querySelector('.inbox-item[data-mention="42"]');
  const markBtn = h.main.querySelector('.inbox-mark-read');
  assert.equal(countEl.textContent, '1 unread');
  assert.equal(markAllBtn.disabled, false);

  markBtn.click();
  // Optimistically marked read right away.
  assert.equal(mentions[0].state, 'read');
  assert.equal(countEl.textContent, '0 unread');
  assert.equal(markAllBtn.disabled, true);

  await h.flush();
  // Rolled back after mark-read rejection and surfaced error via showError.
  assert.equal(mentions[0].state, 'unread');
  assert.equal(countEl.textContent, '1 unread');
  assert.equal(markAllBtn.disabled, false);
  assert.equal(openLink.classList.contains('unread'), true);
  assert.equal(itemEl.classList.contains('unread'), true);
  const restoredBtn = itemEl.querySelector('.inbox-mark-read');
  assert.ok(restoredBtn, 'Mark read button restored');
  assert.equal(restoredBtn.disabled, false);
  assert.match(h.main.textContent, /write failed/);

  // Bell item click also surfaces mark-read errors via showError instead of swallowing.
  h.bellBtn.click();
  await h.flush();
  const bellItem = h.bellPanel.querySelector('a.bell-item');
  assert.ok(bellItem);
  bellItem.click();
  await h.flush();
  assert.match(h.main.textContent, /write failed/);
  h.eval('bell.stop()');
});

test('6. login/signOut handle rejections and bell.stop cancels in-flight poll', async () => {
  const unreadDef = deferred();
  let failLogout = true;
  let signedIn = true;
  const h = createHarness({
    fetchHandler: async (url, opts) => {
      if (url === '/api/commons/v1/ops') {
        return jsonResp({
          for: signedIn ? 'nelson' : null,
          ops: signedIn ? [
            { name: 'home-feed', access: 'read', summary: '', needs: '' },
            { name: 'unread-count', access: 'read', summary: '', needs: '' },
            { name: 'inbox', access: 'read', summary: '', needs: '' },
            { name: 'identity-list', access: 'read', summary: '', needs: '' },
            { name: 'channel-list', access: 'read', summary: '', needs: '' },
          ] : [],
        });
      }
      if (url === '/web/config') return jsonResp({ alfred_url: '' });
      if (url === '/web/logout' && failLogout) { signedIn = false; throw new Error('logout offline'); }
      if (url === '/web/login') throw new Error('login offline');
      if (url.endsWith('/home-feed')) return jsonResp({ ok: { threads: [], truncated: false, next_after: null } });
      if (url.endsWith('/identity-list')) return jsonResp({ ok: { identities: [] } });
      if (url.endsWith('/channel-list')) return jsonResp({ ok: { channels: [] } });
      if (url.endsWith('/unread-count')) return unreadDef.promise;
      if (url.endsWith('/inbox')) throw new Error('inbox should not be called after stop');
      return jsonResp({ ok: {} });
    },
  });
  await h.flush();

  // Open bell panel while unread-count poll is still in flight, then stop bell.
  h.bellBtn.click();
  assert.equal(h.eval('bell.isOpen()'), true);

  h.eval('state.feedQuery = "dirty"; state.feedStatus = "unread";');
  await h.eval('signOut()');
  await h.flush();

  assert.equal(h.eval('bell.isOpen()'), false);
  assert.equal(h.getState().who, null);
  assert.equal(h.getState().feedQuery, '');
  assert.equal(h.getState().feedStatus, undefined);
  assert.equal(h.bellBtn.hidden, true);
  assert.equal(h.bellPanel.hidden, true);

  // Now resolve the stale in-flight unread-count poll: must not update count or fetch inbox.
  unreadDef.resolve(jsonResp({ ok: { unread: 9 } }));
  await h.flush();
  assert.equal(h.bellCount.hidden, true);
  assert.equal(h.bellCount.textContent, '');

  // Login form submit network error displays in #login-error without unhandled rejection.
  const form = h.main.querySelector('form.login');
  assert.ok(form);
  const input = form.querySelector('input');
  input.value = 'tok';
  form.dispatchEvent({ type: 'submit', target: form });
  await h.flush();
  const loginErr = h.doc.getElementById('login-error');
  assert.match(loginErr.textContent, /login offline/);
});
