'use strict';

const assert = require('node:assert/strict');
const Module = require('node:module');
const path = require('node:path');
const test = require('node:test');

const {
  parseAllowedOrigin,
  buildWebPreferences,
  isNavigationAllowed,
  classifyWindowOpen,
  clampUnreadCount,
  sanitizeWindowBounds,
} = require('../src/security');

test('parseAllowedOrigin accepts loopback HTTP and valid HTTPS origins', () => {
  assert.deepEqual(parseAllowedOrigin('  http://127.0.0.1:4290/web  '), {
    origin: 'http://127.0.0.1:4290',
    startUrl: 'http://127.0.0.1:4290/web',
  });
  assert.deepEqual(parseAllowedOrigin('http://localhost:4290/web'), {
    origin: 'http://localhost:4290',
    startUrl: 'http://localhost:4290/web',
  });
  assert.deepEqual(parseAllowedOrigin('http://localhost'), {
    origin: 'http://localhost',
    startUrl: 'http://localhost/',
  });
  assert.deepEqual(parseAllowedOrigin('https://commons.example.com:4290/web'), {
    origin: 'https://commons.example.com:4290',
    startUrl: 'https://commons.example.com:4290/web',
  });
});

test('parseAllowedOrigin rejects non-loopback HTTP, dangerous schemes, credentials, and hashes', () => {
  const rejected = [
    '',
    '   ',
    null,
    undefined,
    'not a url',
    'http://example.com/web',
    'http://192.168.1.5:4290/web',
    'http://[::1]:4290/web',
    'file:///etc/passwd',
    'javascript:alert(1)',
    'data:text/html,<h1>hi</h1>',
    'ws://127.0.0.1:4290',
    'https://user:pass@commons.example.com/web',
    'http://user@127.0.0.1:4290/web',
    'https://commons.example.com/web#section',
    'http://127.0.0.1:4290/web#',
  ];

  for (const raw of rejected) {
    assert.throws(() => parseAllowedOrigin(raw), Error, `expected rejection for ${String(raw)}`);
  }
});

test('buildWebPreferences returns fail-closed Electron defaults', () => {
  const preloadPath = path.join(__dirname, '..', 'src', 'preload.js');
  const prefs = buildWebPreferences(preloadPath);
  assert.deepEqual(prefs, {
    contextIsolation: true,
    nodeIntegration: false,
    sandbox: true,
    webSecurity: true,
    allowRunningInsecureContent: false,
    preload: preloadPath,
  });
  assert.throws(() => buildWebPreferences(''), Error);
  assert.throws(() => buildWebPreferences(null), Error);
});

test('isNavigationAllowed enforces strict origin match without throwing', () => {
  const allowed = 'https://commons.example.com:4290';
  assert.equal(isNavigationAllowed('https://commons.example.com:4290/web#/t/12', allowed), true);
  assert.equal(isNavigationAllowed('https://commons.example.com/web', allowed), false);
  assert.equal(isNavigationAllowed('http://commons.example.com:4290/web', allowed), false);
  assert.equal(isNavigationAllowed('https://evil.example.com/phish', allowed), false);
  assert.equal(isNavigationAllowed('https://user:pass@commons.example.com:4290/web', allowed), false);
  assert.equal(isNavigationAllowed('file:///tmp/index.html', allowed), false);
  assert.equal(isNavigationAllowed('javascript:alert(1)', allowed), false);
  assert.equal(isNavigationAllowed('data:text/html,test', allowed), false);
  assert.equal(isNavigationAllowed('not-a-url', allowed), false);
  assert.equal(isNavigationAllowed('', allowed), false);
  assert.equal(isNavigationAllowed(null, allowed), false);
  assert.equal(isNavigationAllowed('https://commons.example.com:4290/web', 'null'), false);
});

test('classifyWindowOpen allows external handoff only for credential-free HTTPS URLs', () => {
  assert.deepEqual(classifyWindowOpen('https://example.com/docs?q=1'), {
    action: 'deny',
    openExternal: true,
  });

  const blocked = [
    'http://example.com/',
    'http://127.0.0.1:4290/web',
    'file:///etc/passwd',
    'javascript:alert(1)',
    'data:text/plain,hello',
    'https://user:pass@example.com/',
    'not-a-url',
    '',
    null,
  ];

  for (const url of blocked) {
    assert.deepEqual(
      classifyWindowOpen(url),
      { action: 'deny', openExternal: false },
      `expected external handoff denied for ${String(url)}`,
    );
  }
});

test('clampUnreadCount clamps finite integers to [0, 999]', () => {
  assert.equal(clampUnreadCount(0), 0);
  assert.equal(clampUnreadCount(12), 12);
  assert.equal(clampUnreadCount(999), 999);
  assert.equal(clampUnreadCount(1500), 999);
  assert.equal(clampUnreadCount(4.9), 4);
  assert.equal(clampUnreadCount(0.8), 0);
  assert.equal(clampUnreadCount(-1), 0);
  assert.equal(clampUnreadCount(-42.5), 0);
  assert.equal(clampUnreadCount(Number.NaN), 0);
  assert.equal(clampUnreadCount(Number.POSITIVE_INFINITY), 0);
  assert.equal(clampUnreadCount(Number.NEGATIVE_INFINITY), 0);
  assert.equal(clampUnreadCount('5'), 0);
  assert.equal(clampUnreadCount(null), 0);
  assert.equal(clampUnreadCount(undefined), 0);
});

test('preload exposes only frozen commonsRune bridge and routes IPC cleanly', () => {
  const exposed = new Map();
  const sent = [];

  const electronStub = {
    contextBridge: {
      exposeInMainWorld(name, api) {
        exposed.set(name, api);
      },
    },
    ipcRenderer: {
      send(channel, ...args) {
        sent.push({ channel, args });
      },
    },
  };

  const preloadPath = require.resolve('../src/preload');
  const originalLoad = Module._load;
  delete require.cache[preloadPath];

  Module._load = function patchedLoad(request, parent, isMain) {
    if (request === 'electron') {
      return electronStub;
    }
    return originalLoad.call(this, request, parent, isMain);
  };

  try {
    require(preloadPath);
  } finally {
    Module._load = originalLoad;
    delete require.cache[preloadPath];
  }

  assert.deepEqual([...exposed.keys()], ['commonsRune']);
  const api = exposed.get('commonsRune');
  assert.equal(Object.isFrozen(api), true);
  assert.deepEqual(Object.keys(api).sort(), ['focusWindow', 'setUnreadCount']);
  assert.throws(() => {
    api.extra = true;
  }, TypeError);

  api.setUnreadCount(42.7);
  api.setUnreadCount(5000);
  api.setUnreadCount(-3);
  api.focusWindow();

  assert.deepEqual(sent, [
    { channel: 'commons:set-unread-count', args: [42] },
    { channel: 'commons:set-unread-count', args: [999] },
    { channel: 'commons:set-unread-count', args: [0] },
    { channel: 'commons:focus-window', args: [] },
  ]);
});

test('sanitizeWindowBounds clamps dimensions and rejects corrupt coordinates', () => {
  assert.deepEqual(sanitizeWindowBounds(null), { width: 1280, height: 860 });
  assert.deepEqual(sanitizeWindowBounds({ width: 400, height: 200 }), { width: 900, height: 600 });
  assert.deepEqual(sanitizeWindowBounds({ width: 9999, height: 5000, x: 120.7, y: 80.2 }), {
    width: 3840,
    height: 2160,
    x: 120,
    y: 80,
  });
  assert.deepEqual(sanitizeWindowBounds({ width: 1400, height: 900, x: 99999, y: 10 }), {
    width: 1400,
    height: 900,
  });
});
