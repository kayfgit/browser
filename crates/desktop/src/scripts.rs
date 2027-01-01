//! The JavaScript the browser injects into pages, one file each under
//! `crates/desktop/scripts/`. Every web view gets `BRIDGE_JS`, `FIND_JS`, `CARET_JS` and
//! `FEATURES_JS`; WebView2 and Servo views also `NAVGUARD_JS` and the pop-up guard
//! ([`pop_guard`]); Servo views `ADBLOCK_JS`; `RESEARCH_JS` only in `:research` tabs;
//! `HINT_JS` and `SCROLL_JS` on demand.
//!
//! On WebView2 all but the pop-up guard run in a private world the page can't reach
//! (`engines::webview2::world`), and so do Gecko's (`engines/gecko/app/content/frame.js`) and WebKit's (`engines/webkit/bundle.rs`).
//! Servo and Trident have no such thing: there the scripts share the page's `window`, so
//! what they post is only a claim (see `page_trust`).
//!
//! They post to the shell with `window.__post(string)`, which each engine provides.

/// Injected into every page: the page half of the mode system. It reads a synchronous
/// `window.__mode` flag (kept in sync by the shell) and, per mode, handles the keys
/// the shell owns: in `insert`, Esc leaves (and leaving the field ends Insert); in
/// `passthrough`, only Ctrl+S / Shift+Esc leave; in `normal`, a key that reaches the
/// page is handed back to the shell (`shell-key:`, see `shellKey`). It also reports
/// clicks (field → Insert, control → let the page keep focus), link hovers, SPA
/// navigations and HTML fullscreen, and draws the right-click menu.
pub(crate) const BRIDGE_JS: &str = include_str!("../scripts/bridge.js");

/// Injected on demand to drive hint mode. Defines `window.__hintShow/Input/Clear`.
/// The shell collects the typed label and calls `__hintInput`; the page filters
/// badges and, on an exact match, clicks the target and reports back via IPC.
pub(crate) const HINT_JS: &str = include_str!("../scripts/hints.js");

/// Injected on demand, before `HINT_JS`, for scroll hints: finds the scrollable boxes and
/// scrolls the picked one (`window.__scrollMove`).
pub(crate) const SCROLL_JS: &str = include_str!("../scripts/scroll.js");

/// Injected into `:research` tabs. Strips the heavy/noisy stuff (video, audio,
/// embeds, ad/social iframes) on document-create and as the page mutates, while
/// leaving images and text intact — a lighter browse for "how do I…" research.
/// Page scripts still run (so SPAs work); this only prunes the DOM after the fact,
/// since wry exposes no sub-resource request blocker to stop the loads outright.
pub(crate) const RESEARCH_JS: &str = include_str!("../scripts/research.js");

/// Page-side cosmetic ad blocker, for Servo only (WebView2 tabs get all of this from the
/// bundled uBlock Origin Lite). Injected at document-start while adblock is on:
///   * cosmetic — imperatively hide generic ad containers (EasyList-ish) plus YouTube's
///     ad slots (inline `display:none`, which survives a strict CSP a `<style>` wouldn't);
///   * YouTube — prune the ad descriptors from the player-response JSON, skip/seek past
///     in-player ads, and remove the "ad blocker" enforcement modal.
///
/// It follows the live `on` flag `NAVGUARD_JS` owns (`window.__adblockCosmetic`). Servo's
/// network-level blocking is native (`engines::servo::netblock`, in its helper).
#[cfg(windows)]
pub(crate) const ADBLOCK_JS: &str = include_str!("../scripts/adblock.js");

/// The page half of the redirect guard: reports a trusted cross-site gesture (`nav-intent`,
/// the signal the native redirect guard needs). It owns the live ad-blocking toggle: the
/// shell flips it via `window.__setAdblock` on `:ads` and bakes the initial value as
/// `__adblockDefault` per tab. It passes the state on to the pop-up guard ([`pop_guard`]).
pub(crate) const NAVGUARD_JS: &str = include_str!("../scripts/navguard.js");

/// The script that neuters scripted cross-origin `window.open` pop-unders, for every frame.
/// It has to run in the page's own world. `channel` is a secret name linking it to
/// `NAVGUARD_JS` in the shell's world, or `None` where the two share one; `on` is whether
/// blocking starts on.
pub(crate) fn pop_guard(channel: Option<&str>, on: bool) -> String {
    let guard = include_str!("../scripts/popguard.js");
    format!("({guard})({}, {on});", serde_json::json!(channel))
}

/// Live page-feature toggles, injected into every web tab. Four independent flags,
/// each seeded from `window.__featureDefaults` (baked per tab from the shell's state)
/// and flipped live by `window.__setToggle(name, on)` — no reload:
///   * `mute`      — keep every `<video>`/`<audio>` muted (observed + a 1s safety tick).
///   * `css`       — disable every stylesheet/`<style>`/`<link rel=stylesheet>`.
///   * `video`     — strip video players and embeds, sparing captcha iframes.
///   * `scrollbar` — hide the page's scrollbars.
///
/// (Pop-up/popunder blocking lives under `:ads` — the native new-window handler plus
/// the all-frames `window.open` neuter, [`pop_guard`].)
///
/// Mirrors the `:ads` pattern so `:mute`/`:css` apply instantly to all tabs.
pub(crate) const FEATURES_JS: &str = include_str!("../scripts/features.js");

/// Page-side selection mode (vim selection on live web pages). The shell
/// forwards motions here; we drive a real DOM Selection via `Selection.modify`
/// (Chromium supports character/word/line/lineboundary/documentboundary), draw a
/// fixed-width block cursor over the logical cursor, and post the yanked
/// text back over IPC. `__caretEnter` places the caret at the viewport center
/// WITHOUT selecting — press `v`/`V` again for charwise/linewise visual; `__caretKey`
/// moves or extends and scrolls the window when the cursor nears a viewport edge
/// (vim scrolloff); `__caretYank` copies; `__caretEsc` collapses then exits (posting
/// `caret-exit` so the shell leaves selection mode).
pub(crate) const CARET_JS: &str = include_str!("../scripts/selection.js");

/// Page-side find-in-page: `__find(q)` highlights every match (CSS Custom Highlight
/// API — no DOM mutation, so it can't break the page), scrolls to the first, and
/// `__findNext`/`__findPrev` move the "current" highlight. `__findClear` removes it.
pub(crate) const FIND_JS: &str = include_str!("../scripts/find.js");
