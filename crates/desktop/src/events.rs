//! The event loop: what the browser does with each window event and each of its own
//! [`UserEvent`]s, and when it next needs to wake up. `main` builds the window and the
//! [`App`], then hands every event to [`handle`].

use std::time::{Duration, Instant};

use tao::event::{ElementState, Event, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopWindowTarget};

#[cfg(windows)]
use crate::engines;
use crate::{clipboard_set, shellkeys, App, HintAct, ModeKind, UserEvent};

/// Handle one event from the tao event loop. `target` makes windows (`:detach`).
pub(crate) fn handle(
    app: &mut App,
    event: Event<'_, UserEvent>,
    target: &EventLoopWindowTarget<UserEvent>,
    control_flow: &mut ControlFlow,
) {
    let event = match event {
        Event::UserEvent(UserEvent::Engine { view, event }) => Event::UserEvent(
            app.route_engine_event(view, *event)
                .unwrap_or(UserEvent::Redraw),
        ),
        event => event,
    };
    *control_flow = ControlFlow::Wait;
    // A window carried by its tab follows the pointer: every move (whichever window
    // has the mouse) moves it, and letting go puts it down (see `detach.rs`).
    if app.carry.is_some() {
        match &event {
            Event::WindowEvent {
                event: WindowEvent::CursorMoved { .. },
                ..
            } => {
                app.carry_follow();
                schedule_wakeup(app, control_flow);
                return;
            }
            Event::WindowEvent {
                event:
                    WindowEvent::MouseInput {
                        state: ElementState::Released,
                        button: MouseButton::Left,
                        ..
                    },
                ..
            } => {
                app.carry_drop();
                schedule_wakeup(app, control_flow);
                return;
            }
            _ => {}
        }
    }
    match event {
        Event::NewEvents(StartCause::ResumeTimeReached { .. }) => on_timer(app),
        // An event for another of the browser's windows (`:detach`) goes to it. One
        // from a window that isn't ours goes on as before.
        Event::WindowEvent {
            window_id, event, ..
        } => match app.frame_of_window(window_id) {
            Some(k) if k != app.focused || (k != 0 && closes(&event)) => {
                on_other_window_event(app, k, event, control_flow)
            }
            _ => on_window_event(app, event, control_flow),
        },
        Event::UserEvent(event) => on_user_event(app, event, control_flow),
        Event::LoopDestroyed => app.teardown(),
        Event::RedrawRequested(window_id) => {
            let k = app.frame_of_window(window_id).unwrap_or(app.focused);
            if let Err(e) = app.with_frame(k, |app| app.draw()) {
                crate::journal::log("error", format!("draw error: {e}"));
            }
        }
        _ => {}
    }
    // Windows asked for during the event (`:detach`) need the event loop to exist.
    if !app.frame_requests.is_empty() {
        app.run_frame_requests(target);
    }
    // A glance lives only while it has focus; close it once this event is done.
    app.settle_glance();
    // Publish the key mode, so keys pressed in a focused page are routed for the
    // shell's current state (see `shellkeys`).
    shellkeys::set_mode(app.key_mode());
    log_state_change(app);
    if app.quit {
        app.teardown();
        *control_flow = ControlFlow::Exit;
    }

    schedule_wakeup(app, control_flow);
}

/// Write mode, active-tab and tab-count changes to the diagnostic log — checked
/// after every event, so each change is logged once whatever caused it.
fn log_state_change(app: &mut App) {
    let now = (app.mode, app.active, app.tabs.len());
    // After shutdown the tabs are dropped on purpose; `[exit] shutdown complete` must
    // stay the last line, since a log without it means the launch crashed.
    if now == app.logged_state || app.torn_down {
        return;
    }
    let (mode, active, count) = app.logged_state;
    if now.0 != mode {
        crate::journal::log("mode", format!("{mode:?} -> {:?}", now.0));
    }
    if now.2 != count {
        crate::journal::log("tabs", format!("{count} -> {} tabs open", now.2));
    }
    if now.1 != active || now.2 != count {
        let tab = now.1.and_then(|i| app.tabs.get(i));
        let what = tab.map_or(String::new(), |t| {
            if t.private {
                " (private)".to_string()
            } else {
                format!(" {}", t.url)
            }
        });
        crate::journal::log("tabs", format!("active tab {:?}{what}", now.1));
    }
    app.logged_state = now;
}

/// A `WaitUntil` deadline set by [`schedule_wakeup`] passed: blink cursors, advance the
/// loading sweep, expire status messages, poll focus and the `:res` monitor.
fn on_timer(app: &mut App) {
    // A carried window keeps up with the pointer even between mouse events.
    app.carry_tick();
    // With several windows, the keyboard follows whichever the OS has in front.
    if app.carry.is_none() {
        app.follow_foreground();
    }
    // A transient status flash (e.g. a finished background `:ai`) times out.
    app.expire_status_flash();
    app.expire_staged_note();
    // A finished download's outcome has been on show long enough.
    if app.transfers.expire(Instant::now()) {
        app.window.request_redraw();
    }
    // Background tabs that have been off screen long enough sleep or unload.
    app.sleep_idle_tabs();
    // Advance the tab strip's loading sweep. Mode-independent: a page can
    // load while you're typing a command or in passthrough.
    if app.any_tab_loading() {
        app.window.request_redraw();
    }
    // A held-back terminal resize (zoom/drag burst settling): repaint —
    // the draw's sync_active_term_size applies it once the target settles.
    if app.term_resize.deadline().is_some() {
        app.window.request_redraw();
    }
    // A terminal repaint held for its frame slot.
    if app.term_redraw_at.is_some_and(|at| Instant::now() >= at) {
        app.term_redraw_at = None;
        app.window.request_redraw();
    }
    // The terminal cursor's blink, including the change that stops it shown.
    if app.term_cursor_blinks()
        && app.term_blink_at.elapsed()
            < crate::term::blink_stop(&app.config).saturating_add(crate::term::BLINK_HALF)
    {
        app.window.request_redraw();
    }
    // A finished bell flash repaints without it.
    app.expire_term_bells();
    // Repeatable pane-resize auto-leaves after a spell of no resize key, so a
    // later j/k (meant to scroll) doesn't silently resize.
    if app.mode == ModeKind::PaneResize
        && app.pane_resize_at.elapsed() >= crate::app::PANE_RESIZE_TIMEOUT
    {
        app.mode = ModeKind::Normal;
        app.clear_status();
        app.window.request_redraw();
    }
    if matches!(app.mode, ModeKind::Command | ModeKind::Find) {
        app.cursor_on = !app.cursor_on;
        app.window.request_redraw();
    } else if matches!(
        app.mode,
        ModeKind::Normal | ModeKind::Scroll | ModeKind::ScrollCaret
    ) || (app.mode == ModeKind::Hint && app.hint_act == HintAct::Scroll)
    {
        // Read-mode caret: blink its block cursor.
        if app.read_caret_active() {
            app.cursor_on = !app.cursor_on;
            app.window.request_redraw();
        }
        // Focus backstop: reclaim keyboard focus if a click handed it to
        // the webview (see reclaim_focus_tick).
        app.reclaim_focus_tick();
        // Live `:res` monitor: re-sample on the tick.
        if app.active_is_res() {
            app.refresh_res();
            app.window.request_redraw();
        }
    }
}

/// Whether `event` closes its window.
fn closes(event: &WindowEvent<'_>) -> bool {
    matches!(event, WindowEvent::CloseRequested)
}

/// An event for window `k`: one that isn't the focused window, or a detached window
/// being closed. The first window closing still quits; a detached one takes its tabs
/// with it. Focus makes it the focused window (then it's handled like any focus
/// change); a resize lays it out again. Pointer events wait until it has focus.
fn on_other_window_event(
    app: &mut App,
    k: usize,
    event: WindowEvent<'_>,
    control_flow: &mut ControlFlow,
) {
    match event {
        WindowEvent::CloseRequested if k == 0 => on_window_event(app, event, control_flow),
        WindowEvent::CloseRequested => {
            crate::journal::log("window", format!("window {} closed", k + 1));
            app.close_frame(k);
        }
        WindowEvent::Focused(true) => {
            app.focus_frame(k);
            on_window_event(app, event, control_flow);
        }
        WindowEvent::Focused(false) => app.frames[k].has_focus = false,
        WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
            app.refresh_frame(k);
            app.frames[k].window.request_redraw();
        }
        _ => {}
    }
}

fn on_window_event(app: &mut App, event: WindowEvent<'_>, control_flow: &mut ControlFlow) {
    match event {
        WindowEvent::CloseRequested => {
            crate::journal::log(
                "window",
                "close requested (window closed / Alt+F4 / Windows)",
            );
            app.teardown();
            *control_flow = ControlFlow::Exit;
        }
        WindowEvent::Resized(size) => {
            crate::journal::log(
                "window",
                format!("resized to {}x{}", size.width, size.height),
            );
            app.on_resize(size.width, size.height);
        }
        WindowEvent::ModifiersChanged(state) => {
            app.modifiers = state;
            app.on_modifiers_changed();
            // Pressing or letting go of Ctrl over a terminal link shows or hides it.
            app.term_link_hover();
        }
        WindowEvent::Focused(focused) => {
            crate::journal::log(
                "window",
                if focused {
                    "focus gained"
                } else {
                    "focus lost"
                },
            );
            if focused {
                app.frames[app.focused].last_focus_gain = Instant::now();
            }
            app.frames[app.focused].has_focus = focused;
            app.term_blink_at = Instant::now();
            app.window.request_redraw();
        }
        WindowEvent::CursorMoved { position, .. } => {
            app.frames[app.focused].cursor_pos = (position.x, position.y);
            // Left-drag inside the command line extends the selection.
            app.bar_drag(position.x);
            // Left-drag inside a terminal pane extends ITS selection.
            app.term_select_drag(position.x, position.y);
            // A terminal program tracking the mouse hears the motion.
            app.term_mouse_motion(position.x, position.y);
            // Ctrl over a terminal link underlines it.
            app.term_link_hover();
            // Left-drag on a tab slides it along the strip.
            app.tab_drag_move(position.x, position.y);
            // Ctrl+drag on a native pane takes it out into a window of its own.
            app.pane_drag_move(position.x, position.y);
            // Hovering the command bar reveals the full (vs. shortened) URL.
            let (_, h) = app.inner();
            let over_bar = app.bar_h() > 0 && position.y >= (h as f64 - app.bar_h() as f64);
            // Widen the tab under the pointer and show its buttons.
            app.update_tab_hover(Some((position.x, position.y)));
            // Highlight the button under the pointer.
            let over_button = app.button_at(position.x, position.y);
            if over_button != app.frames[app.focused].button_hover {
                app.frames[app.focused].button_hover = over_button;
                app.window.request_redraw();
            }
            if over_bar != app.frames[app.focused].bar_hover {
                app.frames[app.focused].bar_hover = over_bar;
                if app.mode == ModeKind::Normal {
                    app.window.request_redraw();
                }
            }
        }
        // The cursor left the parent client area — including moving up onto the
        // child webview, which swallows CursorMoved. Drop the bar hover so the
        // URL collapses back to its short form instead of getting stuck full.
        WindowEvent::CursorLeft { .. } => {
            // A release over the child webview can be missed by the parent, so
            // also end any in-progress drag-select here.
            app.bar_dragging = false;
            // Same for a terminal drag — but drop it WITHOUT copying: leaving
            // the client area (often just crossing onto a sibling web pane's
            // HWND) isn't a release, and shouldn't clobber the clipboard. What
            // was selected stays highlighted and yankable.
            app.term_drag = None;
            // A button a terminal program was told about went down: tell it the
            // button is up again, or it would stay held there.
            if let Some(held) = app.term_mouse_held {
                app.term_mouse_release(held.button, true);
            }
            app.term_mouse_hover = None;
            app.clear_term_link_hover();
            // A tab drag goes on outside the window: it may be thrown out to detach it.
            app.tab_drag_left();
            app.update_tab_hover(None);
            if app.frames[app.focused].button_hover.take().is_some() {
                app.window.request_redraw();
            }
            if app.frames[app.focused].bar_hover {
                app.frames[app.focused].bar_hover = false;
                if app.mode == ModeKind::Normal {
                    app.window.request_redraw();
                }
            }
        }
        // Clicks on the top tab bar: hit a tab label to switch to it, or
        // drag the borderless window by the empty strip (QoL — like a title
        // bar). The webview owns clicks below the bar.
        WindowEvent::MouseInput {
            state: ElementState::Released,
            button: MouseButton::Left,
            ..
        } => {
            app.bar_dragging = false;
            // A press a terminal program got: its release goes there too.
            app.term_mouse_release(0, false);
            // Ends a terminal drag-select and copies what it covered.
            app.term_select_end();
            // Drops a dragged tab where it is.
            app.end_tab_drag();
            // A Ctrl+press that never became a pane drag was just a click.
            app.frames[app.focused].pane_drag = None;
        }
        // Right-press on a natively-drawn surface (terminal, :read, a vim
        // pager, the command line): copy that surface's selection. Web panes
        // handle their own right-click in the page's context menu.
        WindowEvent::MouseInput {
            state: ElementState::Pressed,
            button: MouseButton::Right,
            ..
        } => {
            crate::journal::log(
                "mouse",
                format!("right press at {:?}", app.frames[app.focused].cursor_pos),
            );
            // A terminal program reading the mouse gets the right button; otherwise
            // a right press copies the surface's selection.
            if !app.term_mouse_button_press(2) {
                app.right_click_copy(
                    app.frames[app.focused].cursor_pos.0,
                    app.frames[app.focused].cursor_pos.1,
                )
            }
        }
        WindowEvent::MouseInput {
            state: ElementState::Pressed,
            button: MouseButton::Middle,
            ..
        } => {
            app.term_mouse_button_press(1);
        }
        WindowEvent::MouseInput {
            state: ElementState::Released,
            button: MouseButton::Right,
            ..
        } => {
            app.term_mouse_release(2, false);
        }
        WindowEvent::MouseInput {
            state: ElementState::Released,
            button: MouseButton::Middle,
            ..
        } => {
            app.term_mouse_release(1, false);
        }
        WindowEvent::MouseInput {
            state: ElementState::Pressed,
            button: MouseButton::Left,
            ..
        } => {
            crate::journal::log(
                "mouse",
                format!("left press at {:?}", app.frames[app.focused].cursor_pos),
            );
            let (_, h) = app.inner();
            let bar_top = h as f64 - app.bar_h() as f64;
            let on_bar = app.bar_h() > 0 && app.frames[app.focused].cursor_pos.1 >= bar_top;
            app.click_away_from_bar(on_bar);
            if on_bar {
                // Click the command/status bar: edit the URL or place the caret.
                app.bar_click(app.frames[app.focused].cursor_pos.0);
            } else if let Some(i) = app.button_at(
                app.frames[app.focused].cursor_pos.0,
                app.frames[app.focused].cursor_pos.1,
            ) {
                // A clickable button (back / forward / reload, or the user's own).
                app.press_button(i);
            } else if let Some((pos, button)) = app.tab_button_at(
                app.frames[app.focused].cursor_pos.0,
                app.frames[app.focused].cursor_pos.1,
            ) {
                // A hovered tab's close or mute button.
                app.press_tab_button(pos, button);
            } else if app.sidebar_w() > 0
                && app.frames[app.focused].cursor_pos.0 < app.sidebar_w() as f64
            {
                // The vertical tab sidebar: a row switches to that tab (and can be
                // dragged up or down), the empty space below the tabs moves the
                // (borderless) window.
                if let Some(i) = app.sidebar_tab_at(app.frames[app.focused].cursor_pos.1) {
                    app.jump_to(i);
                    app.start_tab_drag(i, app.frames[app.focused].cursor_pos.1);
                    app.window.request_redraw();
                } else {
                    let _ = app.window.drag_window();
                }
            } else if !app.tabs.is_empty()
                && app.frames[app.focused].cursor_pos.1 < app.tab_bar_h() as f64
            {
                if let Some(i) = app.tab_at_pixel(app.frames[app.focused].cursor_pos.0) {
                    // Switch to the tab, and arm a drag to reorder it.
                    app.jump_to(i);
                    app.start_tab_drag(i, app.frames[app.focused].cursor_pos.0);
                    app.window.request_redraw();
                } else {
                    let _ = app.window.drag_window();
                }
            } else if let Some((tab, rect)) = app.pane_at_pixel(
                app.frames[app.focused].cursor_pos.0,
                app.frames[app.focused].cursor_pos.1,
            ) {
                // A press on a (native) pane below the tab bar. Web panes
                // consume the click in their own HWND, so this only fires for
                // terminal/read/vim/blank panes; the web half of the same
                // gesture arrives as `PaneClick`. Both go through
                // `focus_pane_click`, which carries passthrough across the move
                // and hands the keyboard to whichever pane now owns it.
                if app.is_split() {
                    app.focus_pane_click(tab);
                }
                // Then hand the press to a terminal program reading the mouse, or
                // start a drag-selection if that pane is a terminal (also when
                // unsplit — one terminal filling the band still selects).
                // Ctrl+press (not on a terminal link): dragging takes the pane out into a
                // window of its own (see `detach.rs`); a Ctrl+click stays a click.
                let ctrl_drag = app.modifiers.control_key()
                    && app.config.setting("windows.drag_detach")
                    && app.config.setting("windows.detach");
                let on_link = app.term_click_link(tab, rect);
                if !on_link && ctrl_drag {
                    app.frames[app.focused].pane_drag =
                        Some((tab, app.frames[app.focused].cursor_pos));
                } else if !on_link && !app.term_mouse_press(tab, rect, 0) {
                    app.term_select_start(
                        tab,
                        rect,
                        app.frames[app.focused].cursor_pos.0,
                        app.frames[app.focused].cursor_pos.1,
                    );
                }
            }
        }
        // Mouse wheel: scroll the native-drawn content under the cursor (the
        // terminal's scrollback, or a `:read` document). Web tabs receive the
        // wheel directly via their child window, so they never reach here.
        WindowEvent::MouseWheel { delta, .. } => {
            let dy = match delta {
                MouseScrollDelta::LineDelta(_, y) => y as f64,
                MouseScrollDelta::PixelDelta(pos) => pos.y / 40.0,
                _ => 0.0,
            };
            if dy != 0.0 {
                app.on_wheel(dy);
            }
        }
        WindowEvent::KeyboardInput {
            event: key,
            is_synthetic,
            ..
        } if takes_key_press(key.state, is_synthetic) => {
            let key = packet_as_char(key);
            if app.is_ime_echo(&key) {
                return;
            }
            app.handle_key(&key);
            if app.quit {
                app.teardown();
                *control_flow = ControlFlow::Exit;
            }
        }
        // Text from an input method (Japanese/Chinese/Korean IME, the emoji panel).
        WindowEvent::ReceivedImeText(text) => app.on_ime_text(&text),
        // A program using the kitty keyboard protocol can ask for key releases too.
        WindowEvent::KeyboardInput {
            event: key,
            is_synthetic: false,
            ..
        } if key.state == ElementState::Released && app.term_wants_releases() => {
            app.key_term(&key);
        }
        _ => {}
    }
}

fn on_user_event(app: &mut App, event: UserEvent, control_flow: &mut ControlFlow) {
    match event {
        // Already unwrapped and routed to its view at the top of `handle`.
        UserEvent::Engine { .. } => {}
        // Only a page sends these, and `route_engine_event` handles them for that page.
        UserEvent::HintClick(..)
        | UserEvent::EngineCrashed(_)
        | UserEvent::EngineWarning(_)
        | UserEvent::Inspect
        | UserEvent::ViewSource
        | UserEvent::PageCursor(_)
        | UserEvent::PaneDrag
        | UserEvent::LinkDrag
        | UserEvent::ReadHtml(_) => {}
        UserEvent::UpdateChecked { release, manual } => app.on_update_checked(release, manual),
        UserEvent::UpdateDownloaded { result, now } => app.on_update_downloaded(result, now),
        UserEvent::UpdateCheckDue => app.on_update_check_due(),
        // Servo's own events only occur inside its helper process (`engines::servo::host`).
        #[cfg(all(windows, feature = "servo-engine"))]
        UserEvent::Servo(_) => {}
        #[cfg(windows)]
        UserEvent::Remote(event) => engines::remote::on_event(app, event),
        UserEvent::ExitToNormal => app.exit_to_normal(),
        UserEvent::InsertEscape => {
            let proxy = app.proxy.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(150));
                let _ = proxy.send_event(UserEvent::InsertEscapeDue);
            });
        }
        UserEvent::InsertEscapeDue if app.mode == ModeKind::Insert => app.exit_to_normal(),
        UserEvent::InsertEscapeDue => {}
        UserEvent::SyncAdblock => app.broadcast_adblock(),
        UserEvent::FocusShell => {
            match app.mode {
                ModeKind::Hint if app.hint_act == HintAct::Scroll => {
                    app.exit_hint();
                    app.reclaim_shell_focus();
                }
                // Passthrough persists across navigation: re-assert it on the new
                // page and keep the page focused.
                ModeKind::Passthrough => {
                    app.set_page_mode("passthrough");
                    if let Some(wv) = app.active_webview() {
                        let _ = wv.focus();
                    }
                }
                // Insert, Caret and Scroll are tied to the old page's DOM; navigation ends
                // them (the field/caret is gone on the new document).
                ModeKind::Insert | ModeKind::Caret | ModeKind::Scroll | ModeKind::ScrollCaret => {
                    app.set_page_mode("normal");
                    app.mode = ModeKind::Normal;
                    app.reclaim_shell_focus();
                    app.window.request_redraw();
                }
                // Reclaim KEYBOARD focus from the webview child, but never steal the
                // FOREGROUND: this fires on every page-load/`page-ready`, and a busy
                // site (ads, video, redirects) that finishes loading after you've
                // alt-tabbed away must not pop the window back to the front.
                // `SetFocus` no-ops when we aren't the foreground app, so leaving is
                // respected; the periodic `reclaim_focus_tick` restores keyboard
                // focus when you actually return.
                _ => app.reclaim_shell_focus(),
            }
            // A navigation (e.g. clicking a link that yielded focus) lands on a
            // fresh page with the shell back in control — end any page-focus yield.
            app.page_focus_yielded = false;
            // The old page's hovered-link readout is stale on a new document.
            app.hover_link = None;
            // A fresh navigation can reset the page's zoom factor — re-apply.
            app.apply_active_zoom();
            // Track the post-navigation URL in the status bar.
            app.refresh_active_url();
            app.window.request_redraw();
        }
        UserEvent::GrabFocus => {
            // Only in Normal mode: the shell owns the keyboard there. In
            // Insert/Passthrough the page legitimately holds focus. A bare-area
            // click ends any prior page-focus yield.
            if app.mode == ModeKind::Normal {
                app.page_focus_yielded = false;
                // The gesture resolved to "the shell keeps the keyboard": end the
                // grace so the poll guards this page again immediately.
                app.page_gesture_at = None;
                app.reclaim_shell_focus();
            }
        }
        // A click on a page control left focus in the page so its menu stays open.
        // With `modes.page_keeps_keys` off it's treated like a click on the bare page.
        UserEvent::PageHold if !app.config.setting("modes.page_keeps_keys") => {
            if app.mode == ModeKind::Normal {
                app.page_focus_yielded = false;
                app.page_gesture_at = None;
                app.reclaim_shell_focus();
            }
        }
        UserEvent::PageHold => {
            if app.mode == ModeKind::Normal && app.active_webview().is_some() {
                app.page_focus_yielded = true;
                app.window.request_redraw();
            }
        }
        // A click landed in a text field: enter Insert so typing goes to the page
        // (and clicking away later drops back to Normal on its own).
        // With `modes.auto_insert` off the browser keeps the keyboard: `i` enters Insert.
        UserEvent::PageEdit if !app.config.setting("modes.auto_insert") => {
            if app.mode == ModeKind::Normal {
                app.page_focus_yielded = false;
                app.page_gesture_at = None;
                app.reclaim_shell_focus();
            }
        }
        UserEvent::PageEdit => {
            if app.mode == ModeKind::Normal {
                app.page_focus_yielded = false;
                app.enter_insert();
                app.window.request_redraw();
            }
        }
        UserEvent::LinkHover(href) => {
            // Only the focused tab's hover readout matters; ignore stray reports
            // from a background pane. Empty = the pointer left the link.
            let next = (!href.is_empty() && app.config.setting("ui.link_preview")).then_some(href);
            if app.hover_link != next {
                app.hover_link = next;
                app.window.request_redraw();
            }
        }
        UserEvent::ReclaimNormal => app.reclaim_from_page(),
        UserEvent::ReplayToShell(claim) => {
            // A page can send this message by itself: only a key that was really
            // pressed goes any further.
            let Some(key) = crate::page_trust::confirm_key(claim) else {
                return;
            };
            // Only while still in Normal: a key queued behind one that changed
            // mode (`:` opening the command bar) is already on its way to the
            // shell, which holds focus by then.
            if app.mode == ModeKind::Normal {
                app.reclaim_from_page();
                // Publish the mode now, so keys typed right behind this one see
                // the shell's new state.
                shellkeys::set_mode(app.key_mode());
            }
            shellkeys::replay(key);
        }
        UserEvent::PaneClick => {
            // A gesture is under way in the page: hold the focus-reclaim poll off
            // until it has finished and the bridge has said who should keep the
            // keyboard (see `reclaim_focus_tick`).
            app.page_gesture_at = Some(Instant::now());
            // A click in the page closes an open command line, as one on the chrome does.
            app.click_away_from_bar(false);
            // Clicking inside a web pane focuses it (web panes consume the click in
            // their HWND, so this is the only way they reach us). Use the OS cursor
            // position, since CursorMoved isn't delivered over a child webview.
            // `focus_pane_click` only marks the pane active — it must NOT reclaim the
            // keyboard, or it'd yank focus straight back off the page you just
            // clicked, leaving the pane merely "selected" until a second click.
            if app.is_split() {
                if let Some((x, y)) = app.cursor_client_pos() {
                    if let Some((tab, _)) = app.pane_at_pixel(x as f64, y as f64) {
                        app.focus_pane_click(tab);
                    }
                }
            }
        }
        UserEvent::ExitHint => {
            app.hint_input.clear();
            app.hint_act = HintAct::Follow;
            app.mode = ModeKind::Normal;
            app.window.set_focus();
            app.window.request_redraw();
        }
        UserEvent::ScrollSelected => {
            if app.mode == ModeKind::Hint && app.hint_act == HintAct::Scroll {
                app.hint_input.clear();
                app.hint_act = HintAct::Follow;
                app.mode = ModeKind::Scroll;
                app.set_page_mode("scroll");
                app.reclaim_shell_focus();
                app.window.request_redraw();
            }
        }
        UserEvent::ScrollExit => {
            if matches!(app.mode, ModeKind::Scroll | ModeKind::ScrollCaret) {
                app.exit_to_normal();
                app.set_status("scroll target is no longer available");
            } else if app.mode == ModeKind::Hint && app.hint_act == HintAct::Scroll {
                app.exit_hint();
                app.set_status("no scrollable boxes on screen");
            }
        }
        UserEvent::HintEdit => {
            // The hint selected a text field: enter Insert (type into the page),
            // then focus the field itself within the page.
            app.hint_input.clear();
            app.enter_insert();
            if let Some(wv) = app.active_webview() {
                let _ = wv.evaluate_script(
                    "window.__hintTarget&&(window.__hintTarget.focus(),window.__hintTarget=null)",
                );
            }
            app.window.request_redraw();
        }
        UserEvent::HintOpen(url) => {
            // The page already cleared its badges; just reset shell hint state
            // and open the link in a fresh tab.
            app.hint_input.clear();
            app.hint_act = HintAct::Follow;
            app.mode = ModeKind::Normal;
            app.window.set_focus();
            app.open_tab(&url, app.nojs, true);
        }
        UserEvent::HintZapped(zapped) => app.on_zapped(zapped),
        UserEvent::ZapUndone(back, left) => app.on_zap_undone(back, left),
        UserEvent::HintCopy(url) => {
            // Copy mode (`yf`): the page already cleared its badges — reset the
            // shell's hint state, take the keyboard back, and yank the address.
            app.hint_input.clear();
            app.hint_act = HintAct::Follow;
            app.mode = ModeKind::Normal;
            app.window.set_focus();
            app.copy_text(&url);
            app.window.request_redraw();
        }
        UserEvent::ReadReady {
            doc,
            replace,
            record,
        } => {
            app.show_read_document(*doc, replace, record);
        }
        UserEvent::ReadReopened { id, url, doc } => {
            app.fill_reopened_read(id, &url, doc.map(|d| *d));
        }
        UserEvent::ReadFailed(e) => {
            app.set_error(format!("read failed: {e}"));
            app.window.request_redraw();
        }
        UserEvent::Navigate(url) => {
            if let Some(i) = app.active {
                // Shell-driven `load_url` reads as not-user-initiated; stamp intent so
                // the native guard lets this de-proxy redirect through.
                if let Some(wv) = app.tabs.get(i).and_then(|t| t.webview()) {
                    let _ = wv.load_url(&url);
                }
                // Reflect the de-proxied address in the status bar right away
                // (the live URL refresh on page-load will confirm it).
                if let Some(t) = app.tabs.get_mut(i) {
                    t.url = url;
                }
                app.window.request_redraw();
            }
        }
        UserEvent::RedirectBlocked(url) => {
            // Show the destination we refused, truncated so a long tracking URL
            // doesn't blow out the status bar.
            let short: String = url.chars().take(80).collect();
            app.set_warning(format!("blocked redirect → {short}"));
            app.window.request_redraw();
        }
        UserEvent::PopupBlocked(url) => {
            let short: String = url.chars().take(80).collect();
            app.set_warning(format!("blocked pop-up → {short}  (:ads off to allow)"));
            app.window.request_redraw();
        }
        UserEvent::PopupPane => app.adopt_popups(),
        // Only meaningful from its pop-up's view, which `route_engine_event` handles.
        UserEvent::PopupClosed => {}
        UserEvent::DroppedLink(url) if app.config.setting("tabs.drop_links") => {
            app.open_tab(&url, app.nojs, true)
        }
        UserEvent::DroppedLink(_) => {}
        UserEvent::InsertBlur if app.config.setting("modes.leave_insert_on_blur") => {
            app.exit_to_normal()
        }
        UserEvent::InsertBlur => {}
        UserEvent::GlanceOpen(url) => {
            // From a `q` hint, the page already cleared its badges.
            if app.mode == ModeKind::Hint {
                app.hint_input.clear();
                app.hint_act = HintAct::Follow;
                app.mode = ModeKind::Normal;
            }
            app.open_glance(&url);
        }
        UserEvent::GlanceClose => app.close_glance(),
        UserEvent::OpenPopupTab(url) => {
            // A real new-tab click the popup guard cleared: re-open it as a managed
            // tab (new tabs here live in our tab strip, not as OS popups).
            app.open_tab(&url, app.nojs, true);
        }
        #[cfg(windows)]
        UserEvent::EnginePackage(done) => app.on_engine_package(done),
        UserEvent::Transfer { key, transfer } => {
            app.transfers.update(key, transfer);
            app.window.request_redraw();
        }
        UserEvent::BlocklistReady => {
            // Quiet by default (don't clobber a useful status); the engine simply
            // starts catching navigations from here on.
        }
        UserEvent::AdblockFailed(reason) => app.set_error(format!("ad blocker: {reason}")),
        UserEvent::AdblockApplied => app.reload_visible_web_panes(),
        UserEvent::ExtensionsListed {
            request,
            view,
            result,
        } => {
            if request == app.extension_request && app.view_by_id(view).is_some() {
                match result {
                    Ok(items) => app.show_extensions_page(view, items),
                    Err(error) => app.set_error(error),
                }
            }
        }
        UserEvent::Download(event) => app.on_download(event),
        UserEvent::OpenExternal(target) => app.open_external(&target),
        UserEvent::PermissionAsk { id, url, what } => app.on_permission_ask(id, &url, what),
        UserEvent::DataCleared {
            label,
            ai_id,
            result,
        } => {
            // Announce failures, including those from the bonus engine-history
            // clear. An empty label only suppresses successful bonus reports.
            if let Err(error) = result {
                let target = if label.is_empty() {
                    "engine history"
                } else {
                    &label
                };
                let message = format!("could not clear {target}: {error}");
                let shown_in_chat = ai_id.is_some_and(|id| app.ai_note(id, &message));
                if !shown_in_chat {
                    app.set_error(message);
                    app.window.request_redraw();
                }
            } else if !label.is_empty() {
                // If an :ai tab asked for it, confirm in that chat; fall back to the
                // status bar only when that tab isn't the one on screen.
                let shown_in_chat = ai_id.is_some_and(|id| app.ai_action_done(id, &label));
                if !shown_in_chat {
                    app.set_status(format!("cleared {label}"));
                    app.window.request_redraw();
                }
            }
        }
        UserEvent::SchemeInstalled { ai_id, result } => {
            app.finish_scheme_install(ai_id, result);
        }
        UserEvent::RestoreDefaults => {
            // The Ctrl+Alt+Shift+R panic chord, pressed in a focused page (WebView2's
            // accelerator event, ahead of the page). Same action as `:restore`.
            app.run_action("restore", serde_json::json!({}));
        }
        UserEvent::TermDone { cmd, output, code } => {
            app.show_term_result(&cmd, &output, code);
        }
        UserEvent::TermOutput { id, data } => app.feed_terminal(id, &data),
        UserEvent::CaretYank(text) => {
            let n = text.chars().count();
            clipboard_set(&text);
            if app.mode == ModeKind::Caret {
                app.mode = ModeKind::Normal;
            } else if app.mode == ModeKind::ScrollCaret {
                app.mode = ModeKind::Scroll;
            }
            app.set_status(format!("yanked {n} chars"));
            app.window.request_redraw();
        }
        UserEvent::ClipCopy(text) => {
            app.copy_text(&text);
            app.window.request_redraw();
        }
        UserEvent::CaretExit => {
            if matches!(app.mode, ModeKind::Caret | ModeKind::ScrollCaret) {
                app.mode = if app.mode == ModeKind::ScrollCaret {
                    ModeKind::Scroll
                } else {
                    ModeKind::Normal
                };
                app.clear_status();
                app.window.request_redraw();
            }
        }
        UserEvent::AiReply {
            id,
            turn,
            convo,
            round,
            result,
        } => app.ai_reply(id, turn, convo, round, result),
        UserEvent::AiWaiting { id, turn, secs } => app.ai_waiting(id, turn, secs),
        UserEvent::PageFullscreen(on) => app.set_page_fullscreen(on),
        // An SPA navigation changed the page URL without a document load: sync the
        // stored URL (and, for real steps, the H/L back stack) + repaint the bar.
        UserEvent::UrlChanged { record } => {
            app.refresh_active_url_record(record);
            app.window.request_redraw();
        }
        UserEvent::Redraw => app.window.request_redraw(),
        UserEvent::TermClosed { id } => {
            crate::journal::log("term", format!("terminal {id} exited (its shell ended)"));
            // `term.close_on_exit` off keeps the tab and its output (the `:theme`
            // editor still closes: its exit is what applies the edit).
            if app.config.setting("term.close_on_exit") || app.config_edit_term == Some(id) {
                app.close_term_tab(id)
            } else {
                app.set_status("the shell in that terminal ended — x closes its tab");
            }
        }
        UserEvent::Quit => {
            crate::journal::log("exit", "quit requested by an event");
            app.teardown();
            *control_flow = ControlFlow::Exit;
        }
    }
}

/// Decide when the loop next needs to wake: plain `Wait` unless something is animating,
/// polling or waiting on a deadline.
fn schedule_wakeup(app: &App, control_flow: &mut ControlFlow) {
    // While typing a command, keep waking to blink the cursor (unless we're
    // already exiting). Outside Command mode we stay on plain Wait.
    if !matches!(
        *control_flow,
        ControlFlow::Exit | ControlFlow::ExitWithCode(_)
    ) {
        if matches!(app.mode, ModeKind::Command | ModeKind::Find) {
            // Blink the command-bar cursor.
            *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(530));
        } else if app.mode == ModeKind::Normal && app.read_caret_active() {
            // Blink the read-mode caret's block cursor.
            *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(530));
        } else if app.active_pane_is_webview
            && (matches!(
                app.mode,
                ModeKind::Normal | ModeKind::Scroll | ModeKind::ScrollCaret
            ) || (app.mode == ModeKind::Hint && app.hint_act == HintAct::Scroll))
        {
            // Poll to keep keyboard focus on the shell while the FOCUSED pane is a
            // web tab (the click-focus backstop).
            *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(300));
        } else if app.mode == ModeKind::Normal && app.background_webview_visible {
            // A web pane is merely visible beside a focused terminal/read pane: it
            // can still trap the keyboard on a stray click, but that's rare — tick
            // slowly so working in the native pane stays near-idle. Fully idle
            // otherwise — zero wakeups on welcome/read/term-only layouts.
            *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(1000));
        } else if app.mode == ModeKind::Normal && app.active_is_res() {
            // Auto-refresh the live resource monitor about once a second.
            *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(1000));
        } else if app.mode == ModeKind::PaneResize {
            // Wake at the resize-mode idle deadline so it can auto-exit.
            *control_flow =
                ControlFlow::WaitUntil(app.pane_resize_at + crate::app::PANE_RESIZE_TIMEOUT);
        }
        // A window carried by its tab: follow the pointer at about 60 per second, as
        // a backstop to the mouse events (only during the carry).
        if app.carry.is_some() {
            let deadline = Instant::now() + Duration::from_millis(16);
            let next = match *control_flow {
                ControlFlow::WaitUntil(t) => t.min(deadline),
                _ => deadline,
            };
            *control_flow = ControlFlow::WaitUntil(next);
        }
        // Several windows: check which one the OS has in front a few times a second
        // (a click on another window's page moves the keyboard there without telling
        // its shell window; see `follow_foreground`). Never with just one window.
        if app.frames.len() > 1 {
            let deadline = Instant::now() + Duration::from_millis(300);
            let next = match *control_flow {
                ControlFlow::WaitUntil(t) => t.min(deadline),
                _ => deadline,
            };
            *control_flow = ControlFlow::WaitUntil(next);
        }
        // A page is loading: wake fast enough for the tab strip's progress sweep to
        // read as motion. Merged (not chained onto the mode branches above) because
        // a load can be in flight in any mode.
        if app.any_tab_loading() {
            let deadline = Instant::now() + Duration::from_millis(60);
            let next = match *control_flow {
                ControlFlow::WaitUntil(t) => t.min(deadline),
                _ => deadline,
            };
            *control_flow = ControlFlow::WaitUntil(next);
        }
        // A pending status-flash auto-clear: wake at its deadline (or sooner, if
        // another timer above already wins).
        if let Some(clear_at) = app.status.clear_at() {
            let next = match *control_flow {
                ControlFlow::WaitUntil(t) => t.min(clear_at),
                _ => clear_at,
            };
            *control_flow = ControlFlow::WaitUntil(next);
        }
        // The staged-update note's auto-clear, the same way.
        if let Some(clear_at) = app.staged_note_until {
            let next = match *control_flow {
                ControlFlow::WaitUntil(t) => t.min(clear_at),
                _ => clear_at,
            };
            *control_flow = ControlFlow::WaitUntil(next);
        }
        // A blinking terminal cursor's next change, the end of a bell flash, and a
        // terminal repaint waiting for its frame slot.
        for deadline in [
            app.term_blink_deadline(),
            app.term_bell_deadline(),
            app.term_redraw_at,
        ]
        .into_iter()
        .flatten()
        {
            let next = match *control_flow {
                ControlFlow::WaitUntil(t) => t.min(deadline),
                _ => deadline,
            };
            *control_flow = ControlFlow::WaitUntil(next);
        }
        // A finished download's outcome leaving the status bar.
        if let Some(deadline) = app.transfers.deadline() {
            let next = match *control_flow {
                ControlFlow::WaitUntil(t) => t.min(deadline),
                _ => deadline,
            };
            *control_flow = ControlFlow::WaitUntil(next);
        }
        // The next background tab due to sleep or unload.
        if let Some(deadline) = app.next_sleep_check() {
            let next = match *control_flow {
                ControlFlow::WaitUntil(t) => t.min(deadline),
                _ => deadline,
            };
            *control_flow = ControlFlow::WaitUntil(next);
        }
        // A held-back terminal resize: wake when its settle window closes.
        if let Some(deadline) = app.term_resize.deadline() {
            let next = match *control_flow {
                ControlFlow::WaitUntil(t) => t.min(deadline),
                _ => deadline,
            };
            *control_flow = ControlFlow::WaitUntil(next);
        }
    }
}

/// Unicode "packet" input (SendInput with KEYEVENTF_UNICODE: the emoji panel,
/// AutoHotkey, remote desktop, on-screen keyboards) reaches tao as an unidentified
/// key that carries its text. Treat it as that character, so it types like any other.
fn packet_as_char(mut key: tao::event::KeyEvent) -> tao::event::KeyEvent {
    if let Some(text) = packet_char(&key.logical_key, key.text) {
        key.logical_key = tao::keyboard::Key::Character(text);
    }
    key
}

/// The character an unidentified key with printable text types, if that's what it is.
fn packet_char(
    logical: &tao::keyboard::Key<'static>,
    text: Option<&'static str>,
) -> Option<&'static str> {
    match (logical, text) {
        (tao::keyboard::Key::Unidentified(_), Some(t))
            if !t.is_empty() && !t.chars().any(char::is_control) =>
        {
            Some(t)
        }
        _ => None,
    }
}

/// Whether a keyboard event is a key press the shell should act on. Releases never
/// are, and neither are SYNTHETIC presses: when the window gains focus, tao reports
/// every key still held down as a fresh press. A quick Alt+Tab into the browser
/// often lets go of Alt before Tab, so Tab is still down when focus arrives and the
/// focused terminal would receive a Tab the user typed in another app.
fn takes_key_press(state: ElementState, is_synthetic: bool) -> bool {
    state == ElementState::Pressed && !is_synthetic
}

#[cfg(test)]
mod tests {
    use super::{packet_char, takes_key_press};
    use tao::event::ElementState;

    /// Unicode packet input types its character; real unidentified keys and control
    /// text don't.
    #[test]
    fn packet_input_types_its_character() {
        use tao::keyboard::{Key, NativeKeyCode};
        let unknown = Key::Unidentified(NativeKeyCode::Windows(0));
        assert_eq!(packet_char(&unknown, Some("漢")), Some("漢"));
        assert_eq!(packet_char(&unknown, Some("é")), Some("é"));
        assert_eq!(packet_char(&unknown, None), None);
        assert_eq!(packet_char(&unknown, Some("\r")), None);
        assert_eq!(
            packet_char(&Key::Character("a"), Some("a")),
            None,
            "already a character"
        );
    }

    #[test]
    fn keys_still_held_when_focus_arrives_are_ignored() {
        assert!(takes_key_press(ElementState::Pressed, false));
        assert!(!takes_key_press(ElementState::Pressed, true));
        assert!(!takes_key_press(ElementState::Released, false));
        assert!(!takes_key_press(ElementState::Released, true));
    }
}
