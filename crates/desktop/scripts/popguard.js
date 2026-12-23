// Neuters scripted cross-origin `window.open` pop-unders while blocking is on. The one
// shell script that must run in the page's own world, since it replaces a function the page
// calls; it's a function, called with its arguments (`scripts::pop_guard`).
//
// `channel` is the secret name of the window events that link it to the shell's world
// (NAVGUARD_JS, which owns the switch), or null where page and shell share one world.
// With a channel it leaves nothing on `window` for the page to find.
//
// window.open popunders are THE dominant "click anywhere → scam tab" vector on scummy
// streaming sites. The shell's native new-window handler is the primary guard (it also
// catches frames and about:blank shells); this is the in-page backstop. Runs in every
// frame, so the ad iframe's own window.open is stopped at the source.
(function (channel, on) {
  // The page can replace any built-in later; what's used after this point is kept now, so
  // it can't read the channel's name off an event or get hold of the real `window.open`.
  var apply = Reflect.apply;
  var CustomEvent = window.CustomEvent;
  if (channel) {
    var proto = CustomEvent.prototype;
    var detail = Object.getOwnPropertyDescriptor(proto, 'detail').get;
    var cancel = proto.preventDefault;
    var stop = proto.stopImmediatePropagation;
    // Chromium reuses the first empty document's window for the first real page. The guard
    // already there takes the new state and cancels the event: nothing more to install.
    var state = new CustomEvent(channel, { detail: on ? 'on' : 'off', cancelable: true });
    if (!window.dispatchEvent(state)) return;
    window.addEventListener(channel, function (e) {
      on = apply(detail, e, []) === 'on';
      apply(cancel, e, []);
      apply(stop, e, []);
    }, true);
  } else {
    if (window.__popGuard) { window.__popGuard(on); return; }
    window.__popGuard = function (v) { on = v; };
  }
  var _winOpen = window.open ? window.open.bind(window) : null;
  if (!_winOpen) return;
  var dispatch = window.dispatchEvent && window.dispatchEvent.bind(window);
  function crossOrigin(url) {
    try { return new URL(url, document.baseURI).origin !== location.origin; }
    catch (e) { return false; } // unparseable / relative → treat as same-origin (allow)
  }
  // Only the top frame reports: the shell doesn't listen in the others.
  var isTop = false;
  try { isTop = (window.top === window); } catch (e) {}
  function report(url) {
    if (!isTop) return;
    if (channel) dispatch(new CustomEvent(channel + '-blocked', { detail: String(url) }));
    else window.__post('popup-blocked:' + url);
  }
  // Except a sign-in window: a SIZED pop-up opened by a real click or key press this
  // instant (Gmail's or Google's sign-in, a "Sign in with Google" button in its iframe).
  // Pop-unders ride your clicks too, but they want a whole tab or window. The shell's
  // native handler applies the same rule with the engine's own verdict on the gesture,
  // and keeps the ad/scam domain list, so this only stops neutering what it will allow.
  function signInWindow(features) {
    var ua = typeof navigator !== 'undefined' && navigator.userActivation;
    var active = ua && ua.isActive;
    return !!active && /(^|,)\s*(width|height)\s*=/i.test(String(features || ''));
  }
  window.open = function (u, name, features) {
    if (on && (!u || crossOrigin(u)) && !signInWindow(features)) {
      report(u || 'about:blank');
      return null;
    }
    return apply(_winOpen, null, arguments);
  };
})
