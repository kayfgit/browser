//! browser — a lightweight, keyboard-driven shell that boots a WebView2
//! engine only when you open a page.
//!
//! The window chrome (welcome screen + command bar) is drawn natively with a
//! pixel buffer, so an idle shell holds NO browser engine. Opening a tab builds
//! a child WebView2 on demand; closing it drops the WebView and frees the
//! renderer immediately.
//!
//! Modes (qutebrowser-style):
//!   * Normal      — shell has focus; command bar works; j/k/space scroll the page.
//!   * Command     — typing a `:`-command (entered with `:` or `o`).
//!   * Insert      — `i` / clicking a field types into a page input; Esc, clicking away,
//!     or navigating returns to Normal. Ctrl+V pastes into the field (no promote).
//!   * Passthrough — `Ctrl+V` (or `i` on a terminal / `:ai`) hands every key to the
//!     content; sticky, so it survives clicks/focus/fullscreen/navigation and leaves
//!     only on Ctrl+S or Shift+Esc (a terminal keeps Esc for the shell).

#![windows_subsystem = "windows"]

#[cfg(all(windows, feature = "servo-engine"))]
surfman::declare_surfman!();

use std::rc::Rc;

use anyhow::{Context as _, Result};
use std::time::Instant;

use tao::event_loop::EventLoopBuilder;
use tao::keyboard::ModifiersState;
use tao::window::WindowBuilder;

mod actions;
mod adblock;
mod ai;
mod app;
mod audio;
mod bangs;
mod blocklist;
mod bookmarks;
#[cfg(windows)]
mod bundled_conpty;
mod bundled_extensions;
mod buttons;
mod chrome;
mod cmdline;
mod commands;
mod config;
mod data;
mod detach;
mod devtools;
mod downloads;
mod draw;
#[cfg(windows)]
mod droplink;
mod engines;
mod events;
mod extensions;
mod external;
mod favicon;
mod find;
mod focus_trace;
mod frame;
mod freeze;
mod geometry;
mod glance;
mod hints;
mod journal;
mod keys;
mod kitty_keys;
mod layout;
mod markdown;
mod navguard;
mod news;
mod page_colors;
mod page_trust;
mod pages;
mod panes;
mod proc_cwd;
mod procmon;
mod profiles;
mod progress;
mod prompts;
mod pty_term;
mod read_view;
mod savefile;
mod schemes;
mod scripts;
mod session;
mod shellkeys;
mod sleep;
mod status;
mod tabs;
mod term;
mod update;
mod vim;
mod visited;
use app::{clipboard_get, clipboard_set, App, ExtInfo, ModeKind, UserEvent};
use commands::COMMANDS;
use draw::Painter;
use find::FindState;
use hints::HintAct;
pub(crate) use scripts::{
    BRIDGE_JS, CARET_JS, FEATURES_JS, FIND_JS, HINT_JS, NAVGUARD_JS, RESEARCH_JS, SCROLL_JS,
};
// Only Servo still runs the page-side cosmetic blocker (WebView2 has uBO Lite).
#[cfg(windows)]
pub(crate) use scripts::ADBLOCK_JS;
use tabs::{js_string, parse_open_flags, parse_tab_flag, Source, Tab};
use term::program_exists;

/// Height of the bottom command/status bar, in physical pixels (at zoom 1.0).
const BAR_H: u32 = 28;
/// Height of the top tab bar at zoom 1.0 (only shown with ≥1 tab open).
const TAB_BAR_H: u32 = 24;
/// Native chrome font size in px at zoom 1.0.
const BASE_PX: f32 = 17.0;
/// Global zoom bounds and step.
const ZOOM_MIN: f64 = 0.5;
const ZOOM_MAX: f64 = 3.0;

/// Left/right padding (px) inside a native terminal tab's content area.
const TERM_PAD: i32 = 4;

/// Tag this process with an explicit AppUserModelID so the taskbar treats it and
/// the processes it spawns as one application. (Task Manager still files WebView2
/// under its own "WebView2 Manager" group: the runtime claims a separate identity.
/// Correct parenting comes from the DPI manifest in `build.rs`.) Best-effort: any
/// failure is ignored.
#[cfg(windows)]
fn set_app_user_model_id() {
    use windows::core::w;
    use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(w!("kayf.browser.Shell"));
    }
}

fn main() -> Result<()> {
    // Servo runs page content in copies of this executable. Such a copy is not a
    // browser: it must not touch the config, the session or the window.
    #[cfg(all(windows, feature = "servo-engine"))]
    if engines::servo::run_content_process() {
        return Ok(());
    }
    // And a Servo build started as the Servo helper (`engines::servo::host`) serves a
    // browser's Servo pages instead of being one.
    #[cfg(all(windows, feature = "servo-engine"))]
    if engines::servo::run_if_host() {
        return Ok(());
    }
    // So do Trident's sandboxed helpers (`engines::trident`).
    #[cfg(windows)]
    if engines::trident::run_if_helper() {
        return Ok(());
    }
    // And the Gecko helper, which runs Firefox's engine (`engines::gecko`).
    #[cfg(windows)]
    if engines::gecko::run_if_helper() {
        return Ok(());
    }
    // And the WebKit helper, with Safari's engine (`engines::webkit`).
    #[cfg(windows)]
    if engines::webkit::run_if_helper() {
        return Ok(());
    }

    // The diagnostic log, before anything that could crash (see `journal`). Its own
    // settings are read straight from the file: nothing else is set up yet.
    {
        let early = config::load();
        journal::init(
            early.setting("log.enabled"),
            journal::Retention {
                days: u64::from(early.number("log.keep_days")),
                bytes: u64::from(early.number("log.keep_mb")) * 1024 * 1024,
            },
        );
    }

    // Give this process a single explicit AppUserModelID *before* anything is
    // spawned. Child processes inherit it at creation time, so every descendant —
    // the on-demand WebView2 engine and its renderer/GPU/utility processes, the
    // browser-pty-host companion, its conhost + shell — shares one identity and
    // Task Manager groups the whole tree under a single "browser" entry instead of
    // scattering the WebView2 manager and friends as separate top-level apps.
    #[cfg(windows)]
    set_app_user_model_id();

    // Release builds load uBlock Origin Lite from a copy unpacked out of the
    // executable; get that done before the first web tab needs it.
    if !cfg!(debug_assertions) {
        bundled_extensions::prepare_in_background();
    }

    let mut builder = EventLoopBuilder::<UserEvent>::with_user_event();
    // What the user really pressed and clicked, to check what pages claim they did.
    #[cfg(windows)]
    {
        use tao::platform::windows::EventLoopBuilderExtWindows;
        builder.with_msg_hook(|msg| {
            page_trust::watch(msg);
            false
        });
    }
    let event_loop = builder.build();
    let proxy = event_loop.create_proxy();

    // Decide up front whether we're restoring a session: only with no CLI target
    // and outside headless test runs. Load it here so the saved window geometry can
    // be applied at build time (no visible jump from the default size). Always the
    // LIVE session — profiles are snapshots you load on purpose, never a thing the
    // browser silently boots into — except in `:scratch`, whose own file is live for
    // as long as the detour lasts (quitting inside it and relaunching isn't the same
    // as ENTERING it, which always starts clean). The config knows which, so it has
    // to be read before the window exists.
    // `--scratch` boots this RUN into a throwaway slate: the config pointer is set in
    // memory only (so the next ordinary launch returns to the real profile), and every
    // write is redirected to `scratch-cli.toml` — not the live session, not a profile,
    // and not the `:scratch` slate either. The safe way to poke at a dev build while
    // real data is set up. Note you can't get here by typing `:scratch` after launch:
    // that parks whatever is on screen INTO `session.toml` first (`profiles::switch_to`
    // step 1), which is exactly what a throwaway run must not do.
    let mut cli_arg = None;
    let mut cli_scratch = false;
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--scratch" => cli_scratch = true,
            _ if cli_arg.is_none() => cli_arg = Some(a),
            _ => {}
        }
    }
    let is_test = std::env::var("BROWSER_TEST_QUIT_MS").is_ok();
    // A browser is already running (a link from another app, or a second launch): give
    // it the address and stop here, so links land in the one window. `--scratch` runs
    // only meet other scratch runs; test runs always start their own.
    journal::log(
        "launch",
        format!(
            "browser {} ({} build) pid {} exe {} args {:?} --scratch={cli_scratch} test-run={is_test}",
            env!("CARGO_PKG_VERSION"),
            if cfg!(debug_assertions) { "debug" } else { "release" },
            std::process::id(),
            std::env::current_exe().unwrap_or_default().display(),
            std::env::args().skip(1).collect::<Vec<_>>(),
        ),
    );
    if !is_test && external::hand_off(cli_arg.as_deref(), cli_scratch) {
        journal::log(
            "launch",
            "a browser is already running: handed it the launch, exiting",
        );
        return Ok(());
    }
    let mut cfg = config::load();
    if cli_scratch {
        // In-memory only: the pin keeps every later `config::save` (a theme or alias
        // change during the run) from writing it, so the next ordinary launch comes
        // back to the profile the user actually left off in.
        config::pin_profile_pointer(&cfg);
        cfg.scratch = true;
        cfg.scratch_return = cfg.profile.take();
    }
    // Before any window or engine exists: code outside the shell (the keyboard hook,
    // engine callbacks, the engine's start-up arguments) reads settings from here.
    config::publish(&cfg);
    // A page to open (a link from another app) still restores the session around it;
    // only a `:command` argument starts empty.
    let restore = if cli_arg.as_deref().is_none_or(external::acceptable) && !is_test {
        let path = if cli_scratch {
            session::cli_scratch_path()
        } else if cfg.scratch {
            session::scratch_path()
        } else {
            session::session_path()
        };
        journal::log(
            "launch",
            format!(
                "profile {:?}, scratch {}, restoring from {}",
                cfg.profile,
                cfg.scratch,
                path.as_deref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            ),
        );
        let loaded = path.as_deref().and_then(session::load_from);
        session::log_load("launch", path.as_deref(), loaded.as_ref());
        if cfg.setting("session.restore_on_launch") {
            loaded
        } else {
            journal::log(
                "launch",
                "session.restore_on_launch is off: no tabs reopened",
            );
            loaded.map(session::Session::without_tabs)
        }
    } else {
        journal::log(
            "launch",
            "not restoring a session (a :command argument or a test run)",
        );
        None
    };

    let mut builder = window_builder();
    builder = match restore.as_ref().and_then(|s| s.window.as_ref()) {
        Some(g) => builder
            .with_inner_size(tao::dpi::PhysicalSize::new(g.w, g.h))
            .with_position(tao::dpi::PhysicalPosition::new(g.x, g.y)),
        None => builder.with_inner_size(tao::dpi::LogicalSize::new(1100.0, 740.0)),
    };
    let window = builder.build(&event_loop).context("creating window")?;
    let window = Rc::new(window);
    // Links dragged onto the shell's own areas open in a new tab (`droplink`).
    #[cfg(windows)]
    let drop_error = {
        use tao::platform::windows::WindowExtWindows;
        let hwnd = windows::Win32::Foundation::HWND(window.hwnd() as *mut core::ffi::c_void);
        droplink::install(hwnd, proxy.clone()).err()
    };

    let frame = frame::Frame::new(0, window.clone())?;

    let painter = Painter::new(BASE_PX).context("loading font")?;

    let mut app = App {
        window: window.clone(),
        frames: vec![frame],
        focused: 0,
        next_frame_id: 1,
        frame_requests: Vec::new(),
        carry: None,
        pending_frames: Vec::new(),
        painter,
        proxy,
        mode: ModeKind::Normal,
        cmdline: cmdline::LineEdit::default(),
        hint_input: String::new(),
        hint_act: HintAct::Follow,
        native_hints: Vec::new(),
        status: status::Status::default(),
        ai_prev_active: None,
        log: Vec::new(),
        current_command: None,
        find: FindState::default(),
        tabs: Vec::new(),
        active: None,
        modifiers: ModifiersState::default(),
        nojs: false,
        // Blocking on by default (see `adblock`). Session restore may override.
        adblock: adblock::Adblock::default(),
        term_drag: None,
        term_clicks: None,
        term_mouse_held: None,
        term_mouse_hover: None,
        term_wheel_acc: 0.0,
        term_link_hover: None,
        hint_back_to_passthrough: false,
        ime_committed: None,
        ime_pos: None,
        last_draw: Instant::now(),
        term_redraw_at: None,
        extension_request: 0,
        downloads: Default::default(),
        permissions: Default::default(),
        blocker: blocklist::new_shared(),
        mute: false,
        no_css: false,
        no_video: false,
        no_scrollbar: false,
        term_command: term::default_shell(),
        search_template: browser_core::DEFAULT_SEARCH_URL.to_string(),
        next_term_id: 0,
        groq_key: ai::load_key(),
        next_ai_id: 0,
        ai_model: ai::load_model().unwrap_or_else(|| ai::DEFAULT_MODEL.to_string()),
        ai_chats: ai::load_chats(),
        zoom: 1.0,
        content_zoom: 1.0,
        cursor_on: true,
        term_resize: term::ResizeDebounce::default(),
        quit: false,
        torn_down: false,
        res_prev: std::collections::HashMap::new(),
        res_at: Instant::now(),
        hover_link: None,
        bar_dragging: false,
        bar_cmd_scroll: 0,
        page_focus_yielded: false,
        read_request: None,
        page_gesture_at: None,
        acting_ai: None,
        config: cfg,
        theme: draw::Theme::default(),
        left_passthrough_at: None,
        term_blink_at: Instant::now(),
        visited: visited::Visited::default(),
        saved: bookmarks::load(),
        closed_tabs: Vec::new(),
        entries: Vec::new(),
        pane_focus: panes::PaneFocus::default(),
        pending_prefix: None,
        layout_history: layout::LayoutHistory::default(),
        update_available: None,
        staged_update: None,
        update_installing: false,
        logged_state: (ModeKind::Normal, None, 0),
        staged_note_until: None,
        cli_scratch,
        pane_resize_at: Instant::now(),
        pane_move_orig: None,
        active_pane_is_webview: false,
        background_webview_visible: false,
        term_style: pty_term::TermStyle::default(),
        term_painter: None,
        nav_replaying: false,
        term_find_pending: None,
        engine_keepalive: None,
        defer_tab_loads: false,
        config_edit_term: None,
        installing_scheme: None,
        term_last_find: None,
        frozen: false,
        sleep_clock: Default::default(),
        transfers: Default::default(),
        engine_picks: Vec::new(),
        hud_hidden: false,
        glance: None,
    };
    // Resolve the persisted appearance overrides into the live chrome theme and
    // terminal style (colours + optional custom terminal font).
    app.rebuild_theme();
    app.rebuild_term_style();
    #[cfg(windows)]
    if let Some(e) = drop_error {
        app.record(
            pages::Level::Err,
            &format!("dragging links into the browser won't work: {e}"),
        );
    }

    // Compile the ad/redirect blocklist engine off-thread; it goes live a beat after
    // launch (BlocklistReady), and navigations use the timing heuristic until then.
    blocklist::spawn_build(app.blocker.clone(), app.proxy.clone());
    // Later launches hand their links to this browser.
    if !is_test {
        external::listen(app.proxy.clone(), cli_scratch);
    }

    // Restore the previous session's tabs + UI state (window geometry was already
    // applied at build time above), then open the argument if there is one: a page,
    // e.g. `browser youtube.com` or a link from another app, as a new tab; or a
    // command, e.g. `browser ":nojs youtube.com"`, which skips the restore.
    if let Some(s) = restore {
        app.restore_session(s);
    }
    // An optional engine installed for an older version gets its matching package.
    #[cfg(windows)]
    if !is_test {
        app.sync_engines();
    }
    if let Some(target) = cli_arg {
        match target.trim_start().strip_prefix(':') {
            Some(cmd) => app.run_command(cmd),
            None => app.open_tab(&target, false, true),
        }
    }

    // First launch of a new version: point at what changed. Not in throwaway runs,
    // which must not write the real config.
    if !cli_scratch && !is_test {
        if let Some(note) = news::note_launch(&mut app.config.seen_version) {
            config::save(&app.config);
            if app.config.setting("updates.whats_new_notice") {
                app.set_status(note);
            }
        }
        // Once: say that this early build logs nearly everything (README has the list).
        if !app.config.logging_notice_seen {
            app.config.logging_notice_seen = true;
            config::save(&app.config);
            app.set_warning(
                "early development: browser keeps a detailed diagnostic log of what it does                  (never what you type into pages) — :logs shows it, the README says what's in it",
            );
        }
        app.check_for_update_at_launch();
        update::start_periodic_checks(app.proxy.clone());
        // Once: let the user choose the optional engines.
        #[cfg(windows)]
        app.engine_picker_on_launch();
    }
    // A previous `:update install` leaves its installer in the temp folder.
    if !is_test {
        std::thread::spawn(update::clean_leftovers);
    }

    // Test hook: auto-quit after N ms so cleanup can be verified headlessly.
    if let Ok(ms) = std::env::var("BROWSER_TEST_QUIT_MS") {
        if let Ok(ms) = ms.parse::<u64>() {
            let proxy = app.proxy.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(ms));
                let _ = proxy.send_event(UserEvent::Quit);
            });
        }
    }

    // Trace where the keyboard goes (the `log.focus` setting).
    app.apply_focus_trace();
    app.apply_global_settings();
    app.apply_tunables();

    window.request_redraw();

    event_loop.run(move |event, target, control_flow| {
        events::handle(&mut app, event, target, control_flow)
    });
}
/// The window's title: `browser`, or `browser (dev)` for a debug build, which is what
/// test runs use, so the two can be told apart in the taskbar and Alt+Tab.
pub(crate) fn window_title() -> &'static str {
    if cfg!(debug_assertions) {
        "browser (dev)"
    } else {
        "browser"
    }
}

/// A browser window as every one starts out (the first, and each `:detach`ed one):
/// titled, borderless, with the dev icon on a debug build. The caller adds the size
/// and place.
pub(crate) fn window_builder() -> WindowBuilder {
    let builder = WindowBuilder::new()
        .with_title(window_title())
        // No OS title bar; window control is command-driven.
        .with_decorations(false);
    // A dev (debug) build gets its own icon, so it can't be mistaken for the installed
    // browser in the taskbar or Alt+Tab.
    #[cfg(windows)]
    if cfg!(debug_assertions) {
        use tao::platform::windows::WindowBuilderExtWindows;
        let icon = tao::window::Icon::from_rgba(dev_icon_rgba(), DEV_ICON, DEV_ICON).ok();
        return builder
            .with_window_icon(icon.clone())
            .with_taskbar_icon(icon);
    }
    builder
}

/// Side of the dev build's icon, in px.
const DEV_ICON: u32 = 32;

/// The dev build's icon as RGBA: an orange rounded square reading `DEV` in white.
/// Drawn here rather than shipped as a file: only debug builds use it.
fn dev_icon_rgba() -> Vec<u8> {
    const ORANGE: [u8; 4] = [0xe8, 0x71, 0x0a, 0xff];
    const WHITE: [u8; 4] = [0xff, 0xff, 0xff, 0xff];
    // 3x5 pixel letters, drawn at 2x.
    const LETTERS: [[u8; 5]; 3] = [
        [0b110, 0b101, 0b101, 0b101, 0b110], // D
        [0b111, 0b100, 0b110, 0b100, 0b111], // E
        [0b101, 0b101, 0b101, 0b101, 0b010], // V
    ];
    let n = DEV_ICON as usize;
    let mut px = vec![0u8; n * n * 4];
    let r = 6usize; // corner radius
    for y in 0..n {
        for x in 0..n {
            // Distance into the nearest corner's square; outside its quarter circle
            // stays transparent.
            let cx = if x < r {
                r - x
            } else if x >= n - r {
                x + 1 - (n - r)
            } else {
                0
            };
            let cy = if y < r {
                r - y
            } else if y >= n - r {
                y + 1 - (n - r)
            } else {
                0
            };
            if cx * cx + cy * cy <= r * r {
                px[(y * n + x) * 4..][..4].copy_from_slice(&ORANGE);
            }
        }
    }
    let (left, top) = (5, 11);
    for (li, rows) in LETTERS.iter().enumerate() {
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..3 {
                if bits & (0b100 >> rx) == 0 {
                    continue;
                }
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let x = left + li * 8 + rx * 2 + dx;
                    let y = top + ry * 2 + dy;
                    px[(y * n + x) * 4..][..4].copy_from_slice(&WHITE);
                }
            }
        }
    }
    px
}

#[cfg(test)]
mod tests {
    use super::vim::{Key, TextBuffer};

    #[test]
    fn the_dev_icon_is_an_orange_tile_reading_dev() {
        let px = super::dev_icon_rgba();
        let n = super::DEV_ICON as usize;
        assert_eq!(px.len(), n * n * 4);
        let at = |x: usize, y: usize| &px[(y * n + x) * 4..][..4];
        assert_eq!(at(0, 0)[3], 0, "rounded corners are transparent");
        assert_eq!(at(n / 2, 2), &[0xe8, 0x71, 0x0a, 0xff]);
        let white = (0..n * n).filter(|i| px[i * 4..][..4] == [0xff; 4]).count();
        // D (10 cells) + E (10) + V (9), each cell 2x2.
        assert_eq!(white, (10 + 10 + 9) * 4);
    }

    #[test]
    fn a_debug_build_says_dev_in_its_title() {
        assert_eq!(
            super::window_title() == "browser (dev)",
            cfg!(debug_assertions)
        );
    }

    fn type_keys(b: &mut TextBuffer, chars: &str) -> Option<String> {
        let mut last = None;
        for c in chars.chars() {
            last = b.key(Key::Char(c), 20, 80).yanked;
        }
        last
    }

    #[test]
    fn yank_inside_parens_grabs_the_hresult_token() {
        let mut b = TextBuffer::new(vec!["WindowsError(HRESULT(0x8007139f))".into()]);
        b.cx = 25; // somewhere inside the inner parens
        assert_eq!(type_keys(&mut b, "yi(").as_deref(), Some("0x8007139f"));
    }

    #[test]
    fn yank_inner_word_grabs_the_whole_token() {
        let mut b = TextBuffer::new(vec!["code 0x8007139f here".into()]);
        b.cx = 8; // inside the hex token
        assert_eq!(type_keys(&mut b, "yiw").as_deref(), Some("0x8007139f"));
    }

    #[test]
    fn charwise_visual_selection_yanks_inclusively() {
        let mut b = TextBuffer::new(vec!["HRESULT(0x..)".into()]);
        assert!(b.key(Key::Char('v'), 20, 80).consumed);
        assert_eq!(b.mode_label(), Some("VISUAL"));
        for _ in 0..6 {
            b.key(Key::Char('l'), 20, 80); // cursor 0 -> 6, inclusive of char 6
        }
        let yanked = b.key(Key::Char('y'), 20, 80).yanked;
        assert_eq!(yanked.as_deref(), Some("HRESULT"));
        assert_eq!(b.mode_label(), None); // visual cleared after yank
    }

    #[test]
    fn yy_yanks_the_whole_line() {
        let mut b = TextBuffer::new(vec!["first".into(), "second".into()]);
        b.key(Key::Char('j'), 20, 80); // -> line 1
        assert_eq!(type_keys(&mut b, "yy").as_deref(), Some("second"));
    }

    #[test]
    fn np_swallowed_colon_falls_through() {
        let mut b = TextBuffer::new(vec!["x".into()]);
        // `n`/`p` are swallowed (no tab switch from the pager); `:` falls through.
        assert!(b.key(Key::Char('n'), 20, 80).consumed);
        assert!(b.key(Key::Char('p'), 20, 80).consumed);
        assert!(!b.key(Key::Char(':'), 20, 80).consumed);
    }

    #[test]
    fn find_char_moves_cursor_onto_target() {
        let mut b = TextBuffer::new(vec!["abc(def)ghi".into()]);
        type_keys(&mut b, "f("); // jump to the '('
        assert_eq!(b.cx, 3);
        type_keys(&mut b, "f)"); // jump forward to the ')'
        assert_eq!(b.cx, 7);
        type_keys(&mut b, "F("); // jump back to the '('
        assert_eq!(b.cx, 3);
    }

    #[test]
    fn till_char_stops_before_target() {
        let mut b = TextBuffer::new(vec!["abc(def)".into()]);
        type_keys(&mut b, "t("); // land just before '('
        assert_eq!(b.cx, 2);
    }

    #[test]
    fn repeat_find_with_semicolon_and_comma() {
        let mut b = TextBuffer::new(vec!["a.b.c.d".into()]);
        type_keys(&mut b, "f."); // first '.'
        assert_eq!(b.cx, 1);
        type_keys(&mut b, ";"); // next '.'
        assert_eq!(b.cx, 3);
        type_keys(&mut b, ","); // back to previous '.'
        assert_eq!(b.cx, 1);
    }

    #[test]
    fn yank_find_includes_target_till_excludes_it() {
        let mut b = TextBuffer::new(vec!["key=value;".into()]);
        assert_eq!(type_keys(&mut b, "yf;").as_deref(), Some("key=value;"));
        let mut b2 = TextBuffer::new(vec!["key=value;".into()]);
        assert_eq!(type_keys(&mut b2, "yt;").as_deref(), Some("key=value"));
    }
}
