# Plan: detached windows (`:detach` / `:attach`)

**All four steps shipped in 0.19.0.** *Status* below says what was built and how it differs
from the plan; the rest is the plan as written beforehand, so its "today" is the code
before that work.

**TL;DR**
- `:detach` moves a tab, or one pane of a split, into a separate window of its own. You
  can Alt+Tab between the windows or jump with `:focus 2`. `:attach` puts it back exactly
  where it came from.
- Pages and terminals move live: nothing reloads, and a running shell keeps going. The
  pieces that make this possible already exist (wry can move a page into another window,
  and terminals are drawn by the browser itself).
- The cost is one big preparatory change: today the browser assumes a single window
  everywhere. That becomes a list of windows first, with no visible change, then the
  feature is built on top in three more pull requests.
- Nothing extra runs unless something is detached.

Decided with the user (2026-11-29): worth doing; each detached window is a full browser
window (its own tab strip and bars); attach restores the origin (back into its tab slot,
or back into its split); built as separate PRs, the refactor first and on its own.

## Status

- Step 1, the refactor: done (branch `refactor/frame`). What changed from the plan below:
  - `App.windows` is now `App.entries` (with `active_entry`, `entry_strip`,
    `push_tab_entry`, `encode_entry` / `decode_entry`). The session file keeps its
    `windows` field.
  - `Frame` (frame.rs) holds the OS window, its softbuffer surface and the pointer state
    (`cursor_pos`, hovers, `tab_drag`, `fs_from_page`, `last_focus_gain`, `has_focus`).
    `App` has `frames` and `focused`.
  - **`App.window` stays**, as a clone of the focused frame's window, swapped when focus
    moves. The ~260 redraw / focus / size calls that follow the keyboard keep working
    unchanged. Step 2 points the few that belong to one specific window (page
    fullscreen, pointer events, drawing) at that frame.
  - **The strip entries and the active tab stay in `App`**, not in `Frame` as first
    planned. `App.active` is "the tab with the keyboard", which is what its hundreds of
    uses mean. Step 2 adds, per entry, which frame it belongs to, plus each unfocused
    frame's own active tab for drawing it.
  - Not done in step 1, on purpose: routing window events by `window_id` and drawing a
    given frame. With one frame they can't be tested, and in builds with Servo compiled
    in, Servo's own tao child windows send events through the same loop, so filtering by
    window is a behaviour change that step 2 has to check.
  - Checked by driving the build with real input: `:resize` / `:move`, a page, `:vsplit`,
    a terminal, `Ctrl+W h`, hints, Insert, passthrough, `:f` twice, Alt+Tab away and back,
    `:version`, a tab drag with the mouse, `:w` and a relaunch that restored the split and
    the new tab order.
- Step 2, detach and attach whole strip entries: done (branch `feat/detach-tabs`).
  - How windows share one `App` (`detach.rs`): the focused window's strip is the one in
    `App`; every other window keeps a `Strip` in its `Frame`. `focus_frame` swaps strips
    when the keyboard moves; `with_frame` swaps one in for a moment to lay out or draw
    that window with the same code. Tabs stay in the one `App::tabs`.
  - `:detach` (`Ctrl+W d`) moves the active strip entry (a tab, or a split with all its
    panes) into a new window; `:attach` (`Ctrl+W a`) puts it back at its old place, or
    `:attach N` into window N after its tabs. Splitting off a single pane of a split
    (`Origin::Pane`) is step 3.
  - Added at the user's request: `:newwindow` (`:nw`, `Ctrl+W n`) opens an empty window,
    which stays open when its last tab closes (a detached one closes with it); and with
    more than one window, every diagnostic-log line says which window it's about
    (`[cmd] [w2] :open …`), including lines written while another window is being laid out
    or drawn.
  - Moving between windows: Alt+Tab, `:focus N`, `Ctrl+W ]` / `[`. A click straight onto
    another window's page moves the keyboard without telling its shell window, so with
    more than one window the event-loop timer checks the foreground window every 300 ms
    (`follow_foreground`). Never with one window.
  - Pages move live: `EngineView::reparent` (crates/engine), done by WebView2 (wry's
    `reparent`) and the remote-engine client (`SetParent` again; nothing over the wire).
    A WebView2 page's pop-up seed now remembers its window by handle through a weak
    registry (`frame::window_by_handle`), so a page that moves neither keeps its old
    window alive nor opens pop-ups there.
  - Window events are routed by `window_id`; one from a window that isn't a frame (Servo's
    own child windows in Servo builds) still goes to the focused window, as before.
  - Closing a tab repairs every window's strip (`frame::strip_drop_tab`, tested); closing
    a detached window (Alt+F4) closes its tabs; the first window closing still quits.
  - A detached terminal's output repaints its own window; tabs on screen in any window
    count as on screen (tab sleep, terminal activity marks).
  - For now: `:w` saves every window's entries (first window first) and they all reopen in
    the first window, which keeps its own size and place; `u` / `Ctrl+R` say they're unavailable
    while a window is detached. Both are step 4.
  - Checked with real input: detaching a page and a running terminal (output from before
    and typing after), hints in a detached window, `:focus`, `Ctrl+W ]`, Alt+Tab, output
    in a background window, an IE (Trident) page from the helper process, `:attach` back
    to slot 3, Alt+F4 on a detached window, `:newwindow` with a page then `:attach 1`,
    and `:w` with two windows detached.
- Between steps 2 and 3, at the user's request (kayfgit/browser#118): pulling a tab out
  of the tab strip detaches it at once into a window that follows the pointer (`Carry`,
  opened unfocused so the drag keeps its mouse capture; a 16 ms timer backs the mouse
  events up and polls the button); dragging a window's only tab carries the window; let
  go over another window's tab strip and the tab goes there (`move_entry_to_frame`;
  what's under the carried window is found by walking windows below it in screen
  order, `frame_below`). `windows.drag_detach`.
- Step 3, single panes: done (branch `feat/detach-panes`).
  - `:detach` in a split takes just the focused pane (the split closes up); `:detach!`
    the whole entry. `Origin::pane` (`PaneOrigin`) records the split right above it
    (`PaneNode::parent_of`: direction, ratio, which side) and a neighbour, by `TabId`.
  - `:attach` splits it back in beside that neighbour, on the same side at the same ratio
    (`PaneNode::insert_split_beside`, tested with a round trip); with the neighbour gone,
    or the pane no longer alone in its window, it comes back as a tab. Approximation: it
    splits the neighbour's own pane, so if the neighbour's half was itself split, the
    pane comes back beside that one pane rather than beside the whole half.
  - Ctrl+drag inside a pane pulls it out the same way as a tab: native panes arm on a
    Ctrl+press (not on a terminal link) and go after 24 px (`pane_drag_move`); web panes
    have the page script post `pane-drag` after 24 px (`UserEvent::PaneDrag`), and the
    carry's timer follows from there since the page holds the mouse. Shift was left
    alone: Shift+drag in a terminal already means "select despite mouse reporting".
  - Checked with real input: `:detach` / `:attach` of the right page of a split (the
    split came back as it was), Ctrl+dragging a web pane and a terminal pane out (their
    windows followed the pointer), and the terminal kept running.

- Step 4, sessions and undo: done (branch `feat/windows-sessions-undo`).
  - `Session::frames` (`FrameSave`): each other window's placement, which `windows`
    entries are its own, and its origin (window index + slot). `windows` still lists
    every entry, first window first, so an older build reopens them all in window 1.
    Restoring puts everything in window 1 as before, then on the first event
    (`FrameRequest::Restore`, `App::pending_frames`) reopens each window at its old place,
    unfocused, and moves its entries over by their first tab's `TabId`. A profile switch
    closes the other windows first (`drop_extra_frames`). Not saved: a detached pane's
    split position (`PaneOrigin`), so after a restart it attaches back as a tab.
  - Undo: every `Change` records its window (`frame`); `u` / `Ctrl+R` give that window
    the keyboard first, or skip the change with a note if it closed. Detach and attach are
    changes too (`ChangeKind::Detach` / `Attach` with a `WindowMove`): undoing a detach
    attaches the window holding that tab back, undoing an attach detaches the tab again
    (`request_detach` with `record: false` so redo doesn't wipe the redo list).
    `set_layout` drops any leaf whose tab now lives in another window, so an old layout
    can't put one tab in two windows. Moving a tab by dropping it on another window's
    strip isn't an undo step yet.
  - Checked with real input: `:detach` → `u` (attached back) → `Ctrl+R` (detached again);
    a tab opened in window 2, then `u` from window 1 jumped to window 2 and closed it;
    `:w` with window 2 open, relaunch: window 2 reopened at the same place with its tab,
    and `:attach` sent it back to slot 3.

## What the user sees


- **Detach.** On a lone tab, `:detach` (or `Ctrl+W d`) moves that tab into a new window.
  On a pane inside a split, it moves just that pane, and the split closes up around the
  gap. `:detach!` moves the whole tab-strip entry, split and all.
- **The new window is a full browser window**: tab bar, command bar, its own tabs and
  splits. You can open more tabs in it, split it, and so on. It opens beside the window
  it came from, the same size.
- **Numbers.** Windows are numbered 1, 2, 3… in the order they were made, and number 1 is
  always the original. The title reads `browser [2]` (just `browser` while there's only
  one), and the tab bar shows a small `2` badge in its corner. `:windows` lists them with
  what each holds.
- **Moving between windows:** Alt+Tab as usual, `:focus 2`, or `Ctrl+W ]` / `Ctrl+W [` to
  go to the next or previous window. (`Ctrl+W 1`–`9` already grab panes.)
- **Attach.** `:attach` (or `Ctrl+W a`) in a detached window sends what it holds back where
  it came from:
  - A detached tab returns to its old place in its window's tab strip.
  - A detached pane returns into its split: next to the same neighbour pane, on the same
    side, in the same direction, with the same size ratio.
  - If the neighbour has been closed since, the pane comes back as a plain tab in that
    place instead. If the window it came from has been closed, it goes to window 1.
  - Tabs opened in the detached window in the meantime come back too, as tabs right after
    it.
  - `:attach 3` sends everything to window 3 instead of the origin, as tabs.
  - The detached window closes once it's empty.
- **Closing a detached window** (Alt+F4, or closing its last tab) closes its tabs, the same
  way closing tabs works today. `:attach` is how you keep them.
- **Sessions.** `:w` saves every window (position, size, tabs, splits, and each detached
  window's origin), and the next launch brings them all back.
- **Setting.** `windows.detach` (default on), per the rule that every feature gets a
  switch. Off: `:detach` explains it's switched off; windows already detached stay.

## Today: what assumes one window

- `App` (app.rs) holds one `window: Rc<Window>`, one softbuffer `surface` and context, and
  one tab strip: `windows: Vec<PaneNode>` (one pane tree per strip entry, leaves indexing
  `tabs`) and `active`. **Naming clash:** in the code, `windows` already means tab-strip
  entries. See *Terminology* below.
- `self.window` / `app.window` appears about 260 times. 172 of those are
  `request_redraw()` and 37 are `set_focus()`; the rest are size, position, fullscreen,
  `hwnd()` and dragging. By file: events.rs 43, app.rs 41, tabs.rs 29, panes.rs 23,
  term.rs 23, keys.rs 18, ai.rs 17, actions.rs 12, then a long tail.
- `chrome.rs::draw` paints one frame: tab bar, command bar, native panes (terminals, read
  views, `:ai`), dividers and focus borders, sized from `inner()`.
- `events.rs` ignores the `window_id` on `Event::WindowEvent` and `RedrawRequested`.
- Per-window UI state lives loose in `App`: `cursor_pos`, `bar_hover`, `button_hover`,
  `tab_hover`, `tab_drag`, `fs_from_page`, bar hiding (`;`), glance, the command-bar
  scroll.
- Web pages are created with `build_as_child(&window)`. Remote engines (Trident, Servo)
  are `SetParent`'d into the shell window (`engines/remote/client.rs`).
- Focus code targets the one HWND: `reclaim_shell_focus`, `reclaim_focus_tick`, the
  bridge's `grab-focus` / `shell-key:` replay (`shellkeys`), `exit_to_normal`, and
  `focus_trace` (one root window).
- `session.rs` saves one `window: Option<WindowGeom>` and one `windows: Vec<String>`
  (encoded pane trees).
- `layout.rs` (undo/redo of layout changes, `u` / `Ctrl+R`) records changes to that one strip,
  by `TabId`.

## Design

### Terminology

- **Window** (user-facing) = an OS window. Internally a `Frame`, so it can't be confused
  with the existing code's "windows".
- In step 1, rename the existing `App.windows` (tab-strip entries) to `entries` (and
  `active_window()` to `active_entry()`), so "window" means one thing from then on. The
  rename is mechanical and lands in the refactor PR.

### `Frame`: what moves out of `App`

```rust
pub(crate) struct Frame {
    pub(crate) id: FrameId,            // stable; the user-facing number is its order
    pub(crate) window: Rc<Window>,
    _context: softbuffer::Context<Rc<Window>>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    pub(crate) entries: Vec<PaneNode>, // this window's tab strip (leaves index App::tabs)
    pub(crate) active: Option<usize>,  // its active tab (an index into App::tabs)
    pub(crate) origin: Option<Origin>, // where :attach sends it (detached frames only)
    // per-window UI: cursor_pos, hovers, tab_drag, fs_from_page, bars hidden,
    // glance, bar_cmd_scroll, needs_redraw
}
```

`App` keeps `frames: Vec<Frame>` (never empty; `frames[0]` is the original) and
`focused: FrameId`. Helpers: `frame()` / `frame_mut()` for the focused frame, and
`frame_of_tab(tab)` for the frame whose strip holds a tab.

**Stays global in `App`:** `tabs` (every tab, whichever window shows it), the mode and
command line (only one window has the keyboard at a time; changing window leaves the mode
for Normal, like a click does today), config, theme, painters, history, downloads,
transfers, AI chats, engines.

**Invariant**, replacing today's: every non-AI tab is a leaf in exactly one entry of
exactly one frame. The `:ai` singleton still has no entry; it overlays the focused frame.

### Drawing

`draw(frame_id)` paints one frame. `RedrawRequested(window_id)` maps to its frame. The
172 `request_redraw()` calls become `self.redraw()` (the focused frame), or
`redraw_tab(tab)` where the change belongs to one tab (a page title, terminal output) so
only the window showing it repaints. Status-bar-wide changes (a message, a download's
progress) repaint every frame, since each draws its own bar.

### Events

`on_window_event` looks up the frame by `window_id` first; mouse, resize, close, focus
and drag events act on that frame. `Focused(true)` makes it the focused frame. Keyboard
events only come from the window with focus, so key handling just uses the focused frame.
`CloseRequested` on frame 1 quits as today; on a detached frame it closes that window and
its tabs.

### Moving content between frames

- **Web pages (WebView2):** wry's `WebViewExtWindows::reparent(hwnd)` (in the wry 0.55.1
  we use; Linux and macOS have their own `reparent`), then `set_bounds` in the new frame. To add: a
  `reparent(parent)` method on the engine `View` trait (crates/engine), done by the
  WebView2 adapter.
- **Remote engines (Trident, Servo):** call the same `SetParent` again with the new
  frame's HWND, from `engines/remote/client.rs`. The helper positions nothing itself, so
  no protocol change is expected; step 2 checks that.
- **Terminals, read views, `:ai`:** native, drawn by the browser into whatever frame shows
  them. Moving them is just moving the leaf. PTYs are untouched.
- **Visibility:** `refresh_visibility` shows a tab when it's on screen in *any* frame
  (today: in the active entry).

### Focus

Everything that pulls the keyboard back to the shell must target the right window:

- `reclaim_shell_focus` / `reclaim_focus_tick` use the focused frame's HWND, and the tick
  checks that the foreground window is one of ours.
- Page-bridge events (`grab-focus`, `shell-key:`, `reclaim`, insert/passthrough exits)
  come with a view id: route them to the frame holding that view, focus it, then replay.
- `focus_trace` treats every frame as "the browser" (a set of roots, not one).
- `exit_to_normal`, Insert/Passthrough entry and hints use the frame of the active tab.

This is the most fragile area of the browser (most past bugs were focus bugs), so every
step is checked with real `SendInput`: Alt+Tab between frames, clicking pages in both,
Insert/Passthrough/hints in a detached window, and `:focus` / `Ctrl+W ]`.

### Overlays and windows of their own

Glance, prompts (download question, permissions, the AI key prompt), the IME window and
the `:ai` overlay belong to the focused frame. DevTools opens beside the page's own frame.
A page going fullscreen fullscreens its own frame (`set_page_fullscreen` uses the page's
frame, not the focused one). Pop-ups and `window.open` open as tabs in the opener's frame.

### Attach origin

```rust
pub(crate) enum Origin {
    /// A whole strip entry (a tab, or a split with `:detach!`): back at this place.
    Entry { frame: FrameId, index: usize },
    /// One pane of a split: back next to `neighbor`, on `side`, splitting `dir` at `ratio`.
    Pane { frame: FrameId, neighbor: TabId, dir: SplitDir, side: Side, ratio: f32 },
}
```

Recorded at detach time with stable `TabId`s, so it survives tabs being reordered.
Fallbacks as in *What the user sees*: no neighbour → `Entry` at the neighbour's old place;
no frame → frame 1; the index clamps to the strip length. `PaneNode` already has the tree
operations needed (`swap_leaves`, pruning, the encode/decode used by sessions); attach adds
"split this leaf, new leaf on `side`".

### Undo

`:detach` and `:attach` are layout changes, so `u` / `Ctrl+R` undo and redo them. `layout.rs`
snapshots grow from "one strip" to "every frame's strip, plus origins". Reopening a
closed detached window after `u` needs the frame recreated. That's allowed to come last
(step 4), and until then detach/attach are simply not undoable.

### Sessions

`Session` gets `frames: Vec<FrameSession>`: geometry, encoded entries and the origin,
encoded with the existing `encode_entry` grammar. The old `window` / `windows` fields stay
readable and map to frame 1, so older sessions load unchanged, and frame 1 keeps writing
them too, so a downgrade still finds its tabs.

### Cost

Per detached window: a softbuffer surface (about 8 MB at 1920×1080, 4 bytes a pixel) and
its redraws. Nothing extra while nothing is detached: frame 1 is today's window, and no
timers are added.

## Steps (each its own PR)

1. **The `Frame` refactor, no behaviour change.** Rename `windows` → `entries`; move the
   window, surface and per-window UI state into `Frame`; `App` has `frames` with exactly
   one. Draw, events and focus go through the frame helpers. Done when all tests pass,
   clippy is clean, a real-input pass (tabs, splits, hints, Insert/Passthrough, terminals,
   fullscreen, drag, `:resize` / `:move`) behaves exactly as before, and `:w` sessions
   round-trip. The biggest and riskiest step, likely several sessions of work, kept
   strictly mechanical.
2. **Detach and attach for whole tabs.** Creating and closing frames, the engine
   `reparent`, event routing by window, numbering, title and badge, `:windows`, `:focus N`,
   `Ctrl+W ]` / `[` / `d` / `a`, the `windows.detach` setting, and `Origin::Entry`. Tests:
   origin bookkeeping (pure), frame lookup, and real-input checks of moving a web page, a
   terminal (still running, scrollback intact) and a Trident page.
3. **Detach and attach for split panes.** `Origin::Pane`, its fallbacks, `:detach!`,
   `:attach N`. Tests: the attach tree operation and every fallback (pure, in panes.rs).
4. **Sessions and polish.** Saving and restoring frames, undo/redo across frames, overlays
   and DevTools per frame, fullscreen and minimize per frame (`tabs.hide_when_minimized`
   per window), the user guide and help page.

## Risks and open questions

- **Focus regressions** in step 1 are the main risk; real-input testing at every step,
  and the focus trace (`log.focus`) will show where keys go if something slips.
- **WebView2 reparenting:** wry exposes it, but this browser hasn't used it yet. Step 2
  starts with a throwaway check: move a page with a playing video and a focused text field
  between two tao windows, and confirm input, focus and audio keep working.
- **Remote engines:** check that a Trident or Servo window `SetParent`'d a second time
  keeps its input and focus (the helper's window is a `WS_POPUP` turned child).
- **Which window `:open` targets** from a detached window: its own (natural), and
  `:open` in window 1 stays in window 1.
- **Moving tabs between windows without attach** (`:tabmove 2`?) and dragging a tab out of
  the strip to detach it: nice later, not in these steps.
- **Linux port** (parked): tao multi-window and WebKitGTK's `reparent` fit the same
  design, so nothing here is Windows-only beyond the HWND focus code that is already
  Windows-only.
