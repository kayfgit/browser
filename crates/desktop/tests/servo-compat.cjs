// engines/servo/compat.js: console calls reach Servo without the objects that make it
// write out whole object trees until memory runs out.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const source = fs.readFileSync(
  path.join(__dirname, '../src/engines/servo/compat.js'), 'utf8');

/** Run compat.js in a page, then `script`; returns what Servo's console was given. */
function printed(script) {
  const calls = [];
  const console = {};
  for (const method of ['log', 'warn', 'error', 'info', 'debug', 'trace', 'dir', 'assert', 'group']) {
    console[method] = (...args) => { calls.push([method, ...args]); };
  }
  const page = { console, Document: function () {}, setTimeout, clearTimeout, performance };
  page.window = page;
  vm.createContext(page);
  vm.runInContext(source, page);
  vm.runInContext(script, page);
  return calls;
}

test('text and numbers are printed as they are', () => {
  assert.deepEqual(printed("console.log('%cscore', 'color: red', 45, true, null, undefined)"),
    [['log', '%cscore', 'color: red', 45, true, null, undefined]]);
});

test('an object tree is printed as one short text', () => {
  const calls = printed(`
    var tree = {}; for (var d = 0; d < 14; d++) { var up = {}; for (var i = 0; i < 12; i++) up['k' + i] = tree; tree = up; }
    tree.self = tree;
    console.warn('tree', tree, [tree, tree], function named() {}, new Map([[1, tree]]));`);
  assert.deepEqual(calls, [['warn', 'tree', '[Object]', '[Array(2)]', '[Function]', '[Map]']]);
});

test('every console method is covered, and keeps its console', () => {
  const calls = printed("['log','warn','error','info','debug','trace','dir','group'].forEach(m => console[m]({})); console.assert(false, {})");
  assert.equal(calls.length, 9);
  for (const call of calls) assert.equal(call.at(-1), '[Object]', call[0]);
  assert.equal(calls.at(-1)[1], false, 'assert still sees its condition');
});

test('errors keep their message', () => {
  const [[, text]] = printed("console.error(new TypeError('viewBox is undefined'))");
  assert.match(text, /viewBox is undefined/);
  assert.equal(typeof text, 'string');
});

test('objects that refuse to be looked at cannot break the page', () => {
  const calls = printed(`
    var no = () => { throw new Error('no') };
    console.log(new Proxy({}, { get: no, getPrototypeOf: no, ownKeys: no }), Object.create(null));`);
  assert.deepEqual(calls, [['log', '[object]', '[Object]']]);
});
