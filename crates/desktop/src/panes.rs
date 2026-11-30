//! tmux-style pane tiling: the split tree (which tab shows in which rect of the
//! content band), its maintenance operations, and the [`App`] methods that drive
//! pane focus, splitting, and hit-testing.

use crate::layout::ChangeKind;
use crate::{App, ModeKind, Tab};

/// A rectangle in physical pixels within the content band, for pane tiling.
#[derive(Clone, Copy)]
pub(crate) struct PaneRect {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: i32,
    pub(crate) h: i32,
}

/// Which way a split divides its region.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SplitDir {
    /// Children side by side, left | right (a vertical divider) — `:vsplit`.
    Row,
    /// Children stacked, top / bottom (a horizontal divider) — `:split`.
    Col,
}

/// A node in the pane layout tree. A `Leaf` shows one tab (by index into `tabs`);
/// a `Split` divides its region between two children, `ratio` being the fraction of
/// the space given to the first child `a` (left in a Row split, top in a Col split).
/// New splits start at `0.5` (an even divide); Ctrl+W H/J/K/L nudge it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PaneNode {
    Leaf(usize),
    Split {
        dir: SplitDir,
        ratio: f32,
        a: Box<PaneNode>,
        b: Box<PaneNode>,
    },
}

/// Most recently focused tabs. Resolve against the current tree so moving or
/// reordering entries cannot attach remembered focus to the wrong split.
#[derive(Default)]
pub(crate) struct PaneFocus(Vec<usize>);

impl PaneFocus {
    pub(crate) fn remember(&mut self, tab: usize) {
        if self.0.last() == Some(&tab) {
            return;
        }
        self.0.retain(|&t| t != tab);
        self.0.push(tab);
    }

    pub(crate) fn target(&self, tree: &PaneNode) -> usize {
        self.0
            .iter()
            .rev()
            .copied()
            .find(|&t| tree.contains_leaf(t))
            .unwrap_or_else(|| tree.first_leaf())
    }

    pub(crate) fn remove(&mut self, removed: usize) {
        self.0.retain(|&t| t != removed);
        for tab in &mut self.0 {
            if *tab > removed {
                *tab -= 1;
            }
        }
    }
}

/// Clamp on a split's [`ratio`](PaneNode::Split) so a pane can't be resized to nothing
/// (or swallow its sibling) — each side keeps at least this fraction.
const RATIO_MIN: f32 = 0.1;
const RATIO_MAX: f32 = 0.9;
/// How much one Ctrl+W H/J/K/L step moves a divider (fraction of the split's extent).
const RESIZE_STEP: f32 = 0.05;

/// Width/height in px of the line drawn between two panes.
pub(crate) const DIVIDER: i32 = 1;
/// Thickness in px of the accent border around the focused pane.
pub(crate) const FOCUS_BORDER: i32 = 2;

impl PaneNode {
    /// The tab index of the first (top-left-most) leaf — the fallback focus when none
    /// of the tree's panes has been focused yet (see [`PaneFocus::target`]).
    pub(crate) fn first_leaf(&self) -> usize {
        match self {
            PaneNode::Leaf(t) => *t,
            PaneNode::Split { a, .. } => a.first_leaf(),
        }
    }

    /// Whether any leaf shows `tab` — a cheap, allocation-free membership test (used
    /// to find which entry holds the active tab, on every layout/draw).
    pub(crate) fn contains_leaf(&self, tab: usize) -> bool {
        match self {
            PaneNode::Leaf(t) => *t == tab,
            PaneNode::Split { a, b, .. } => a.contains_leaf(tab) || b.contains_leaf(tab),
        }
    }

    /// Collect every leaf's tab index.
    pub(crate) fn leaves(&self, out: &mut Vec<usize>) {
        match self {
            PaneNode::Leaf(t) => out.push(*t),
            PaneNode::Split { a, b, .. } => {
                a.leaves(out);
                b.leaves(out);
            }
        }
    }

    /// After a tab at index `removed` is deleted from `tabs`, decrement every leaf
    /// index above it so leaves keep pointing at the right tabs.
    pub(crate) fn shift_after_remove(&mut self, removed: usize) {
        match self {
            PaneNode::Leaf(t) => {
                if *t > removed {
                    *t -= 1;
                }
            }
            PaneNode::Split { a, b, .. } => {
                a.shift_after_remove(removed);
                b.shift_after_remove(removed);
            }
        }
    }

    /// Replace the leaf showing `target` with a `dir` split of `target` and `new`.
    pub(crate) fn insert_split(self, target: usize, dir: SplitDir, new: usize) -> PaneNode {
        self.insert_split_at(target, dir, new, 0.5)
    }

    /// [`insert_split`](Self::insert_split) with the new pane taking `1 - ratio` of the
    /// target's space instead of half.
    pub(crate) fn insert_split_at(
        self,
        target: usize,
        dir: SplitDir,
        new: usize,
        ratio: f32,
    ) -> PaneNode {
        match self {
            PaneNode::Leaf(t) if t == target => PaneNode::Split {
                dir,
                ratio,
                a: Box::new(PaneNode::Leaf(t)),
                b: Box::new(PaneNode::Leaf(new)),
            },
            PaneNode::Leaf(t) => PaneNode::Leaf(t),
            PaneNode::Split {
                dir: d,
                ratio: r,
                a,
                b,
            } => PaneNode::Split {
                dir: d,
                ratio: r,
                a: Box::new(a.insert_split_at(target, dir, new, ratio)),
                b: Box::new(b.insert_split_at(target, dir, new, ratio)),
            },
        }
    }

    /// The split directly above the leaf showing `tab`: its direction, its ratio (the
    /// first child's share), whether `tab` is that first child (left / top), and a tab
    /// in the other child to put it back beside (`:detach` of one pane). `None` for a
    /// leaf on its own.
    pub(crate) fn parent_of(&self, tab: usize) -> Option<(SplitDir, f32, bool, usize)> {
        let PaneNode::Split { dir, ratio, a, b } = self else {
            return None;
        };
        let is = |n: &PaneNode| matches!(n, PaneNode::Leaf(t) if *t == tab);
        if is(a) {
            return Some((*dir, *ratio, true, b.first_leaf()));
        }
        if is(b) {
            return Some((*dir, *ratio, false, a.first_leaf()));
        }
        a.parent_of(tab).or_else(|| b.parent_of(tab))
    }

    /// Split the leaf showing `target` in `dir` to hold `new` beside it: first (left /
    /// top) when `new_first`, giving the first child `ratio` of the space. How a
    /// detached pane goes back where it was (see [`parent_of`](Self::parent_of)).
    pub(crate) fn insert_split_beside(
        self,
        target: usize,
        dir: SplitDir,
        new: usize,
        ratio: f32,
        new_first: bool,
    ) -> PaneNode {
        match self {
            PaneNode::Leaf(t) if t == target => {
                let (a, b) = if new_first { (new, t) } else { (t, new) };
                PaneNode::Split {
                    dir,
                    ratio,
                    a: Box::new(PaneNode::Leaf(a)),
                    b: Box::new(PaneNode::Leaf(b)),
                }
            }
            PaneNode::Leaf(t) => PaneNode::Leaf(t),
            PaneNode::Split {
                dir: d,
                ratio: r,
                a,
                b,
            } => PaneNode::Split {
                dir: d,
                ratio: r,
                a: Box::new(a.insert_split_beside(target, dir, new, ratio, new_first)),
                b: Box::new(b.insert_split_beside(target, dir, new, ratio, new_first)),
            },
        }
    }

    /// Nudge the divider of the deepest split on the path to `tab` whose axis matches
    /// `axis`, by `delta` (a signed fraction added to the first child's `ratio`). That
    /// deepest match is the divider closest to the focused pane, so resizing feels
    /// local. `delta` is applied in screen terms — positive grows the first child
    /// (left/top), so a rightward/downward key passes `+`, a leftward/upward one `-`,
    /// regardless of which side the focused pane sits on. Returns whether one was found.
    pub(crate) fn resize_split(&mut self, tab: usize, axis: SplitDir, delta: f32) -> bool {
        let PaneNode::Split { dir, ratio, a, b } = self else {
            return false;
        };
        let (in_a, in_b) = (a.contains_leaf(tab), b.contains_leaf(tab));
        if !in_a && !in_b {
            return false;
        }
        // Try a deeper matching divider first (closest to the pane wins).
        if in_a && a.resize_split(tab, axis, delta) {
            return true;
        }
        if in_b && b.resize_split(tab, axis, delta) {
            return true;
        }
        if *dir == axis {
            *ratio = (*ratio + delta).clamp(RATIO_MIN, RATIO_MAX);
            return true;
        }
        false
    }

    /// Exchange the two leaves showing `x` and `y` (swapping which pane each tab
    /// occupies) — the primitive behind move-pane's h/j/k/l. Leaves the tree shape and
    /// every split ratio untouched, so only the contents slide. A no-op for any leaf
    /// that isn't one of the two.
    pub(crate) fn swap_leaves(&mut self, x: usize, y: usize) {
        match self {
            PaneNode::Leaf(t) => {
                if *t == x {
                    *t = y;
                } else if *t == y {
                    *t = x;
                }
            }
            PaneNode::Split { a, b, .. } => {
                a.swap_leaves(x, y);
                b.swap_leaves(x, y);
            }
        }
    }

    /// Flip the orientation (Row ↔ Col) of the split that is the *immediate parent* of the
    /// leaf showing `tab` — turning that pane's divider from side-by-side to stacked or
    /// vice versa. Ratios and every other split stay put. Returns whether such a parent
    /// was found (false if `tab` is a lone leaf with no split above it here).
    pub(crate) fn flip_parent_split(&mut self, tab: usize) -> bool {
        let PaneNode::Split { dir, a, b, .. } = self else {
            return false;
        };
        let child_is_target = |n: &PaneNode| matches!(n, PaneNode::Leaf(t) if *t == tab);
        if child_is_target(a) || child_is_target(b) {
            *dir = match *dir {
                SplitDir::Row => SplitDir::Col,
                SplitDir::Col => SplitDir::Row,
            };
            return true;
        }
        (a.contains_leaf(tab) && a.flip_parent_split(tab))
            || (b.contains_leaf(tab) && b.flip_parent_split(tab))
    }

    /// Remove the leaf showing `tab`, collapsing its parent split into the sibling.
    /// `None` if this whole subtree was just that leaf.
    pub(crate) fn prune(self, tab: usize) -> Option<PaneNode> {
        match self {
            PaneNode::Leaf(t) => (t != tab).then_some(PaneNode::Leaf(t)),
            PaneNode::Split { dir, ratio, a, b } => match (a.prune(tab), b.prune(tab)) {
                (Some(a), Some(b)) => Some(PaneNode::Split {
                    dir,
                    ratio,
                    a: Box::new(a),
                    b: Box::new(b),
                }),
                (Some(n), None) | (None, Some(n)) => Some(n),
                (None, None) => None,
            },
        }
    }

    /// Tile `r` across this tree, pushing each leaf's `(tab, rect)` into `panes` and
    /// each split's divider rect into `divs`.
    pub(crate) fn layout(
        &self,
        r: PaneRect,
        panes: &mut Vec<(usize, PaneRect)>,
        divs: &mut Vec<PaneRect>,
    ) {
        match self {
            PaneNode::Leaf(t) => panes.push((*t, r)),
            PaneNode::Split { dir, ratio, a, b } => match dir {
                SplitDir::Row => {
                    // First child gets `ratio` of the space left after the divider.
                    let avail = (r.w - DIVIDER).max(2);
                    let first = ((avail as f32 * ratio).round() as i32).clamp(1, avail - 1);
                    a.layout(PaneRect { w: first, ..r }, panes, divs);
                    divs.push(PaneRect {
                        x: r.x + first,
                        w: DIVIDER,
                        ..r
                    });
                    let bx = r.x + first + DIVIDER;
                    b.layout(
                        PaneRect {
                            x: bx,
                            w: (r.x + r.w - bx).max(1),
                            ..r
                        },
                        panes,
                        divs,
                    );
                }
                SplitDir::Col => {
                    let avail = (r.h - DIVIDER).max(2);
                    let first = ((avail as f32 * ratio).round() as i32).clamp(1, avail - 1);
                    a.layout(PaneRect { h: first, ..r }, panes, divs);
                    divs.push(PaneRect {
                        y: r.y + first,
                        h: DIVIDER,
                        ..r
                    });
                    let by = r.y + first + DIVIDER;
                    b.layout(
                        PaneRect {
                            y: by,
                            h: (r.y + r.h - by).max(1),
                            ..r
                        },
                        panes,
                        divs,
                    );
                }
            },
        }
    }
}

impl App {
    /// The whole content band (between the tab bar and command bar) as a [`PaneRect`].
    pub(crate) fn content_band(&self) -> PaneRect {
        let (w, h) = self.inner();
        let top = self.tab_bar_h() as i32;
        let bot = h as i32 - self.bar_h() as i32;
        let side = self.sidebar_w() as i32;
        PaneRect {
            x: side,
            y: top,
            w: (w as i32 - side).max(1),
            h: (bot - top).max(1),
        }
    }

    /// Index into [`entries`](Self::entries) of the active entry — the one whose pane
    /// tree holds the active tab. `None` when nothing is open, or when the active tab is
    /// the windowless `:ai` singleton (which overlays the whole band).
    pub(crate) fn active_entry(&self) -> Option<usize> {
        let a = self.active?;
        self.entries.iter().position(|tree| tree.contains_leaf(a))
    }

    /// Whether the active entry is split into more than one pane (a `Split` tree).
    /// False for a standalone tab, the `:ai` overlay, or the welcome screen.
    pub(crate) fn is_split(&self) -> bool {
        self.active_entry()
            .is_some_and(|w| matches!(self.entries[w], PaneNode::Split { .. }))
    }

    /// The current pane tiling: each `(tab, rect)` to paint/position, plus the divider
    /// rects between them. Only the ACTIVE entry is tiled (the rest are hidden); a
    /// standalone tab or the `:ai` overlay fills the whole content band.
    pub(crate) fn pane_layout(&self) -> (Vec<(usize, PaneRect)>, Vec<PaneRect>) {
        let band = self.content_band();
        let mut panes = Vec::new();
        let mut divs = Vec::new();
        // A focused glance floats over its page's entry (see `glance`).
        if self.glance_layout(band, &mut panes, &mut divs) {
            return (panes, divs);
        }
        match self.active_entry() {
            Some(w) => self.entries[w].layout(band, &mut panes, &mut divs),
            None => {
                if let Some(a) = self.active {
                    panes.push((a, band));
                }
            }
        }
        (panes, divs)
    }

    /// The rect of the focused (active) pane — the whole band when not split.
    pub(crate) fn focused_pane_rect(&self) -> PaneRect {
        let (panes, _) = self.pane_layout();
        panes
            .iter()
            .find(|(t, _)| Some(*t) == self.active)
            .map(|(_, r)| *r)
            .unwrap_or_else(|| self.content_band())
    }

    /// Whether pane `tab` can hold [`Passthrough`](ModeKind::Passthrough): a web page
    /// (keys → page) or a native terminal (keys → PTY). A `:read`/vim/blank pane has
    /// nothing to pass keys *to*, so passthrough must not follow focus onto one.
    fn pane_takes_passthrough(&self, tab: usize) -> bool {
        self.tabs
            .get(tab)
            .is_some_and(|t| t.term().is_some() || t.webview().is_some())
    }

    /// Let go of the pane we're leaving before focus moves to another one. The old
    /// page's bridge must stop intercepting for a mode that no longer applies (its
    /// `__mode` is sticky JS state), and — when the shell is about to own the keyboard
    /// (`take_keyboard`) — its child HWND has to release keyboard focus, or the *old*
    /// pane keeps eating keystrokes while the border sits on the new one.
    /// `take_keyboard` is false when moving to another WEB pane: that pane's own HWND
    /// already took focus from the click, and yanking it to the parent here would undo
    /// the click the user just made.
    fn release_focused_pane(&mut self, take_keyboard: bool) {
        self.page_focus_yielded = false;
        // Called with `active` still on the OLD pane, so this reaches its webview.
        self.set_page_mode("normal");
        if take_keyboard {
            if let Some(wv) = self.active_webview() {
                let _ = wv.focus_parent();
            }
            self.page_gesture_at = None;
            self.reclaim_shell_focus();
        }
    }

    /// Make `tab` the focused pane (the active tab), repositioning webviews and
    /// returning the shell to Normal so its keys work in the newly focused pane. Used
    /// by the Ctrl+W keyboard move, which deliberately pulls the keyboard to the shell.
    pub(crate) fn set_active_pane(&mut self, tab: usize) {
        if Some(tab) == self.active || tab >= self.tabs.len() {
            return;
        }
        self.release_focused_pane(true);
        self.active = Some(tab);
        self.mode = ModeKind::Normal;
        // Landing on a terminal in Normal mode = copy/vi mode; seed its cursor now so
        // the block is live immediately (not frozen until the first key heals it).
        self.ensure_term_vi();
        self.find_reset();
        self.refresh_visibility();
        self.window.set_focus();
        self.window.request_redraw();
    }

    /// Make `tab` the active pane because the user CLICKED inside it — from the page
    /// bridge for a web pane (which consumes the click in its own HWND), or straight
    /// from the parent window's `MouseInput` for a native one.
    ///
    /// Two things separate this from [`set_active_pane`](Self::set_active_pane), the
    /// Ctrl+W keyboard move:
    ///
    /// * **The mode follows the focus.** [`Passthrough`](ModeKind::Passthrough) is the
    ///   sticky "every keystroke goes to the content" mode, so a click that moves panes
    ///   re-enters it on the new pane instead of dumping you into Normal. Every other
    ///   mode is either bound to the old pane's DOM (Insert/Caret) or a transient shell
    ///   state (Command/Find/Hint/…), so those still land in Normal.
    /// * **Focus follows the content.** For a WEB target the click is already being
    ///   handled by that page — focusing a field, following a link, opening a menu — so
    ///   we leave the keyboard where the page put it; stealing it here is what made a
    ///   click on an unfocused web pane merely "select" it, needing a second click. For
    ///   a NATIVE target (terminal/read/blank) there is no child HWND to type into, so
    ///   the shell must take the keyboard back off whatever page held it.
    pub(crate) fn focus_pane_click(&mut self, tab: usize) {
        if Some(tab) == self.active || tab >= self.tabs.len() {
            return;
        }
        let to_web = self.tabs.get(tab).is_some_and(|t| t.webview().is_some());
        let keep_pass = self.mode == ModeKind::Passthrough && self.pane_takes_passthrough(tab);
        self.release_focused_pane(!to_web);
        self.active = Some(tab);
        self.find_reset();
        // The previous pane's hovered-link readout doesn't belong to the new one.
        self.hover_link = None;
        self.refresh_visibility();
        if keep_pass {
            // Re-assert passthrough on the pane we just landed on: push the mode into
            // its page bridge (or resume its PTY's live grid) so keys actually go there.
            self.enter_passthrough();
        } else {
            self.mode = ModeKind::Normal;
            self.ensure_term_vi();
        }
        self.window.request_redraw();
    }

    /// The spatially-nearest pane whose center lies `dir` (`h`/`j`/`k`/`l`) from the
    /// focused pane's center, preferring panes aligned on the cross axis. `None` when not
    /// split or nothing lies that way. Shared by pane-focus movement and move-pane swaps.
    pub(crate) fn pane_neighbor(&self, dir: char) -> Option<usize> {
        let (panes, _) = self.pane_layout();
        let (_, fr) = panes.iter().find(|(t, _)| Some(*t) == self.active)?;
        let (fcx, fcy) = (fr.x + fr.w / 2, fr.y + fr.h / 2);
        let mut best: Option<usize> = None;
        let mut best_score = i32::MAX;
        for (t, r) in &panes {
            if Some(*t) == self.active {
                continue;
            }
            let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
            let ahead = match dir {
                'h' => cx < fcx,
                'l' => cx > fcx,
                'k' => cy < fcy,
                'j' => cy > fcy,
                _ => false,
            };
            if !ahead {
                continue;
            }
            // Distance along the move axis, plus a penalty for cross-axis offset so a
            // pane directly in line is preferred over a diagonal one.
            let (primary, cross) = match dir {
                'h' | 'l' => ((fcx - cx).abs(), (fcy - cy).abs()),
                _ => ((fcy - cy).abs(), (fcx - cx).abs()),
            };
            let score = primary + cross * 2;
            if score < best_score {
                best_score = score;
                best = Some(*t);
            }
        }
        best
    }

    /// Move pane focus in a direction (`h`/`j`/`k`/`l`): focus the spatially-nearest pane
    /// that way. No-op when not split or nothing lies that way.
    pub(crate) fn move_pane_focus(&mut self, dir: char) {
        if let Some(t) = self.pane_neighbor(dir) {
            self.set_active_pane(t);
        }
    }

    /// Resize the focused pane in a direction (`h`/`j`/`k`/`l`, bound to Ctrl+W then
    /// Shift+H/J/K/L): `h`/`l` slide the nearest vertical divider left/right, `j`/`k`
    /// the nearest horizontal one down/up. Repositions the panes and repaints; a no-op
    /// (with a hint) when nothing lies along that axis to resize.
    pub(crate) fn resize_pane(&mut self, dir: char) {
        let Some(a) = self.active else { return };
        let Some(w) = self.active_entry() else {
            return;
        };
        // `h`/`l` move a Row split's divider (delta on the left child's width); `j`/`k`
        // a Col split's (delta on the top child's height). Right/down grow the first
        // child (+), left/up shrink it (−).
        let (axis, delta) = match dir {
            'h' => (SplitDir::Row, -RESIZE_STEP),
            'l' => (SplitDir::Row, RESIZE_STEP),
            'k' => (SplitDir::Col, -RESIZE_STEP),
            'j' => (SplitDir::Col, RESIZE_STEP),
            _ => return,
        };
        let before = self.layout_now();
        if self.entries[w].resize_split(a, axis, delta) {
            self.record_layout(ChangeKind::Resize, before, Vec::new(), Vec::new());
            self.refresh_visibility();
            self.window.request_redraw();
        } else {
            self.set_status("no divider to resize that way");
        }
    }

    /// Enter the repeatable pane-resize mode ([`ModeKind::PaneResize`]) with a first
    /// nudge, so `Ctrl+W` then `Shift+H/J/K/L` starts resizing and subsequent h/j/k/l
    /// keep going without re-arming. No-op (with a hint) when there's no split to size.
    pub(crate) fn enter_pane_resize(&mut self, dir: char) {
        if !self.is_split() {
            self.set_status("nothing to resize — split first (Ctrl+W v, or :vsplit)");
            return;
        }
        self.resize_pane(dir);
        self.mode = ModeKind::PaneResize;
        self.pane_resize_at = std::time::Instant::now();
        self.window.request_redraw();
    }

    /// Split the focused pane, opening a new blank pane beside it (`:vsplit` = Row,
    /// side by side; `:split` = Col, stacked) and focusing the new pane. The new pane
    /// grows the ACTIVE entry's tree, so it stays "inside" the same tab-strip entry
    /// (tmux-style) rather than spawning another tab.
    /// Give each pop-up the engine built ([`UserEvent::PopupPane`](crate::UserEvent::PopupPane))
    /// a pane: a side-by-side split beside the page that opened it, as wide as the
    /// pop-up asked to be (a sign-in window is ~500px), and focused so the keys, hints
    /// and vim motions reach it. A pop-up whose opener is gone gets its own tab.
    pub(crate) fn adopt_popups(&mut self) {
        for popup in crate::engines::take_popups() {
            let popup = match popup {
                Ok(popup) => popup,
                Err(e) => {
                    self.set_error(e);
                    continue;
                }
            };
            let opener = self
                .tabs
                .iter()
                .position(|t| t.webview().is_some_and(|v| v.identity().id == popup.opener));
            let place = opener.and_then(|o| {
                let w = self.entries.iter().position(|w| w.contains_leaf(o))?;
                Some((o, w))
            });
            // How much of the opener's width the opener keeps. The opener's pane is the
            // whole content band unless its entry is already split; the band is close
            // enough either way, the pane can be resized after (Ctrl+W H/L).
            let ratio = match popup.width {
                Some(css_w) => {
                    let px = css_w * self.window.scale_factor() + 2.0 * FOCUS_BORDER as f64;
                    let band = self.content_band().w.max(1) as f64;
                    (1.0 - px / band).clamp(0.3, 0.8) as f32
                }
                None => 0.6,
            };
            let idx = self.tabs.len();
            self.tabs.push(Tab {
                id: crate::layout::TabId::new(),
                content: crate::tabs::TabContent::Web(popup.view, popup.page),
                // Until its first load reports the real address; a window the opener
                // writes into never does.
                url: "about:blank".into(),
                nojs: false,
                research: false,
                read: false,
                private: false,
                nav: crate::tabs::TabNav {
                    settling: true,
                    ..Default::default()
                },
            });
            match place {
                Some((o, w)) => {
                    let tree = std::mem::replace(&mut self.entries[w], PaneNode::Leaf(idx));
                    self.entries[w] = tree.insert_split_at(o, SplitDir::Row, idx, ratio);
                }
                None => self.entries.push(PaneNode::Leaf(idx)),
            }
            self.active = Some(idx);
            self.mode = ModeKind::Normal;
        }
        self.find_reset();
        self.refresh_visibility();
        self.window.set_focus();
        self.window.request_redraw();
    }

    /// A pop-up pane's page closed its window (a finished sign-in does): close the
    /// pane, and if it had focus, hand focus back to the pane beside it — usually the
    /// page that opened it.
    pub(crate) fn close_popup_pane(&mut self, i: usize) {
        self.drop_tab_keeping_focus(i);
        self.refresh_visibility();
        self.window.request_redraw();
    }

    pub(crate) fn split_pane(&mut self, dir: SplitDir) {
        let before = self.layout_now();
        let mut created = Vec::new();
        // The welcome screen splits like an empty pane: it becomes one first. Closing
        // every pane but one empty one turns it back into the welcome screen.
        if self.active.is_none() {
            let idx = self.push_tab_entry(Tab::blank());
            self.active = Some(idx);
            created.push(self.tabs[idx].id);
        }
        let Some(a) = self.active else {
            self.set_status("no pane to split — open something first");
            return;
        };
        // The `:ai` singleton has no entry of its own (it overlays the band); there's
        // nothing to tile it against, so don't fold it into a split.
        let Some(w) = self.active_entry() else {
            self.set_status("can't split this — open a page first");
            return;
        };
        let new_idx = self.tabs.len();
        self.tabs.push(Tab::blank());
        let tree = std::mem::replace(&mut self.entries[w], PaneNode::Leaf(new_idx));
        self.entries[w] = tree.insert_split(a, dir, new_idx);
        self.active = Some(new_idx);
        self.mode = ModeKind::Normal;
        self.find_reset();
        self.refresh_visibility();
        self.window.set_focus();
        self.window.request_redraw();
        created.push(self.tabs[new_idx].id);
        self.record_layout(ChangeKind::Split, before, created, Vec::new());
    }

    /// `Ctrl+W <n>` in Normal: start moving a pane. `win` is a tab-bar entry index. If it
    /// is the active entry, grab its focused pane to rearrange in place; otherwise pull
    /// that tab into the active entry as a new pane beside the focused one. Either way we
    /// enter [`PaneMove`](ModeKind::PaneMove) with the grabbed pane highlighted yellow.
    pub(crate) fn grab_pane_move(&mut self, win: usize) {
        let Some(aw) = self.active_entry() else {
            self.set_status("can't move panes here — open a page first");
            return;
        };
        if win >= self.entries.len() {
            self.set_status("no such tab to grab");
            return;
        }
        if win == aw {
            return self.grab_focused_pane_move();
        }
        let Some(anchor) = self.active else { return };
        // Snapshot first so Esc can restore the exact prior layout (including the pulled
        // tab's own entry).
        self.pane_move_orig = Some((self.entries.clone(), self.active));
        let tab = self.entries[win].first_leaf();
        // Add the pulled tab beside the focused pane in the active entry…
        let tree = std::mem::replace(&mut self.entries[aw], PaneNode::Leaf(tab));
        self.entries[aw] = tree.insert_split(anchor, SplitDir::Row, tab);
        // …then remove it from its source entry, dropping that entry if it's now empty.
        let src = std::mem::replace(&mut self.entries[win], PaneNode::Leaf(tab));
        match src.prune(tab) {
            Some(t) => self.entries[win] = t,
            None => {
                self.entries.remove(win);
            }
        }
        self.active = Some(tab);
        self.enter_pane_move();
    }

    /// Grab the currently focused pane to rearrange it within its split (`Ctrl+W m`). A
    /// no-op (with a hint) unless the active entry is actually split.
    pub(crate) fn grab_focused_pane_move(&mut self) {
        let Some(aw) = self.active_entry() else {
            self.set_status("nothing to move — open a page first");
            return;
        };
        if !matches!(self.entries[aw], PaneNode::Split { .. }) {
            self.set_status("this tab isn't split — split it first (Ctrl+W v)");
            return;
        }
        self.pane_move_orig = Some((self.entries.clone(), self.active));
        self.enter_pane_move();
    }

    /// Common tail of both grabs: switch to move mode with the shell holding the keyboard
    /// (so h/j/k/l reach us, not the page) and the grabbed pane focused/highlighted.
    fn enter_pane_move(&mut self) {
        self.mode = ModeKind::PaneMove;
        self.find_reset();
        self.refresh_visibility();
        self.window.set_focus();
        self.window.request_redraw();
        self.set_status("move pane: hjkl swap · Enter set · Esc cancel");
    }

    /// Move-pane h/j/k/l: swap the grabbed (focused) pane with its neighbour that way,
    /// so the pane slides through the arrangement. Focus stays on the grabbed tab, so the
    /// yellow highlight follows it. A no-op when nothing lies that direction.
    pub(crate) fn pane_move_swap(&mut self, dir: char) {
        let Some(a) = self.active else { return };
        let Some(t) = self.pane_neighbor(dir) else {
            return;
        };
        let Some(aw) = self.active_entry() else {
            return;
        };
        self.entries[aw].swap_leaves(a, t);
        self.refresh_visibility();
        self.window.set_focus();
        self.window.request_redraw();
    }

    /// Commit the move: keep the current arrangement and return to Normal.
    pub(crate) fn commit_pane_move(&mut self) {
        if let Some((windows, active)) = self.pane_move_orig.take() {
            let before = self.layout_of(&windows, active);
            self.record_layout(ChangeKind::Move, before, Vec::new(), Vec::new());
        }
        self.mode = ModeKind::Normal;
        self.clear_status();
        self.refresh_visibility();
        self.window.set_focus();
        self.window.request_redraw();
    }

    /// Cancel the move: restore the arrangement snapshotted when the pane was grabbed
    /// (undoing any swaps and, for a pulled-in tab, returning it to its own entry).
    pub(crate) fn revert_pane_move(&mut self) {
        if let Some((windows, active)) = self.pane_move_orig.take() {
            self.entries = windows;
            self.active = active;
        }
        self.mode = ModeKind::Normal;
        self.clear_status();
        self.refresh_visibility();
        self.window.set_focus();
        self.window.request_redraw();
    }

    /// `Ctrl+W b`: break the focused pane out of its split into its own standalone tab
    /// (a new tab-bar entry) — the reverse of pulling a tab in. A no-op (with a hint) when
    /// the pane is already standalone.
    pub(crate) fn break_pane(&mut self) {
        let Some(a) = self.active else { return };
        let Some(aw) = self.active_entry() else {
            return;
        };
        if !matches!(self.entries[aw], PaneNode::Split { .. }) {
            self.set_status("pane isn't split — nothing to break out");
            return;
        }
        let before = self.layout_now();
        let src = std::mem::replace(&mut self.entries[aw], PaneNode::Leaf(a));
        if let Some(t) = src.prune(a) {
            self.entries[aw] = t;
        }
        self.entries.push(PaneNode::Leaf(a));
        self.record_layout(ChangeKind::BreakOut, before, Vec::new(), Vec::new());
        self.mode = ModeKind::Normal;
        self.find_reset();
        self.refresh_visibility();
        self.window.set_focus();
        self.window.request_redraw();
        self.set_status("pane broken out into its own tab");
    }

    /// Flip the focused pane's split between side-by-side and stacked (`Ctrl+W r`): turns
    /// its divider from vertical to horizontal or back, re-tiling the two panes. Only the
    /// split directly dividing the focused pane from its neighbour is flipped; ratios and
    /// any other splits are left alone. A no-op (with a hint) unless the pane is split.
    pub(crate) fn toggle_pane_orientation(&mut self) {
        let Some(a) = self.active else { return };
        let Some(aw) = self.active_entry() else {
            self.set_status("nothing to flip — open a page first");
            return;
        };
        let before = self.layout_now();
        if self.entries[aw].flip_parent_split(a) {
            self.record_layout(ChangeKind::Flip, before, Vec::new(), Vec::new());
            self.refresh_visibility();
            self.window.set_focus();
            self.window.request_redraw();
        } else {
            self.set_status("this tab isn't split — split it first (Ctrl+W v)");
        }
    }

    /// The tab + rect of the pane under a pixel (for wheel/click routing). With no
    /// split this is the active tab filling the band.
    pub(crate) fn pane_at_pixel(&self, x: f64, y: f64) -> Option<(usize, PaneRect)> {
        let (px, py) = (x as i32, y as i32);
        self.pane_layout()
            .0
            .into_iter()
            .find(|(_, r)| px >= r.x && px < r.x + r.w && py >= r.y && py < r.y + r.h)
    }
}

// --- Session persistence of the pane layout -------------------------------------------
// An entry's tree is stored as a compact string so it drops into the TOML session as a
// plain `Vec<String>` (no fragile nested-enum tables). Grammar: a leaf is its tab index;
// a split is `R`/`C` (Row/Col) + ratio + `(a|b)`, e.g. `R0.5000(0|C0.6000(1|2))`.

/// Encode a strip entry's pane tree to its string form, remapping each leaf's LIVE tab index
/// to a SAVED-tab index via `live_to_saved` and pruning leaves that aren't being saved
/// (collapsing the split into its surviving side, exactly like [`PaneNode::prune`]).
/// `None` when the whole tree maps away (every leaf was unsaved).
pub(crate) fn encode_entry(tree: &PaneNode, live_to_saved: &[Option<usize>]) -> Option<String> {
    match tree {
        PaneNode::Leaf(t) => live_to_saved
            .get(*t)
            .copied()
            .flatten()
            .map(|s| s.to_string()),
        PaneNode::Split { dir, ratio, a, b } => {
            let dc = if *dir == SplitDir::Row { 'R' } else { 'C' };
            match (
                encode_entry(a, live_to_saved),
                encode_entry(b, live_to_saved),
            ) {
                (Some(a), Some(b)) => Some(format!("{dc}{ratio:.4}({a}|{b})")),
                (Some(x), None) | (None, Some(x)) => Some(x),
                (None, None) => None,
            }
        }
    }
}

/// Decode an entry string back into a tree of LIVE tab indices, translating each stored
/// SAVED index through `saved_to_live` and pruning any tab that didn't come back (e.g. an
/// async read tab not yet restored). `None` if the string is malformed or fully pruned.
pub(crate) fn decode_entry(s: &str, saved_to_live: &[Option<usize>]) -> Option<PaneNode> {
    let (tree, rest) = parse_node(s)?;
    if !rest.is_empty() {
        return None;
    }
    remap_entry(tree, saved_to_live)
}

/// Recursive-descent parse of one node, returning it and the unconsumed tail. Leaves are
/// left as their stored (saved) indices; [`decode_entry`] remaps them afterwards.
fn parse_node(s: &str) -> Option<(PaneNode, &str)> {
    let first = s.as_bytes().first()?;
    match first {
        b'R' | b'C' => {
            let dir = if *first == b'R' {
                SplitDir::Row
            } else {
                SplitDir::Col
            };
            let rest = &s[1..];
            let open = rest.find('(')?;
            let ratio: f32 = rest[..open].parse().ok()?;
            let (a, rest) = parse_node(&rest[open + 1..])?;
            let (b, rest) = parse_node(rest.strip_prefix('|')?)?;
            let rest = rest.strip_prefix(')')?;
            Some((
                PaneNode::Split {
                    dir,
                    ratio,
                    a: Box::new(a),
                    b: Box::new(b),
                },
                rest,
            ))
        }
        _ => {
            let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
            let n: usize = s[..end].parse().ok()?;
            Some((PaneNode::Leaf(n), &s[end..]))
        }
    }
}

/// Translate a parsed tree's saved indices to live ones, pruning unmapped leaves.
fn remap_entry(node: PaneNode, map: &[Option<usize>]) -> Option<PaneNode> {
    match node {
        PaneNode::Leaf(s) => map.get(s).copied().flatten().map(PaneNode::Leaf),
        PaneNode::Split { dir, ratio, a, b } => {
            match (remap_entry(*a, map), remap_entry(*b, map)) {
                (Some(a), Some(b)) => Some(PaneNode::Split {
                    dir,
                    ratio,
                    a: Box::new(a),
                    b: Box::new(b),
                }),
                (Some(x), None) | (None, Some(x)) => Some(x),
                (None, None) => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build an even `Split(dir, Leaf(a), Leaf(b))`.
    fn split(dir: SplitDir, a: usize, b: usize) -> PaneNode {
        PaneNode::Split {
            dir,
            ratio: 0.5,
            a: Box::new(PaneNode::Leaf(a)),
            b: Box::new(PaneNode::Leaf(b)),
        }
    }

    #[test]
    fn a_detached_pane_goes_back_where_it_was() {
        // 1 | (2 / 3), with 1 taking 70%: pane 1 is first in a Row split.
        let tree = PaneNode::Split {
            dir: SplitDir::Row,
            ratio: 0.7,
            a: Box::new(PaneNode::Leaf(1)),
            b: Box::new(split(SplitDir::Col, 2, 3)),
        };
        assert_eq!(tree.parent_of(1), Some((SplitDir::Row, 0.7, true, 2)));
        // Pane 3 is second in the inner Col split, beside 2.
        assert_eq!(tree.parent_of(3), Some((SplitDir::Col, 0.5, false, 2)));
        assert_eq!(PaneNode::Leaf(4).parent_of(4), None);
        // Take pane 3 out and put it back beside 2: the same tree.
        let without = tree.clone().prune(3).unwrap();
        let (dir, ratio, first, neighbor) = tree.parent_of(3).unwrap();
        assert_eq!(
            without.insert_split_beside(neighbor, dir, 3, ratio, first),
            tree
        );
        // Pane 1, which was first (left), goes back on the left at its own share.
        let without = tree.clone().prune(1).unwrap();
        let back = PaneNode::Split {
            dir: SplitDir::Row,
            ratio: 0.7,
            a: Box::new(PaneNode::Leaf(1)),
            b: Box::new(PaneNode::Leaf(2)),
        };
        let mut expect = without.clone();
        // 2 / 3 with 2 split into 1 | 2: beside its old neighbour, on the left.
        if let PaneNode::Split { a, .. } = &mut expect {
            **a = back;
        }
        assert_eq!(
            without.insert_split_beside(2, SplitDir::Row, 1, 0.7, true),
            expect
        );
    }

    fn leaves(n: &PaneNode) -> Vec<usize> {
        let mut v = Vec::new();
        n.leaves(&mut v);
        v
    }

    #[test]
    fn focus_survives_switching_between_split_entries() {
        let left = split(SplitDir::Row, 0, 1).insert_split(1, SplitDir::Col, 2);
        let right = split(SplitDir::Row, 3, 4);
        let mut focus = PaneFocus::default();
        assert_eq!(focus.target(&left), 0); // no remembered pane yet
        focus.remember(2);
        focus.remember(4);
        assert_eq!(focus.target(&left), 2);
        assert_eq!(focus.target(&right), 4);
        focus.remember(1); // mouse or keyboard selects another pane
        focus.remember(4);
        assert_eq!(focus.target(&left), 1);
        // Entry order has no bearing on the remembered pane.
        let windows = [right, left];
        assert_eq!(focus.target(&windows[0]), 4);
        assert_eq!(focus.target(&windows[1]), 1);
    }

    #[test]
    fn focus_survives_tab_removal_and_index_reuse() {
        let mut tree = split(SplitDir::Row, 1, 2);
        let mut focus = PaneFocus::default();
        focus.remember(1);
        focus.remember(2);
        focus.remove(0); // closing an earlier entry shifts both panes
        tree.shift_after_remove(0);
        assert_eq!(focus.target(&tree), 1);
        tree = tree.prune(1).unwrap();
        focus.remove(1); // closing the selected pane falls back to its sibling
        assert_eq!(focus.target(&tree), 0);
        focus.remove(0);
        // Newly created tabs must not inherit the old tabs' focus history.
        assert_eq!(focus.target(&split(SplitDir::Row, 1, 0)), 1);
    }

    #[test]
    fn closing_the_focused_pane_returns_to_the_one_focused_before_it() {
        // Split 0 → 1 → 2, focusing each new pane as it opens, then close pane 2.
        let tree = split(SplitDir::Row, 0, 1).insert_split(1, SplitDir::Col, 2);
        let mut focus = PaneFocus::default();
        focus.remember(0);
        focus.remember(1);
        focus.remember(2);
        let mut tree = tree.prune(2).unwrap();
        tree.shift_after_remove(2);
        focus.remove(2);
        assert_eq!(focus.target(&tree), 1, "not the first pane (0)");
    }

    #[test]
    fn focus_follows_panes_when_layout_changes() {
        let mut focus = PaneFocus::default();
        focus.remember(0);
        focus.remember(1);
        focus.remember(2);
        let old = split(SplitDir::Row, 0, 1);
        // Moving pane 1 out leaves pane 0 as the old entry's focus.
        assert_eq!(focus.target(&old.clone().prune(1).unwrap()), 0);
        let moved = split(SplitDir::Col, 2, 1);
        focus.remember(1);
        assert_eq!(focus.target(&moved), 1);
        // Cancelling the move restores a tree, without invalidating its focus.
        assert_eq!(focus.target(&old), 1);
    }

    #[test]
    fn insert_split_replaces_the_target_leaf() {
        // Single leaf 0 → vsplit → two leaves [0, 1].
        let t = PaneNode::Leaf(0).insert_split(0, SplitDir::Row, 1);
        assert_eq!(leaves(&t), vec![0, 1]);
        // Splitting leaf 1 again adds leaf 2 beside it: [0, 1, 2].
        let t = t.insert_split(1, SplitDir::Col, 2);
        assert_eq!(leaves(&t), vec![0, 1, 2]);
    }

    #[test]
    fn insert_split_at_gives_the_new_pane_the_rest() {
        // A pop-up beside pane 1 of a split: only that leaf splits, at the given ratio,
        // and the existing divider keeps its own.
        let t = split(SplitDir::Row, 0, 1).insert_split_at(1, SplitDir::Row, 2, 0.7);
        assert_eq!(leaves(&t), vec![0, 1, 2]);
        let PaneNode::Split { ratio, b, .. } = &t else {
            panic!("expected a split")
        };
        assert_eq!(*ratio, 0.5);
        assert!(matches!(**b, PaneNode::Split { ratio, .. } if ratio == 0.7));
    }

    #[test]
    fn prune_collapses_the_split_into_the_sibling() {
        let t = split(SplitDir::Row, 0, 1);
        // Removing leaf 1 leaves a lone Leaf(0).
        let pruned = t.prune(1).unwrap();
        assert!(matches!(pruned, PaneNode::Leaf(0)));
        // Removing the only leaf yields nothing.
        assert!(PaneNode::Leaf(0).prune(0).is_none());
    }

    #[test]
    fn shift_after_remove_decrements_higher_leaves() {
        let mut t = split(SplitDir::Row, 0, 2);
        t.shift_after_remove(1); // tab 1 was deleted: 2 → 1, 0 unchanged.
        assert_eq!(leaves(&t), vec![0, 1]);
    }

    #[test]
    fn swap_leaves_exchanges_positions_and_keeps_shape() {
        // Row(Leaf0, Row(Leaf1, Leaf2)): swapping 0 and 2 moves each into the other's
        // slot while the tree structure and ratios are untouched.
        let inner = split(SplitDir::Row, 1, 2);
        let mut t = PaneNode::Split {
            dir: SplitDir::Row,
            ratio: 0.5,
            a: Box::new(PaneNode::Leaf(0)),
            b: Box::new(inner),
        };
        t.swap_leaves(0, 2);
        assert_eq!(leaves(&t), vec![2, 1, 0]);
        // Swapping two tabs that aren't present leaves the tree unchanged.
        t.swap_leaves(7, 8);
        assert_eq!(leaves(&t), vec![2, 1, 0]);
    }

    #[test]
    fn flip_parent_split_toggles_only_the_focused_divider() {
        // Row(Leaf0, Row(Leaf1, Leaf2)): flipping from leaf 1 hits the INNER split (its
        // immediate parent), turning it Col; the outer Row is untouched.
        let inner = split(SplitDir::Row, 1, 2);
        let mut t = PaneNode::Split {
            dir: SplitDir::Row,
            ratio: 0.5,
            a: Box::new(PaneNode::Leaf(0)),
            b: Box::new(inner),
        };
        assert!(t.flip_parent_split(1));
        match &t {
            PaneNode::Split { dir: outer, b, .. } => {
                assert!(*outer == SplitDir::Row, "outer divider unchanged");
                match b.as_ref() {
                    PaneNode::Split { dir: innr, .. } => assert!(*innr == SplitDir::Col),
                    _ => panic!("expected inner split"),
                }
            }
            _ => panic!("expected a split"),
        }
        // A lone leaf has no parent split here → no-op, reports false.
        assert!(!PaneNode::Leaf(0).flip_parent_split(0));
    }

    #[test]
    fn encode_decode_roundtrips_and_remaps_indices() {
        // Row(Leaf0, Col(Leaf1, Leaf2)) with live indices 0,1,2.
        let inner = PaneNode::Split {
            dir: SplitDir::Col,
            ratio: 0.6,
            a: Box::new(PaneNode::Leaf(1)),
            b: Box::new(PaneNode::Leaf(2)),
        };
        let tree = PaneNode::Split {
            dir: SplitDir::Row,
            ratio: 0.5,
            a: Box::new(PaneNode::Leaf(0)),
            b: Box::new(inner),
        };
        // Identity save map → the canonical string.
        let id = [Some(0), Some(1), Some(2)];
        let enc = encode_entry(&tree, &id).expect("encodes");
        assert_eq!(enc, "R0.5000(0|C0.6000(1|2))");
        // Restore with a shifted map (saved i → live i+10): shape/ratios preserved.
        let shift = [Some(10), Some(11), Some(12)];
        let back = decode_entry(&enc, &shift).expect("decodes");
        assert_eq!(leaves(&back), vec![10, 11, 12]);
        match &back {
            PaneNode::Split { ratio, .. } => assert!((*ratio - 0.5).abs() < 1e-4),
            _ => panic!("expected a split"),
        }
    }

    #[test]
    fn decode_prunes_leaves_that_didnt_restore() {
        // A split of tabs 0 and 1 where tab 1 didn't come back (None) collapses to a lone
        // leaf 0; a leaf that's entirely gone yields None.
        let none_for_1 = [Some(5), None];
        let one = decode_entry("R0.5000(0|1)", &none_for_1).expect("collapses to survivor");
        assert!(matches!(one, PaneNode::Leaf(5)));
        assert!(decode_entry("3", &[None, None, None, None]).is_none());
        // Malformed strings are rejected, not panicked on.
        assert!(decode_entry("R0.5(0|", &[Some(0), Some(1)]).is_none());
    }

    #[test]
    fn contains_leaf_finds_membership() {
        let t = split(SplitDir::Row, 0, 2);
        assert!(t.contains_leaf(0) && t.contains_leaf(2));
        assert!(!t.contains_leaf(1));
    }

    #[test]
    fn resize_split_moves_the_matching_divider_and_clamps() {
        // A Row split: `l` grows the left child, shrinking on repeated `h`.
        let mut t = split(SplitDir::Row, 0, 1);
        assert!(t.resize_split(0, SplitDir::Row, RESIZE_STEP));
        match &t {
            PaneNode::Split { ratio, .. } => assert!((*ratio - 0.55).abs() < 1e-5),
            _ => panic!("expected a split"),
        }
        // A Col motion finds no horizontal divider here → no change, reports false.
        assert!(!t.resize_split(0, SplitDir::Col, RESIZE_STEP));
        // Ratio can't be driven past the clamp even with many steps.
        for _ in 0..100 {
            t.resize_split(1, SplitDir::Row, RESIZE_STEP);
        }
        match &t {
            PaneNode::Split { ratio, .. } => assert!(*ratio <= RATIO_MAX + 1e-5),
            _ => panic!("expected a split"),
        }
    }

    #[test]
    fn resize_targets_the_deepest_matching_divider() {
        // Row(Leaf0, Row(Leaf1, Leaf2)): resizing from leaf 1 hits the INNER Row split
        // (the divider next to it), leaving the outer 0.5 untouched.
        let inner = split(SplitDir::Row, 1, 2);
        let mut t = PaneNode::Split {
            dir: SplitDir::Row,
            ratio: 0.5,
            a: Box::new(PaneNode::Leaf(0)),
            b: Box::new(inner),
        };
        assert!(t.resize_split(1, SplitDir::Row, RESIZE_STEP));
        match &t {
            PaneNode::Split {
                ratio: outer, b, ..
            } => {
                assert!((*outer - 0.5).abs() < 1e-5, "outer divider untouched");
                match b.as_ref() {
                    PaneNode::Split { ratio: innr, .. } => {
                        assert!((*innr - 0.55).abs() < 1e-5, "inner divider moved")
                    }
                    _ => panic!("expected inner split"),
                }
            }
            _ => panic!("expected a split"),
        }
    }

    #[test]
    fn layout_tiles_without_overlap_and_inside_the_band() {
        // A row split of a 100×40 band: two side-by-side panes plus a 1px divider.
        let band = PaneRect {
            x: 0,
            y: 0,
            w: 100,
            h: 40,
        };
        let mut panes = Vec::new();
        let mut divs = Vec::new();
        split(SplitDir::Row, 0, 1).layout(band, &mut panes, &mut divs);
        assert_eq!(panes.len(), 2);
        assert_eq!(divs.len(), 1);
        // Left pane starts at the band's left; right pane ends at the band's right.
        assert_eq!(panes[0].1.x, 0);
        let right = &panes[1].1;
        assert_eq!(right.x + right.w, 100);
        // The two panes don't overlap (left ends at or before right begins).
        assert!(panes[0].1.x + panes[0].1.w <= right.x);
    }
}
