// Run with: node --test crates/desktop/tests/world.cjs
// Exercise the start of the shell's private world (WebView2) without a browser.
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const vm = require('node:vm');
const { test } = require('node:test');
const assert = require('node:assert/strict');

const WORLD_JS = readFileSync(join(__dirname, '../scripts/world.js'), 'utf8');

function world(proto = null) {
  const window = Object.create(proto);
  const context = vm.createContext({ window });
  const run = () => vm.runInContext(
    `(${WORLD_JS})(["__mode","__settings"], "bind", "token:", "connect", "channel")`, context);
  run();
  return { window, run };
}

test('messages wait for the channel, then arrive in order with the token', () => {
  const { window } = world();
  const got = [];
  window.__post('one');
  window.__post('two');
  window.bind = (m) => got.push(m);
  window.connect();
  window.__post('three');
  assert.deepEqual(got, ['token:one', 'token:two', 'token:three']);
  window.connect();
  assert.equal(got.length, 3, 'connecting again repeats nothing');
});

test('an element named like a shell variable is not mistaken for one', () => {
  // The browser exposes `<form id=__settings>` as window.__settings, in every world.
  const { window } = world({ __settings: { nodeName: 'FORM' }, bind: { nodeName: 'A' } });
  assert.equal(window.__settings, undefined);
  assert.doesNotThrow(() => window.__post('queued'));
});

test('running again in a reused window keeps the shell state and the queue', () => {
  const { window, run } = world();
  const got = [];
  window.__mode = 'insert';
  window.__post('early');
  run();
  window.bind = (m) => got.push(m);
  window.connect();
  assert.equal(window.__mode, 'insert');
  assert.deepEqual(got, ['token:early']);
});

test('a page that never connects cannot grow the queue without end', () => {
  const { window } = world();
  const got = [];
  for (let i = 0; i < 5000; i++) window.__post('m' + i);
  window.bind = (m) => got.push(m);
  window.connect();
  assert.ok(got.length <= 256);
});
