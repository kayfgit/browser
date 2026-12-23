(function () {
  // Keyed on the DOCUMENT, not the window: the init script runs first against the initial
  // about:blank document, whose window Chromium reuses for the first real page, so a
  // window-keyed once-guard would leave the listeners below on that dead document.
  if (window.__navguardDoc === document) return;
  var firstRun = !window.__navguardDoc;
  window.__navguardDoc = document;
  var on = (typeof window.__adblockDefault === 'undefined') ? true : !!window.__adblockDefault;

  // Forced cross-site redirects (the "click the video → bounced to a scam" hijack) are
  // cancelled natively by the shell's intent-gate guard, which denies any cross-site TOP
  // navigation that no trusted gesture asked for — see `navguard`. The page side's job is
  // to REPORT that trusted intent (below) so genuine link clicks are allowed.
  function crossOrigin(url) {
    try { return new URL(url, document.baseURI).origin !== location.origin; }
    catch (e) { return false; } // unparseable / relative → treat as same-origin (allow)
  }
  var isTop = false;
  try { isTop = (window.top === window); } catch (e) {}
  // Cross-site navigation intent. The native guard cancels every cross-site TOP
  // navigation unless the shell just saw legitimate intent — because at the engine
  // level a forced redirect is indistinguishable from a real link click (these scripts
  // hijack your click via a synthetic <a> or a transparent overlay, so WebView2 reports
  // the jump as foreground AND user-initiated). The ONE trustworthy tell is here in the
  // DOM: a navigation is wanted only when a TRUSTED (real, isTrusted) gesture lands on
  // an actual cross-site link or form-submit control. Report exactly that; a synthetic
  // click (isTrusted=false) or a non-link overlay <div> never matches, so its redirect
  // gets no report and is cancelled. Top frame only — the frame the guard governs.
  function navTargetCrossSite(t) {
    try {
      var a = (t && t.closest) ? t.closest('a[href]') : null;
      if (a && a.href && !/^javascript:/i.test(a.href) && crossOrigin(a.href)) return true;
      var sb = (t && t.closest) ? t.closest('button,input[type=submit],input[type=image]') : null;
      if (sb) {
        var f = sb.form || ((sb.closest) ? sb.closest('form') : null);
        if (f && f.action && crossOrigin(f.action)) return true;
      }
    } catch (e) {}
    return false;
  }
  function reportIntent(t) { if (on && isTop && navTargetCrossSite(t)) window.__post('nav-intent'); }
  if (isTop) {
    // pointerdown (not click) so the report is posted BEFORE the navigation fires.
    document.addEventListener('pointerdown', function (e) {
      if (e.isTrusted) reportIntent(e.target);
    }, true);
    document.addEventListener('keydown', function (e) {
      if (e.isTrusted && (e.key === 'Enter' || e.key === ' ')) {
        reportIntent(e.target);
        reportIntent(document.activeElement);
      }
    }, true);
  }
  // The pop-under guard (POPGUARD_JS) replaces the page's `window.open`, so it runs in the
  // page's own world; this tells it whether to block, by a call where it shares this one
  // and by an event on `window` (`__guardChannel`, a name the page doesn't know) where not.
  // `adblock.redirect_guard` (sent by the shell as `window.__settings`); on until told.
  function guardOn() { return !window.__settings || window.__settings.redirectGuard !== false; }
  function tellPopGuard() {
    var block = on && guardOn();
    if (window.__popGuard) window.__popGuard(block);
    else if (window.__guardChannel) {
      window.dispatchEvent(new window.CustomEvent(window.__guardChannel, { detail: block ? 'on' : 'off' }));
    }
  }
  if (firstRun && window.__guardChannel) {
    window.addEventListener(window.__guardChannel + '-blocked', function (e) {
      if (typeof e.detail === 'string') window.__post('popup-blocked:' + e.detail.slice(0, 2048));
    });
  }
  // The shell calls this after setting `window.__settings`.
  window.__settingsChanged = tellPopGuard;

  // Live toggle from the shell (`:ads`). Also passed on to the page-side cosmetic blocker
  // where one runs (Servo, `ADBLOCK_JS`).
  window.__setAdblock = function (v) {
    on = !!v;
    tellPopGuard();
    if (window.__adblockCosmetic) window.__adblockCosmetic(on);
  };
})();
