
(function () {
  // Re-run per DOCUMENT, not once per window. wry injects init scripts on "document
  // created", which can fire first against the INITIAL EMPTY (about:blank) document —
  // and Chromium then REUSES that window for the first real page. A window-keyed
  // once-guard left every `document.addEventListener` below attached to that dead
  // initial document (and the old history wrapper bound to its stale History, whose
  // pushState then throws SecurityError — the "YouTube SPA navigation dies at the
  // progress bar" bug). Keying the guard on the document re-wires the listeners for
  // the real page; window-level work (window listeners, the History.prototype patch)
  // still runs once per window via `firstRun`.
  if (window.__shellBridge === document) return;
  var firstRun = !window.__shellBridge;
  window.__shellBridge = document;
  if (typeof window.__mode === 'undefined') window.__mode = 'normal';
  function post(m) { window.__post(m); }
  // The shell's settings this page acts on (`window.__settings`, sent with each new
  // document and whenever one changes). A flag not sent yet reads as on.
  function setting(name) { return !window.__settings || window.__settings[name] !== false; }
  function editable(el) {
    if (!el) return false;
    var tag = el.tagName;
    if (tag === 'TEXTAREA' || tag === 'SELECT') return true;
    if (tag === 'INPUT') {
      var t = (el.getAttribute('type') || 'text').toLowerCase();
      return ['button','submit','reset','checkbox','radio','file','image','range','color','hidden']
        .indexOf(t) === -1;
    }
    return !!el.isContentEditable;
  }
  // The focused element, looking inside shadow roots: for a field in a web component
  // (Reddit's search box) `document.activeElement` is only the outermost host, which
  // isn't editable, so Insert would end the moment the field took focus.
  function deepActive() {
    var a = document.activeElement;
    while (a && a.shadowRoot && a.shadowRoot.activeElement) a = a.shadowRoot.activeElement;
    return a;
  }
  // An event's real target: events leaving a shadow root are retargeted to its host.
  function origin(e) {
    return (e.composedPath && e.composedPath()[0]) || e.target;
  }
  // A page can dispatch any event it likes; those say so here. (`undefined` is an engine
  // that has no such property.)
  function madeUp(e) { return e.isTrusted === false; }
  document.addEventListener('keydown', function (e) {
    if (madeUp(e)) return;
    var m = window.__mode;
    if (m === 'insert') {
      // Light field typing: Esc leaves. Ctrl+V is left alone so it pastes into the field
      // (to enter passthrough, leave Insert first, then Ctrl+V).
      //
      // The Esc is NOT swallowed: the page sees it too, so a search popup or dropdown
      // tied to the field closes the way it would in any browser (GitHub's search box).
      // Once the page has handled it, the field is left as well — blurred, so its caret
      // and any focus-bound UI go away — and the shell takes the keyboard back.
      if (e.key === 'Escape' && !e.shiftKey) {
        // `modes.esc_reaches_page` off: the page never sees the Esc that leaves Insert.
        if (!setting('escToPage')) { e.preventDefault(); e.stopImmediatePropagation(); }
        setTimeout(function () {
          if (window.__mode !== 'insert') return;
          // Normal before the blur, so the focusout below doesn't report a second exit.
          window.__mode = 'normal';
          var a = deepActive();
          if (a && editable(a) && a.blur) a.blur();
          post('insert-escape');
        }, 0);
      }
    } else if (m === 'passthrough') {
      // Sticky: only Ctrl+S or Shift+Esc leaves. Plain Esc is left for the page (a web
      // SSH/vim needs it), so passthrough survives clicks, focus changes and bare Esc.
      if ((e.ctrlKey && (e.key === 's' || e.key === 'S')) || (e.key === 'Escape' && e.shiftKey)) {
        e.preventDefault(); e.stopPropagation(); post('leave-passthrough');
      }
    }
  }, true);
  // Insert auto-leaves when focus leaves the field (clicking / tabbing away). A
  // fullscreen transition also shuffles focus (e.g. onto a video element), so suppress
  // the auto-leave while an element is fullscreen and for a short beat around every
  // fullscreen change — otherwise a page that fullscreens right after you focus a field
  // would drop Insert spuriously. `__fsChangeAt` is stamped by `fsPost` below. (Sticky
  // passthrough never auto-leaves — only Ctrl+S / Shift+Esc — so it's unaffected here.)
  var __fsChangeAt = 0;
  document.addEventListener('focusout', function () {
    if (window.__mode !== 'insert') return;
    setTimeout(function () {
      if (document.fullscreenElement || Date.now() - __fsChangeAt < 700) return;
      var a = deepActive();
      if (!a || !editable(a)) post('insert-blur');
    }, 0);
  }, true);
  // In Normal mode the shell owns the keyboard. A click — or a script calling
  // .focus() (common on SPAs like YouTube Shorts) — can move OS keyboard focus
  // into the page and lock the user out of shell keys (':' / Esc). Bounce it back
  // to the shell. Throttled so a page that keeps re-grabbing focus can't spin.
  var __lastGrab = 0;
  function grabBack() {
    if (window.__mode && window.__mode !== 'normal') return;
    var now = Date.now();
    if (now - __lastGrab < 200) return;
    __lastGrab = now;
    // Defer past the current gesture so the webview has actually taken focus by
    // the time the shell calls SetFocus to take it back (avoids a focus race).
    setTimeout(function () { post('grab-focus'); }, 0);
  }
  // What a Normal-mode click at `t` should do with keyboard focus:
  //   'field' → the shell enters Insert so you can type;
  //   'ctrl'  → a control/menu/link: let the PAGE keep focus so its popover stays
  //             open (a blanket grab-back blurs component menus shut);
  //   ''      → empty page area: the shell reclaims the keyboard.
  function classify(t) {
    if (!t || !t.closest) return '';
    var field = t.closest('input,textarea,[contenteditable]');
    if (field && editable(field)) return 'field';
    var ctrl = t.closest(
      "a[href],button,select,summary,label,[role='button'],[role='link']," +
      "[role='menuitem'],[role='tab'],[role='checkbox'],[role='radio']," +
      "[role='option'],[role='switch'],[role='combobox']," +
      "[onclick],[tabindex]:not([tabindex='-1'])");
    // Component frameworks (YouTube, Gmail, …) wire clicks onto custom elements
    // with addEventListener and none of the above attributes, so the selector
    // misses them and a fall-through to grabBack() blurred the webview the
    // instant you clicked — snapping the control's just-opened menu/popover shut
    // (the "can't press YouTube buttons; a double-click opens then closes" bug).
    // Such controls almost always style themselves `cursor: pointer`, so treat
    // that as the catch-all clickability signal and let the PAGE keep focus.
    if (!ctrl && t.nodeType === 1) {
      try { if (getComputedStyle(t).cursor === 'pointer') ctrl = t; } catch (_) {}
    }
    return ctrl ? 'ctrl' : '';
  }
  // Act on the click (the END of the gesture, so the page's own handlers run first).
  // The keyboard hook takes the keyboard back from a hold on Esc or on any shell key,
  // and from a script `.focus()` (no click) on the next key.
  function onClick(e) {
    // Hint mode's own click counts where it had to dispatch one.
    if (madeUp(e) && !window.__hintFiring) return;
    if (window.__mode && window.__mode !== 'normal') return;
    var kind = classify(origin(e));
    if (kind === 'field') { post('page-edit'); return; }
    if (kind === 'ctrl') { post('page-hold'); return; }
    grabBack();
  }
  document.addEventListener('click', onClick, true);
  // A real pointer press anywhere in this page tells the shell to focus THIS pane
  // (when split). Fired on pointerdown — before any link navigation — so clicking a
  // non-focused web pane switches focus to it instead of stranding the keyboard.
  // It ALSO opens the shell's mid-gesture focus grace (see `page_gesture_at`).
  document.addEventListener('pointerdown', function (e) {
    // Hint mode dispatches synthetic pointer events to activate page controls.
    // They must not select the pane under the unrelated physical mouse cursor.
    if (!e.isTrusted) return;
    // Hint mode's trusted clicks land on the hinted element, not under the mouse.
    if (Date.now() - (window.__hintClickAt || 0) > 1000) post('pane-click');
    // Report a control press HERE, at the start of the gesture, not on the click that
    // ends it. The webview takes OS keyboard focus on mousedown, and the shell's
    // periodic reclaim poll pulls it straight back unless it has been told the page
    // should keep it — so reporting only at `click` left the entire press as a window
    // in which the page could be blurred mid-gesture. A press held even slightly (or
    // a control whose menu opens asynchronously, like YouTube's account avatar, which
    // fetches its menu before showing it) lost focus in that window and the popover
    // never appeared: the button looked dead. Posting at pointerdown closes it.
    if (window.__mode && window.__mode !== 'normal') return;
    if (classify(origin(e)) === 'ctrl') { __ctrlPressAt = Date.now(); post('page-hold'); }
  }, true);
  // Ctrl+drag takes this pane out into a window of its own (`:detach` by mouse; see
  // the shell's detach.rs): a press with Ctrl held that then moves far enough tells
  // the shell once, and the shell follows the pointer from there. A Ctrl+click that
  // doesn't move (open a link in a new tab) stays a click.
  var __paneDrag = null;
  document.addEventListener('pointerdown', function (e) {
    __paneDrag = (e.isTrusted && e.button === 0 && e.ctrlKey) ? { x: e.screenX, y: e.screenY } : null;
  }, true);
  document.addEventListener('pointermove', function (e) {
    if (!__paneDrag || madeUp(e)) return;
    if (!(e.buttons & 1)) { __paneDrag = null; return; }
    if (Math.hypot(e.screenX - __paneDrag.x, e.screenY - __paneDrag.y) < 24) return;
    __paneDrag = null;
    post('pane-drag');
  }, true);
  document.addEventListener('pointerup', function () { __paneDrag = null; }, true);
  // A control that moves focus into a text field (a search icon that opens a search
  // box) means the user is about to type there: enter Insert, exactly as if the field
  // had been clicked. Otherwise the keyboard hook would treat those keystrokes as shell
  // commands. Limited to just after a real press on a control, so a page autofocusing
  // an input by itself never flips the mode.
  var __ctrlPressAt = 0;
  document.addEventListener('focusin', function (e) {
    if (window.__mode && window.__mode !== 'normal') return;
    if (Date.now() - __ctrlPressAt > 1500 || !editable(origin(e))) return;
    __ctrlPressAt = 0;
    post('page-edit');
  }, true);
  // Normal mode means the shell owns the keyboard, but after a click on a page control
  // (or a script .focus(), or an SPA navigation) the PAGE holds it, and every key went
  // to the page: the "frozen command bar" bug. A key reaching the page in Normal mode
  // is therefore a shell key that took a wrong turn. Hand it to the shell, which takes
  // focus back and replays it (`shell-key:<keyCode>,<shift>,<ctrl>`), so `:` opens
  // the command bar on the first press. Keys that drive the page's own menus and
  // focus (arrows, Enter, Space, Tab, paging) and the usual editing chords stay with
  // the page; Esc just returns the keyboard; typing into a field enters Insert.
  // Window + capture: runs before any of the page's own key handlers.
  var PAGE_KEYS = {
    Tab: 1, Enter: 1, ' ': 1, PageUp: 1, PageDown: 1, Home: 1, End: 1,
    ArrowUp: 1, ArrowDown: 1, ArrowLeft: 1, ArrowRight: 1
  };
  var MODIFIERS = { Shift: 1, Control: 1, Alt: 1, Meta: 1, AltGraph: 1, CapsLock: 1, NumLock: 1, ScrollLock: 1 };
  // Ctrl+Insert is the other copy chord (what clipboard tools send to grab a selection).
  var EDIT_CHORDS = { a: 1, c: 1, x: 1, z: 1, y: 1, insert: 1 };
  function shellKey(e) {
    if ((window.__mode || 'normal') !== 'normal' || !e.isTrusted) return;
    if (e.altKey || e.metaKey || MODIFIERS[e.key]) return;
    if (e.ctrlKey && EDIT_CHORDS[(e.key || '').toLowerCase()]) return;
    if (editable(origin(e))) { post('page-edit'); return; }
    if (PAGE_KEYS[e.key] && !e.ctrlKey) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    if (e.key === 'Escape') { post('reclaim'); return; }
    post('shell-key:' + e.keyCode + ',' + (e.shiftKey ? 1 : 0) + ',' + (e.ctrlKey ? 1 : 0));
  }
  // Alt+Tab back into the browser can deliver the Tab that finished the switch to the
  // page, moving its focus. Swallow a lone Tab right after the window regains focus
  // (the shell has the same guard for keys it receives itself).
  var __focusAt = 0;
  function strayTab(e) {
    if (e.key === 'Tab' && !e.altKey && !e.ctrlKey && Date.now() - __focusAt < 300) {
      e.preventDefault();
      e.stopImmediatePropagation();
    }
  }
  if (firstRun) {
    window.addEventListener('focus', function () { __focusAt = Date.now(); });
    window.addEventListener('keydown', strayTab, true);
    window.addEventListener('keydown', shellKey, true);
  }
  // Glance (see the shell's glance.rs). Behind an open glance the page is dimmed; a
  // click on the dimmed page closes the glance.
  window.__glanceDim = function (on) {
    var dim = document.getElementById('__glance_dim');
    if (!on) { if (dim) dim.remove(); return; }
    if (dim) return;
    dim = document.createElement('div');
    dim.id = '__glance_dim';
    dim.style.cssText = 'position:fixed;inset:0;z-index:2147483646;background:rgba(0,0,0,.55);';
    dim.addEventListener('click', function (e) {
      e.stopPropagation();
      if (madeUp(e)) return;
      post('glance-close');
    }, true);
    (document.fullscreenElement || document.documentElement).appendChild(dim);
  };
  // With glance-on-click on (`:glance clicks on`, set by the shell on each document as
  // `__glanceClicks`), a plain click on a link opens it in a glance instead of here.
  // Captured before the page's own handlers so its router doesn't navigate too. Never
  // inside a glance (links there follow normally), never with a modifier held (a
  // Ctrl+click keeps its usual meaning), and not in passthrough, where the page owns
  // everything.
  function glanceClick(e) {
    if (!window.__glanceClicks || window.__glanceInGlance || !setting('glance')) return;
    if (!e.isTrusted || e.button !== 0 || e.defaultPrevented) return;
    if (e.ctrlKey || e.shiftKey || e.altKey || e.metaKey) return;
    if (window.__mode === 'passthrough') return;
    var t = origin(e);
    var a = t && t.closest ? t.closest('a[href]') : null;
    if (!a || a.hasAttribute('download') || !/^https?:/i.test(a.href)) return;
    // A same-page jump (#section) scrolls as usual.
    if (a.href.split('#')[0] === location.href.split('#')[0] && a.href.indexOf('#') !== -1) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    post('glance-open:' + a.href);
  }
  document.addEventListener('click', glanceClick, true);
  // A link dragged onto the page — from another app, or from this page — opens in a
  // new tab instead of replacing the page (the browser's default). Only once the page
  // has passed on it: listeners on `window` in the bubble phase run after the page's
  // own, so an upload zone or a list that takes dropped links keeps them, and a text
  // field still gets the link typed in. The `dragover` cancel is what makes the drop
  // event fire at all; during a drag only the data's types are readable.
  var __linkDragAt = 0;
  function linkDrag(e) {
    var dt = e.dataTransfer;
    var types = dt && dt.types ? Array.prototype.slice.call(dt.types) : [];
    return types.indexOf('text/uri-list') !== -1 && types.indexOf('Files') === -1 &&
      !editable(origin(e));
  }
  function droppedLink(dt) {
    var list = (dt.getData('text/uri-list') || '').split(/\r?\n/);
    for (var i = 0; i < list.length; i++) {
      var u = list[i].trim();
      if (u && u.charAt(0) !== '#' && /^https?:/i.test(u)) return u;
    }
    return '';
  }
  if (firstRun) {
    window.addEventListener('dragover', function (e) {
      if (!madeUp(e) && !e.defaultPrevented && linkDrag(e)) {
        e.preventDefault();
        try { e.dataTransfer.dropEffect = 'link'; } catch (_) {}
        // The shell only opens a dropped link if it saw the drag (see page_trust.rs).
        if (setting('dropLinks') && Date.now() - __linkDragAt > 250) { __linkDragAt = Date.now(); post('link-drag'); }
      }
    });
    window.addEventListener('drop', function (e) {
      if (madeUp(e) || e.defaultPrevented || !linkDrag(e) || !setting('dropLinks')) return;
      var url = droppedLink(e.dataTransfer);
      if (!url) return;
      e.preventDefault();
      post('drop-link:' + url);
    });
  }
  // Link-hover readout: report the href under the pointer so the shell can show it
  // on the right of the command bar (like a browser status bar). Posted only when
  // the target link CHANGES (mouseover bubbles, so this is event-delegated and
  // cheap); cleared when the pointer leaves a link or the document entirely.
  var __hoverHref = '';
  function reportHover(href) {
    if (href === __hoverHref) return;
    __hoverHref = href;
    post('link-hover:' + href);
  }
  document.addEventListener('mouseover', function (e) {
    if (madeUp(e)) return;
    var a = (e.target && e.target.closest) ? e.target.closest('a[href]') : null;
    var href = (a && a.href && !/^javascript:/i.test(a.href)) ? a.href : '';
    reportHover(href);
  }, true);
  document.addEventListener('mouseout', function (e) {
    // Leaving an element with no related link target underneath clears the readout.
    var to = e.relatedTarget;
    var a = (to && to.closest) ? to.closest('a[href]') : null;
    if (!a) reportHover('');
  }, true);
  if (firstRun) window.addEventListener('blur', function () { reportHover(''); });
  // Tell the shell once the page is up so it can reclaim keyboard focus — works
  // for both URL and with_html content, independent of native load events.
  if (firstRun) window.addEventListener('load', function (e) { if (!madeUp(e)) post('page-ready'); });
  // Mirror HTML fullscreen (e.g. clicking YouTube's fullscreen button) to the
  // shell: it fullscreens the window so the page fills the screen and the bars
  // hide. wry exposes no native fullscreen-element event on Windows, so we detect
  // it here. (`webkit`-prefixed for older players that fire only that.)
  function fsPost() { __fsChangeAt = Date.now(); post(document.fullscreenElement ? 'fs-enter' : 'fs-exit'); }
  document.addEventListener('fullscreenchange', fsPost);
  document.addEventListener('webkitfullscreenchange', fsPost);
  // A cursor the page hides once the pointer goes still (YouTube's player, `cursor:
  // none` as its controls fade) stayed visible while the shell held the keyboard:
  // Chromium only applies a cursor change while it handles mouse input or has focus.
  // For a while after the pointer stops, check what the page wants under it and tell
  // the shell, which can hide it (`cursor:1`, `cursor:0` if the page shows it again).
  // The next real move hands the cursor back to Chromium, so the state resets there.
  var __curX = -1, __curY = -1, __curHidden = false, __curTimer = 0, __curChecks = 0;
  function cursorCheck() {
    __curTimer = 0;
    var m = window.__mode;
    if (__curX < 0 || m === 'insert' || m === 'passthrough') return;
    var el = document.elementFromPoint(__curX, __curY), hidden = false;
    try { hidden = !!el && getComputedStyle(el).cursor === 'none'; } catch (_) {}
    if (hidden !== __curHidden) { __curHidden = hidden; post('cursor:' + (hidden ? 1 : 0)); }
    if (++__curChecks < 20) __curTimer = setTimeout(cursorCheck, 500);
  }
  document.addEventListener('mousemove', function (e) {
    if (madeUp(e)) return;
    __curX = e.clientX; __curY = e.clientY; __curHidden = false; __curChecks = 0;
    if (!__curTimer) __curTimer = setTimeout(cursorCheck, 500);
  }, { capture: true, passive: true });
  document.addEventListener('mouseout', function (e) { if (!e.relatedTarget) __curX = -1; }, true);
  // Right-click menu: WebView2's default menu is full of options that don't work
  // here (and flickered shut). Replace it with our own, built from what is actually
  // under (or selected by) the pointer: Copy for a text selection, and for a link
  // "Open in new tab" (`hint-open`) plus "Copy link address". Copy items hand the
  // text to the SHELL over IPC (`clip:`) — the page can't reach the real clipboard
  // in Normal mode, and the shell owns it anyway (`y`, caret yank, terminal select).
  // "View page source" and "Inspect" are always offered.
  // Ctrl+C / Ctrl+Insert while the SHELL holds the keyboard (Normal mode, the `v`
  // caret): the shell asks for the page's selection and copies it. Same-origin
  // frames and a text field's own selection count; a collapsed caret copies nothing.
  window.__copySelection = function () {
    var doc = document, a = deepActive(), text = '';
    try {
      while (a && a.tagName === 'IFRAME' && a.contentDocument) {
        doc = a.contentDocument;
        a = doc.activeElement;
      }
      if (a && typeof a.selectionStart === 'number' && a.selectionEnd > a.selectionStart) {
        text = a.value.slice(a.selectionStart, a.selectionEnd);
      } else {
        text = String(doc.getSelection ? doc.getSelection() : '');
      }
    } catch (err) {}
    if (text.trim()) post('clip:' + text);
  };
  var __ctxMenu = null;
  function ctxClose() { if (__ctxMenu) { __ctxMenu.remove(); __ctxMenu = null; } }
  document.addEventListener('contextmenu', function (e) {
    if (madeUp(e) || window.__shellNativeContextMenu || !setting('ownMenu')) return;
    // Where the shell itself holds back the native menu (WebView2, see its menu.rs) the
    // event needs no cancelling, so what the page did with it shows once it's over.
    if (window.__shellHoldsMenu) {
      ctxClose();
      setTimeout(function () { ctxTurn(e, e.defaultPrevented); }, 0);
      return;
    }
    // A page with its own right-click menu (YouTube's player) says so by cancelling the
    // event in its handler, which runs after this one; then only its menu should show.
    // Note whether it does, cancel the broken native menu ourselves either way, and
    // build ours once the page's handlers have run — only if the page left it to us.
    var cancel = e.preventDefault;
    var pageMenu = false;
    e.preventDefault = function () { pageMenu = true; return cancel.call(e); };
    cancel.call(e);
    ctxClose();
    setTimeout(function () { ctxTurn(e, pageMenu); }, 0);
  }, true);
  function ctxTurn(e, pageMenu) {
    if (!pageMenu) { ctxOpen(e); return; }
    // The page's menu closes when the page loses focus, which the shell's focus
    // reclaim does within a second: let the page keep it, as for a control click.
    if (!window.__mode || window.__mode === 'normal') post('page-hold');
  }
  function ctxOpen(e) {
    var items = [];
    var sel = '';
    try { sel = String(window.getSelection ? window.getSelection() : ''); } catch (err) {}
    if (sel.trim()) items.push(['Copy', 'clip:' + sel]);
    var a = e.target && e.target.closest ? e.target.closest('a[href]') : null;
    var href = (a && a.href && !/^javascript:/i.test(a.href)) ? a.href : null;
    if (href) {
      items.push(['Open in new tab', 'hint-open:' + href]);
      if (setting('glance')) items.push(['Open in glance', 'glance-open:' + href]);
      items.push(['Copy link address', 'clip:' + href]);
    }
    var img = e.target && e.target.closest ? e.target.closest('img[src]') : null;
    var isrc = img ? (img.currentSrc || img.src) : '';
    if (isrc && !/^data:/i.test(isrc)) items.push(['Copy image address', 'clip:' + isrc]);
    items.push(['View page source', 'view-source']);
    items.push(['Inspect', 'inspect']);
    var menu = document.createElement('div');
    menu.style.cssText = 'position:fixed;z-index:2147483647;left:' + e.clientX + 'px;top:' +
      e.clientY + 'px;background:#222;color:#eee;font:13px sans-serif;border:1px solid #444;' +
      'border-radius:4px;padding:4px 0;box-shadow:0 2px 8px rgba(0,0,0,.5);min-width:150px;';
    items.forEach(function (spec) {
      var item = document.createElement('div');
      item.textContent = spec[0];
      item.style.cssText = 'padding:6px 14px;white-space:nowrap;cursor:pointer;';
      item.addEventListener('mouseenter', function () { item.style.background = '#0a84ff'; });
      item.addEventListener('mouseleave', function () { item.style.background = ''; });
      item.addEventListener('click', function (ev) {
        ev.stopPropagation();
        if (madeUp(ev)) return;
        ctxClose(); post(spec[1]);
      });
      menu.appendChild(item);
    });
    // Clamp to the viewport so a menu near the edges stays fully on-screen.
    document.documentElement.appendChild(menu);
    var r = menu.getBoundingClientRect();
    if (r.right > innerWidth) menu.style.left = Math.max(0, innerWidth - r.width) + 'px';
    if (r.bottom > innerHeight) menu.style.top = Math.max(0, innerHeight - r.height) + 'px';
    __ctxMenu = menu;
  }
  // Dismiss the menu on an outside click (but not a click INSIDE it — that path
  // runs the item's own handler), on scroll, or Escape. (No window-blur close: the
  // shell's focus-reclaim blurs the webview routinely, which would shut it early.)
  document.addEventListener('click', function (e) {
    if (__ctxMenu && !__ctxMenu.contains(e.target)) ctxClose();
  }, true);
  document.addEventListener('scroll', ctxClose, true);
  document.addEventListener('keydown', function (e) { if (e.key === 'Escape') ctxClose(); }, true);
  // SPA navigations (history.pushState / back-forward / hash jumps) never fire a
  // page-load event, so without this the shell never sees the URL change and H/L
  // has no back-stack to walk (YouTube video → video, for one). Report them over
  // IPC: 'url-changed' records a back/forward step, 'url-replaced' only syncs the
  // shown URL (replaceState adds no history entry — recording it would spam the
  // stack with scroll/query rewrites and drift from the engine's own history).
  //
  // Chromium's Navigation API reports each of them without touching the page. Elsewhere,
  // patch History.PROTOTYPE with a dynamic `this` — NEVER `history.pushState
  // .bind(history)`. An instance-bound wrapper captured on the initial empty
  // document keeps validating URLs against that stale `about:blank` document after
  // Chromium reuses the window for the real page, so the page's own pushState
  // throws SecurityError and its SPA router dies mid-navigation (YouTube: red bar
  // stuck at ~75%, URL never updates, page half-hydrated). The prototype method
  // with the caller's own `this` always resolves against the live document.
  if (firstRun && window.navigation && window.navigation.addEventListener) {
    window.navigation.addEventListener('currententrychange', function (e) {
      if (e.navigationType) post(e.navigationType === 'replace' ? 'url-replaced' : 'url-changed');
    });
  } else if (firstRun) {
    var __pushState = History.prototype.pushState;
    var __replaceState = History.prototype.replaceState;
    History.prototype.pushState = function () {
      var r = __pushState.apply(this, arguments); post('url-changed'); return r;
    };
    History.prototype.replaceState = function () {
      var r = __replaceState.apply(this, arguments); post('url-replaced'); return r;
    };
    window.addEventListener('popstate', function () { post('url-changed'); });
    window.addEventListener('hashchange', function () { post('url-changed'); });
  }
})();
