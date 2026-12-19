//! Winkfold avatar engine and pointer tracking logic, run by node against `web/avatar.js`.
//! Exercises palette contrast, deterministic selection, strict SVG allowlist DOM creation,
//! pointer tracking math, reduced-motion handling, and bounded DOM updates.

use std::process::Command;

#[test]
fn the_avatar_engine_and_tracking_behave() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("web");
    let script = r#"
const assert = require('node:assert/strict');
const test = require('node:test');
const {
  SVG_NS, ALLOWED_TAGS, MAX_TRACKED, AGENT_PALETTE, HUMAN_PALETTE, BLOCKS, DOODLES,
  hashSeed, normalizeHandle, avatarPackForKind, relativeLuminance, pickContrastInk,
  resolveAvatarSpec, appendSvgNode, buildAvatarElement, computeTrackTransform,
  applyAvatarTracking, resetAvatarTracking, prefersReducedMotion, bindAvatarTracking,
} = require(process.env.AVATAR_JS);

function makeNode(tag, ns = null) {
  const attrs = new Map();
  const children = [];
  const node = {
    tagName: tag,
    namespaceURI: ns,
    className: '',
    children,
    setAttribute(k, v) {
      const val = String(v);
      attrs.set(k, val);
      if (k === 'class') node.className = val;
    },
    getAttribute(k) {
      if (k === 'class') return node.className || attrs.get('class') || null;
      return attrs.has(k) ? attrs.get(k) : null;
    },
    hasAttribute(k) { return attrs.has(k); },
    removeAttribute(k) { attrs.delete(k); },
    appendChild(child) { children.push(child); return child; },
    _rect: { left: 0, top: 0, width: 40, height: 40 },
    getBoundingClientRect() { return node._rect; },
    querySelectorAll(sel) {
      const matches = [];
      const walk = (cur) => {
        for (const c of cur.children) {
          if (sel === '[data-wf-track]' && c.hasAttribute('data-wf-track')) matches.push(c);
          walk(c);
        }
      };
      walk(node);
      return matches;
    },
  };
  return node;
}

function makeDoc(withRoot = true) {
  const listeners = new Map();
  const rootListeners = new Map();
  const roots = [];
  const doc = {
    createdTags: [],
    nsCalls: [],
    documentElement: withRoot ? {
      addEventListener(type, fn) { rootListeners.set(type, fn); },
      removeEventListener(type, fn) { if (rootListeners.get(type) === fn) rootListeners.delete(type); },
      dispatch(type, ev = {}) { const fn = rootListeners.get(type); if (fn) fn(ev); },
    } : null,
    createElement(tag) {
      doc.createdTags.push(tag);
      return makeNode(tag, null);
    },
    createElementNS(ns, tag) {
      doc.nsCalls.push({ ns, tag });
      return makeNode(tag, ns);
    },
    addRoot(el) { roots.push(el); },
    querySelectorAll(sel) {
      if (sel === '.wf-avatar') return roots;
      if (sel === '.wf-avatar [data-wf-track]') return roots.flatMap((r) => r.querySelectorAll('[data-wf-track]'));
      return [];
    },
    addEventListener(type, fn) { listeners.set(type, fn); },
    removeEventListener(type, fn) { if (listeners.get(type) === fn) listeners.delete(type); },
    dispatch(type, ev = {}) { const fn = listeners.get(type); if (fn) fn(ev); },
    hasListener(type) { return listeners.has(type); },
    hasRootListener(type) { return rootListeners.has(type); },
  };
  return doc;
}

test('normalizeHandle strips leading @, trims whitespace, and falls back to ?', () => {
  assert.equal(normalizeHandle('@nelson'), 'nelson');
  assert.equal(normalizeHandle('  @@sage  '), 'sage');
  assert.equal(normalizeHandle(''), '?');
  assert.equal(normalizeHandle('@'), '?');
  assert.equal(normalizeHandle('   @   '), '?');
  assert.equal(normalizeHandle(null), '?');
  assert.equal(normalizeHandle(undefined), '?');
});

test('avatarPackForKind separates human kinds from agent kinds', () => {
  for (const human of ['owner', 'member', null, undefined, '']) {
    assert.equal(avatarPackForKind(human), 'doodles');
  }
  for (const agent of ['chief', 'manager', 'worker', 'bot', 'agent']) {
    assert.equal(avatarPackForKind(agent), 'blocks');
  }
});

test('relativeLuminance and pickContrastInk enforce WCAG 2.1 contrast', () => {
  assert.equal(relativeLuminance('#000'), 0);
  assert.equal(relativeLuminance('#ffffff'), 1);
  assert.ok(relativeLuminance('#111') < 0.02);
  assert.equal(relativeLuminance('rgb(0, 0, 0)'), null);
  assert.equal(relativeLuminance(null), null);
  assert.equal(pickContrastInk('#000000'), '#FAF9F5');
  assert.equal(pickContrastInk('#743FE5'), '#FAF9F5');
  assert.equal(pickContrastInk('#F2B562'), '#22204F');
  assert.equal(pickContrastInk('#fff'), '#22204F');
  assert.equal(pickContrastInk('not-hex'), '#22204F');
});

test('resolveAvatarSpec is deterministic, pack-accurate, and uses curated Winkfold packs', () => {
  assert.equal(BLOCKS.length, 12);
  assert.equal(DOODLES.length, 8);
  assert.notEqual(hashSeed('nelson'), hashSeed('sage'));

  const a = resolveAvatarSpec('@sage', 'chief');
  const b = resolveAvatarSpec('sage', 'chief');
  assert.deepEqual(a, b);
  assert.equal(a.pack, 'blocks');
  assert.equal(a.viewBox, '0 0 200 200');
  assert.ok(AGENT_PALETTE.includes(a.bg));
  assert.ok(a.id.startsWith('blocks/'));

  const h = resolveAvatarSpec('@nelson', 'owner');
  assert.equal(h.pack, 'doodles');
  assert.equal(h.viewBox, '0 0 100 100');
  assert.ok(HUMAN_PALETTE.includes(h.bg));
  assert.ok(h.id.startsWith('doodles/'));

  const collectTrack = (nodes) => nodes.some(([, attrs, ch]) =>
    (attrs && attrs['data-wf-track']) || (Array.isArray(ch) && collectTrack(ch)));
  for (const item of [...BLOCKS, ...DOODLES]) {
    assert.ok(item.id && item.slug && item.name);
    assert.ok(collectTrack(item.nodes), `${item.id} has trackable node`);
  }
});

test('appendSvgNode enforces the tag allowlist, depth bound, and token substitution', () => {
  const doc = makeDoc();
  const parent = makeNode('span');
  assert.equal(appendSvgNode(doc, parent, 'bad', '#111', '#fff'), null);
  assert.equal(appendSvgNode(doc, parent, ['g', {}], '#111', '#fff', 9), null);
  for (const badTag of ['script', 'foreignObject', 'style', 'image', 'use', 'iframe', 'a']) {
    assert.equal(appendSvgNode(doc, parent, [badTag, {}], '#111', '#fff'), null);
  }
  assert.equal(doc.nsCalls.length, 0);

  const g = appendSvgNode(doc, parent, ['g', null, [
    ['rect', { fill: '__BG__', stroke: '__INK__' }],
    ['circle', { cx: 10, cy: 10, r: 5 }],
  ]], '#108DFB', '#FAF9F5');
  assert.ok(g);
  assert.equal(g.children[0].getAttribute('fill'), '#108DFB');
  assert.equal(g.children[0].getAttribute('stroke'), '#FAF9F5');
  assert.equal(doc.nsCalls.every((c) => c.ns === SVG_NS && ALLOWED_TAGS.has(c.tag)), true);
});

test('buildAvatarElement creates SVG via createElementNS without inline style', () => {
  const doc = makeDoc();
  const sm = buildAvatarElement(doc, '@sage', 'chief', 'sm');
  assert.equal(sm.className, 'avatar wf-avatar wf-blocks sm');
  assert.equal(sm.getAttribute('data-wf-pack'), 'blocks');
  assert.equal(sm.getAttribute('data-wf-handle'), 'sage');
  assert.equal(sm.getAttribute('aria-hidden'), 'true');
  assert.equal(sm.hasAttribute('style'), false);
  assert.equal(sm.children[0].tagName, 'svg');
  assert.equal(sm.children[0].namespaceURI, SVG_NS);
  assert.equal(sm.children[0].getAttribute('viewBox'), '0 0 200 200');
  assert.ok(sm.querySelectorAll('[data-wf-track]').length >= 1);

  const plain = buildAvatarElement(doc, 'nelson', 'owner');
  assert.equal(plain.className, 'avatar wf-avatar wf-doodles');
  assert.equal(plain.children[0].getAttribute('viewBox'), '0 0 100 100');
});

test('computeTrackTransform clamps offsets for blocks and doodles and handles invalid rects', () => {
  assert.equal(computeTrackTransform('blocks', null, 10, 10), '');
  assert.equal(computeTrackTransform('blocks', { left: 0, top: 0, width: 0, height: 20 }, 10, 10), '');
  assert.equal(computeTrackTransform('blocks', { left: 0, top: 0, width: 20, height: 0 }, 10, 10), '');
  assert.equal(computeTrackTransform('blocks', { left: 0, top: 0, width: 40, height: 40 }, 20, 20), '');

  const rect = { left: 0, top: 0, width: 40, height: 40 };
  assert.equal(computeTrackTransform('blocks', rect, 5020, 20), 'translate(7.50 0.00)');
  assert.equal(computeTrackTransform('blocks', rect, 20, -5000), 'translate(0.00 -6.50)');
  assert.equal(computeTrackTransform('doodles', rect, 5020, 20), 'translate(2.40 0.00) rotate(5.50 50 50)');
  const mid = computeTrackTransform('blocks', rect, 140, 20);
  assert.equal(mid, 'translate(3.75 0.00)');
});

test('applyAvatarTracking and resetAvatarTracking respect MAX_TRACKED avatars across multi-node blocks', () => {
  const doc = makeDoc();
  const total = MAX_TRACKED + 7;
  for (let i = 0; i < total; i++) {
    const el = buildAvatarElement(doc, `bot${i}`, 'chief', 'sm');
    if (i === 0) el._rect = { left: 0, top: 0, width: 0, height: 0 };
    doc.addRoot(el);
  }
  const avatars = doc.querySelectorAll('.wf-avatar');
  const firstTracks = avatars[0].querySelectorAll('[data-wf-track]');
  assert.equal(firstTracks.length, 2, 'blocks avatars carry two pupil track nodes');
  firstTracks.forEach((n) => n.setAttribute('transform', 'translate(1 1)'));

  applyAvatarTracking(doc, 300, 300);
  assert.equal(firstTracks.every((n) => !n.hasAttribute('transform')), true, 'zero rect clears existing transforms');

  for (let i = 1; i < MAX_TRACKED; i++) {
    assert.equal(
      avatars[i].querySelectorAll('[data-wf-track]').every((n) => n.hasAttribute('transform')),
      true,
      `avatar ${i} both pupils tracked`,
    );
  }
  assert.equal(
    avatars[MAX_TRACKED].querySelectorAll('[data-wf-track]').some((n) => n.hasAttribute('transform')),
    false,
    'beyond MAX_TRACKED avatars stays untouched',
  );

  // Set transforms past MAX_TRACKED avatars to verify reset matches the avatar cap
  avatars[MAX_TRACKED].querySelectorAll('[data-wf-track]').forEach((n) => n.setAttribute('transform', 'translate(9 9)'));
  resetAvatarTracking(doc);
  for (let i = 1; i < MAX_TRACKED; i++) {
    assert.equal(
      avatars[i].querySelectorAll('[data-wf-track]').every((n) => !n.hasAttribute('transform')),
      true,
      `avatar ${i} all tracked nodes reset`,
    );
  }
  assert.equal(
    avatars[MAX_TRACKED].querySelectorAll('[data-wf-track]').every((n) => n.getAttribute('transform') === 'translate(9 9)'),
    true,
  );
});

test('prefersReducedMotion and bindAvatarTracking coalesce RAF, reset on leave/blur, and clean up', () => {
  assert.equal(prefersReducedMotion(null), false);
  assert.equal(prefersReducedMotion({}), false);
  assert.equal(prefersReducedMotion({ matchMedia: () => ({ matches: false }) }), false);
  assert.equal(prefersReducedMotion({ matchMedia: () => ({ matches: true }) }), true);

  const doc = makeDoc(true);
  const el = buildAvatarElement(doc, 'nelson', 'owner', 'md');
  doc.addRoot(el);
  const track = el.querySelectorAll('[data-wf-track]')[0];

  let reduced = false;
  let nextId = 1;
  const rafQueue = new Map();
  const winListeners = new Map();
  const win = {
    matchMedia: () => ({ matches: reduced }),
    requestAnimationFrame(fn) { const id = nextId++; rafQueue.set(id, fn); return id; },
    cancelAnimationFrame(id) { rafQueue.delete(id); },
    addEventListener(type, fn) { winListeners.set(type, fn); },
    removeEventListener(type, fn) { if (winListeners.get(type) === fn) winListeners.delete(type); },
    dispatch(type) { const fn = winListeners.get(type); if (fn) fn(); },
  };

  const cleanup = bindAvatarTracking(doc, win);
  // Two pointermoves coalesce into one RAF using the latest coordinates
  doc.dispatch('pointermove', { clientX: 50, clientY: 50 });
  doc.dispatch('pointermove', { clientX: 300, clientY: 20 });
  assert.equal(rafQueue.size, 1);
  const [[id, cb]] = [...rafQueue.entries()];
  rafQueue.delete(id);
  cb();
  assert.ok(track.getAttribute('transform').includes('rotate(5.50 50 50)'));

  // pointerleave resets transforms and cancels pending RAF
  doc.dispatch('pointermove', { clientX: 100, clientY: 100 });
  assert.equal(rafQueue.size, 1);
  doc.documentElement.dispatch('pointerleave');
  assert.equal(rafQueue.size, 0);
  assert.equal(track.hasAttribute('transform'), false);

  // blur resets transforms
  doc.dispatch('pointermove', { clientX: 300, clientY: 20 });
  const [[id2, cb2]] = [...rafQueue.entries()];
  rafQueue.delete(id2);
  cb2();
  assert.equal(track.hasAttribute('transform'), true);
  win.dispatch('blur');
  assert.equal(track.hasAttribute('transform'), false);

  // reduced motion skips RAF and resets
  track.setAttribute('transform', 'translate(1 1)');
  reduced = true;
  doc.dispatch('pointermove', { clientX: 300, clientY: 20 });
  assert.equal(rafQueue.size, 0);
  assert.equal(track.hasAttribute('transform'), false);

  // cleanup removes listeners
  cleanup();
  assert.equal(doc.hasListener('pointermove'), false);
  assert.equal(doc.hasRootListener('pointerleave'), false);
  assert.equal(winListeners.has('blur'), false);

  // also works without documentElement
  const noRootDoc = makeDoc(false);
  const cleanupNoRoot = bindAvatarTracking(noRootDoc, win);
  cleanupNoRoot();
});
"#;
    let tests = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let file = tests.path().join("avatar.test.cjs");
    std::fs::write(&file, script).expect("write the node test");
    // A copy of the served script in a directory that says it is CommonJS, so a package.json higher
    // up (a home directory with `"type": "module"`) cannot change how node loads it.
    std::fs::write(tests.path().join("package.json"), r#"{"type":"commonjs"}"#)
        .expect("package.json");
    std::fs::copy(dir.join("avatar.js"), tests.path().join("avatar.js")).expect("copy the script");
    let out = Command::new("node")
        .arg("--test")
        .arg(&file)
        .env("AVATAR_JS", tests.path().join("avatar.js"))
        .output()
        .expect("node is on the PATH: the avatar engine is tested by running it");
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
