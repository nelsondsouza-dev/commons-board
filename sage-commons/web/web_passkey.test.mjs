import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const WEB_DIR = path.dirname(fileURLToPath(import.meta.url));
const APP_JS = fs.readFileSync(path.join(WEB_DIR, 'app.js'), 'utf8');

test('app.js fetches /web/config before login and renders passkey button only when enabled', () => {
  assert.match(APP_JS, /Promise\.all\(\[loadOps\(\), loadConfig\(\)\]\)/);
  assert.match(APP_JS, /state\.passkeyLogin\s*=\s*Boolean\(cfg\.passkey_login\)/);
  assert.match(APP_JS, /href:\s*'\/web\/passkey-start'/);
  assert.match(APP_JS, /'Sign in with Passkey'/);
  assert.ok(APP_JS.split('\n').length <= 501, 'app.js stays within 500 lines');
});
