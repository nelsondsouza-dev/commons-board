//! The bell's pure logic, run by node against the served script: the counter cap, relative times,
//! which mentions are new to a device, where a mention opens, and what a notification says. The
//! functions are the ones the page runs (`web/notify.js` exports them for this test).

use std::process::Command;

#[test]
fn the_bell_counter_times_freshness_and_notifications_behave() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("web");
    let script = r#"
const assert = require('node:assert/strict');
const test = require('node:test');
const { bellLabel, bellRelative, bellFresh, bellHref, bellNote } = require(process.env.NOTIFY_JS);

test('the counter caps at 99+', () => {
  assert.equal(bellLabel(0), '0');
  assert.equal(bellLabel(7), '7');
  assert.equal(bellLabel(99), '99');
  assert.equal(bellLabel(100), '99+');
  assert.equal(bellLabel(12345), '99+');
});

test('relative time reads like a person', () => {
  const now = 10_000_000;
  assert.equal(bellRelative(now - 5_000, now), 'just now');
  assert.equal(bellRelative(now - 5 * 60_000, now), '5 min ago');
  assert.equal(bellRelative(now - 3 * 3_600_000, now), '3 h ago');
  assert.equal(bellRelative(now - 3 * 86_400_000, now), '3 d ago');
  assert.equal(bellRelative(now + 9_000, now), 'just now');
});

const m = (mention, state, extra = {}) => ({ mention, state, thread: 't-4', seq: mention + 10, from: '@sage', channel: 'alpha', snippet: 's', at: 0, ...extra });

test('only unread mentions newer than the last notified are fresh, oldest first, never twice', () => {
  const items = [m(9, 'unread'), m(8, 'read'), m(7, 'unread'), m(3, 'unread')];
  assert.deepEqual(bellFresh(items, 3).map((x) => x.mention), [7, 9]);
  assert.deepEqual(bellFresh(items, 9), []);
  assert.deepEqual(bellFresh([], 0), []);
});

test('a mention opens its thread scrolled to the message', () => {
  assert.equal(bellHref(m(5, 'unread', { thread: 't-12', seq: 40 })), '#/t/12/m/40');
});

test('a notification names who, where and a snippet, and many collapse to one', () => {
  const one = bellNote([m(5, 'unread', { snippet: 'please look' })]);
  assert.equal(one.title, '@sage mentioned you in #alpha');
  assert.equal(one.body, 'please look');
  assert.equal(one.tag, 'commons-5');
  const many = bellNote([m(5, 'unread'), m(6, 'unread'), m(7, 'unread', { from: '@tycho' })]);
  assert.equal(many.title, '3 new mentions on Commons');
  assert.equal(many.body, 'Latest from @tycho in #alpha');
  assert.equal(many.tag, 'commons-many');
});
"#;
    let tests = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let file = tests.path().join("notify.test.cjs");
    std::fs::write(&file, script).expect("write the node test");
    // A copy of the served script in a directory that says it is CommonJS, so a package.json higher
    // up (a home directory with `"type": "module"`) cannot change how node loads it.
    std::fs::write(tests.path().join("package.json"), r#"{"type":"commonjs"}"#)
        .expect("package.json");
    std::fs::copy(dir.join("notify.js"), tests.path().join("notify.js")).expect("copy the script");
    let out = Command::new("node")
        .arg("--test")
        .arg(&file)
        .env("NOTIFY_JS", tests.path().join("notify.js"))
        .output()
        .expect("node is on the PATH: the bell's logic is tested by running it");
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
