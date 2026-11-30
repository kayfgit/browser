//! Detached windows: `:detach` moves a tab-strip entry (a tab, or a split with all
//! its panes) into a browser window of its own, `:attach` sends it back where it came
//! from, and `:focus N` / `Ctrl+W ]` / `[` move the keyboard between windows. See
//! `docs/detached-windows.md`.
//!
//! How the windows share one `App`: the focused window's tab strip is the one in
//! `App` (`entries`, `active`, `pane_focus`), so all the existing strip code (switching
//! tabs, splitting, closing) just works on it. Every other window keeps its strip in
//! its [`Frame`] ([`Strip`]). Focusing a window swaps its strip in
//! ([`App::focus_frame`]); laying out or drawing another window swaps it in for the
//! moment ([`App::with_frame`]). Tabs themselves stay in the one `App::tabs`, each a
//! leaf in exactly one window's strip.

use std::rc::Rc;

use anyhow::Context;
use tao::event_loop::EventLoopWindowTarget;

use crate::frame::{self, Frame, FrameRequest, Origin, PaneOrigin, Strip};
use crate::panes::PaneNode;
use crate::{App, ModeKind, UserEvent};

/// How far down and right of its window a detached window opens, in physical px.
const DETACH_OFFSET: i32 = 40;
/// Where a tab pulled out of the window holds its new window: this far in from its
/// top-left corner (physical px), about where its own tab sits in the new strip.
const DROP_GRAB: (i32, i32) = (60, 12);
/// How far (physical px) a Ctrl+pressed pane must be dragged before it comes out of
/// its window, so a Ctrl+click stays a click.
const PANE_DRAG_START: f64 = 24.0;

impl App {
    /// The window whose OS window is `id`.
    pub(crate) fn frame_of_window(&self, id: tao::window::WindowId) -> Option<usize> {
        self.frames.iter().position(|f| f.window.id() == id)
    }

    /// Every tab held by a window other than the focused one.
    pub(crate) fn tabs_in_other_frames(&self) -> Vec<usize> {
        self.frames.iter().flat_map(Frame::tabs).collect()
    }

    /// The tabs on screen in windows other than the focused one.
    pub(crate) fn shown_in_other_frames(&self) -> Vec<usize> {
        self.frames.iter().flat_map(Frame::shown_tabs).collect()
    }

    /// The window holding tab `tab` (the focused one if no other has it).
    pub(crate) fn frame_of_tab(&self, tab: usize) -> usize {
        self.frames
            .iter()
            .position(|f| f.tabs().contains(&tab))
            .unwrap_or(self.focused)
    }

    /// Make window `k` the one whose strip is in `App`, storing the current one's in
    /// its frame. Nothing else: no relayout, no mode change.
    fn swap_strip(&mut self, k: usize) {
        if k == self.focused || k >= self.frames.len() {
            return;
        }
        let incoming = self.frames[k].strip.take().unwrap_or_default();
        let outgoing = Strip {
            entries: std::mem::take(&mut self.entries),
            active: self.active.take(),
            pane_focus: std::mem::take(&mut self.pane_focus),
        };
        self.frames[self.focused].strip = Some(outgoing);
        self.entries = incoming.entries;
        self.active = incoming.active;
        self.pane_focus = incoming.pane_focus;
        self.focused = k;
        self.window = self.frames[k].window.clone();
        self.tag_log_window();
    }

    /// Tell the diagnostic log which window what follows happens in (none while
    /// there's only one window, so single-window logs read as they always have).
    pub(crate) fn tag_log_window(&self) {
        let number = if self.frames.len() > 1 {
            self.focused + 1
        } else {
            0
        };
        crate::journal::set_window(number);
    }

    /// Run `f` with window `k` standing in for the focused one (its strip, its window,
    /// Normal mode), then put everything back: how another window is laid out and
    /// drawn with the same code as the focused one.
    pub(crate) fn with_frame<R>(&mut self, k: usize, f: impl FnOnce(&mut App) -> R) -> R {
        let home = self.focused;
        if k == home || k >= self.frames.len() {
            return f(self);
        }
        let mode = std::mem::replace(&mut self.mode, ModeKind::Normal);
        let flags = (self.active_pane_is_webview, self.background_webview_visible);
        self.swap_strip(k);
        let out = f(self);
        self.swap_strip(home);
        self.mode = mode;
        (self.active_pane_is_webview, self.background_webview_visible) = flags;
        out
    }

    /// Lay out window `k`'s pages (another window than the focused one).
    pub(crate) fn refresh_frame(&mut self, k: usize) {
        if k != self.focused {
            self.with_frame(k, |app| app.refresh_visibility());
        }
    }

    /// Give window `k` the keyboard: the OS focused it (Alt+Tab, a click), or `:focus`.
    /// Whatever mode the old window was in ends first, as a click elsewhere would.
    pub(crate) fn focus_frame(&mut self, k: usize) {
        if k == self.focused || k >= self.frames.len() {
            return;
        }
        self.leave_mode_for_frame_switch();
        let old = self.focused;
        self.swap_strip(k);
        self.refresh_visibility();
        crate::journal::log("window", format!("window {} has the keyboard", k + 1));
        self.frames[old].window.request_redraw();
        self.window.request_redraw();
    }

    /// With several windows: if the OS has put another of them in front, give it the
    /// keyboard. Alt+Tab and clicks on a window's bars say so with a focus event, but a
    /// click straight onto another window's page puts the keyboard in that page,
    /// which the shell window never hears about; the event-loop timer checks this.
    pub(crate) fn follow_foreground(&mut self) {
        if self.frames.len() < 2 {
            return;
        }
        #[cfg(windows)]
        {
            use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
            let front = unsafe { GetForegroundWindow() }.0 as isize;
            if let Some(k) = self
                .frames
                .iter()
                .position(|f| frame::handle_of(&f.window) == front)
            {
                if k != self.focused {
                    self.focus_frame(k);
                }
            }
        }
    }

    fn leave_mode_for_frame_switch(&mut self) {
        match self.mode {
            ModeKind::Normal | ModeKind::Ask => {}
            ModeKind::Command | ModeKind::Find => self.cancel_command(),
            ModeKind::Hint => self.exit_hint(),
            ModeKind::Insert | ModeKind::Passthrough => self.exit_to_normal(),
            ModeKind::PaneMove => self.revert_pane_move(),
            _ => self.mode = ModeKind::Normal,
        }
    }

    /// `:focus N`: window `n` (1-based) gets the keyboard and comes to the front.
    pub(crate) fn focus_window_number(&mut self, n: usize) {
        let count = self.frames.len();
        if n == 0 || n > count {
            self.set_error(format!("there's no window {n} (there are {count})"));
            return;
        }
        self.focus_frame(n - 1);
        self.window.set_focus();
    }

    /// `Ctrl+W ]` / `[`: the next (`step` 1) or previous (-1) window gets the keyboard.
    pub(crate) fn cycle_window(&mut self, step: i32) {
        let count = self.frames.len() as i32;
        if count < 2 {
            self.set_status("there's only one window (:detach makes another)");
            return;
        }
        let k = (self.focused as i32 + step).rem_euclid(count) as usize;
        self.focus_window_number(k + 1);
    }

    /// Number every window's title once there's more than one.
    fn retitle_frames(&self) {
        // Windows come and go through here, so the log's window tag follows too.
        self.tag_log_window();
        let count = self.frames.len();
        for (k, f) in self.frames.iter().enumerate() {
            f.window
                .set_title(&frame::title(crate::window_title(), k + 1, count));
        }
    }

    /// `:detach` (`Ctrl+W d`): move the focused pane into a new window: out of its split
    /// if it's in one (the split closes up), else its whole tab. `:detach!` (`whole`)
    /// always takes the whole strip entry, split and all. The window is made once this
    /// event is done ([`run_frame_requests`](Self::run_frame_requests)).
    pub(crate) fn detach(&mut self, whole: bool) {
        if !self.config.setting("windows.detach") {
            self.set_status("detaching is switched off (:set windows.detach on)");
            return;
        }
        let Some(e) = self.active_entry() else {
            self.set_status("nothing to detach");
            return;
        };
        let pane = !whole && matches!(self.entries[e], PaneNode::Split { .. });
        if !pane && self.entries.len() < 2 {
            self.set_status("this is the window's only tab: open another first");
            return;
        }
        self.request_detach(pane, true);
    }

    /// Ask for the focused pane (`pane`) or its whole entry to go into a new window, once
    /// this event is done; `record` makes it an undo step.
    pub(crate) fn request_detach(&mut self, pane: bool, record: bool) {
        self.frame_requests.push(FrameRequest::Detach {
            at: None,
            carry: false,
            pane,
            record,
        });
    }

    /// The browser window right under screen point `at` beneath window `k` (the one
    /// being carried, which is under the pointer itself): walking down from `k` in
    /// screen order, the first visible window that contains the point, if it's one of
    /// ours. Another program's window on top of ours hides it, as it would the eye.
    fn frame_below(&self, k: usize, at: (i32, i32)) -> Option<usize> {
        #[cfg(windows)]
        {
            use windows::Win32::Foundation::{HWND, RECT};
            use windows::Win32::UI::WindowsAndMessaging::{
                GetWindow, GetWindowRect, IsWindowVisible, GW_HWNDNEXT,
            };
            let mut h = HWND(frame::handle_of(&self.frames[k].window) as *mut _);
            loop {
                h = match unsafe { GetWindow(h, GW_HWNDNEXT) } {
                    Ok(next) if !next.is_invalid() => next,
                    _ => return None,
                };
                if !unsafe { IsWindowVisible(h) }.as_bool() {
                    continue;
                }
                let mut r = RECT::default();
                if unsafe { GetWindowRect(h, &mut r) }.is_err() {
                    continue;
                }
                if at.0 >= r.left && at.0 < r.right && at.1 >= r.top && at.1 < r.bottom {
                    let found = h.0 as isize;
                    return self
                        .frames
                        .iter()
                        .position(|f| frame::handle_of(&f.window) == found);
                }
            }
        }
        #[cfg(not(windows))]
        {
            self.frames.iter().enumerate().position(|(j, f)| {
                let (Ok(p), s) = (f.window.outer_position(), f.window.outer_size()) else {
                    return false;
                };
                j != k
                    && at.0 >= p.x
                    && at.1 >= p.y
                    && at.0 < p.x + s.width as i32
                    && at.1 < p.y + s.height as i32
            })
        }
    }

    /// Where on window `k`'s tab strip (or sidebar) screen point `at` falls: the slot
    /// in front of the tab under it, or the end over the strip's empty part. `None`
    /// off the strip.
    fn strip_slot(&mut self, k: usize, at: (i32, i32)) -> Option<usize> {
        let origin = self.frames[k].window.inner_position().ok()?;
        let (x, y) = ((at.0 - origin.x) as f64, (at.1 - origin.y) as f64);
        self.with_frame(k, |app| {
            let on_strip = if app.sidebar_w() > 0 {
                x >= 0.0 && x <= app.sidebar_w() as f64
            } else {
                y >= 0.0 && y <= app.tab_bar_h() as f64 && x >= 0.0
            };
            on_strip.then(|| {
                let over = if app.sidebar_w() > 0 {
                    app.sidebar_tab_at(y)
                } else {
                    app.tab_at_pixel(x)
                };
                over.unwrap_or(app.entries.len())
            })
        })
    }

    /// Where a tab dropped at screen point `at` on window `k` goes in its strip: in
    /// front of the tab under the pointer on its tab strip, else last.
    fn drop_slot(&mut self, k: usize, at: (i32, i32)) -> usize {
        self.strip_slot(k, at).unwrap_or(usize::MAX)
    }

    /// A tab dragged out of this window and let go over window `dest` at `at` (screen
    /// px): move strip entry `pos` into `dest`'s strip there, and give `dest` the
    /// keyboard. A detached window left with nothing closes, as with `:attach`.
    pub(crate) fn move_entry_to_frame(&mut self, pos: usize, dest: usize, at: (i32, i32)) {
        let from = self.focused;
        if pos >= self.entries.len() || dest >= self.frames.len() || dest == from {
            return;
        }
        if from == 0 && self.entries.len() < 2 {
            self.set_status("this is the window's only tab: open another first");
            return;
        }
        let mut tabs = Vec::new();
        self.entries[pos].leaves(&mut tabs);
        let to_handle = frame::handle_of(&self.frames[dest].window);
        if let Err(e) = self.move_pages(&tabs, to_handle, frame::handle_of(&self.window)) {
            self.set_error(format!("couldn't move the tab: {e}"));
            return;
        }
        let slot = self.drop_slot(dest, at);
        let tree = self.entries.remove(pos);
        let moved_active = self
            .active
            .filter(|a| tabs.contains(a))
            .unwrap_or_else(|| tree.first_leaf());
        self.active = if self.entries.is_empty() {
            None
        } else {
            let stay = pos.min(self.entries.len() - 1);
            Some(self.pane_focus.target(&self.entries[stay]))
        };
        if let Some(strip) = self.frames[dest].strip.as_mut() {
            let at = slot.min(strip.entries.len());
            strip.entries.insert(at, tree);
            strip.active = Some(moved_active);
        }
        crate::journal::log(
            "window",
            format!("moved tab {} into window {}", pos + 1, dest + 1),
        );
        let from_id = self.frames[from].id;
        let emptied = self.entries.is_empty() && self.frames[from].origin.is_some();
        self.swap_strip(dest);
        // The window it left: closes if it was a detached one left empty, else closes
        // the gap.
        if let Some(k) = self.frames.iter().position(|f| f.id == from_id) {
            if emptied {
                self.remove_frame(k);
            } else {
                self.refresh_frame(k);
                self.frames[k].window.request_redraw();
            }
        }
        self.retitle_frames();
        self.refresh_visibility();
        self.window.set_focus();
    }

    /// A tab pulled out of this window (button still held): detach strip entry `pos`
    /// into a window that follows the pointer from now on, or, for the window's only
    /// tab, carry the window itself. See [`carry_follow`](Self::carry_follow).
    pub(crate) fn begin_carry(&mut self, pos: usize) {
        let Some(at) = frame::cursor_on_screen() else {
            return;
        };
        if pos >= self.entries.len() {
            return;
        }
        if self.entries.len() >= 2 {
            self.active = Some(self.pane_focus.target(&self.entries[pos]));
            crate::journal::log(
                "window",
                format!("tab {} pulled out of the window", pos + 1),
            );
            self.frame_requests.push(FrameRequest::Detach {
                at: Some(at),
                carry: true,
                pane: false,
                record: true,
            });
        } else {
            let Ok(p) = self.window.outer_position() else {
                return;
            };
            self.carry = Some(frame::Carry {
                frame: self.frames[self.focused].id,
                grab: (at.0 - p.x, at.1 - p.y),
            });
        }
        self.set_status(
            "let go to leave the window here, or over a tab strip to put the tab there",
        );
    }

    /// A pane Ctrl+dragged (`tab`, in this window): take it out of its split into a
    /// window that follows the pointer; a tab that isn't split goes whole, the way
    /// dragging it from the tab strip does.
    pub(crate) fn begin_pane_carry(&mut self, tab: usize) {
        if !(self.config.setting("windows.drag_detach") && self.config.setting("windows.detach"))
            || self.carry.is_some()
        {
            return;
        }
        let Some(e) = self.entries.iter().position(|t| t.contains_leaf(tab)) else {
            return;
        };
        self.frames[self.focused].pane_drag = None;
        self.frames[self.focused].tab_drag = None;
        if !matches!(self.entries[e], PaneNode::Split { .. }) {
            return self.begin_carry(e);
        }
        let Some(at) = frame::cursor_on_screen() else {
            return;
        };
        self.active = Some(tab);
        self.pane_focus.remember(tab);
        crate::journal::log(
            "window",
            format!("pane of tab {tab} pulled out of its split"),
        );
        self.frame_requests.push(FrameRequest::Detach {
            at: Some(at),
            carry: true,
            pane: true,
            record: true,
        });
        self.set_status(
            "let go to leave the window here, or over a tab strip to put the pane there",
        );
    }

    /// The pointer moved during a Ctrl+press on a native pane: far enough, and the
    /// pane comes out (see [`begin_pane_carry`](Self::begin_pane_carry)).
    pub(crate) fn pane_drag_move(&mut self, x: f64, y: f64) {
        let Some((tab, (sx, sy))) = self.frames[self.focused].pane_drag else {
            return;
        };
        if !frame::left_button_down() {
            self.frames[self.focused].pane_drag = None;
            return;
        }
        if (x - sx).hypot(y - sy) >= PANE_DRAG_START {
            self.begin_pane_carry(tab);
        }
    }

    /// Where letting the carried window `k` go at `at` would put its tab: the window
    /// under it and the slot in its tab strip, when the pointer is on one.
    fn dock_target(&mut self, k: usize, at: (i32, i32)) -> Option<(usize, usize)> {
        let t = self.frame_below(k, at)?;
        let slot = self.strip_slot(t, at)?;
        Some((t, slot))
    }

    /// The pointer moved while a window is carried: it follows, and the bar says what
    /// letting go will do.
    pub(crate) fn carry_follow(&mut self) {
        let Some(carry) = self.carry else {
            return;
        };
        let Some(k) = self.frames.iter().position(|f| f.id == carry.frame) else {
            self.carry = None;
            return;
        };
        let Some(at) = frame::cursor_on_screen() else {
            return;
        };
        self.frames[k]
            .window
            .set_outer_position(tao::dpi::PhysicalPosition::new(
                at.0 - carry.grab.0,
                at.1 - carry.grab.1,
            ));
        let note = match self.dock_target(k, at) {
            Some((t, _)) => format!("let go to put this tab into window {}", t + 1),
            None => "let go to leave the window here".to_string(),
        };
        if self.status.text() != note {
            self.set_status(note);
        }
    }

    /// The button was let go while carrying a window: it stays where it is and takes
    /// the keyboard, or, let go over another window's tab strip, its tab goes there.
    pub(crate) fn carry_drop(&mut self) {
        let Some(carry) = self.carry.take() else {
            return;
        };
        self.clear_status();
        let Some(k) = self.frames.iter().position(|f| f.id == carry.frame) else {
            return;
        };
        let at = frame::cursor_on_screen();
        let dock = at.and_then(|p| self.dock_target(k, p).map(|(t, _)| (t, p)));
        self.focus_frame(k);
        match (dock, self.active_entry()) {
            (Some((t, p)), Some(pos)) => self.move_entry_to_frame(pos, t, p),
            _ => self.window.set_focus(),
        }
    }

    /// The event-loop timer while a window is carried: follow the pointer, and end the
    /// carry if the button came up without the release reaching us.
    pub(crate) fn carry_tick(&mut self) {
        if self.carry.is_none() {
            return;
        }
        if frame::left_button_held_now() {
            self.carry_follow();
        } else {
            self.carry_drop();
        }
    }

    /// Make the windows asked for during the last event (see [`FrameRequest`]).
    pub(crate) fn run_frame_requests(&mut self, target: &EventLoopWindowTarget<UserEvent>) {
        for request in std::mem::take(&mut self.frame_requests) {
            match request {
                FrameRequest::Detach {
                    at,
                    carry,
                    pane,
                    record,
                } => {
                    if let Err(e) = self.detach_now(target, at, carry, pane, record) {
                        self.set_error(format!("couldn't detach: {e:#}"));
                    }
                }
                FrameRequest::New => {
                    if let Err(e) = self.new_window_now(target) {
                        self.set_error(format!("couldn't open a window: {e:#}"));
                    }
                }
                FrameRequest::Restore => self.restore_frames_now(target),
            }
        }
    }

    /// `:newwindow` (`Ctrl+W n`): an empty window, opened once this event is done.
    pub(crate) fn new_window(&mut self) {
        if !self.config.setting("windows.detach") {
            self.set_status("extra windows are switched off (:set windows.detach on)");
            return;
        }
        self.frame_requests.push(FrameRequest::New);
    }

    /// A new browser window beside the focused one, the same size; not yet listed.
    /// `focused`: it takes the focus as it opens (not one carried by a tab drag, which
    /// must leave the drag's mouse capture where it is).
    fn open_frame(
        &mut self,
        target: &EventLoopWindowTarget<UserEvent>,
        focused: bool,
    ) -> anyhow::Result<Frame> {
        let size = self.window.inner_size();
        let mut builder = crate::window_builder()
            .with_inner_size(size)
            .with_focused(focused);
        if let Ok(p) = self.window.outer_position() {
            builder = builder.with_position(tao::dpi::PhysicalPosition::new(
                p.x + DETACH_OFFSET,
                p.y + DETACH_OFFSET,
            ));
        }
        let window = Rc::new(builder.build(target).context("creating the window")?);
        #[cfg(windows)]
        {
            // Links dragged onto its bars open in a new tab, as in the first window.
            let hwnd = windows::Win32::Foundation::HWND(frame::handle_of(&window) as *mut _);
            let _ = crate::droplink::install(hwnd, self.proxy.clone());
        }
        let id = self.next_frame_id;
        self.next_frame_id += 1;
        Frame::new(id, window)
    }

    /// Reopen the windows a restored session saved ([`App::pending_frames`]): each at its
    /// old place and size, its strip entries moved over from the first window, and its
    /// origin pointed at the window it named. The keyboard stays in the first window.
    fn restore_frames_now(&mut self, target: &EventLoopWindowTarget<UserEvent>) {
        let plan = std::mem::take(&mut self.pending_frames);
        if plan.is_empty() {
            return;
        }
        if self.focused != 0 {
            self.swap_strip(0);
        }
        let first = frame::handle_of(&self.window);
        let mut made: Vec<Option<u64>> = Vec::new();
        for p in &plan {
            let (x, y, w, h) = p.geom;
            let built = crate::window_builder()
                .with_inner_size(tao::dpi::PhysicalSize::new(w, h))
                .with_position(tao::dpi::PhysicalPosition::new(x, y))
                .with_focused(false)
                .build(target);
            let window = match built {
                Ok(window) => Rc::new(window),
                Err(e) => {
                    self.set_error(format!("couldn't reopen a window: {e}"));
                    made.push(None);
                    continue;
                }
            };
            #[cfg(windows)]
            {
                let hwnd = windows::Win32::Foundation::HWND(frame::handle_of(&window) as *mut _);
                let _ = crate::droplink::install(hwnd, self.proxy.clone());
            }
            let id = self.next_frame_id;
            self.next_frame_id += 1;
            let Ok(mut frame) = Frame::new(id, window) else {
                made.push(None);
                continue;
            };
            // Its entries, out of the first window's strip, found by their first tab.
            let mut entries = Vec::new();
            for tab_id in &p.entries {
                let Some(e) = self.entries.iter().position(|t| {
                    self.tabs
                        .get(t.first_leaf())
                        .is_some_and(|tab| tab.id == *tab_id)
                }) else {
                    continue;
                };
                entries.push(self.entries.remove(e));
            }
            let mut tabs = Vec::new();
            for tree in &entries {
                tree.leaves(&mut tabs);
            }
            let _ = self.move_pages(&tabs, frame::handle_of(&frame.window), first);
            let active = entries.first().map(PaneNode::first_leaf);
            frame.strip = Some(Strip {
                entries,
                active,
                pane_focus: Default::default(),
            });
            self.frames.push(frame);
            made.push(Some(id));
        }
        // Origins name windows by their place in the saved list; now they have ids.
        let first_id = self.frames[0].id;
        for (p, id) in plan.iter().zip(&made) {
            let Some(k) = id.and_then(|id| self.frames.iter().position(|f| f.id == id)) else {
                continue;
            };
            let home = match p.origin_window {
                Some(0) => Some(first_id),
                Some(n) => made.get(n - 1).copied().flatten(),
                None => None,
            };
            self.frames[k].origin = home.map(|frame| Origin {
                frame,
                index: p.origin_index,
                pane: None,
            });
        }
        // The first window's active tab may have moved out with a window.
        if self
            .active
            .is_some_and(|a| !self.entries.iter().any(|t| t.contains_leaf(a)))
        {
            self.active = self.entries.first().map(|t| self.pane_focus.target(t));
        }
        crate::journal::log(
            "window",
            format!(
                "reopened {} window(s) from the session",
                made.iter().flatten().count()
            ),
        );
        self.retitle_frames();
        self.refresh_visibility();
        for k in 1..self.frames.len() {
            self.refresh_frame(k);
            self.frames[k].window.request_redraw();
        }
    }

    /// Close every window but the first, without touching tabs (a profile switch is
    /// about to replace them all): the keyboard goes back to the first window.
    pub(crate) fn drop_extra_frames(&mut self) {
        if self.frames.len() < 2 {
            return;
        }
        if self.focused != 0 {
            self.swap_strip(0);
        }
        // Their tabs go back into the first window's strip, so closing them there
        // closes everything (and nothing is left indexing tabs that are gone).
        for f in self.frames.iter_mut().skip(1) {
            if let Some(strip) = f.strip.take() {
                self.entries.extend(strip.entries);
            }
        }
        self.frames.truncate(1);
        self.carry = None;
        self.retitle_frames();
    }
    fn new_window_now(&mut self, target: &EventLoopWindowTarget<UserEvent>) -> anyhow::Result<()> {
        let mut frame = self.open_frame(target, true)?;
        frame.strip = Some(Strip::default());
        self.frames.push(frame);
        let k = self.frames.len() - 1;
        crate::journal::log("window", format!("opened empty window {}", k + 1));
        self.retitle_frames();
        self.focus_frame(k);
        self.window.set_focus();
        Ok(())
    }

    fn detach_now(
        &mut self,
        target: &EventLoopWindowTarget<UserEvent>,
        at: Option<(i32, i32)>,
        carry: bool,
        pane: bool,
        record: bool,
    ) -> anyhow::Result<()> {
        let e = self.active_entry().context("nothing to detach")?;
        let before = self.layout_now();
        // One pane out of a split: where it sat, so `:attach` can split it back in.
        let pane_origin = if pane {
            let a = self.active.context("no focused pane")?;
            let (dir, ratio, first, neighbor) = self.entries[e]
                .parent_of(a)
                .context("the pane isn't in a split")?;
            Some(PaneOrigin {
                tab: self.tabs[a].id,
                neighbor: self.tabs[neighbor].id,
                dir,
                ratio,
                first,
            })
        } else {
            anyhow::ensure!(self.entries.len() >= 2, "it's the window's only tab");
            None
        };
        let mut frame = self.open_frame(target, !carry)?;
        // Dropped there: the window opens under the pointer, as if held by its tab.
        if let Some((x, y)) = at {
            frame
                .window
                .set_outer_position(tao::dpi::PhysicalPosition::new(
                    x - DROP_GRAB.0,
                    y - DROP_GRAB.1,
                ));
        }
        let window = frame.window.clone();
        frame.origin = Some(Origin {
            frame: self.frames[self.focused].id,
            index: e,
            pane: pane_origin,
        });

        // Its pages move first: if one can't, nothing has changed yet.
        let mut tabs = Vec::new();
        match (pane_origin, self.active) {
            (Some(_), Some(a)) => tabs.push(a),
            _ => self.entries[e].leaves(&mut tabs),
        }
        self.move_pages(
            &tabs,
            frame::handle_of(&window),
            frame::handle_of(&self.window),
        )?;

        let tree = match (pane_origin, self.active) {
            // The pane leaves its split, which closes up around the gap.
            (Some(_), Some(a)) => {
                let split = std::mem::replace(&mut self.entries[e], PaneNode::Leaf(a));
                if let Some(rest) = split.prune(a) {
                    self.entries[e] = rest;
                }
                self.active = Some(self.pane_focus.target(&self.entries[e]));
                PaneNode::Leaf(a)
            }
            _ => {
                let tree = self.entries.remove(e);
                let stay = e.min(self.entries.len() - 1);
                self.active = Some(self.pane_focus.target(&self.entries[stay]));
                tree
            }
        };
        let active = tabs.first().copied().filter(|_| pane_origin.is_some());
        let active = active.unwrap_or_else(|| tree.first_leaf());
        // An undo step in this window: `u` attaches it back.
        if record {
            let moved = crate::layout::WindowMove {
                tab: self.tabs[active].id,
                pane: pane_origin.is_some(),
            };
            self.record_window_move(crate::layout::ChangeKind::Detach, before, moved);
        }
        frame.strip = Some(Strip {
            entries: vec![tree],
            active: Some(active),
            pane_focus: Default::default(),
        });
        self.frames.push(frame);
        let k = self.frames.len() - 1;
        crate::journal::log(
            "window",
            format!("detached {} tab(s) into window {}", tabs.len(), k + 1),
        );
        self.retitle_frames();
        // The old window closes the gap.
        self.refresh_visibility();
        if carry {
            // Pulled out by its tab: it follows the pointer until let go, and gets the
            // keyboard then (`carry_drop`).
            self.carry = Some(frame::Carry {
                frame: self.frames[k].id,
                grab: DROP_GRAB,
            });
            self.refresh_frame(k);
            self.frames[k].window.request_redraw();
        } else {
            self.focus_frame(k);
            self.window.set_focus();
        }
        Ok(())
    }

    /// Move the pages of `tabs` into the window `to`; if one can't move, put back the
    /// ones that did (into `from`) and say why.
    fn move_pages(&self, tabs: &[usize], to: isize, from: isize) -> anyhow::Result<()> {
        let mut moved = Vec::new();
        for &t in tabs {
            let Some(view) = self.tabs.get(t).and_then(crate::tabs::Tab::webview) else {
                continue;
            };
            if let Err(e) = view.reparent(to) {
                for &m in &moved {
                    if let Some(v) = self.tabs.get(m).and_then(crate::tabs::Tab::webview) {
                        let _ = v.reparent(from);
                    }
                }
                anyhow::bail!("{e}");
            }
            moved.push(t);
        }
        Ok(())
    }

    /// `:attach [N]` (`Ctrl+W a`): send the focused detached window's tabs back where
    /// they came from (or into window `N`, after its tabs), and close it. A window
    /// opened with `:newwindow` has nowhere to go back to, so it needs the `N`.
    pub(crate) fn attach(&mut self, to: Option<usize>) {
        let me = self.focused;
        if me == 0 {
            self.set_status("this is the first window: :attach works in the others");
            return;
        }
        let origin = self.frames[me].origin;
        if origin.is_none() && to.is_none() {
            self.set_status(
                "this window wasn't detached from one: :attach N merges it into window N",
            );
            return;
        }
        let home = origin.and_then(|o| self.frames.iter().position(|f| f.id == o.frame));
        let (dest, index) = match to {
            Some(n) if n == 0 || n > self.frames.len() => {
                let count = self.frames.len();
                self.set_error(format!("there's no window {n} (there are {count})"));
                return;
            }
            Some(n) if n - 1 == me => {
                self.set_status("that's this window");
                return;
            }
            Some(n) => (n - 1, None),
            // Its own window is gone: window 1 takes it.
            None => match (home, origin) {
                (Some(h), Some(o)) => (h, Some(o.index)),
                _ => (0, None),
            },
        };
        let mut tabs = Vec::new();
        for tree in &self.entries {
            tree.leaves(&mut tabs);
        }
        let to_hwnd = frame::handle_of(&self.frames[dest].window);
        if let Err(e) = self.move_pages(&tabs, to_hwnd, frame::handle_of(&self.window)) {
            self.set_error(format!("couldn't attach: {e}"));
            return;
        }
        self.leave_mode_for_frame_switch();
        let mut entries = std::mem::take(&mut self.entries);
        let active = self.active.take();
        let count = entries.len();
        // For the undo step: the home window's layout before, and the tab that went home.
        let before = self.frames[dest]
            .strip
            .as_ref()
            .map(|s| self.layout_of(&s.entries, s.active));
        let moved_tab = active
            .or_else(|| entries.first().map(PaneNode::first_leaf))
            .and_then(|i| self.tabs.get(i).map(|t| t.id));
        let mut index = index;
        let mut placed_pane = false;
        // A pane detached from a split goes back into it, beside the same neighbour,
        // if both are still around and it's still a pane on its own here.
        let pane = origin.and_then(|o| o.pane).filter(|_| index.is_some());
        if let Some(p) = pane {
            let alone = entries
                .iter()
                .position(|t| matches!(t, PaneNode::Leaf(i) if self.tabs[*i].id == p.tab));
            let neighbor = self.tabs.iter().position(|t| t.id == p.neighbor);
            if let (Some(oi), Some(ni)) = (alone, neighbor) {
                if let Some(strip) = self.frames[dest].strip.as_mut() {
                    if let Some(at) = strip.entries.iter().position(|t| t.contains_leaf(ni)) {
                        let PaneNode::Leaf(pane_tab) = entries.remove(oi) else {
                            unreachable!("matched a leaf above");
                        };
                        let tree = std::mem::replace(&mut strip.entries[at], PaneNode::Leaf(ni));
                        strip.entries[at] =
                            tree.insert_split_beside(ni, p.dir, pane_tab, p.ratio, p.first);
                        strip.active = Some(pane_tab);
                        placed_pane = true;
                        // Anything opened in the detached window since follows as tabs.
                        index = Some(at + 1);
                    }
                }
            }
        }
        if let Some(strip) = self.frames[dest].strip.as_mut() {
            let at = index
                .unwrap_or(strip.entries.len())
                .min(strip.entries.len());
            for (j, tree) in entries.into_iter().enumerate() {
                strip.entries.insert(at + j, tree);
            }
            if !placed_pane {
                strip.active = active.or(strip.active);
            }
        }
        self.swap_strip(dest);
        self.remove_frame(me);
        // An undo step in the window it went back to: `u` detaches it again.
        if let (Some(before), Some(tab)) = (before, moved_tab) {
            let moved = crate::layout::WindowMove {
                tab,
                pane: placed_pane,
            };
            self.record_window_move(crate::layout::ChangeKind::Attach, before, moved);
        }
        crate::journal::log(
            "window",
            format!(
                "attached {count} entr{} back into window {}",
                if count == 1 { "y" } else { "ies" },
                self.focused + 1
            ),
        );
        self.retitle_frames();
        self.refresh_visibility();
        self.window.set_focus();
    }

    /// Drop window `k` (not the focused one, never the first): its OS window closes.
    fn remove_frame(&mut self, k: usize) {
        if k == 0 || k == self.focused || k >= self.frames.len() {
            return;
        }
        self.frames.remove(k);
        if self.focused > k {
            self.focused -= 1;
        }
    }

    /// The focused detached window has no tabs left (its last was closed): hand the
    /// keyboard back to the window it came from, and close it. True if it did.
    pub(crate) fn close_empty_focused_frame(&mut self) -> bool {
        let me = self.focused;
        // Only a detached window goes with its tabs; one opened with `:newwindow`
        // stays, like the first.
        if me == 0 || !self.entries.is_empty() || self.frames[me].origin.is_none() {
            return false;
        }
        let back = self.frames[me]
            .origin
            .and_then(|o| self.frames.iter().position(|f| f.id == o.frame))
            .unwrap_or(0);
        self.swap_strip(back);
        self.remove_frame(me);
        self.retitle_frames();
        self.window.set_focus();
        true
    }

    /// Detached windows the last tab left (closed from elsewhere): close them.
    pub(crate) fn close_empty_frames(&mut self) {
        let mut k = 1;
        let mut closed = false;
        while k < self.frames.len() {
            let empty = self.frames[k].origin.is_some()
                && self.frames[k]
                    .strip
                    .as_ref()
                    .is_some_and(|s| s.entries.is_empty());
            if empty && k != self.focused {
                self.remove_frame(k);
                closed = true;
            } else {
                k += 1;
            }
        }
        if closed {
            self.retitle_frames();
        }
    }

    /// A window other than the first was closed (Alt+F4): close its tabs with it, the
    /// way closing them one by one would (`u` can reopen them).
    pub(crate) fn close_frame(&mut self, k: usize) {
        if k == 0 || k >= self.frames.len() {
            return;
        }
        let id = self.frames[k].id;
        if k == self.focused {
            let back = self.frames[k]
                .origin
                .and_then(|o| self.frames.iter().position(|f| f.id == o.frame))
                .unwrap_or(0);
            self.focus_frame(back);
        }
        let mut tabs = self.frames[k].tabs();
        tabs.sort_unstable_by(|a, b| b.cmp(a));
        for i in tabs {
            self.record_closed(i);
            if let Some(session) = self.tabs.get_mut(i).and_then(|t| t.take_term()) {
                session.shutdown();
            }
            self.drop_tab_keeping_focus(i);
        }
        self.close_empty_frames();
        // Still there if it wasn't detached (those don't close when empty).
        if let Some(k) = self.frames.iter().position(|f| f.id == id) {
            self.remove_frame(k);
            self.retitle_frames();
        }
        self.refresh_visibility();
    }

    /// `:windows`: one line per window, with what it shows.
    pub(crate) fn windows_summary(&self) -> String {
        let label = |tab: Option<usize>| {
            tab.and_then(|t| self.tabs.get(t))
                .map_or("(empty)".to_string(), |t| t.url.clone())
        };
        self.frames
            .iter()
            .enumerate()
            .map(|(k, f)| {
                let (tabs, active) = match &f.strip {
                    Some(s) => (f.tabs().len(), s.active),
                    None => {
                        let mut all = Vec::new();
                        for t in &self.entries {
                            t.leaves(&mut all);
                        }
                        (all.len(), self.active)
                    }
                };
                let here = if k == self.focused { "*" } else { "" };
                format!("{here}{}: {} ({tabs} tab(s))", k + 1, label(active))
            })
            .collect::<Vec<_>>()
            .join("   ")
    }
}
