// The start of the shell's private world in a WebView2 page (`engines/webview2/world.rs`
// calls this with its arguments): the page's scripts and these share the document but not
// `window`, so a page can neither see nor call anything defined here.
(function (names, binding, token, connect, guardChannel) {
  var own = Object.prototype.hasOwnProperty;
  // The one thing a page can put on this `window`: an element with an id or name shows up
  // as a property of that name. A property of our own hides it.
  names.forEach(function (name) { if (!own.call(window, name)) window[name] = undefined; });
  // Chromium reuses the first empty document's window for the first real page.
  if (window.__post) return;
  window.__guardChannel = guardChannel;
  // The shell adds the function `binding` a moment after the document starts, then calls
  // `connect`; until then messages wait here. The token proves a message came from this
  // world: the shell drops any without it.
  var waiting = [];
  window.__post = function (message) {
    message = token + message;
    if (own.call(window, binding)) window[binding](message);
    else if (waiting.length < 256) waiting.push(message);
  };
  Object.defineProperty(window, connect, {
    value: function () {
      waiting.splice(0).forEach(function (message) { window[binding](message); });
    }
  });
})
