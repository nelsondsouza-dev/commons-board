// Commons web view: the thread panel and what is in it, laid out as a thread drawer: a sticky
// head naming the thread and its channel, the messages in the shape of a conversation, and the
// reply composer docked at the foot. Message bodies as Markdown (DOM nodes only), the thumbs, the
// replies, and the panel with its resolve and reopen control. Functions only: they run from
// app.js, which holds the state, the API and the helpers (`el`, `call`, `state`) they use.
'use strict';

// ---- markdown bodies ----------------------------------------------------------------------------

// The DOM for one markdown block (the tree pure.js's `markdown` parses): headings become h3..h5
// so they do not outshout the page, a code block keeps its mono `pre` under a small language
// label, a table sits in a container that scrolls sideways, and a link — http(s) only, the parser
// checked — opens in a new tab. Strings become text nodes, never markup.
function mdBlockDom(n) {
  switch (n.type) {
    case 'p': return el('p', {}, mdInlineDom(n.children));
    case 'heading': return el(`h${n.level}`, {}, mdInlineDom(n.children));
    case 'codeblock': return el('div', { class: 'md-code', 'data-lang': n.lang || null },
      el('pre', {}, el('code', {}, n.text)));
    case 'ul': case 'ol': return mdListDom(n);
    case 'blockquote': return el('blockquote', {}, n.children.map(mdBlockDom));
    case 'hr': return el('hr');
    case 'table': return el('div', { class: 'md-table' }, el('table', {},
      el('thead', {}, el('tr', {}, n.head.map((c) => el('th', {}, mdInlineDom(c.children))))),
      el('tbody', {}, n.rows.map((r) => el('tr', {}, r.map((c) => el('td', {}, mdInlineDom(c.children))))))));
    default: return el('p', {}, String((n && n.text) || ''));
  }
}

function mdListDom(n) {
  return el(n.type, {}, n.children.map((li) => el('li', {}, mdInlineDom(li.children))));
}

function mdInlineDom(kids, plain) {
  const out = [];
  for (const k of kids) {
    if (typeof k === 'string') { out.push(...(plain ? [document.createTextNode(k)] : withMentions(k))); continue; }
    if (k.type === 'ul' || k.type === 'ol') { out.push(mdListDom(k)); continue; }
    switch (k.type) {
      case 'strong': out.push(el('strong', {}, mdInlineDom(k.children, plain))); break;
      case 'em': out.push(el('em', {}, mdInlineDom(k.children, plain))); break;
      case 'code': out.push(el('code', {}, k.text)); break;
      case 'link': out.push(el('a', { href: k.href, target: '_blank', rel: 'noopener noreferrer' },
        mdInlineDom(k.children, true))); break;
      case 'br': out.push(el('br')); break;
      default: out.push(document.createTextNode(''));
    }
  }
  return out;
}

// A message body, rendered: the markdown blocks of the parsed body, as DOM nodes.
function renderBody(text) {
  return markdown(text == null ? '' : String(text)).children.map(mdBlockDom);
}

// A body for a small line of context (an inbox quote or the message it quotes): the same
// markdown, with a leading paragraph unwrapped so the quote marks stay on one line with it.
function renderInlineBody(text) {
  const kids = [];
  for (const b of markdown(text == null ? '' : String(text)).children) {
    if (b.type === 'p') kids.push(...mdInlineDom(b.children));
    else kids.push(mdBlockDom(b));
  }
  return kids;
}

// ---- votes: one vote each, as thumbs, changed or cleared by pressing again ----------------------

// The thumbs, as inline SVG paths (the Material icons): static data, so they are built through
// createElementNS — no markup strings, no inline script (the CSP allows none).
const ICON_PATHS = {
  up: 'M1 21h4V9H1v12zm22-11c0-1.1-.9-2-2-2h-6.31l.95-4.57.03-.32c0-.41-.17-.79-.44-1.06L14.17 1 7.59 7.59C7.22 7.95 7 8.45 7 9v10c0 1.1.9 2 2 2h9c.83 0 1.54-.5 1.84-1.22l3.02-7.05c.09-.23.14-.47.14-.73v-2z',
  down: 'M15 3H6c-.83 0-1.54.5-1.84 1.22l-3.02 7.05c-.09.23-.14.47-.14.73v2c0 1.1.9 2 2 2h6.31l-.95 4.57-.03.32c0 .41.17.79.44 1.06L9.83 23l6.59-6.59c.36-.36.58-.86.58-1.41V5c0-1.1-.9-2-2-2zm4 0v12h4V3h-4z',
};

function icon(name) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('aria-hidden', 'true');
  svg.setAttribute('focusable', 'false');
  const path = document.createElementNS('http://www.w3.org/2000/svg', 'path');
  path.setAttribute('d', ICON_PATHS[name]);
  path.setAttribute('fill', 'currentColor');
  svg.append(path);
  return svg;
}

// Each direction is its own button with its own count; the caller's choice shows pressed, pressing
// it clears the vote, pressing the other switches it. A message's control and the thread's own
// (seq 0) are the same. The counts come from the server's answer, so they hold without a reload;
// the state maths is pure (pure.js, voteClick).
function voteBox(thread, seq, votes) {
  const box = el('span', { class: 'votes' });
  const paint = (v) => {
    const mk = (dir) => {
      const pressed = v.mine === (dir === 'up' ? 1 : -1);
      const count = dir === 'up' ? v.up : v.down;
      const b = el('button', {
        type: 'button',
        class: `vote ${dir}${pressed ? ' mine' : ''}`,
        'aria-pressed': String(pressed),
        'aria-label': `Thumbs ${dir}, ${count}`,
        title: `Thumbs ${dir}`,
      }, icon(dir), el('span', { class: 'count' }, String(count)));
      b.addEventListener('click', async () => {
        if (b.disabled) return;
        const body = voteClick(v, dir).body;
        body.thread = thread;
        if (seq) body.seq = seq;
        b.disabled = true;
        try { paint((await call('vote', body)).votes); }
        catch (e) { b.disabled = false; showError(e); }
      });
      return b;
    };
    box.replaceChildren(mk('up'), mk('down'));
  };
  paint(votes || { score: 0, up: 0, down: 0, mine: 0 });
  return box;
}

function editedMark(m) {
  if (!m.edits) return null;
  const was = (m.history || []).map((h) => el('li', {}, h.body));
  return [' \u00b7 ', was.length
    ? el('details', { class: 'edited' }, el('summary', { title: `edited ${when(m.edited_at)}` }, 'edited'), el('ul', {}, was))
    : el('span', { class: 'muted', title: `edited ${when(m.edited_at)}` }, 'edited')];
}

// ---- motion: a smooth jump to a message, standing still when the reader asked for that ----------

function panelMotionBehavior() {
  try {
    return window.matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth';
  } catch { return 'auto'; }
}

function scrollPanelTo(scroll, target) {
  const behavior = panelMotionBehavior();
  if (scroll && target) {
    // Measure against the drawer's own scroll box, so the jump never moves the page around it.
    try {
      const box = scroll.getBoundingClientRect();
      const spot = target.getBoundingClientRect();
      const top = Math.max(0, scroll.scrollTop + (spot.top - box.top) - Math.max(0, (scroll.clientHeight - spot.height) / 2));
      if (typeof scroll.scrollTo === 'function') { scroll.scrollTo({ top, behavior }); return; }
      scroll.scrollTop = top;
      return;
    } catch { /* fall through to the newest message */ }
  }
  scrollPanelToBottom(scroll);
}

function scrollPanelToBottom(scroll) {
  if (!scroll) return;
  const behavior = panelMotionBehavior();
  if (typeof scroll.scrollTo === 'function') {
    try { scroll.scrollTo({ top: scroll.scrollHeight, behavior }); return; } catch { /* use the offset */ }
  }
  scroll.scrollTop = scroll.scrollHeight;
}

// ---- messages in the panel ---------------------------------------------------------------------

// One message and, below it, its replies. A reply deeper than `max` is placed beside its parent
// (the server cuts its tree by the same rule), so the panel never indents past what a phone shows.
// An event message (resolved, reopened, a task move) renders as a small grey line, not a message.
function addNode(list, m, level, max, tid) {
  const replies = el('ul', { class: 'replies' });
  let node;
  if (m.event) {
    node = el('li', { class: 'node event-node', 'data-seq': String(m.seq), 'data-level': String(level) },
      el('div', { class: 'event-line' },
        el('span', { class: 'time' }, ago(m.at)),
        el('span', { class: 'event-text' }, m.body)),
      replies);
  } else {
    const actions = el('div', { class: 'actions' }, replyControls(m, tid));
    node = el('li', { class: 'node', 'data-seq': String(m.seq), 'data-level': String(level) },
      el('div', { class: 'msg' },
        avatar(m.author, 'md'),
        el('div', { class: 'msg-c' },
          el('div', { class: 'meta' },
            el('span', { class: 'name' }, nameOf(m.author)),
            handleLink(m.author),
            agentBadge(kindOf(m.author)),
            el('span', { class: 'time' }, ago(m.at)),
            editedMark(m),
            el('span', { class: 'folded muted' })),
          el('div', { class: 'body' }, renderBody(m.body)),
          el('div', { class: 'row' }, voteBox(tid, m.seq, m.votes), actions))),
      replies);
    actions.append(collapseControl(node));
  }
  list.append(node);
  const into = level >= max ? list : replies;
  for (const r of m.replies || []) addNode(into, r, into === list ? level : level + 1, max, tid);
}

// The collapse action of one message: it hides the body and the replies under it, and says how many
// replies went with them. The hidden attribute carries the hiding (so it holds whatever stylesheet
// is loaded), and the button stays where it is, so the message can always be opened again.
function collapseControl(node) {
  const button = el('button', { type: 'button', class: 'act fold', 'aria-expanded': 'true', title: 'Collapse this message and its replies' }, 'Collapse');
  button.addEventListener('click', () => {
    const collapsed = node.getAttribute('data-collapsed') !== 'true';
    node.setAttribute('data-collapsed', String(collapsed));
    node.classList.toggle('is-collapsed', collapsed);
    const body = node.querySelector(':scope > .msg .body');
    if (body) body.hidden = collapsed;
    const replies = node.querySelector(':scope > .replies');
    if (replies) replies.hidden = collapsed;
    button.setAttribute('aria-expanded', String(!collapsed));
    button.textContent = collapsed ? 'Expand' : 'Collapse';
    button.title = collapsed ? 'Expand this message and its replies' : 'Collapse this message and its replies';
    const hidden = node.querySelectorAll('li.node').length;
    const folded = node.querySelector(':scope > .msg .folded');
    if (folded) folded.textContent = collapsed ? ` \u00b7 ${hidden} repl${hidden === 1 ? 'y' : 'ies'} hidden` : '';
  });
  return button;
}

// Where a message of a later batch goes: under the message it answers, found by its seq.
function attach(article, m, max) {
  const parent = m.reply_to ? article.querySelector(`li.node[data-seq="${m.reply_to}"]`) : null;
  const tree = article.querySelector(':scope > ul.tree');
  const tid = article.getAttribute('data-thread');
  if (!parent) return addNode(tree, m, 1, max, tid);
  const level = Number(parent.getAttribute('data-level'));
  if (level >= max) return addNode(parent.parentElement, m, level, max, tid);
  return addNode(parent.querySelector(':scope > ul.replies'), m, level + 1, max, tid);
}

function moreReplies(article, doc) {
  const old = article.querySelector(':scope > .more-replies');
  if (old) old.remove();
  if (doc.next_after === null || doc.next_after === undefined) return;
  const button = el('button', { class: 'more-replies', type: 'button' }, doc.more.split(';')[0]);
  button.addEventListener('click', async () => {
    button.disabled = true;
    try {
      const next = await call('thread-feed', { thread: doc.id, after: doc.next_after, mark_seen: true });
      for (const m of next.messages) attach(article, m, next.max_depth);
      moreReplies(article, next);
    } catch (e) { button.disabled = false; showError(e); }
  });
  article.append(button);
}

// The messages just written — a reply, and the event the server may have written before it —
// attached to the open panel, skipping what it already shows.
async function appendFresh(tid, after) {
  const read = await call('thread-feed', { thread: tid, after, mark_seen: true });
  const article = panelEl.querySelector(`article[data-thread="${tid}"]`);
  if (!article) return;
  for (const m of read.messages) {
    if (article.querySelector(`li.node[data-seq="${m.seq}"]`)) continue;
    attach(article, m, Number(article.getAttribute('data-max')));
  }
  moreReplies(article, read);
}

// (Folding is collapseControl's own business, above; no delegated handler is needed here.)

// ---- the thread side panel ---------------------------------------------------------------------

// The feed cards of one thread, found by their attribute rather than by building a selector out
// of an id a server could one day shape differently.
function cardsFor(id) {
  return [...document.querySelectorAll('.post[data-thread]')]
    .filter((c) => c.getAttribute('data-thread') === String(id));
}

// The open thread's card reads as open (`is-open`) for as long as the drawer shows it, and no
// longer; a repaint of the centre rebuilds the cards, so this runs again after one.
function syncFeedOpen() {
  for (const card of document.querySelectorAll('.post.is-open')) card.classList.remove('is-open');
  if (!state.panel) return;
  for (const card of cardsFor(state.panel)) card.classList.add('is-open');
}

let panelSeq = 0;
async function openPanel(id, seq) {
  const req = ++panelSeq;
  let doc;
  try { doc = await call('thread-feed', { thread: id, mark_seen: true }); }
  catch (e) { if (req === panelSeq) showError(e); return; }
  if (req !== panelSeq) return;
  state.panel = id;
  document.body.classList.add('panel-open'); panelEl.hidden = false;
  renderPanel(doc, seq);
  syncFeedOpen();
  markSeenLocally(id);
  syncFeedOpen();
}

// Opening the panel recorded how far the viewer read; the feed's new-reply count for the thread
// goes to zero here, in place — the card, its summary and the channel's badge, without a reload.
function markSeenLocally(id) {
  for (const entry of state.feeds.values()) zeroNewReplies(entry.threads, id);
  for (const threads of state.badges.values()) zeroNewReplies(threads, id);
  for (const card of cardsFor(id)) {
    card.classList.remove('unread');
    const fresh = card.querySelector('.post-summary .new');
    if (fresh) fresh.remove();
  }
  renderChannelBadges();
}

// Who took part in a thread: the opener, everyone the summary named, and every author in the tree
// already read — one handle once each, counted for the head's participant line.
function threadParticipants(doc) {
  const seen = new Set();
  const add = (h) => {
    const clean = String(h == null ? '' : h).replace(/^@+/, '').trim();
    if (clean) seen.add(clean);
  };
  if (doc) {
    add(doc.author);
    const named = Array.isArray(doc.participants) ? doc.participants
      : (doc.summary && Array.isArray(doc.summary.participants) ? doc.summary.participants : []);
    for (const h of named) add(h);
    const walk = (nodes) => {
      for (const m of nodes || []) {
        add(m.author);
        walk(m.replies);
      }
    };
    walk(doc.messages);
  }
  return seen;
}

// The panel's meta line, built on its own so a resolve or reopen can rebuild just it: the channel
// link, the opener, how many took part, when it started and the thread's own state and votes.
function panelMeta(doc) {
  const who = threadParticipants(doc).size;
  return el('div', { class: 'panel-meta' },
    el('a', { class: 'chan', href: `#/c/${doc.channel}` }, `#${doc.channel}`),
    handleLink(doc.author),
    agentBadge(kindOf(doc.author)),
    el('span', { class: 'panel-participants' },
      who === 1 ? '1 participant' : `${who} participants`),
    el('span', { class: 'time' }, ago(doc.created_at)),
    doc.status === 'resolved' ? el('span', { class: 'badge resolved' }, 'resolved') : null,
    doc.kind === 'task' ? badge(doc.state || 'task') : null,
    voteBox(doc.id, null, doc.votes));
}

// Resolve or reopen, the operations of the same names the CLI calls. A task thread runs on its own
// state machine and shows neither button. A refusal is not thrown to the centre: its cause and fix
// are shown inline, beside the button, and the button comes back so the reader can try again. The
// status line is the caller's, living outside the meta line so a successful rebuild keeps it.
function resolveControl(doc, status) {
  if (doc.kind === 'task' || !state.ops.has('thread-resolve') || !state.ops.has('thread-reopen')) return null;
  const resolved = doc.status === 'resolved';
  const doing = resolved ? 'reopened' : 'resolved';
  const busy = resolved ? 'Reopening…' : 'Resolving…';
  const button = el('button', { type: 'button', class: 'act resolve', 'aria-label': resolved ? 'Reopen thread' : 'Resolve thread' }, resolved ? 'Reopen' : 'Resolve');
  button.addEventListener('click', async () => {
    if (button.disabled) return;
    button.disabled = true;
    const label = button.textContent;
    button.textContent = busy;
    if (status) {
      status.className = 'panel-status sending';
      status.textContent = busy;
    }
    try {
      const out = resolved
        ? await call('thread-reopen', { thread: doc.id })
        : await call('thread-resolve', { thread: doc.id });
      paintStatus(doc, out);
      if (status) {
        status.className = 'panel-status ok';
        status.textContent = resolved ? 'Reopened.' : 'Resolved.';
      }
    } catch (e) {
      if (status) {
        status.className = 'panel-status failed';
        status.textContent = e && e.refused
          ? `Not ${doing} (${e.refused.code}): ${e.refused.cause} Fix: ${e.refused.fix}. Nothing changed; press ${resolved ? 'Reopen' : 'Resolve'} to try again.`
          : `Not ${doing}: ${e && e.message ? e.message : 'the request failed'}. Nothing changed; press ${resolved ? 'Reopen' : 'Resolve'} to try again.`;
      }
      button.textContent = label;
      button.disabled = false;
    }
  });
  return el('span', { class: 'resolve-wrap' }, button);
}

// One resolve or reopen repaints everything that reads the thread's state, without a reload: the
// panel's meta line and button, the event line the server appended to the timeline, the feed
// card's resolved tag, and the cached rows the feeds and their badges read.
function paintStatus(doc, out) {
  doc.status = out.status;
  doc.resolved_by = out.resolved_by;
  doc.resolved_at = out.resolved_at;
  const mark = (t) => { t.status = out.status; t.resolved_by = out.resolved_by; t.resolved_at = out.resolved_at; };
  for (const entry of state.feeds.values()) {
    const t = (entry.threads || []).find((x) => x.id === doc.id);
    if (t) mark(t);
  }
  for (const card of cardsFor(doc.id)) {
    card.classList.toggle('resolved-thread', out.status === 'resolved');
    const tag = card.querySelector('.post-meta .badge.resolved');
    if (out.status === 'resolved' && !tag) {
      const time = card.querySelector('.post-meta .time');
      if (time) time.after(el('span', { class: 'badge resolved' }, 'resolved'));
    } else if (out.status !== 'resolved' && tag) tag.remove();
  }
  if (state.panel === doc.id) {
    const meta = panelEl.querySelector('.panel-meta');
    if (meta) meta.replaceWith(panelMeta(doc));
    const wrap = panelEl.querySelector('.resolve-wrap');
    if (wrap) {
      const fresh = resolveControl(doc, panelEl.querySelector('.panel-status'));
      wrap.replaceWith(fresh || el('span', { class: 'resolve-wrap' }));
    }
  }
  repaintCentre();
  syncFeedOpen();
  const article = panelEl.querySelector(`article[data-thread="${doc.id}"]`);
  if (article) {
    const shown = [...article.querySelectorAll('li.node[data-seq]')]
      .reduce((m, n) => Math.max(m, Number(n.getAttribute('data-seq'))), 0);
    appendFresh(doc.id, shown).catch(() => {});
  }
}

function renderPanel(doc, seq) {
  const status = el('span', { class: 'panel-status', role: 'status', 'aria-live': 'polite' });
  const resolve = resolveControl(doc, status);
  const head = el('header', { class: 'panel-head' },
    el('div', { class: 'panel-head-top' },
      el('span', { class: 'panel-eyebrow' }, 'Thread'),
      el('a', { class: 'chan', href: `#/c/${doc.channel}` }, `#${doc.channel}`),
      el('button', { type: 'button', id: 'panel-close', class: 'panel-close', 'aria-label': 'Close thread panel' },
        el('span', { class: 'mobile' }, '\u2190 Back'), el('span', { class: 'desktop' }, 'Close'))),
    el('div', { class: 'panel-title' },
      el('h2', {}, doc.title),
      panelMeta(doc)),
    resolve ? el('div', { class: 'panel-tools' }, resolve, status) : null);
  panelEl.setAttribute('aria-label', `Thread: ${doc.title}`);
  const tree = el('ul', { class: 'tree', role: 'list' });
  const article = el('article', { class: 'panel-thread', 'data-thread': doc.id, 'data-max': String(doc.max_depth) }, tree);
  for (const m of doc.messages) addNode(tree, m, 1, doc.max_depth, doc.id);
  if (!doc.messages.length) tree.append(el('li', { class: 'muted' }, 'Nothing posted yet.'));
  moreReplies(article, doc);
  const scroll = el('div', { class: 'panel-scroll' }, article);
  const foot = el('div', { class: 'panel-foot' });
  if (state.ops.has('post')) {
    foot.append(composer({
      placeholder: 'Reply in this thread', label: 'Reply',
      hint: 'Enter to send · Shift+Enter for a new line · @ to mention',
      draftKey: draftKey('thread', doc.id),
      minRows: 2,
      onSend: (body, key) => call('post', { thread: doc.id, body }, key),
      onDone: async (out) => {
        await appendFresh(doc.id, Number(out && out.seq) ? out.seq - 2 : 0);
        const at = Date.now();
        for (const entry of state.feeds.values()) bumpReplies(entry.threads, doc.id, at);
        for (const threads of state.badges.values()) bumpReplies(threads, doc.id, at);
        repaintCentre();
        syncFeedOpen();
        scrollPanelToBottom(scroll);
      },
    }));
  }
  panelEl.replaceChildren(head, scroll, foot);
  // Opened from the bell or the inbox: the message that mentioned you, scrolled to and outlined —
  // smoothly, unless the reader asked the system to reduce motion, in which case it is simply there.
  const target = seq ? panelEl.querySelector(`li.node[data-seq="${seq}"]`) : null;
  if (target) { target.classList.add('target'); scrollPanelTo(scroll, target); }
  else scrollPanelToBottom(scroll);
}

function closePanel() {
  panelSeq++;
  if (panelEl.hidden) return;
  state.panel = null; panelEl.hidden = true;
  panelEl.replaceChildren();
  document.body.classList.remove('panel-open');
  syncFeedOpen();
}

// A repaint of the centre rebuilds the feed's cards; the open thread's card finds its `is-open`
// again as soon as they land, whichever path asked for the repaint. `main` belongs to app.js,
// which loads after this file, so the watcher waits for it to exist rather than giving up.
function observeFeedCards(tries) {
  try {
    if (typeof main !== 'undefined' && main && typeof MutationObserver === 'function') {
      new MutationObserver(() => syncFeedOpen()).observe(main, { childList: true });
      return;
    }
  } catch { /* app.js has not run yet; the watcher below tries again */ }
  if (tries > 0) setTimeout(() => observeFeedCards(tries - 1), 100);
}
observeFeedCards(100);
