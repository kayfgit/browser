// Run with: node --test crates/desktop/tests/navguard.cjs
// Exercise the injected redirect/popup guard without starting a browser.
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const vm = require('node:vm');
const { test } = require('node:test');
const assert = require('node:assert/strict');

const NAVGUARD_JS = readFileSync(join(__dirname, '../scripts/navguard.js'), 'utf8');
const POPGUARD_JS = readFileSync(join(__dirname, '../scripts/popguard.js'), 'utf8');

function doc() {
  const listeners = {};
  return {
    listeners,
    baseURI: 'https://site.test/page',
    addEventListener(type, fn) { (listeners[type] = listeners[type] || []).push(fn); },
  };
}

// A top-level window on https://site.test whose real `window.open` records its calls.
function page() {
  const messages = [];
  const opened = [];
  const window = {
    __post(m) { messages.push(m); },
    open(u) { opened.push(u); return {}; },
  };
  window.top = window;
  const context = vm.createContext({ window, document: doc(), location: { origin: 'https://site.test' }, URL });
  // As an engine with one world for page and shell composes them (Servo).
  const run = () => vm.runInContext(
    `(${POPGUARD_JS})(null, ${window.__adblockDefault !== false});\n${NAVGUARD_JS}`, context);
  return { context, window, messages, opened, run };
}

test('cross-origin window.open is neutered and reported while blocking is on', () => {
  const p = page();
  p.run();
  assert.equal(p.window.open('https://ads.test/pop'), null);
  assert.notEqual(p.window.open('/same-site'), null);
  assert.deepEqual(p.opened, ['/same-site']);
  assert.deepEqual(p.messages, ['popup-blocked:https://ads.test/pop']);
});

test('adblock.redirect_guard off lets pop-ups through while blocking stays on', () => {
  const p = page();
  p.run();
  p.window.__settings = { redirectGuard: false };
  p.window.__settingsChanged();
  assert.notEqual(p.window.open('https://ads.test/pop'), null);
  assert.deepEqual(p.messages, []);
});

test('the shell toggle turns the guard off and is passed on to a cosmetic blocker', () => {
  const p = page();
  const cosmetic = [];
  p.window.__adblockCosmetic = (v) => cosmetic.push(v);
  p.run();
  p.window.__setAdblock(false);
  p.window.open('https://elsewhere.test/');
  assert.deepEqual(p.opened, ['https://elsewhere.test/']);
  assert.deepEqual(cosmetic, [false]);
});

test('a document starting off stays off, and a reused window follows the new document', () => {
  const p = page();
  p.window.__adblockDefault = true;
  p.run();
  // Chromium reuses the initial document's window for the first real page: the script
  // runs again for the new document, which must re-attach its listeners and adopt its
  // own starting state — without wrapping `window.open` a second time.
  const wrapped = p.window.open;
  p.context.document = doc();
  p.window.__adblockDefault = false;
  p.run();
  assert.equal(p.window.open, wrapped);
  assert.ok(p.context.document.listeners.pointerdown, 'listeners re-attached to the new document');
  p.window.open('https://elsewhere.test/');
  assert.deepEqual(p.opened, ['https://elsewhere.test/']);
});

test('a trusted press on a cross-site link reports navigation intent', () => {
  const p = page();
  p.run();
  const link = { href: 'https://other.test/', closest: (s) => (s === 'a[href]' ? link : null) };
  p.context.document.listeners.pointerdown[0]({ isTrusted: true, target: link });
  p.context.document.listeners.pointerdown[0]({ isTrusted: false, target: link });
  assert.deepEqual(p.messages, ['nav-intent']);
});

// Sign-in windows (Gmail's, "Sign in with Google"): a sized pop-up opened by a real
// click this instant gets through; a pop-under riding a click wants a whole window.
function withActivation(p, isActive) {
  p.context.navigator = { userActivation: { isActive } };
}

test('a sized pop-up opened by a real click gets through while blocking is on', () => {
  const p = page();
  withActivation(p, true);
  p.run();
  assert.notEqual(p.window.open('https://accounts.test/signin', 'signin', 'width=500,height=600'), null);
  assert.deepEqual(p.opened, ['https://accounts.test/signin']);
  assert.deepEqual(p.messages, []);
});

test('a click-driven pop-under without a size is still neutered', () => {
  const p = page();
  withActivation(p, true);
  p.run();
  assert.equal(p.window.open('https://ads.test/pop'), null);
  assert.equal(p.window.open('https://ads.test/pop', '_blank', 'noopener'), null);
  assert.deepEqual(p.opened, []);
});

test('a sized pop-up nobody clicked for is still neutered', () => {
  const p = page();
  withActivation(p, false);
  p.run();
  assert.equal(p.window.open('https://ads.test/pop', 'x', 'width=500,height=600'), null);
  assert.deepEqual(p.opened, []);
});

// WebView2: `window.open` belongs to the page's world, the rest runs in the shell's. The
// two windows are one event target with separate properties.
function worlds() {
  const target = new EventTarget();
  const messages = [];
  const opened = [];
  const make = (props) => {
    const window = Object.assign({
      addEventListener: target.addEventListener.bind(target),
      dispatchEvent: target.dispatchEvent.bind(target),
      CustomEvent,
    }, props);
    window.top = window;
    return vm.createContext({ window, document: doc(), location: { origin: 'https://site.test' }, URL });
  };
  const pageWorld = make({ open(u) { opened.push(u); return {}; } });
  const shell = make({ __post(m) { messages.push(m); }, __guardChannel: 'secret' });
  const loadPage = (on) => vm.runInContext(`(${POPGUARD_JS})("secret", ${on})`, pageWorld);
  loadPage(true);
  vm.runInContext(NAVGUARD_JS, shell);
  return { page: pageWorld.window, shell: shell.window, messages, opened, loadPage };
}

test('the pop-up guard follows the shell across worlds and leaves no names in the page', () => {
  const w = worlds();
  assert.deepEqual(Object.keys(w.page).filter((k) => k.startsWith('__')), []);
  assert.equal(w.page.open('https://ads.test/pop'), null);
  assert.deepEqual(w.messages, ['popup-blocked:https://ads.test/pop']);
  w.shell.__setAdblock(false);
  assert.notEqual(w.page.open('https://elsewhere.test/'), null);
  w.shell.__setAdblock(true);
  w.shell.__settings = { redirectGuard: false };
  w.shell.__settingsChanged();
  assert.notEqual(w.page.open('https://elsewhere.test/'), null);
});

test('a reused window keeps one pop-up guard across worlds', () => {
  const w = worlds();
  const wrapped = w.page.open;
  w.loadPage(false);
  assert.equal(w.page.open, wrapped);
  assert.notEqual(w.page.open('https://elsewhere.test/'), null);
});

test('a page that replaces built-in functions does not learn the guard\'s secret name', () => {
  const w = worlds();
  const learned = [];
  const saved = [];
  const spy = (proto, name, key) => {
    const native = Object.getOwnPropertyDescriptor(proto, name);
    saved.push([proto, name, native]);
    Object.defineProperty(proto, name, { ...native, [key]: function (...args) {
      learned.push(this && this.type, ...args.map((a) => a && a.type));
      return native[key].apply(this, args);
    } });
  };
  spy(Event.prototype, 'preventDefault', 'value');
  spy(Event.prototype, 'stopImmediatePropagation', 'value');
  spy(CustomEvent.prototype, 'detail', 'get');
  try {
    w.shell.__setAdblock(false);
    w.shell.__setAdblock(true);
  } finally {
    for (const [proto, name, native] of saved) Object.defineProperty(proto, name, native);
  }
  assert.deepEqual(learned.filter((t) => t === 'secret'), []);
  assert.equal(w.page.open('https://ads.test/pop'), null, 'and it still follows the switch');
});
