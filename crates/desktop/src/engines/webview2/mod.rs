//! The only desktop module allowed to own Wry/WebView2 objects.
//! Page callbacks carry the identity of the view that emitted them. Storage mode
//! is checked against the runtime before loading the requested location.

mod audio;
mod crashes;
mod data;
pub(crate) mod downloads;
mod extensions;
mod favicon;
mod input;
mod keys;
mod menu;
mod navigation;
pub(crate) mod permissions;
pub(crate) mod popups;
mod suspension;
mod world;

use crate::tabs::{
    deproxy_translate, is_translate_proxy, origin_of, ublock_extensions_dir, url_is_ad_host,
    PageState,
};
use crate::{UserEvent, BRIDGE_JS, CARET_JS, FEATURES_JS, FIND_JS, NAVGUARD_JS};
use anyhow::Result;
use browser_engine::{
    BrowsingData, Completion, DataKind, EngineResult, EngineView, ExtensionInfo, Extensions,
    History, RectPx, Source,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tao::{event_loop::EventLoopProxy, window::Window};
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::{
    NewWindowResponse, PageLoadEvent, Rect, WebView, WebViewBuilder, WebViewBuilderExtWindows,
};

/// WebView2 browser-process arguments, applied to EVERY webview we build.
///
/// This MUST be identical across all webviews: WebView2 requires every
/// environment sharing a user-data folder to be created with the same options,
/// or the second creation fails with `ERROR_INVALID_STATE` (HRESULT 0x8007139F).
/// (That's why a `:te` terminal opened after a content tab used to error — the
/// terminal webview had no args while content tabs did.) Overrides wry's default
/// arg string, so we re-include its defaults (mini-menu / PDF UI / SmartScreen off,
/// plus gesture-free autoplay) and add `Translate,msAutoTranslate` to kill Edge's
/// "translate this page?" bar.
///
/// Worked out once per run, from the settings at the first web view: the arguments must
/// stay the same for every view, so `privacy.hide_translate_offer` takes effect at the
/// next launch.
pub(crate) fn browser_args() -> &'static str {
    static ARGS: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    ARGS.get_or_init(|| {
        browser_args_for(crate::config::live().setting("privacy.hide_translate_offer"))
    })
}

/// The browser arguments, with or without Edge's translate offer switched off.
pub(crate) fn browser_args_for(hide_translate: bool) -> &'static str {
    if hide_translate {
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,\
         Translate,msAutoTranslate --autoplay-policy=no-user-gesture-required"
    } else {
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection \
         --autoplay-policy=no-user-gesture-required"
    }
}

pub(crate) struct BuildOptions<'a> {
    pub source: Source,
    pub disable_js: bool,
    pub extra_init: &'a str,
    pub storage: browser_engine::StorageMode,
    pub bounds: RectPx,
    pub adblock: bool,
    pub mute: bool,
    pub no_css: bool,
    pub no_video: bool,
    pub no_scrollbar: bool,
    pub proxy: EventLoopProxy<UserEvent>,
    pub adblock_on: Arc<AtomicBool>,
    pub blocker: crate::blocklist::SharedBlocker,
}

/// The WebView2 user-data folder (cookies, cache, extensions) every view shares.
///
/// `BROWSER_WEBVIEW2_DATA_DIR` overrides it. Debug builds keep WebView2's default, a
/// folder next to the executable, so development never touches the real profile.
/// Release builds use `%LOCALAPPDATA%\browser\data\WebView2`: the default would put
/// it beside `browser.exe`, which an installer may place in a read-only folder.
///
/// Before that location existed, the profile lived next to the executable. The first
/// run moves such a folder over so users stay signed in, or, if it can't be moved
/// (another copy of the browser is using it), keeps using it where it is.
pub(crate) fn data_dir() -> Option<std::path::PathBuf> {
    static DIR: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        if let Some(dir) = std::env::var_os("BROWSER_WEBVIEW2_DATA_DIR") {
            return Some(dir.into());
        }
        if cfg!(debug_assertions) {
            return None;
        }
        let target = crate::session::local_data_dir()?.join("WebView2");
        if target.exists() {
            return Some(target);
        }
        for legacy in legacy_data_dirs() {
            if !legacy.is_dir() {
                continue;
            }
            if let Some(parent) = target.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            return Some(match std::fs::rename(&legacy, &target) {
                Ok(()) => target,
                Err(_) => legacy,
            });
        }
        Some(target)
    })
    .clone()
}

/// Where older builds kept the WebView2 profile: WebView2's default beside the running
/// executable, and beside the `browser.exe` the old `install.ps1` put in
/// `%LOCALAPPDATA%\Programs\browser`.
fn legacy_data_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(name) = exe.file_name() {
            let mut folder = name.to_os_string();
            folder.push(".WebView2");
            dirs.push(exe.with_file_name(folder));
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(
            std::path::PathBuf::from(local)
                .join("Programs")
                .join("browser")
                .join("browser.exe.WebView2"),
        );
    }
    dirs
}

pub(crate) fn build(
    parent: &std::rc::Rc<Window>,
    opts: BuildOptions<'_>,
    identity: browser_engine::ViewIdentity,
) -> Result<(Box<dyn EngineView>, PageState)> {
    let (view, page) = build_view(parent, &opts, identity, None)?;
    match opts.source {
        Source::Url(url) => view.inner.load_url(&url)?,
        Source::Html(html) => view.inner.load_html(&html)?,
    }
    Ok((Box::new(view), page))
}

/// Build a shell view without loading anything into it. `environment` is the
/// opener's, for a pop-up (see [`popups`]); a regular view makes its own.
fn build_view(
    parent: &std::rc::Rc<Window>,
    opts: &BuildOptions<'_>,
    identity: browser_engine::ViewIdentity,
    environment: Option<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment>,
) -> Result<(WebView2View, PageState)> {
    let disable_js = opts.disable_js;
    let extra_init = opts.extra_init;
    let private = identity.storage == browser_engine::StorageMode::Private;
    let proxy = super::PageEventProxy::new(opts.proxy.clone(), identity.id);
    let nav_intent: crate::navguard::NavIntent = Arc::new(Mutex::new(None));
    // Shared with the page-load handler below (and, once built, the favicon
    // watcher) so the tab strip can show this tab's progress and icon. Seeded as
    // loading: the webview is about to fetch its first page, and WebView2's own
    // `Started` event only fires once the response is already coming back.
    let page = PageState::default();
    page.begin_load();
    let load_state = page.clone();
    let page_proxy = proxy.clone();
    let load_proxy = proxy.clone();
    let view_id = identity.id;
    let nav_proxy = proxy.clone();
    // Shared with the App so `:ads` toggles the native redirect guard live.
    let adblock_on = opts.adblock_on.clone();
    let popup_adblock = opts.adblock_on.clone();
    let popup_proxy = proxy.clone();
    // The popup guard consults the same trusted-gesture stamp and blocklist engine the
    // navigation guards do, to tell a real "open in new tab" from a scripted popunder.
    let popup_intent = nav_intent.clone();
    let popup_blocker = opts.blocker.clone();
    // Pop-ups that must stay tied to this page become panes built like this view.
    let popup_seed = popups::Seed::new(parent, opts, identity.id);
    let popup_parent = popup_seed.parent_handle();
    let gesture: popups::Gesture = Default::default();
    let popup_gesture = gesture.clone();
    // This tab's current top origin, so the blocklist's `$third-party` rules resolve
    // against the right source on each navigation. `cur_top` is the full top-frame URL.
    let cur_origin = Arc::new(Mutex::new(String::new()));
    let nav_origin = cur_origin.clone();
    let cur_top = Arc::new(Mutex::new(String::new()));
    let nav_top = cur_top.clone();
    // Page-reported "a TRUSTED gesture landed on a real cross-site link/submit" — the
    // one signal that a cross-site top navigation is genuinely wanted. Stamped here,
    // directly (no event-loop hop), so it lands before the navigation it authorises
    // reaches the native guard. Shared (cloned `Arc`) with that guard.
    let intent_set = nav_intent.clone();
    // The uBlock-style domain blocklist engine — the race-free primary redirect guard.
    let blocker = opts.blocker.clone();
    // Wry falls back to a regular controller on runtimes without Environment10.
    // Build blank, verify the real storage mode, and only then load user content.
    let mut isolated_context = environment
        .is_none()
        .then(data_dir)
        .flatten()
        .map(|dir| wry::WebContext::new(Some(dir)));
    let mut builder = if let Some(env) = environment {
        // A pop-up must live in its opener's environment (its profile and cookies).
        WebViewBuilder::new().with_environment(env)
    } else if let Some(context) = isolated_context.as_mut() {
        WebViewBuilder::new_with_web_context(context)
    } else {
        WebViewBuilder::new()
    };
    // Extension support is an ENVIRONMENT option, and WebView2 requires every webview
    // sharing the user-data folder to be created with the same options (like
    // BROWSER_ARGS) — so it's on for every webview, whatever the ad-blocking state. The
    // bundled ad blocker itself is installed and switched on/off after the build (see
    // `sync_bundled_blocker`), never through wry's builder-time loading.
    builder = builder.with_browser_extensions_enabled(true);
    // Links the pop-up guard in the page's world to the shell's scripts in theirs.
    let guard = world::secret().map_err(|e| anyhow::anyhow!("{e}"))?;
    // The diagnostic probe below, off unless asked for: pages can send its messages too.
    let yt_debug = std::env::var("BROWSER_YT_DEBUG").is_ok();
    builder = builder
        .with_bounds(native_rect(opts.bounds))
        .with_focused(false)
        .with_visible(false)
        // Private (`-n`): WebView2's InPrivate profile — cookies/storage live only
        // as long as the tab. A controller option, so it can differ per webview.
        .with_incognito(private)
        // Disable Chromium's built-in accelerators (Shift+Esc task manager,
        // Ctrl+F/P, F12, …) so our own keybindings own the keyboard. Standard
        // editing keys (Ctrl+C/V/X) are unaffected.
        .with_browser_accelerator_keys(false)
        // DevTools for `:inspect` (F12). With the accelerator keys off, the page can't
        // open them on its own; only the shell does.
        .with_devtools(true)
        // Browser process flags — see BROWSER_ARGS. MUST match every other
        // webview (terminal included) or WebView2 creation fails with 0x8007139F.
        .with_additional_browser_args(browser_args())
        // The pop-up guard is the one shell script in the page's own world (see `world` for
        // the rest), since it replaces the page's `window.open`. It goes into EVERY frame
        // (for_main_only = false), not just the top document: scummy sites drive popunders
        // from cross-origin player/ad iframes. It starts in the shell's current state,
        // which every document load then corrects to the LIVE state (see
        // `UserEvent::SyncAdblock`); `:ads` flips it in the top frame, and sub-frames
        // adopt it on reload.
        .with_initialization_script_for_main_only(
            crate::scripts::pop_guard(Some(&guard), opts.adblock),
            false,
        )
        // Backup focus reclaim for non-JS tabs (page-ready covers JS tabs), and the
        // tab strip's load progress: `Started` is WebView2's ContentLoading (a
        // navigation committed and content is arriving — this catches link clicks and
        // in-page navigations, which the shell never sees), `Finished` is
        // NavigationCompleted, which fires whether the page loaded or failed.
        .with_on_page_load_handler(move |event, url| match event {
            PageLoadEvent::Started => {
                load_state.begin_load();
                // Every new document, reloads included (the shell's own `[nav]` line
                // only sees address changes), so a page that reloads by itself — after
                // a minimize, say — shows up in the log with its time.
                crate::journal::log(
                    "load",
                    if private {
                        format!("view {view_id:?} (private) loading a page")
                    } else {
                        format!("view {view_id:?} loading {url}")
                    },
                );
                // The new document seeded its blocker flag from the value baked in at
                // webview-build time; correct it to the shell's live state. See
                // [`UserEvent::SyncAdblock`].
                let _ = load_proxy.send_event(UserEvent::SyncAdblock);
            }
            PageLoadEvent::Finished => {
                load_state.end_load();
                let _ = load_proxy.send_event(UserEvent::FocusShell);
            }
        })
        // Kill auto-translate: a foreign-language site (or a saved/clicked link)
        // can land us on Google's `*.translate.goog` proxy, which mangles the URL
        // and rewrites the page. Cancel any such navigation and load the original
        // (de-proxied) URL instead, so we always show the real page.
        .with_navigation_handler(move |url| {
            let live = crate::config::live();
            if is_translate_proxy(&url) && live.setting("privacy.skip_translate_proxy") {
                if let Some(original) = deproxy_translate(&url) {
                    let _ = nav_proxy.send_event(UserEvent::Navigate(original));
                    return false;
                }
            }
            // Cancel any top-level navigation to a known ad/redirect/malware DOMAIN,
            // however it was triggered (scripted redirect, `<meta refresh>`, server
            // 3xx). The EasyList-style engine blocks by name like uBlock; `url_is_ad_host`
            // is the tiny always-on fallback for the beat before the engine compiles.
            // Forced redirects to UNLISTED domains (the cross-site hijack vector) are
            // caught separately by the native intent-gate guard (see `navguard`).
            // Honours `:ads` and `adblock.redirect_guard` live.
            if adblock_on.load(Ordering::Relaxed) && live.setting("adblock.redirect_guard") {
                let src = nav_origin.lock().unwrap().clone();
                if crate::blocklist::blocks_navigation(&blocker, &url, &src) || url_is_ad_host(&url)
                {
                    let _ = nav_proxy.send_event(UserEvent::RedirectBlocked(url));
                    return false;
                }
            }
            // Remember the current top origin so the blocklist's `$third-party` rules
            // resolve against the right source on the next navigation, and the full
            // top URL so the sub-resource blocker can tell the main document apart
            // from sub-frames.
            let origin = origin_of(&url);
            if !origin.is_empty() {
                *nav_origin.lock().unwrap() = origin;
                *nav_top.lock().unwrap() = url.clone();
            }
            true
        })
        // Popunder / forced-popup guard, uBlock-Origin-style. Scummy sites spawn scam
        // tabs via `window.open` (often an `about:blank` shell they then navigate) or
        // `target=_blank` on ANY click; this native handler fires for every frame and
        // every variant. Rather than deny EVERY new window (which also killed real
        // "open in new tab" clicks — e.g. Google results), we decide like uBO does:
        // a new window is legitimate only when a TRUSTED user gesture just landed on a
        // link (the same `nav-intent` stamp the redirect guard trusts) AND the
        // destination isn't a known ad/scam domain. Real clicks carry that gesture, so
        // they now re-open as a shell-managed tab; scripted popunders (timers/onload,
        // or synthetic clicks aimed at an ad domain) carry no gesture or hit the
        // blocklist, so they stay blocked. Either way the native OS window is suppressed
        // — new tabs here live in our tab strip, not as OS popups. (The page-side
        // `window.open` neuter is a further backstop.)
        //
        // `:ads` off drops the guard but not the shell: nothing opens as an OS window.
        // (WebView2's own windows sat outside the shell, out of reach of every key.)
        //
        // A plain new window (a `target=_blank` link) becomes a tab. A window the page
        // SIZED (Gmail's and Google's sign-in pop-ups) or a blank one its script will
        // fill in has to stay tied to the page that opened it — the sign-in reports
        // back through `window.opener` — so it becomes a narrow pane beside that page
        // instead, built on this view's own environment (see `popups`). Private tabs
        // keep the OS pop-up for those: a pane would need the same InPrivate profile.
        //
        // With `:ads` on, a sized window a real click opened (a sign-in window) gets
        // through as well as a real link click — see `popups::wanted_with_adblock`.
        .with_new_window_req_handler(move |url, features| {
            let user = popup_gesture
                .borrow_mut()
                .take()
                .is_some_and(|(asked, user)| asked == url && user);
            let wanted = !popup_adblock.load(Ordering::Relaxed)
                || !crate::config::live().setting("adblock.redirect_guard")
                || popups::wanted_with_adblock(
                    crate::navguard::recent(&popup_intent),
                    features.size.is_some(),
                    user,
                    crate::blocklist::blocks_navigation(&popup_blocker, &url, "")
                        || url_is_ad_host(&url),
                );
            if !wanted {
                let _ = popup_proxy.send_event(UserEvent::PopupBlocked(url));
                return NewWindowResponse::Deny;
            }
            let blank = url.is_empty() || url == "about:blank";
            if features.size.is_some() || blank {
                // `popups.as_panes` off: such a pop-up keeps its own window.
                if private || !crate::config::live().setting("popups.as_panes") {
                    return NewWindowResponse::Allow;
                }
                return match popup_seed.build(&features) {
                    Ok(webview) => NewWindowResponse::Create { webview },
                    // Reported in `:errors`; the OS pop-up still lets the sign-in work.
                    Err(_) => NewWindowResponse::Allow,
                };
            }
            let _ = popup_proxy.send_event(UserEvent::OpenPopupTab(url));
            NewWindowResponse::Deny
        });
    if disable_js {
        builder = builder.with_javascript_disabled();
    }
    // TEMPORARY: YT_PROBE_JS logs YouTube SPA navigation events, JS errors and youtubei
    // fetch completions to %TEMP%\ytprobe.log. It watches the page's own objects, so it
    // runs in the page's world and reports the way any page could. Remove with the probe.
    if yt_debug {
        builder = builder
            .with_initialization_script(YT_PROBE_JS)
            .with_ipc_handler(|req| {
                use std::io::Write;
                let Some(line) = req.body().strip_prefix("dbg:") else {
                    return;
                };
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(std::env::temp_dir().join("ytprobe.log"))
                {
                    let _ = writeln!(f, "{line}");
                }
            });
    }
    let webview = builder
        .build_as_child(parent)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    verify_storage(&webview, identity.storage)?;
    // Hold back WebView2's own right-click menu where the shell draws one. Without
    // JavaScript the page keeps the native menu.
    let shell_menu = !disable_js && menu::install(&webview).is_ok();
    // The shell's scripts, starting in the shell's current state, so a tab opened while a
    // toggle is active is already in that state. `extra_init` (e.g. research-mode DOM
    // pruning) goes last.
    let scripts = {
        let (m, c, v, sb) = (opts.mute, opts.no_css, opts.no_video, opts.no_scrollbar);
        let ab = opts.adblock;
        format!(
            "window.__adblockDefault={ab};\nwindow.__shellHoldsMenu={shell_menu};\n\
             window.__shellNativeContextMenu={};\n\
             window.__featureDefaults={{mute:{m},css:{c},video:{v},scrollbar:{sb}}};\n\
             {NAVGUARD_JS}\n{BRIDGE_JS}\n{FIND_JS}\n{CARET_JS}\n{FEATURES_JS}\n{extra_init}",
            !shell_menu
        )
    };
    let world = world::install(&webview, &scripts, &guard, move |body| match body {
        // A trusted click/keypress on a real cross-site link or submit control:
        // authorise the cross-site top navigation it's about to trigger. Stamped
        // directly so it beats that navigation to the native guard.
        "nav-intent" => {
            if let Ok(mut g) = intent_set.lock() {
                *g = Some(std::time::Instant::now());
            }
        }
        // Everything else is the engine-neutral bridge protocol.
        body => {
            if let Some(event) = super::events::decode_page_message(body) {
                let _ = page_proxy.send_event(event);
            }
        }
    })
    .map_err(|e| anyhow::anyhow!("setting up the page's shell scripts: {e}"))?;
    // Bring the bundled ad blocker to the shell's state in this webview's profile. The
    // regular profile is shared by every tab, so once per run is enough (`:ads` re-syncs
    // all of them); each InPrivate webview has a fresh profile of its own.
    static SYNCED: AtomicBool = AtomicBool::new(false);
    if private || !SYNCED.swap(true, Ordering::Relaxed) {
        sync_bundled_blocker(&webview, opts.adblock, &opts.proxy);
    }
    // The native redirect guard: cancels forced (non-user-initiated) cross-site top
    // navigations via WebView2's own `IsUserInitiated` — the structural fix the
    // URL-only wry handler above can't be. Best-effort; the wry guards still stand.
    navigation::install(
        &webview,
        opts.adblock_on.clone(),
        nav_intent.clone(),
        proxy.clone(),
    );
    // Whether each new-window request came from a real click (see `popups::Gesture`).
    popups::watch_gestures(&webview, gesture);
    // Downloads ask first and report progress to the shell (see `downloads`).
    downloads::install(&webview, opts.proxy.clone());
    // Permission requests are answered from the bar, not Edge's unreachable bubble.
    permissions::install(&webview, opts.proxy.clone());
    // A dead page or engine process gets the crash page, not a black pane.
    crashes::install(&webview, proxy.clone());
    // The shell's leave/reclaim keys and the reset chord, inside iframes too.
    keys::install(&webview, proxy.clone());
    // NOTE: there is deliberately no `WebResourceRequested` sub-resource blocker here.
    // One used to run the full EasyList engine over every script/iframe/XHR, but
    // registering that filter routes every sub-resource through a handler on the HOST's
    // UI thread, and that alone — even a handler that blocks nothing — stalls the
    // initial parse of streaming pages: a fresh YouTube page hangs at
    // `readyState==loading` and renders only its skeleton until you reload (which masks
    // it by serving the doc from cache). It also duplicated uBlock Origin Lite, which
    // does the same job declaratively inside Chromium's network stack at no cost to us.
    // Network blocking is uBO Lite's; keep it that way.
    // Watch WebView2's own favicon for this tab, so the strip can show it.
    #[cfg(windows)]
    favicon::install(&webview, page.icon.clone(), proxy.clone());
    // And whether it's playing sound, for the strip's speaker icon.
    #[cfg(windows)]
    audio::install(&webview, page.audible.clone(), proxy.clone());
    Ok((
        WebView2View {
            inner: webview,
            world: Some(world),
            popup_parent,
            identity,
            nav_intent,
            _context: isolated_context,
        },
        page,
    ))
}

fn verify_storage(view: &WebView, expected: browser_engine::StorageMode) -> Result<()> {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_13;
    use windows_core061::{Interface, BOOL};
    use wry::WebViewExtWindows;
    // Old runtimes without the profile API can serve regular pages, but cannot
    // provide the evidence needed to honor a private request.
    let profile = unsafe { view.controller().CoreWebView2() }
        .and_then(|core| core.cast::<ICoreWebView2_13>())
        .and_then(|core| unsafe { core.Profile() });
    match profile {
        Ok(profile) => {
            let mut private = BOOL::default();
            unsafe { profile.IsInPrivateModeEnabled(&mut private) }?;
            anyhow::ensure!(
                private.as_bool() == (expected == browser_engine::StorageMode::Private),
                "WebView2 did not honor the requested storage mode; page was not loaded"
            );
        }
        Err(_) if expected == browser_engine::StorageMode::Private => {
            anyhow::bail!("this WebView2 runtime cannot verify private mode; page was not loaded");
        }
        Err(_) => {}
    }
    Ok(())
}

/// TEMPORARY diagnostic probe for the YouTube half-load bug — injected only when
/// `BROWSER_YT_DEBUG=1` (see the init-script assembly below). Remove when solved.
/// (`ADBLOCK_JS` no longer runs in WebView2 tabs, so its `adblockInit`/`iprProp`
/// fields now always read false/`none` here; uBO Lite handles YouTube ads.)
const YT_PROBE_JS: &str = r#"
(function () {
  if (location.hostname.indexOf('youtube.com') === -1) return;
  var isTop = false; try { isTop = (window.top === window); } catch (e) {}
  if (!isTop) return;
  function log(m) { try { window.ipc.postMessage('dbg:' + Date.now() + ' ' + m); } catch (e) {} }
  // Did ADBLOCK_JS's window-keyed guard already fire on THIS window? If the flag is
  // set before any of its per-document work could have run here, the guard swallowed
  // the whole script for this document.
  // Decisive test of whether ADBLOCK_JS's per-document work ran on THIS document: its
  // `isYT` block only installs the `ytInitialPlayerResponse` accessor when
  // `location.hostname` is youtube.com — never on the initial about:blank. So a plain
  // data property here means the window-keyed `__adblockInit` guard swallowed the
  // script for the real page.
  function abState() {
    try {
      var d = Object.getOwnPropertyDescriptor(window, 'ytInitialPlayerResponse');
      return d ? (d.get ? 'accessor' : 'data') : 'none';
    } catch (e) { return 'err'; }
  }
  log('INIT ' + location.href + ' adblockInit=' + !!window.__adblockInit +
      ' iprProp=' + abState() +
      ' navtype=' + (function () {
        try { return performance.getEntriesByType('navigation')[0].type; } catch (e) { return '?'; }
      })());
  window.addEventListener('error', function (e) {
    log('JSERR ' + e.message + ' @ ' + (e.filename || '?') + ':' + (e.lineno || 0));
  }, true);
  window.addEventListener('unhandledrejection', function (e) {
    var r = ''; try { r = e.reason && (e.reason.stack || e.reason.message || String(e.reason)); } catch (_) {}
    log('REJECT ' + String(r).slice(0, 300));
  });
  // Who is tearing the document down / driving us somewhere else?
  window.addEventListener('beforeunload', function () {
    log('BEFOREUNLOAD from=' + location.href + '\n  stack=' + new Error().stack);
  }, true);
  ['yt-navigate-start', 'yt-navigate-finish', 'yt-navigate-error', 'yt-player-error']
    .forEach(function (ev) {
      document.addEventListener(ev, function () {
        log('EVT ' + ev + ' url=' + location.href + ' rs=' + document.readyState);
      });
    });
  try {
    var _reload = location.reload.bind(location);
    location.reload = function () { log('RELOAD() ' + new Error().stack); return _reload.apply(null, arguments); };
    var _assign = location.assign.bind(location);
    location.assign = function (u) { log('ASSIGN ' + u + '\n  ' + new Error().stack); return _assign.apply(null, arguments); };
  } catch (e) {}
  var _ps = history.pushState.bind(history);
  history.pushState = function () { log('PUSHSTATE ' + (arguments[2] || '')); return _ps.apply(null, arguments); };
  // The ad-skip hazard: ADBLOCK_JS seeks `video.html5-main-video` to its duration
  // whenever the player carries `ad-showing`. If that class is ever seen while the
  // MAIN video is loaded, the seek ends the real video — which on a playlist advances
  // to the next one. Log every ad-showing transition and every ended/seek so a loop
  // leaves a trace.
  var wasAd = null, seen = null;
  setInterval(function () {
    try {
      var p = document.querySelector('.html5-video-player');
      var v = document.querySelector('video.html5-main-video');
      if (!p) return;
      var ad = p.classList.contains('ad-showing');
      if (ad !== wasAd) {
        wasAd = ad;
        log('ADCLASS ' + (ad ? 'ON' : 'off') +
            ' interrupting=' + p.classList.contains('ad-interrupting') +
            ' dur=' + (v ? v.duration : '?') + ' t=' + (v ? v.currentTime.toFixed(1) : '?') +
            ' muted=' + (v ? v.muted : '?') +
            ' cls=[' + p.className + ']');
      }
      if (v && v !== seen) {
        seen = v;
        v.addEventListener('ended', function () {
          log('ENDED t=' + v.currentTime.toFixed(1) + '/' + v.duration +
              ' adclass=' + p.classList.contains('ad-showing') + ' muted=' + v.muted);
        });
      }
    } catch (e) {}
  }, 250);

  // The player's own view of the world, sampled while the loop runs.
  setInterval(function () {
    try {
      var v = document.querySelector('video.html5-main-video');
      var p = document.querySelector('.html5-video-player');
      var ipr = null;
      try { ipr = window.ytInitialPlayerResponse; } catch (e) {}
      log('STATE url=' + location.href.slice(0, 90) +
          ' rs=' + document.readyState +
          ' vid=' + (v ? ('t=' + v.currentTime.toFixed(1) + '/' + v.duration +
                          ' ready=' + v.readyState + ' paused=' + v.paused +
                          ' err=' + (v.error ? v.error.code : '-') +
                          ' src=' + (v.src || v.currentSrc || '').slice(0, 40))
                       : 'none') +
          ' cls=' + (p ? p.className.slice(0, 120) : 'noplayer') +
          ' play=' + (ipr && ipr.playabilityStatus ? ipr.playabilityStatus.status : '?') +
          ' streams=' + !!(ipr && ipr.streamingData) +
          ' enf=' + document.querySelectorAll('ytd-enforcement-message-view-model').length);
    } catch (e) { log('STATEX ' + e); }
  }, 2000);
})();
"#;

struct WebView2View {
    inner: WebView,
    /// Where the shell's scripts run; none in the engine keepalive, which has no page.
    world: Option<world::World>,
    /// The window this page's pop-ups open in (its own), updated when it moves.
    popup_parent: std::rc::Rc<std::cell::Cell<isize>>,
    _context: Option<wry::WebContext>,
    identity: browser_engine::ViewIdentity,
    nav_intent: crate::navguard::NavIntent,
}

/// Install the bundled ad blocker (uBO Lite) into `webview`'s profile and switch it to
/// `on`, sending any failure to the shell's error log.
fn sync_bundled_blocker(webview: &WebView, on: bool, proxy: &EventLoopProxy<UserEvent>) {
    let Some(dir) = ublock_extensions_dir() else {
        let _ = proxy.send_event(UserEvent::AdblockFailed(
            "the bundled extensions couldn't be unpacked".into(),
        ));
        return;
    };
    let report = proxy.clone();
    let done: Completion = Box::new(move |result| {
        if let Err(e) = result {
            let _ = report.send_event(UserEvent::AdblockFailed(e));
        }
    });
    // Reinstall only when this run unpacked new files: reloading the extension aborts
    // page loads in flight (see `extensions::sync_bundled`).
    let refresh = crate::bundled_extensions::changed_this_run();
    if let Err(e) = extensions::sync_bundled(webview, &dir, on, refresh, done) {
        let _ = proxy.send_event(UserEvent::AdblockFailed(e));
    }
}

fn native_rect(rect: RectPx) -> Rect {
    Rect {
        position: PhysicalPosition::new(rect.x, rect.y).into(),
        size: PhysicalSize::new(rect.w, rect.h).into(),
    }
}

pub(crate) fn keep_alive(parent: &Window) -> Result<Box<dyn EngineView>> {
    let mut isolated_context = data_dir().map(|dir| wry::WebContext::new(Some(dir)));
    let mut builder = if let Some(context) = isolated_context.as_mut() {
        WebViewBuilder::new_with_web_context(context)
    } else {
        WebViewBuilder::new()
    }
    .with_html("");
    // Match the content views' environment options, without touching extensions.
    builder = builder.with_browser_extensions_enabled(true);
    let inner = builder
        .with_additional_browser_args(browser_args())
        .with_visible(false)
        .with_focused(false)
        .with_bounds(native_rect(RectPx {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
        }))
        .build_as_child(parent)?;
    let _ = suspension::suspend(&inner);
    Ok(Box::new(WebView2View {
        inner,
        world: None,
        popup_parent: Default::default(),
        _context: isolated_context,
        identity: browser_engine::ViewIdentity {
            id: browser_engine::ViewId::allocate(),
            provider: "webview2".into(),
            storage: browser_engine::StorageMode::Persistent,
        },
        nav_intent: Arc::new(Mutex::new(None)),
    }))
}

impl EngineView for WebView2View {
    fn identity(&self) -> &browser_engine::ViewIdentity {
        &self.identity
    }
    fn authorize_navigation(&self) {
        crate::navguard::mark(&self.nav_intent);
    }
    fn load_url(&self, url: &str) -> EngineResult {
        self.authorize_navigation();
        self.inner.load_url(url).map_err(|e| e.to_string())
    }
    fn reload(&self) -> EngineResult {
        self.inner.reload().map_err(|e| e.to_string())
    }
    fn url(&self) -> EngineResult<String> {
        self.inner.url().map_err(|e| e.to_string())
    }
    fn set_bounds(&self, rect: RectPx) -> EngineResult {
        self.inner
            .set_bounds(native_rect(rect))
            .map_err(|e| e.to_string())
    }
    fn set_visible(&self, visible: bool) -> EngineResult {
        self.inner.set_visible(visible).map_err(|e| e.to_string())
    }
    fn suspend(&self) -> EngineResult {
        suspension::suspend(&self.inner)
    }
    fn wake(&self) -> EngineResult {
        suspension::wake(&self.inner)
    }
    fn zoom(&self, factor: f64) -> EngineResult {
        self.inner.zoom(factor).map_err(|e| e.to_string())
    }
    fn focus(&self) -> EngineResult {
        self.inner.focus().map_err(|e| e.to_string())
    }
    fn focus_parent(&self) -> EngineResult {
        self.inner.focus_parent().map_err(|e| e.to_string())
    }
    fn evaluate_script(&self, script: &str) -> EngineResult {
        match &self.world {
            Some(world) => world.run(script),
            None => Err("this view has no page".into()),
        }
    }
    fn open_devtools(&self) -> EngineResult {
        self.inner.open_devtools();
        Ok(())
    }
    #[cfg(windows)]
    fn set_muted(&self, muted: bool) -> EngineResult {
        audio::set_muted(&self.inner, muted)
    }
    #[cfg(windows)]
    fn reparent(&self, parent: isize) -> EngineResult {
        // wry moves the WebView2 controller to the new parent HWND; the page, its
        // process and its state carry on untouched.
        use wry::WebViewExtWindows;
        self.inner.reparent(parent).map_err(|e| e.to_string())?;
        self.popup_parent.set(parent);
        Ok(())
    }
    fn trusted_click(&self, x: f64, y: f64) -> EngineResult {
        // A click may follow a link or submit a form cross-site; mark it as wanted so
        // the navigation guard doesn't read it as a forced redirect.
        self.authorize_navigation();
        input::click(&self.inner, x, y)
    }
    fn history(&self) -> Option<&dyn History> {
        Some(self)
    }
    fn extensions(&self) -> Option<&dyn Extensions> {
        Some(self)
    }
    fn browsing_data(&self) -> Option<&dyn BrowsingData> {
        Some(self)
    }
}

impl History for WebView2View {
    fn can_go(&self, forward: bool) -> bool {
        navigation::can_go(&self.inner, forward)
    }
    fn go(&self, forward: bool) -> EngineResult {
        self.authorize_navigation();
        navigation::go(&self.inner, forward)
    }
}
impl Extensions for WebView2View {
    fn list(&self, done: Completion<Vec<ExtensionInfo>>) -> EngineResult {
        extensions::list(&self.inner, done)
    }
    fn set_enabled(&self, id: String, enabled: bool) -> EngineResult {
        extensions::set_enabled(&self.inner, id, enabled)
    }
    fn sync_bundled(
        &self,
        dir: &std::path::Path,
        enabled: bool,
        refresh: bool,
        done: Completion,
    ) -> EngineResult {
        extensions::sync_bundled(&self.inner, dir, enabled, refresh, done)
    }
}
impl BrowsingData for WebView2View {
    fn clear(&self, kind: DataKind, range: Option<(f64, f64)>, done: Completion) -> EngineResult {
        data::clear(&self.inner, kind, range, done)
    }
    fn clear_site(
        &self,
        kind: DataKind,
        site: &str,
        origins: Vec<String>,
        done: Completion<usize>,
    ) -> EngineResult {
        data::clear_site(&self.inner, kind, site, origins, done)
    }
}
#[cfg(test)]
mod args_tests {
    #[test]
    fn the_translate_offer_switch_only_changes_the_translate_features() {
        let hide = super::browser_args_for(true);
        let show = super::browser_args_for(false);
        assert!(hide.contains("Translate,msAutoTranslate"));
        assert!(!show.contains("Translate"));
        for a in [hide, show] {
            assert!(a.contains("msSmartScreenProtection"));
            assert!(a.contains("--autoplay-policy=no-user-gesture-required"));
        }
    }
}

#[cfg(test)]
mod runtime_tests {
    use super::*;
    #[test]
    #[ignore = "requires an installed WebView2 runtime; creates hidden isolated views"]
    fn runtime_storage_mode_is_verified_before_user_content() {
        use browser_engine::StorageMode;
        use tao::platform::windows::EventLoopBuilderExtWindows;
        let mut builder = tao::event_loop::EventLoopBuilder::<()>::new();
        builder.with_any_thread(true);
        let event_loop = builder.build();
        let window = tao::window::WindowBuilder::new()
            .with_visible(false)
            .build(&event_loop)
            .unwrap();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/engine-tests")
            .join(format!("{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut context = wry::WebContext::new(Some(dir));
        let regular = WebViewBuilder::new_with_web_context(&mut context)
            .with_focused(false)
            .with_visible(false)
            .build_as_child(&window)
            .unwrap();
        assert!(verify_storage(&regular, StorageMode::Persistent).is_ok());
        assert!(verify_storage(&regular, StorageMode::Private).is_err());
        let private = WebViewBuilder::new_with_web_context(&mut context)
            .with_incognito(true)
            .with_focused(false)
            .with_visible(false)
            .build_as_child(&window)
            .unwrap();
        assert!(verify_storage(&private, StorageMode::Private).is_ok());
        assert!(verify_storage(&private, StorageMode::Persistent).is_err());
        // Profiles are isolated under target/engine-tests; teardown is asynchronous.
        // Keep them available for inspecting failures instead of racing runtime cleanup.
    }
}
