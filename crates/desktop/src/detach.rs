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

use crate::frame::{self, Frame, FrameRequest, Origin, Strip};
use crate::{App, ModeKind, UserEvent};

/// How far down and right of its window a detached window opens, in physical px.
const DETACH_OFFSET: i32 = 40;
/// Where a tab dropped outside the window holds its new window: this far in from its
/// top-left corner (physical px), about where its own tab sits in the new strip.
const DROP_GRAB: (i32, i32) = (60, 12);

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

    /// `:detach` (`Ctrl+W d`): move the active strip entry into a new window. The
    /// window is made once this event is done ([`run_frame_requests`](Self::run_frame_requests)).
    pub(crate) fn detach(&mut self) {
        if !self.config.setting("windows.detach") {
            self.set_status("detaching is switched off (:set windows.detach on)");
            return;
        }
        if self.active_entry().is_none() {
            self.set_status("nothing to detach");
            return;
        }
        if self.entries.len() < 2 {
            self.set_status("this is the window's only tab: open another first");
            return;
        }
        self.frame_requests.push(FrameRequest::Detach { at: None });
    }

    /// A tab dragged out of the window and let go at `at` (screen px): detach strip
    /// entry `pos` into a window of its own, opening there.
    pub(crate) fn detach_entry_at(&mut self, pos: usize, at: Option<(i32, i32)>) {
        if pos >= self.entries.len() {
            return;
        }
        if self.entries.len() < 2 {
            self.set_status("this is the window's only tab: open another first");
            return;
        }
        self.active = Some(self.pane_focus.target(&self.entries[pos]));
        crate::journal::log(
            "window",
            format!("tab {} dropped outside the window", pos + 1),
        );
        self.frame_requests.push(FrameRequest::Detach { at });
    }
    /// Make the windows asked for during the last event (see [`FrameRequest`]).
    pub(crate) fn run_frame_requests(&mut self, target: &EventLoopWindowTarget<UserEvent>) {
        for request in std::mem::take(&mut self.frame_requests) {
            match request {
                FrameRequest::Detach { at } => {
                    if let Err(e) = self.detach_now(target, at) {
                        self.set_error(format!("couldn't detach: {e:#}"));
                    }
                }
                FrameRequest::New => {
                    if let Err(e) = self.new_window_now(target) {
                        self.set_error(format!("couldn't open a window: {e:#}"));
                    }
                }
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
    fn open_frame(&mut self, target: &EventLoopWindowTarget<UserEvent>) -> anyhow::Result<Frame> {
        let size = self.window.inner_size();
        let mut builder = crate::window_builder().with_inner_size(size);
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

    fn new_window_now(&mut self, target: &EventLoopWindowTarget<UserEvent>) -> anyhow::Result<()> {
        let mut frame = self.open_frame(target)?;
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
    ) -> anyhow::Result<()> {
        let e = self.active_entry().context("nothing to detach")?;
        anyhow::ensure!(self.entries.len() >= 2, "it's the window's only tab");
        let mut frame = self.open_frame(target)?;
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
        });

        // Its pages move first: if one can't, nothing has changed yet.
        let mut tabs = Vec::new();
        self.entries[e].leaves(&mut tabs);
        self.move_pages(
            &tabs,
            frame::handle_of(&window),
            frame::handle_of(&self.window),
        )?;

        let tree = self.entries.remove(e);
        let active = self
            .active
            .filter(|a| tabs.contains(a))
            .unwrap_or_else(|| tree.first_leaf());
        let stay = e.min(self.entries.len() - 1);
        self.active = Some(self.pane_focus.target(&self.entries[stay]));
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
        // The old window closes the gap, then the new one takes the keyboard.
        self.refresh_visibility();
        self.focus_frame(k);
        self.window.set_focus();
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
        let entries = std::mem::take(&mut self.entries);
        let active = self.active.take();
        let count = entries.len();
        if let Some(strip) = self.frames[dest].strip.as_mut() {
            let at = index
                .unwrap_or(strip.entries.len())
                .min(strip.entries.len());
            for (j, tree) in entries.into_iter().enumerate() {
                strip.entries.insert(at + j, tree);
            }
            strip.active = active.or(strip.active);
        }
        self.swap_strip(dest);
        self.remove_frame(me);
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
