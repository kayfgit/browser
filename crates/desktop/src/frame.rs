//! A browser window on screen: one OS window with the surface the shell paints into,
//! and what the pointer is doing over it. See `docs/detached-windows.md`.
//!
//! The browser starts with one ([`App::frames`](crate::App::frames)`[0]`); `:detach` and
//! `:newwindow` add more, each a full browser window with its own tab strip. Anything
//! that belongs to one OS window (its size, its pointer, its surface) lives here rather
//! than in `App`. What follows the keyboard (the mode, the command line, the active tab)
//! stays in `App`, since only one window has the keyboard at a time.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Instant;

use tao::window::Window;

thread_local! {
    /// Every browser window by its native handle, weakly: engine code that remembers
    /// "the window this page is in" keeps the handle and looks the window up here when
    /// it needs it, so a closed window isn't kept alive by a page that left it.
    static WINDOWS: RefCell<Vec<(isize, Weak<Window>)>> = const { RefCell::new(Vec::new()) };
}

/// A window's native handle (an `HWND` on Windows; 0 elsewhere for now).
pub(crate) fn handle_of(window: &Window) -> isize {
    #[cfg(windows)]
    {
        use tao::platform::windows::WindowExtWindows;
        window.hwnd()
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        0
    }
}

/// Whether the left mouse button was held as of the input being handled (always true
/// off Windows, where the release isn't known to go missing). `GetKeyState`, not
/// `GetAsyncKeyState`: a move still queued from before the release must see it held.
pub(crate) fn left_button_down() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_LBUTTON};
        (unsafe { GetKeyState(VK_LBUTTON.0 as i32) } as u16 & 0x8000) != 0
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// Whether the left mouse button is held right now, outside the flow of input (for a
/// timer checking on a carried window).
pub(crate) fn left_button_held_now() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
        (unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } as u16 & 0x8000) != 0
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// The pointer's position on screen (physical px), if known.
pub(crate) fn cursor_on_screen() -> Option<(i32, i32)> {
    #[cfg(windows)]
    {
        let mut p = windows::Win32::Foundation::POINT::default();
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p) }
            .ok()
            .map(|_| (p.x, p.y))
    }
    #[cfg(not(windows))]
    {
        None
    }
}
/// The browser window with native handle `handle`, if it's still open; else the
/// first one still open (a page whose window closed opens pop-ups there).
pub(crate) fn window_by_handle(handle: isize) -> Option<Rc<Window>> {
    WINDOWS.with(|w| {
        let mut w = w.borrow_mut();
        w.retain(|(_, weak)| weak.strong_count() > 0);
        w.iter()
            .find(|(h, _)| *h == handle)
            .or_else(|| w.first())
            .and_then(|(_, weak)| weak.upgrade())
    })
}

use crate::panes::{PaneFocus, PaneNode};

/// A window's tab strip: its entries (one pane tree each, leaves indexing
/// `App::tabs`), its active tab and which pane each entry last had focused. The
/// focused window's strip lives in `App` (`entries`, `active`, `pane_focus`), where all
/// the strip code works on it; every other window keeps its own here until it's
/// focused (see `detach.rs`).
#[derive(Default)]
pub(crate) struct Strip {
    pub(crate) entries: Vec<PaneNode>,
    pub(crate) active: Option<usize>,
    pub(crate) pane_focus: PaneFocus,
}

/// Where a detached window's content goes back to on `:attach`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Origin {
    /// The window it came from, by [`Frame::id`].
    pub(crate) frame: u64,
    /// Its place in that window's tab strip.
    pub(crate) index: usize,
    /// When one pane of a split was detached: how to split it back in.
    pub(crate) pane: Option<PaneOrigin>,
}

/// Where a single detached pane sat in its split: beside `neighbor`, in a `dir` split,
/// first (left / top) or not, with the first child's share `ratio`. By [`TabId`], which
/// survive tabs opening and closing in the meantime.
///
/// [`TabId`]: crate::layout::TabId
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PaneOrigin {
    /// The pane that was detached.
    pub(crate) tab: crate::layout::TabId,
    /// A pane it was split beside (in the other half of its split).
    pub(crate) neighbor: crate::layout::TabId,
    pub(crate) dir: crate::panes::SplitDir,
    pub(crate) ratio: f32,
    pub(crate) first: bool,
}

/// Work that needs the event loop to create a window, done right after the event
/// that asked for it (see `App::run_frame_requests`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameRequest {
    /// `:detach`, or a tab pulled out of its window: move the focused window's active
    /// strip entry into a new window, with its top-left near `at` (screen px) if given.
    /// `carry`: the window follows the pointer until it's let go (`App::carry`).
    /// `pane`: in a split, only the focused pane goes (the split closes up).
    /// `record`: an undo step (not when redo is the one detaching).
    Detach {
        at: Option<(i32, i32)>,
        carry: bool,
        pane: bool,
        record: bool,
    },
    /// `:newwindow`: open an empty window.
    New,
    /// Reopen the windows a restored session saved (`App::pending_frames`).
    Restore,
}

/// A window a restored session saved, to reopen once the event loop can make it: its
/// placement, its strip entries (by the tab each one starts with; they're in the first
/// window until then) and where its tabs came from (0 = the first window, `n` = the
/// `n`-th of these).
#[derive(Clone, Debug)]
pub(crate) struct PendingFrame {
    pub(crate) geom: (i32, i32, u32, u32),
    pub(crate) entries: Vec<crate::layout::TabId>,
    pub(crate) origin_window: Option<usize>,
    pub(crate) origin_index: usize,
}

/// A window being carried by one of its tabs (pulled out of a tab strip, button still
/// held): it follows the pointer, and letting go leaves it there, or puts its tab into
/// the window whose tab strip it's let go over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Carry {
    /// The window carried, by [`Frame::id`].
    pub(crate) frame: u64,
    /// Where the pointer holds it: this far in from its top-left corner (physical px).
    pub(crate) grab: (i32, i32),
}

/// One browser window.
pub(crate) struct Frame {
    /// Stable for the window's life: what a detached window's [`Origin`] names. The
    /// number the user sees is the window's place in `App::frames`, plus one.
    pub(crate) id: u64,
    pub(crate) window: Rc<Window>,
    /// Kept alive for as long as `surface`, which is created from it.
    _context: softbuffer::Context<Rc<Window>>,
    /// What the shell paints into: the bars and the native panes.
    pub(crate) surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    /// Last known pointer position over this window (physical px).
    pub(crate) cursor_pos: (f64, f64),
    /// The pointer is over the command/status bar. In Normal mode the bar shows the
    /// URL shortened to its host; hovering reveals the full address.
    pub(crate) bar_hover: bool,
    /// The clickable button under the pointer (`:button`), highlighted.
    pub(crate) button_hover: Option<usize>,
    /// The tab-strip entry under the pointer (top strip or sidebar): it widens and
    /// shows its close and mute buttons.
    pub(crate) tab_hover: Option<usize>,
    /// A tab being dragged along the tab strip (or the sidebar) to reorder it. Set on
    /// a press on a tab, cleared on release.
    pub(crate) tab_drag: Option<crate::tabs::TabDrag>,
    /// A Ctrl+press on a native pane (`tab`, at window pixels): moving far enough takes
    /// the pane out into a window of its own (see `detach.rs`).
    pub(crate) pane_drag: Option<(usize, (f64, f64))>,
    /// This window went fullscreen because a page entered HTML fullscreen (YouTube's
    /// button), so the page leaving fullscreen exits it again, without undoing a
    /// fullscreen set by hand with `:f`.
    pub(crate) fs_from_page: bool,
    /// When this window last gained focus: the stray `Tab` that Alt+Tab delivers right
    /// after is swallowed.
    pub(crate) last_focus_gain: Instant,
    /// Whether this window has the OS focus (a terminal's cursor goes hollow without).
    pub(crate) has_focus: bool,
    /// This window's tab strip while another window is focused; `None` while it's the
    /// focused one (its strip is in `App` then).
    pub(crate) strip: Option<Strip>,
    /// For a detached window: where `:attach` sends its content.
    pub(crate) origin: Option<Origin>,
}

impl Frame {
    /// Wrap `window`, creating the surface the shell paints it with.
    pub(crate) fn new(id: u64, window: Rc<Window>) -> anyhow::Result<Frame> {
        // Pages can only ask for some things after a real click on them.
        #[cfg(windows)]
        crate::page_trust::watch_clicks(handle_of(&window));
        let handle = handle_of(&window);
        WINDOWS.with(|w| w.borrow_mut().push((handle, Rc::downgrade(&window))));
        let context = softbuffer::Context::new(window.clone())
            .map_err(|e| anyhow::anyhow!("softbuffer context: {e}"))?;
        let surface = softbuffer::Surface::new(&context, window.clone())
            .map_err(|e| anyhow::anyhow!("softbuffer surface: {e}"))?;
        Ok(Frame {
            id,
            window,
            _context: context,
            surface,
            cursor_pos: (0.0, 0.0),
            bar_hover: false,
            button_hover: None,
            tab_hover: None,
            tab_drag: None,
            pane_drag: None,
            fs_from_page: false,
            last_focus_gain: Instant::now(),
            has_focus: true,
            strip: None,
            origin: None,
        })
    }

    /// Every tab this (unfocused) window holds.
    pub(crate) fn tabs(&self) -> Vec<usize> {
        let mut out = Vec::new();
        for tree in self.strip.iter().flat_map(|s| &s.entries) {
            tree.leaves(&mut out);
        }
        out
    }

    /// The tabs this (unfocused) window shows: the panes of its active entry.
    pub(crate) fn shown_tabs(&self) -> Vec<usize> {
        let mut out = Vec::new();
        if let Some(strip) = &self.strip {
            let active = strip.active;
            if let Some(tree) = strip
                .entries
                .iter()
                .find(|t| active.is_some_and(|a| t.contains_leaf(a)))
            {
                tree.leaves(&mut out);
            }
        }
        out
    }
}

/// Remove tab `removed` from a stored strip, the way `App::drop_tab` does for the
/// focused one: prune its leaf, shift higher indices down, drop entries left empty,
/// and move the active tab off it.
pub(crate) fn strip_drop_tab(strip: &mut Strip, removed: usize) {
    strip.pane_focus.remove(removed);
    let mut kept = Vec::with_capacity(strip.entries.len());
    for tree in std::mem::take(&mut strip.entries) {
        if let Some(mut t) = tree.prune(removed) {
            t.shift_after_remove(removed);
            kept.push(t);
        }
    }
    strip.entries = kept;
    strip.active = match strip.active {
        Some(a) if a == removed => strip.entries.first().map(|t| strip.pane_focus.target(t)),
        Some(a) if a > removed => Some(a - 1),
        other => other,
    };
}

/// The title of window `number` (1-based) out of `count`: just the name while there's
/// one, numbered once there are more, so Alt+Tab tells them apart.
pub(crate) fn title(base: &str, number: usize, count: usize) -> String {
    if count > 1 {
        format!("{base} [{number}]")
    } else {
        base.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panes::SplitDir;

    fn split(a: usize, b: usize) -> PaneNode {
        PaneNode::Split {
            dir: SplitDir::Row,
            ratio: 0.5,
            a: Box::new(PaneNode::Leaf(a)),
            b: Box::new(PaneNode::Leaf(b)),
        }
    }

    #[test]
    fn closing_a_tab_repairs_another_windows_strip() {
        // Window 2 holds tabs 3 and 5 (a split) and tab 7 on its own; tab 5 is active.
        let mut strip = Strip {
            entries: vec![split(3, 5), PaneNode::Leaf(7)],
            active: Some(5),
            pane_focus: PaneFocus::default(),
        };
        // Closing tab 1 (in another window) shifts every higher index down.
        strip_drop_tab(&mut strip, 1);
        assert_eq!(strip.entries, vec![split(2, 4), PaneNode::Leaf(6)]);
        assert_eq!(strip.active, Some(4));
        // Closing its active tab collapses the split and moves the active tab off it.
        strip_drop_tab(&mut strip, 4);
        assert_eq!(strip.entries, vec![PaneNode::Leaf(2), PaneNode::Leaf(5)]);
        assert_eq!(strip.active, Some(2));
        // Closing the rest leaves it empty (its window then closes).
        strip_drop_tab(&mut strip, 2);
        strip_drop_tab(&mut strip, 4);
        assert!(strip.entries.is_empty() && strip.active.is_none());
    }

    #[test]
    fn titles_are_numbered_only_with_more_than_one_window() {
        assert_eq!(title("browser", 1, 1), "browser");
        assert_eq!(title("browser", 1, 2), "browser [1]");
        assert_eq!(title("browser (dev)", 2, 2), "browser (dev) [2]");
    }
}
