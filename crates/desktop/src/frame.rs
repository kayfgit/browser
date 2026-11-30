//! A browser window on screen: one OS window with the surface the shell paints into,
//! and what the pointer is doing over it. See `docs/detached-windows.md`.
//!
//! Today there is exactly one ([`App::frames`](crate::App::frames)`[0]`). The plan is
//! for `:detach` to add more, each a full browser window with its own tab strip, so
//! anything that belongs to one OS window (its size, its pointer, its surface) lives
//! here rather than in `App`. What follows the keyboard (the mode, the command line,
//! the active tab) stays in `App`, since only one window has the keyboard at a time.

use std::rc::Rc;
use std::time::Instant;

use tao::window::Window;

/// One browser window.
pub(crate) struct Frame {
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
    /// This window went fullscreen because a page entered HTML fullscreen (YouTube's
    /// button), so the page leaving fullscreen exits it again, without undoing a
    /// fullscreen set by hand with `:f`.
    pub(crate) fs_from_page: bool,
    /// When this window last gained focus: the stray `Tab` that Alt+Tab delivers right
    /// after is swallowed.
    pub(crate) last_focus_gain: Instant,
    /// Whether this window has the OS focus (a terminal's cursor goes hollow without).
    pub(crate) has_focus: bool,
}

impl Frame {
    /// Wrap `window`, creating the surface the shell paints it with.
    pub(crate) fn new(window: Rc<Window>) -> anyhow::Result<Frame> {
        let context = softbuffer::Context::new(window.clone())
            .map_err(|e| anyhow::anyhow!("softbuffer context: {e}"))?;
        let surface = softbuffer::Surface::new(&context, window.clone())
            .map_err(|e| anyhow::anyhow!("softbuffer surface: {e}"))?;
        Ok(Frame {
            window,
            _context: context,
            surface,
            cursor_pos: (0.0, 0.0),
            bar_hover: false,
            button_hover: None,
            tab_hover: None,
            tab_drag: None,
            fs_from_page: false,
            last_focus_gain: Instant::now(),
            has_focus: true,
        })
    }
}
