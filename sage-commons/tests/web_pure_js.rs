//! The board's pure logic, run by node against the served script: relative times, the
//! reply-summary line, avatar colours, mention chips, the new-reply sum of a page of threads, the
//! zeroing of one thread's count when it is opened, a vote control's next state, the
//! "Show resolved" toggle of a feed, an inbox reaction's sentence and the markdown parser a
//! message body renders through. The functions are the ones the page runs (`web/pure.js` exports
//! them for this test).

use std::process::Command;

#[test]
fn the_board_helpers_behave() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("web");
    let script = r#"
const assert = require('node:assert/strict');
const test = require('node:test');
const {
  agoWords, avatarHue, mentionParts, replySummary, newRepliesSum, zeroNewReplies, bumpReplies,
  voteClick, resolvedCount, visibleThreads, reactionSentence, markdown,
} = require(process.env.PURE_JS);

test('relative time reads like a person, in whole words', () => {
  const now = 10_000_000;
  assert.equal(agoWords(now - 5_000, now), 'just now');
  assert.equal(agoWords(now - 60_000, now), '1 minute ago');
  assert.equal(agoWords(now - 5 * 60_000, now), '5 minutes ago');
  assert.equal(agoWords(now - 3 * 3_600_000, now), '3 hours ago');
  assert.equal(agoWords(now - 2 * 86_400_000, now), '2 days ago');
  assert.equal(agoWords(now + 9_000, now), 'just now', 'a future time reads as just now');
});

test('an avatar colour comes from the handle, stably, in hue range', () => {
  assert.equal(avatarHue('sage'), avatarHue('sage'));
  assert.equal(avatarHue('@sage'), avatarHue('sage'), 'the @ a participant carries is ignored');
  assert.ok(avatarHue('sage') >= 0 && avatarHue('sage') < 360);
  assert.notEqual(avatarHue('a'), avatarHue('b'));
});

test('a body splits at its mentions, keeping the plain text in order', () => {
  assert.deepEqual(mentionParts('hello @sage and @tycho: over to you'),
    ['hello ', { mention: 'sage' }, ' and @tycho: over to you']);
  assert.deepEqual(mentionParts('@sage alone'), [{ mention: 'sage' }, ' alone']);
  assert.deepEqual(mentionParts('no mentions here'), ['no mentions here']);
  assert.deepEqual(mentionParts('mail x@y and @ab stay whole'), ['mail x@y and @ab stay whole']);
});

const s = (extra = {}) => ({ replies: 0, last_reply_at: null, participants: [], more: 0, new_replies: 0, ...extra });

test('the reply summary line says who, how many, what is new and when', () => {
  const now = 10_000_000;
  const one = replySummary(s({ replies: 1, participants: ['@sage'], last_reply_at: now - 5 * 60_000 }), now);
  assert.equal(one.repliesText, '1 reply');
  assert.equal(one.newText, '');
  assert.equal(one.lastText, 'Last reply 5 minutes ago');
  assert.deepEqual(one.avatars, ['sage']);
  const many = replySummary(s({ replies: 12, new_replies: 3, participants: ['@a', '@b', '@c', '@d'] }), now);
  assert.equal(many.repliesText, '12 replies');
  assert.equal(many.newText, '3 new replies');
  assert.equal(many.lastText, '');
  assert.deepEqual(many.avatars, ['a', 'b', 'c'], 'three avatars at most');
  const fresh = replySummary(s({ replies: 2, new_replies: 1 }), now);
  assert.equal(fresh.newText, '1 new reply');
});

test('an empty or missing summary reads as silence', () => {
  const none = replySummary(null, 0);
  assert.equal(none.repliesText, '0 replies');
  assert.equal(none.newText, '');
  assert.equal(none.lastText, '');
  assert.deepEqual(none.avatars, []);
});

test('the new replies of a page add up; rows without a summary count as none', () => {
  assert.equal(newRepliesSum([]), 0);
  assert.equal(newRepliesSum(undefined), 0);
  assert.equal(newRepliesSum([
    { id: 't-1', summary: s({ new_replies: 2 }) },
    { id: 't-2' },
    { id: 't-3', summary: s({ new_replies: 5 }) },
    { id: 't-4', summary: s({ new_replies: 0 }) },
  ]), 7);
});

test('opening a thread zeroes its own count in a cached page, by id, and no other row', () => {
  const rows = [
    { id: 't-1', summary: s({ new_replies: 2 }) },
    { id: 't-2', summary: s({ new_replies: 5 }) },
  ];
  zeroNewReplies(rows, 't-1');
  assert.equal(rows[0].summary.new_replies, 0, 'the opened thread is zeroed in place');
  assert.equal(rows[1].summary.new_replies, 5, 'the other threads keep their count');
  zeroNewReplies(rows, 't-3');
  assert.equal(newRepliesSum(rows), 5, 'a thread the page does not hold changes nothing');
  // A row without an id — a feed page fetched without it — can never match, so the badge feed
  // asks for the id with the summary.
  {
    const rows = [{ id: 't-1', summary: s({ replies: 2, last_reply_at: 5 }) }, { id: 't-2', summary: s({ replies: 0 }) }];
    bumpReplies(rows, 't-1', 99);
    assert.deepStrictEqual([rows[0].summary.replies, rows[0].summary.last_reply_at, rows[1].summary.replies], [3, 99, 0]);
    bumpReplies(undefined, 't-1', 1);
    bumpReplies([{ id: 't-1' }], 't-1', 1);
  }
  zeroNewReplies(undefined, 't-1');
  zeroNewReplies([{ summary: s({ new_replies: 1 }) }], 't-1');
  assert.equal(newRepliesSum([{ summary: s({ new_replies: 1 }) }]), 1);
});

// ---- the votes ---------------------------------------------------------------------------------

const votes = (extra = {}) => ({ score: 0, up: 0, down: 0, mine: 0, ...extra });

test('a vote control presses up, clears it, and switches to down', () => {
  // from nothing: up is one more up, and the control says so
  let click = voteClick(votes(), 'up');
  assert.deepEqual(click.body, { up: true });
  assert.deepEqual(click.votes, votes({ score: 1, up: 1, mine: 1 }));
  // pressed again, the same thumb clears the vote
  click = voteClick(click.votes, 'up');
  assert.deepEqual(click.body, { clear: true });
  assert.deepEqual(click.votes, votes());
  // from nothing, down is the mirror
  click = voteClick(votes(), 'down');
  assert.deepEqual(click.body, { down: true });
  assert.deepEqual(click.votes, votes({ score: -1, down: 1, mine: -1 }));
  // pressed again, it clears too
  click = voteClick(click.votes, 'down');
  assert.deepEqual(click.body, { clear: true });
  assert.deepEqual(click.votes, votes());
});

test('a vote control switches from one thumb to the other in one press', () => {
  const up = votes({ score: 2, up: 3, down: 1, mine: 1 });
  let click = voteClick(up, 'down');
  assert.deepEqual(click.body, { down: true }, 'not clear: the vote moves');
  assert.deepEqual(click.votes, { score: 0, up: 2, down: 2, mine: -1 });
  // and back again
  click = voteClick(click.votes, 'up');
  assert.deepEqual(click.body, { up: true });
  assert.deepEqual(click.votes, { score: 2, up: 3, down: 1, mine: 1 });
});

test('a vote control reads an empty tally as silence', () => {
  const click = voteClick(null, 'up');
  assert.deepEqual(click.body, { up: true });
  assert.deepEqual(click.votes, votes({ score: 1, up: 1, mine: 1 }));
});

// ---- the resolved threads of a feed -------------------------------------------------------------

const thread = (id, status) => ({ id, status });

test('the resolved toggle counts only resolved threads, and hides or dims them', () => {
  const rows = [
    thread('t-1', 'open'),
    thread('t-2', 'resolved'),
    thread('t-3', 'open'),
    thread('t-4', 'resolved'),
    {}, // a row without a status counts as open
  ];
  assert.equal(resolvedCount(rows), 2);
  assert.equal(resolvedCount([]), 0);
  assert.equal(resolvedCount(undefined), 0);
  // hidden by default: the open ones only, in order
  assert.deepEqual(visibleThreads(rows, false).map((t) => t.id), ['t-1', 't-3', undefined]);
  // shown: every thread, resolved ones dimmed by the card's class
  assert.deepEqual(visibleThreads(rows, true).map((t) => t.id), ['t-1', 't-2', 't-3', 't-4', undefined]);
  // a feed with nothing resolved carries no toggle at all
  assert.equal(resolvedCount(rows.filter((t) => t.status !== 'resolved')), 0);
});

// ---- the inbox ----------------------------------------------------------------------------------

test('a reaction entry reads as a sentence with a direction and no double @', () => {
  assert.equal(reactionSentence('@noether', 'up'), '@noether reacted with thumbs up to your message');
  assert.equal(reactionSentence('@noether', 'down'), '@noether reacted with thumbs down to your message');
  assert.equal(reactionSentence('noether', 'up'), '@noether reacted with thumbs up to your message');
});

// ---- markdown bodies ----------------------------------------------------------------------------

const blocks = (text) => markdown(text).children;

test('a plain line is one paragraph, and each newline inside it is a hard break', () => {
  assert.deepEqual(blocks('hello world'), [{ type: 'p', children: ['hello world'] }]);
  assert.deepEqual(blocks('first\nsecond')[0].children, ['first', { type: 'br' }, 'second']);
  assert.deepEqual(markdown(''), { type: 'root', children: [] });
  assert.deepEqual(markdown(null), { type: 'root', children: [] });
  assert.deepEqual(markdown('   \n  '), { type: 'root', children: [] });
});

test('headings are # to ### one level down; #### and on stay literal text', () => {
  assert.deepEqual(blocks('# One'), [{ type: 'heading', level: 3, children: ['One'] }]);
  assert.deepEqual(blocks('## Two')[0].level, 4);
  assert.deepEqual(blocks('### Three')[0].level, 5);
  assert.deepEqual(blocks('#### Four'), [{ type: 'p', children: ['#### Four'] }]);
  assert.deepEqual(blocks('#'), [{ type: 'p', children: ['#'] }]);
  assert.deepEqual(blocks('#hashtag stays text')[0].children, ['#hashtag stays text']);
});

test('bold and emphasis parse; an unclosed marker and snake_case stay literal', () => {
  assert.deepEqual(blocks('a **bold** b')[0].children,
    ['a ', { type: 'strong', children: ['bold'] }, ' b']);
  assert.deepEqual(blocks('*em*')[0].children, [{ type: 'em', children: ['em'] }]);
  assert.deepEqual(blocks('_em_')[0].children, [{ type: 'em', children: ['em'] }]);
  assert.deepEqual(blocks('some_var_name')[0].children, ['some_var_name']);
  assert.deepEqual(blocks('a_b_c')[0].children, ['a_b_c']);
  assert.deepEqual(blocks('an **unclosed bold')[0].children, ['an **unclosed bold']);
  assert.deepEqual(blocks('a * lone star')[0].children, ['a * lone star']);
  assert.deepEqual(blocks('snake _with_ words')[0].children,
    ['snake ', { type: 'em', children: ['with'] }, ' words']);
});

test('inline code stays literal text, and code inside bold stays code', () => {
  assert.deepEqual(blocks('x `c` y')[0].children, ['x ', { type: 'code', text: 'c' }, ' y']);
  const bold = blocks('**a `c` b**')[0].children[0];
  assert.equal(bold.type, 'strong');
  assert.deepEqual(bold.children, ['a ', { type: 'code', text: 'c' }, ' b']);
  assert.deepEqual(blocks('an `unclosed')[0].children, ['an `unclosed']);
  assert.deepEqual(blocks('a ``co`de`` b')[0].children,
    ['a ', { type: 'code', text: 'co`de' }, ' b']);
});

test('fenced code blocks keep their text and their optional language label', () => {
  assert.deepEqual(blocks('```\nlet x = 1\n```'), [{ type: 'codeblock', lang: null, text: 'let x = 1' }]);
  assert.deepEqual(blocks('```rs\nfn main() {}\n```'),
    [{ type: 'codeblock', lang: 'rs', text: 'fn main() {}' }]);
  // an unclosed fence runs to the end and keeps every line
  assert.deepEqual(blocks('```\nfirst\nsecond'),
    [{ type: 'codeblock', lang: null, text: 'first\nsecond' }]);
  assert.deepEqual(blocks('```\n```'), [{ type: 'codeblock', lang: null, text: '' }]);
});

test('lists nest one level by indentation and carry inline markup', () => {
  const ul = blocks('- a\n- b')[0];
  assert.equal(ul.type, 'ul');
  assert.deepEqual(ul.children, [{ type: 'li', children: ['a'] }, { type: 'li', children: ['b'] }]);
  assert.equal(blocks('1. a\n2. b')[0].type, 'ol');
  const nested = blocks('- top\n  - deep\n- back')[0];
  assert.equal(nested.children[0].children[1].type, 'ul', 'the nested list sits inside the item');
  assert.deepEqual(nested.children[0].children[1].children, [{ type: 'li', children: ['deep'] }]);
  assert.deepEqual(nested.children[1].children, ['back']);
  // bold inside a list item
  assert.deepEqual(blocks('- **b** x')[0].children[0].children,
    [{ type: 'strong', children: ['b'] }, ' x']);
  // an indented plain line continues the item's text
  assert.deepEqual(blocks('- one\n  two')[0].children[0].children, ['one two']);
  // the other list kind starts a new block, nothing is lost
  const mixed = blocks('- a\n1. b');
  assert.deepEqual(mixed.map((b) => b.type), ['ul', 'ol']);
});

test('quotes, rules and tables parse as blocks', () => {
  const quote = blocks('> said\n> more')[0];
  assert.equal(quote.type, 'blockquote');
  assert.deepEqual(quote.children, [{ type: 'p', children: ['said', { type: 'br' }, 'more'] }]);
  assert.deepEqual(blocks('before\n---\nafter').map((b) => b.type), ['p', 'hr', 'p']);
  const table = blocks('| a | b |\n|---|---|\n| 1 | 2 |')[0];
  assert.equal(table.type, 'table');
  assert.deepEqual(table.head.map((c) => c.children), [['a'], ['b']]);
  assert.equal(table.rows.length, 1);
  assert.deepEqual(table.rows[0].map((c) => c.children), [['1'], ['2']]);
  // a row of cells over no rule of dashes is just a paragraph
  assert.equal(blocks('| a | b')[0].type, 'p');
});

test('links are http(s) only; other schemes and relative paths stay text, brackets included', () => {
  assert.deepEqual(blocks('see [docs](https://example.com/x) now')[0].children,
    ['see ', { type: 'link', href: 'https://example.com/x', children: ['docs'] }, ' now']);
  const bare = blocks('open https://example.com/a?b=1.')[0].children;
  assert.equal(bare[1].type, 'link');
  assert.equal(bare[1].href, 'https://example.com/a?b=1');
  assert.deepEqual(bare[1].children, ['https://example.com/a?b=1']);
  assert.deepEqual(bare[2], '.');
  for (const bad of ['[x](javascript:alert(1))', '[x](data:text/html,x)', '[x](vbscript:x)',
    '[x](relative/path)', '[x](mailto:a@b.c)']) {
    const kids = blocks(bad)[0].children;
    assert.ok(kids.every((k) => typeof k === 'string'), bad);
    assert.equal(kids.join(''), bad, 'no character dropped');
  }
  assert.deepEqual(blocks('javascript:alert(1)')[0].children, ['javascript:alert(1)']);
});

test('angle brackets are text, never nodes of their own', () => {
  for (const evil of ['<script>alert(1)</script>', '<img onerror=alert(1)>', 'a < b > c']) {
    const kids = blocks(evil)[0].children;
    assert.ok(kids.every((k) => typeof k === 'string'), evil);
    assert.equal(kids.join(''), evil, 'no character dropped');
  }
});

test('a mention stays a text run for the renderer to chip, and inside code it stays literal', () => {
  assert.deepEqual(blocks('hello @sage and @tycho')[0].children, ['hello @sage and @tycho']);
  assert.deepEqual(blocks('ping `@sage` now')[0].children,
    ['ping ', { type: 'code', text: '@sage' }, ' now']);
  assert.deepEqual(blocks('```\n@sage\n```')[0].text, '@sage');
});

test('edge cases: empty input, a very long line, escapes that are not escapes', () => {
  assert.deepEqual(blocks('x'.repeat(200_000)), [{ type: 'p', children: ['x'.repeat(200_000)] }]);
  const longBold = `a **${'y'.repeat(50_000)}`;
  const kids = blocks(longBold)[0].children;
  assert.ok(kids.every((k) => typeof k === 'string'), 'an unclosed marker stays text');
  assert.equal(kids.join(''), longBold, 'no character dropped');
  assert.deepEqual(blocks('\\* not emphasis')[0].children, ['\\* not emphasis']);
});

test('a pathological body neither throws nor walks the stack', () => {
  const crafted = `${'*_'.repeat(20_000)}x${'_*'.repeat(20_000)}`;
  assert.ok(Array.isArray(blocks(crafted)[0].children));
  assert.ok(markdown('>'.repeat(10_000)).children.length > 0, 'deep quotes stay bounded');
});

test('list continuations, stray brackets and emphasis that never closes stay readable', () => {
  assert.deepEqual(blocks('- *a*\n  more'),
    [{ type: 'ul', children: [{ type: 'li', children: [{ type: 'em', children: ['a'] }, 'more'] }] }],
    'indented text after an item that ends in a node becomes a further child');
  assert.deepEqual(blocks('- a\nplain').map((b) => b.type), ['ul', 'p'],
    'an unindented plain line ends the list');
  assert.deepEqual(blocks('see [b c and more')[0].children, ['see [b c and more'], 'a bracket with no close stays text');
  assert.deepEqual(blocks('[x] and (y)')[0].children, ['[x] and (y)'], 'brackets without a link target stay text');
  assert.deepEqual(blocks('go *a *')[0].children, ['go *a *'], 'a closer after a space never closes emphasis');
});
"#;
    let tests = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch");
    let file = tests.path().join("pure.test.cjs");
    std::fs::write(&file, script).expect("write the node test");
    // A copy of the served script in a directory that says it is CommonJS, so a package.json higher
    // up (a home directory with `"type": "module"`) cannot change how node loads it.
    std::fs::write(tests.path().join("package.json"), r#"{"type":"commonjs"}"#)
        .expect("package.json");
    std::fs::copy(dir.join("pure.js"), tests.path().join("pure.js")).expect("copy the script");
    let out = Command::new("node")
        .arg("--test")
        .arg(&file)
        .env("PURE_JS", tests.path().join("pure.js"))
        .output()
        .expect("node is on the PATH: the board's pure logic is tested by running it");
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
