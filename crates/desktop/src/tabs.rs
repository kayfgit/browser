//! Tabs: the Tab/NativeRead content model, opening every tab kind (web,
//! research, no-js, read), close/reopen/switch/move,
//! webview visibility + bounds, scrolling, history, and the page-feature
//! toggles (adblock/mute/css/js).

use anyhow::Result;
pub(crate) use browser_engine::Source;
use browser_engine::{EngineView, RectPx};

use crate::blocklist::AD_HOSTS;
use crate::chrome::TabButton;
use crate::panes::{PaneNode, PaneRect, FOCUS_BORDER};
use crate::term::TermSession;
use crate::{read_view, session, vim, App, ModeKind, UserEvent, CLOSED_CAP, RESEARCH_JS};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// The folder of unpacked extensions to load into WebView2 (uBlock Origin Lite).
///
/// An `extensions` folder next to the executable wins (a hand-assembled install).
/// Everything else, debug builds included, uses the copy embedded in the executable,
/// unpacked outside the source tree (see [`bundled_extensions`](crate::bundled_extensions)).
pub(crate) fn ublock_extensions_dir() -> Option<std::path::PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        let beside = exe.with_file_name("extensions");
        if beside.is_dir() {
            return Some(beside);
        }
    }
    crate::bundled_extensions::dir()
}

/// The live state a web tab's ENGINE reports back to the shell: whether a page load
/// is in flight (drives the tab-strip progress sweep) and the page's favicon. Both are
/// written from WebView2 callbacks — the load handler wry installs, and the favicon
/// handler in [`favicon`](crate::favicon) — which don't have the `App`, so each is a
/// shared handle the tab and the callbacks both hold. Cloning shares the state; a
/// clone is what goes into the callbacks.
#[derive(Clone, Default)]
pub(crate) struct PageState {
    /// When the in-flight load started, or `None` when the page is settled.
    load_started: Arc<Mutex<Option<std::time::Instant>>>,
    /// The decoded favicon, once WebView2 has one for this page.
    pub(crate) icon: crate::favicon::SharedIcon,
    /// Whether the page is making sound right now, as its engine reports it (the
    /// strip shows a speaker). Engines that can't tell leave it false.
    pub(crate) audible: Arc<AtomicBool>,
    /// Whether this page is muted on its own (`:mutetab` or the tab's speaker button).
    muted: Arc<AtomicBool>,
}

/// Give up animating a load after this long. A page that never fires
/// `NavigationCompleted` (a stalled socket, a download that replaced the navigation)
/// would otherwise leave its tab sweeping forever.
const LOAD_ANIM_CAP: std::time::Duration = std::time::Duration::from_secs(30);

impl PageState {
    /// Mark a page load as started (the shell calls this when it opens/navigates a
    /// tab; WebView2's own `Started` event calls it again for in-page navigations).
    pub(crate) fn begin_load(&self) {
        if let Ok(mut g) = self.load_started.lock() {
            *g = Some(std::time::Instant::now());
        }
    }

    /// Mark the load finished (navigation completed, successfully or not).
    pub(crate) fn end_load(&self) {
        if let Ok(mut g) = self.load_started.lock() {
            *g = None;
        }
    }

    /// How long the current load has been running, or `None` when the tab is settled
    /// (or has been "loading" past [`LOAD_ANIM_CAP`], which we treat as settled so a
    /// stuck page doesn't animate for the rest of the session).
    pub(crate) fn audible(&self) -> bool {
        self.audible.load(Ordering::Relaxed)
    }

    pub(crate) fn muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    pub(crate) fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub(crate) fn loading_for(&self) -> Option<std::time::Duration> {
        let started = (*self.load_started.lock().ok()?)?;
        let elapsed = started.elapsed();
        (elapsed < LOAD_ANIM_CAP).then_some(elapsed)
    }
}

/// What a tab shows. Exactly one of these — the invariants the old
/// quadruple-Option encoding kept by comment are now kept by construction.
// Variants differ a lot in size, but there are only ever a handful of tabs, so
// boxing the big ones would buy nothing but indirection.
#[allow(clippy::large_enum_variant)]
pub(crate) enum TabContent {
    /// An engine page (child surface over the content band) plus the load /
    /// favicon state its engine callbacks report into.
    Web(Box<dyn EngineView>, PageState),
    /// The `:extensions` picker for the extensions installed in `view`'s profile.
    Extensions {
        view: browser_engine::ViewId,
        items: Vec<crate::ExtInfo>,
        buffer: vim::TextBuffer,
    },
    /// A restorable location whose requested provider could not be created.
    Unavailable {
        provider: String,
        error: String,
        buffer: vim::TextBuffer,
    },
    /// An engine-free read-mode document, painted by the shell.
    Read(NativeRead),
    /// A read-only vim-style pager (`:error(s)`, `:res`, `:version`).
    Pager(vim::TextBuffer),
    /// A native terminal (alacritty grid + pty-host process).
    Term(TermSession),
    /// A native `:ai` tab: a Groq-backed quick-question surface, painted by the shell.
    Ai(crate::ai::AiState),
    /// An empty split-pane placeholder ("open something" prompt).
    Blank,
    /// A web tab whose view was dropped by `:freeze`; `:unfreeze` rebuilds it from the
    /// tab's URL with this provider.
    Frozen { provider: String },
    /// A restored web tab that hasn't been shown yet: no view, no engine cost. It's
    /// built from the tab's URL with this provider the first time it's on screen (see
    /// [`App::load_shown_tabs`]), so opening the browser loads only the tabs you look at.
    Unloaded { provider: String },
}

pub(crate) struct Tab {
    /// Stays the same while the tab exists, even as indices shift; opening another
    /// page in the same pane keeps it. Layout undo is recorded in these.
    pub(crate) id: crate::layout::TabId,
    pub(crate) content: TabContent,
    pub(crate) url: String,
    /// Whether this tab was opened with JavaScript disabled (hint mode needs JS).
    pub(crate) nojs: bool,
    /// Whether this is a readability "read mode" tab.
    pub(crate) read: bool,
    /// Whether this is a "research" tab: a normal page (JS on, images kept) with
    /// heavy media/embeds stripped on the fly for a lighter browse.
    pub(crate) research: bool,
    /// Private (`:open -n`): the webview runs InPrivate (no cookies/storage persist),
    /// and the shell keeps no trace either — the URL is never recorded into visited
    /// history, the closed-tab stack, or the saved session.
    pub(crate) private: bool,
    /// This tab slot's back/forward navigation history (`H` / `L`). Shell-managed
    /// rather than delegated to WebView2's own session history, which only spans a
    /// single webview instance — every `:open`/`o`/search rebuilds the webview, so
    /// the engine's history can't see past the current page, and read tabs have no
    /// engine history at all. Carried across in-place rebuilds by [`App::place_tab`].
    pub(crate) nav: TabNav,
}

/// What kind of page a [`NavEntry`] is, so back/forward recreates the same view.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavKind {
    Web,
    Nojs,
    Research,
    Read,
}

/// One re-openable location in a tab's [`history`](TabNav): the URL plus the tab
/// kind needed to recreate it (`:open` / no-js / research / read), and whether the
/// page was private (so an `H`/`L` replay reopens it InPrivate, not as a normal tab).
#[derive(Clone)]
pub(crate) struct NavEntry {
    pub(crate) provider: String,
    pub(crate) url: String,
    pub(crate) kind: NavKind,
    pub(crate) private: bool,
    /// A read page's document and where it was scrolled, so `H`/`L` bring it back
    /// at once, at the same spot, instead of downloading it again. `None` for web
    /// pages (their engine keeps its own) and for entries made before it was read.
    pub(crate) read: Option<Arc<ReadSnapshot>>,
}

/// What a back/forward step needs to show a read page again without a fetch.
#[derive(Clone)]
pub(crate) struct ReadSnapshot {
    pub(crate) doc: browser_core::Document,
    pub(crate) scroll: i32,
}

/// A tab slot's back/forward stacks (`H` pops `back`, `L` pops `fwd`).
#[derive(Clone, Default)]
pub(crate) struct TabNav {
    /// Pages behind the current one, oldest first; the top is where `H` goes.
    pub(crate) back: Vec<NavEntry>,
    /// Pages ahead of the current one (after an `H`), so `L` returns forward.
    pub(crate) fwd: Vec<NavEntry>,
    /// Skip recording the next web URL change as a history step — it's the just-
    /// opened page's own landing (and any on-load redirect chain), not a navigation
    /// away from a page worth returning to. Set when a web tab is built; consumed by
    /// the first live-URL refresh.
    pub(crate) settling: bool,
}

/// Cap on each back/forward stack so long browsing can't grow them without bound.
const NAV_CAP: usize = 100;

/// The [`NavEntry`] for `tab`'s current page, or `None` if it isn't a re-openable
/// web/read page (terminals, `:ai`, vim pagers and `browser://` internals don't
/// belong in back/forward history).
pub(crate) fn nav_entry(tab: &Tab) -> Option<NavEntry> {
    if tab.url.is_empty() || tab.url.starts_with("browser://") {
        return None;
    }
    let kind = if tab.native().is_some() {
        tab.read.then_some(NavKind::Read)?
    } else if tab.provider().is_some() {
        if tab.research {
            NavKind::Research
        } else if tab.nojs {
            NavKind::Nojs
        } else {
            NavKind::Web
        }
    } else {
        return None;
    };
    Some(NavEntry {
        provider: tab.provider().unwrap_or("webview2").into(),
        url: tab.url.clone(),
        kind,
        private: tab.private,
        read: tab.native().map(|nr| {
            Arc::new(ReadSnapshot {
                doc: nr.doc.clone(),
                scroll: nr.scroll,
            })
        }),
    })
}

/// Push `entry` onto a back/forward stack, dropping the oldest if it would exceed
/// [`NAV_CAP`].
pub(crate) fn nav_push(stack: &mut Vec<NavEntry>, entry: NavEntry) {
    stack.push(entry);
    if stack.len() > NAV_CAP {
        stack.remove(0);
    }
}

impl Tab {
    pub(crate) fn provider(&self) -> Option<&str> {
        match &self.content {
            TabContent::Web(view, _) => Some(&view.identity().provider),
            TabContent::Unavailable { provider, .. }
            | TabContent::Frozen { provider }
            | TabContent::Unloaded { provider } => Some(provider),
            _ => None,
        }
    }

    pub(crate) fn unavailable(&self) -> Option<&str> {
        match &self.content {
            TabContent::Unavailable { error, .. } => Some(error),
            _ => None,
        }
    }

    /// Creation failure must leave the outgoing view and its state intact.
    pub(crate) fn replace_engine(
        &mut self,
        candidate: Result<(Box<dyn EngineView>, PageState)>,
    ) -> Result<()> {
        let (view, page) = candidate?;
        self.content = TabContent::Web(view, page);
        self.nav.settling = true;
        Ok(())
    }

    /// A blank tab: no engine, no content. Used to fill a freshly `:split` pane —
    /// it paints an empty "open something" prompt and is replaced in place by the
    /// first `:open`/`:te`/`:read`/… run while it's focused.
    pub(crate) fn blank() -> Tab {
        Tab {
            id: crate::layout::TabId::new(),
            content: TabContent::Blank,
            url: BLANK_URL.to_string(),
            nojs: false,
            read: false,
            research: false,
            private: false,
            nav: TabNav::default(),
        }
    }

    /// Whether this is a blank (empty) pane placeholder.
    pub(crate) fn is_blank(&self) -> bool {
        matches!(self.content, TabContent::Blank)
    }

    pub(crate) fn webview(&self) -> Option<&dyn EngineView> {
        match &self.content {
            TabContent::Web(w, _) => Some(w.as_ref()),
            _ => None,
        }
    }

    /// This tab's engine-reported load/favicon state — `None` for native tabs, which
    /// have no engine and so neither a page load to track nor a favicon to show.
    pub(crate) fn page_state(&self) -> Option<&PageState> {
        match &self.content {
            TabContent::Web(_, s) => Some(s),
            _ => None,
        }
    }

    pub(crate) fn native(&self) -> Option<&NativeRead> {
        match &self.content {
            TabContent::Read(nr) => Some(nr),
            _ => None,
        }
    }

    pub(crate) fn native_mut(&mut self) -> Option<&mut NativeRead> {
        match &mut self.content {
            TabContent::Read(nr) => Some(nr),
            _ => None,
        }
    }

    pub(crate) fn vim(&self) -> Option<&vim::TextBuffer> {
        match &self.content {
            TabContent::Pager(b)
            | TabContent::Unavailable { buffer: b, .. }
            | TabContent::Extensions { buffer: b, .. } => Some(b),
            _ => None,
        }
    }

    pub(crate) fn vim_mut(&mut self) -> Option<&mut vim::TextBuffer> {
        match &mut self.content {
            TabContent::Pager(b)
            | TabContent::Unavailable { buffer: b, .. }
            | TabContent::Extensions { buffer: b, .. } => Some(b),
            _ => None,
        }
    }

    pub(crate) fn term(&self) -> Option<&TermSession> {
        match &self.content {
            TabContent::Term(s) => Some(s),
            _ => None,
        }
    }

    pub(crate) fn ai(&self) -> Option<&crate::ai::AiState> {
        match &self.content {
            TabContent::Ai(a) => Some(a),
            _ => None,
        }
    }

    pub(crate) fn ai_mut(&mut self) -> Option<&mut crate::ai::AiState> {
        match &mut self.content {
            TabContent::Ai(a) => Some(a),
            _ => None,
        }
    }

    pub(crate) fn term_mut(&mut self) -> Option<&mut TermSession> {
        match &mut self.content {
            TabContent::Term(s) => Some(s),
            _ => None,
        }
    }

    /// Detach the terminal session (for shutdown), leaving a blank tab behind.
    pub(crate) fn take_term(&mut self) -> Option<TermSession> {
        if !matches!(self.content, TabContent::Term(_)) {
            return None;
        }
        match std::mem::replace(&mut self.content, TabContent::Blank) {
            TabContent::Term(s) => Some(s),
            _ => unreachable!(),
        }
    }
}

/// Sentinel URL for a blank pane (see [`Tab::blank`]).
pub(crate) const BLANK_URL: &str = "browser://blank";

/// State for an engine-free read tab: the extracted document, the vertical scroll
/// offset, and a cache of the laid-out lines (recomputed when the width/zoom
/// changes or the document is replaced by following a link).
pub(crate) struct NativeRead {
    pub(crate) doc: browser_core::Document,
    /// Top-of-viewport scroll offset in pixels (>= 0).
    pub(crate) scroll: i32,
    pub(crate) layout: read_view::Layout,
    /// Content width / font px the cached layout was built at; `dirty` forces a
    /// rebuild after the document is swapped (the width/px may be unchanged).
    pub(crate) layout_w: i32,
    pub(crate) layout_px: f32,
    pub(crate) dirty: bool,
    /// Vim caret/visual-selection state, when caret mode is active (`v`/`V`). Its
    /// `lines` mirror `layout.text_lines()` so a row maps 1:1 to a visual line;
    /// `None` means plain scroll mode.
    pub(crate) caret: Option<vim::TextBuffer>,
    /// Text to scroll to once the page is laid out (`:help <topic>`): the first visual
    /// line containing it goes to the top. Taken when used.
    pub(crate) jump: Option<String>,
    /// An in-page target (a URL `#fragment`, decoded) to scroll to once the page is
    /// laid out. Taken when used.
    pub(crate) anchor: Option<String>,
}

/// The decoded `#fragment` of `url`, if it has a non-empty one.
pub(crate) fn url_fragment(url: &str) -> Option<String> {
    let (_, fragment) = url.split_once('#')?;
    (!fragment.is_empty()).then(|| crate::pty_term::percent_decode(fragment))
}

/// `url` without its `#fragment`.
pub(crate) fn without_fragment(url: &str) -> &str {
    url.split_once('#').map_or(url, |(base, _)| base)
}

/// Strip a leading `-t` / `--tab` flag from a command argument, returning
/// `(open_in_new_tab, remaining_target)`. Only matches the flag as a whole token, so
/// a target like `-test` or a URL is left untouched.
pub(crate) fn parse_tab_flag(rest: &str) -> (bool, &str) {
    for flag in ["-t", "--tab"] {
        if let Some(r) = rest.strip_prefix(flag) {
            if r.is_empty() || r.starts_with(char::is_whitespace) {
                return (true, r.trim_start());
            }
        }
    }
    (false, rest)
}

/// Strip the leading `:open`-family flags from a command argument, returning
/// `(open_in_new_tab, private, remaining_target)`. Short flags combine vim-style
/// (`-tn` ≡ `-t -n` ≡ `-nt`); the long spellings `--tab` / `--private` work too.
/// Only whole LEADING tokens are consumed, so a target like `-test` or a search
/// query containing `-t` is left untouched.
pub(crate) fn parse_open_flags(rest: &str) -> (bool, bool, &str) {
    let (mut new_tab, mut private) = (false, false);
    let mut rest = rest;
    loop {
        rest = rest.trim_start();
        let token = rest.split_whitespace().next().unwrap_or("");
        let short = match token {
            "--tab" => "t",
            "--private" => "n",
            _ => match token.strip_prefix('-') {
                Some(f) if !f.is_empty() && f.chars().all(|c| matches!(c, 't' | 'n')) => f,
                _ => break,
            },
        };
        new_tab |= short.contains('t');
        private |= short.contains('n');
        rest = rest[token.len()..].trim_start();
    }
    (new_tab, private, rest)
}

/// Build an engine-free native tab rendering `doc` (read mode when `read`). The
/// layout is left empty/dirty so it's laid out on the next draw at the live width.
/// Fetch `url` and extract it for a read tab (blocking: run it on a worker thread).
fn fetch_read(url: &str) -> Result<browser_core::Document, String> {
    let mut doc =
        browser_backend_text::fetch_document_blocking(url).map_err(|e| format!("{e:#}"))?;
    // The request drops the `#fragment`; keep it on the page's address so the view
    // can scroll to it.
    if let Some((_, fragment)) = url.split_once('#') {
        if !doc.url.contains('#') {
            doc.url = format!("{}#{fragment}", doc.url);
        }
    }
    Ok(doc)
}

pub(crate) fn native_read_tab(doc: browser_core::Document, url: String, read: bool) -> Tab {
    Tab {
        id: crate::layout::TabId::new(),
        url,
        nojs: false,
        read,
        research: false,
        private: false,
        nav: TabNav::default(),
        content: TabContent::Read(NativeRead {
            doc,
            scroll: 0,
            layout: read_view::Layout {
                line_h: 1,
                ..Default::default()
            },
            layout_w: -1,
            layout_px: 0.0,
            dirty: true,
            caret: None,
            jump: None,
            anchor: None,
        }),
    }
}

impl App {
    /// Open a page from a target (URL or query). `new_tab` opens it as a new tab;
    /// otherwise it replaces the active tab in place (`:open` default, `o`). With no
    /// active tab the two are equivalent (a fresh tab is created). See
    /// [`open_tab_private`](Self::open_tab_private) for the private (`-n`) variant.
    pub(crate) fn open_tab(&mut self, target: &str, disable_js: bool, new_tab: bool) {
        self.open_tab_private(target, disable_js, new_tab, false);
    }

    /// [`open_tab`](Self::open_tab) with control over privacy: `private` runs the
    /// webview InPrivate and keeps the URL out of visited history, the closed-tab
    /// stack and the saved session (see [`Tab::private`](Tab)).
    pub(crate) fn open_tab_private(
        &mut self,
        target: &str,
        disable_js: bool,
        new_tab: bool,
        private: bool,
    ) {
        let provider = self.provider_for_open(new_tab);
        self.open_web_provider(target, disable_js, false, new_tab, private, &provider);
    }

    pub(crate) fn open_research(&mut self, target: &str, new_tab: bool, private: bool) {
        let provider = self.provider_for_open(new_tab);
        self.open_web_provider(target, false, true, new_tab, private, &provider);
    }

    /// Insert `tab`, either as a NEW tab at the end (`new_tab`, or when nothing is
    /// active) or REPLACING the active tab in place (`:open`/`o` default). The tab it
    /// evicts is recorded on the closed-tab stack (so `U` can bring it back) and its
    /// terminal, if any, is shut down deterministically first.
    ///
    /// Under a split, new content fills the focused pane only when that pane is a
    /// fresh BLANK one (that's how `:split` then `:te`/`:read`/`:res` fills it). A pane
    /// already showing something is never clobbered: the new tab opens as its own
    /// tab-strip entry and the split stays intact behind it — the ":res opened over
    /// my webview pane" bug. An EXPLICIT new-tab request (`:open -t`, `:tabopen`, an
    /// `F` hint, a popup) always escapes the split — see
    /// [`place_tab_escaping_split`](Self::place_tab_escaping_split).
    pub(crate) fn place_tab(&mut self, tab: Tab, new_tab: bool) {
        let fills_blank = self.is_split()
            && self
                .active
                .and_then(|i| self.tabs.get(i))
                .is_some_and(Tab::is_blank);
        let replace = (!new_tab || fills_blank) && self.active.is_some();
        self.place_tab_replacing(tab, replace);
    }

    /// [`place_tab`](Self::place_tab) for explicit new-tab requests: under a split,
    /// `new_tab` opens the page as its OWN tab-strip entry (the split entry stays
    /// intact behind it) rather than clobbering the focused pane — the ":open -t put
    /// the tab into my split" bug. Without a split (or without `new_tab`) it behaves
    /// exactly like `place_tab`.
    pub(crate) fn place_tab_escaping_split(&mut self, tab: Tab, new_tab: bool) {
        let replace = !new_tab && self.active.is_some();
        self.place_tab_replacing(tab, replace);
    }

    fn place_tab_replacing(&mut self, tab: Tab, replace: bool) {
        match self.active {
            Some(i) if replace && i < self.tabs.len() => {
                self.record_closed(i);
                // Carry this slot's back/forward stacks across the rebuild. Unless
                // this replacement IS a back/forward replay (`nav_replaying`), the
                // page we're leaving becomes the new top of the back stack so `H`
                // returns to it, and any forward history is truncated.
                let mut back = std::mem::take(&mut self.tabs[i].nav.back);
                let mut fwd = std::mem::take(&mut self.tabs[i].nav.fwd);
                if !self.nav_replaying {
                    if let Some(entry) = nav_entry(&self.tabs[i]) {
                        nav_push(&mut back, entry);
                        fwd.clear();
                    }
                }
                if let Some(session) = self.tabs[i].take_term() {
                    session.shutdown();
                }
                // A muted tab stays muted when it opens another page.
                let was_muted = self.tabs[i].page_state().is_some_and(|p| p.muted());
                let mut tab = tab;
                tab.nav.back = back;
                tab.nav.fwd = fwd;
                // Same pane, new content: it keeps the slot's identity.
                tab.id = self.tabs[i].id;
                self.tabs[i] = tab;
                self.active = Some(i);
                if was_muted {
                    self.set_tab_muted(i, true);
                }
            }
            _ => {
                let before = self.layout_now();
                self.tabs.push(tab);
                let idx = self.tabs.len() - 1;
                // A brand-new content tab becomes its own tab-strip entry. The `:ai`
                // singleton is windowless (it overlays the band), so it never gets one.
                let content = self.tabs[idx].ai().is_none();
                if content {
                    self.entries.push(PaneNode::Leaf(idx));
                }
                self.active = Some(idx);
                // Opening a tab is a change `u` takes back (unless this is undo, redo
                // or a restore bringing an old one back).
                if content && !self.layout_history.paused {
                    let id = self.tabs[idx].id;
                    self.record_layout(
                        crate::layout::ChangeKind::Open,
                        before,
                        vec![id],
                        Vec::new(),
                    );
                }
            }
        }
        self.find_reset();
        self.refresh_visibility();
        self.window.request_redraw();
    }

    /// Push a brand-new standalone content tab as its own tab-strip entry and return
    /// its index (does NOT change focus). For raw pushes that bypass `place_tab`.
    pub(crate) fn push_tab_entry(&mut self, tab: Tab) -> usize {
        self.tabs.push(tab);
        let idx = self.tabs.len() - 1;
        self.entries.push(PaneNode::Leaf(idx));
        idx
    }

    /// Record tab `i` on the closed-tab stack so `u` / Ctrl+Shift+T can reopen it.
    /// Mirrors the session's restorable-tab rules: live `browser://…` pages and the
    /// error/res vim pagers are session-specific and skipped — and so are private
    /// tabs, which must leave no reopenable trace once closed.
    pub(crate) fn record_closed(&mut self, i: usize) {
        let Some(closed) = self.closed_tab(i) else {
            return;
        };
        self.closed_tabs.push(closed);
        if self.closed_tabs.len() > CLOSED_CAP {
            self.closed_tabs.remove(0);
        }
    }

    /// How tab `i` is reopened (`u`, layout undo); `None` for tabs that can't be.
    pub(crate) fn saved_tab(&self, i: usize) -> Option<session::SavedTab> {
        let t = self.tabs.get(i)?;
        if t.url.starts_with("browser://")
            || (t.vim().is_some() && t.unavailable().is_none())
            || t.private
        {
            return None;
        }
        let kind = if t.term().is_some() {
            "term"
        } else if t.read || t.native().is_some() {
            "read"
        } else if t.research {
            "research"
        } else if t.nojs {
            "nojs"
        } else {
            "open"
        };
        // A closed terminal keeps its last known cwd so `u` reopens it there.
        let cwd = t.term().and_then(|s| s.cwd()).unwrap_or_default();
        Some(session::SavedTab {
            provider: t.provider().unwrap_or("webview2").into(),
            kind: kind.to_string(),
            url: t.url.clone(),
            cwd,
        })
    }

    /// Reopen the most recently closed tab (`u` / Ctrl+Shift+T) where it was: the same
    /// place in the tab strip, or back in its split (see [`crate::layout`]). Read tabs
    /// are re-fetched and terminals reopened fresh, matching session restore.
    pub(crate) fn reopen_closed(&mut self) {
        let Some(c) = self.closed_tabs.pop() else {
            self.set_status("no closed tab to reopen");
            return;
        };
        let prev = self.active;
        // Under its old id, so a later `u` of the same close finds it already back.
        let id = if self.tabs.iter().any(|t| t.id == c.id) {
            crate::layout::TabId::new()
        } else {
            c.id
        };
        // Bringing a closed tab back isn't "opening" one for undo.
        let paused = std::mem::replace(&mut self.layout_history.paused, true);
        if self.reopen_saved(&c.saved, id) {
            self.put_back_closed(&c, id);
        } else {
            self.active = prev;
            self.refresh_visibility();
        }
        self.layout_history.paused = paused;
    }

    pub(crate) fn build_provider_view(
        &self,
        provider: &str,
        source: Source,
        disable_js: bool,
        extra_init: &str,
        private: bool,
    ) -> Result<(Box<dyn EngineView>, PageState)> {
        // Trident is off until switched on (`:engine install trident`).
        if crate::engines::resolve(provider, self.default_engine()).map(|p| p.id) == Ok("trident")
            && !self.config.setting("engines.trident")
        {
            anyhow::bail!("Trident is off: :engine install trident turns it on");
        }
        crate::engines::build(
            provider,
            &self.window,
            crate::engines::WebView2Options {
                source,
                disable_js,
                extra_init,
                storage: if private {
                    browser_engine::StorageMode::Private
                } else {
                    browser_engine::StorageMode::Persistent
                },
                bounds: self.content_rect(),
                adblock: self.adblock.on(),
                mute: self.mute,
                no_css: self.no_css,
                no_video: self.no_video,
                no_scrollbar: self.no_scrollbar,
                proxy: self.proxy.clone(),
                adblock_on: self.adblock.shared_flag(),
                blocker: self.blocker.clone(),
            },
        )
    }

    /// Pin the WebView2 **browser process** open with a hidden, blank webview, so a
    /// wholesale teardown-and-rebuild of the tabs doesn't cold-start the engine.
    ///
    /// Dropping the last webview shuts the engine down (that's the on-demand design —
    /// idle costs no engine). Normally the next `:open` is far enough away that this is
    /// free, but a **profile switch** drops every tab and immediately rebuilds them, and
    /// a fresh browser process starts with an empty everything: **session cookies and
    /// freshly-rotated auth tokens are gone** (Google rotates its `__Secure-*` cookies
    /// every few minutes, so a restart mid-rotation logs you out), service workers and
    /// in-memory caches are cold, and every page is re-fetched — the "I came back to my
    /// profile logged out, and it took six seconds" bug.
    ///
    /// Holding one webview across the swap keeps the process (and its whole profile
    /// state) live, and the rebuilt tabs attach to it instead of booting a new one.
    /// Environment options MUST match every other webview (see `BROWSER_ARGS` in `engines/webview2`) or
    /// WebView2 refuses to create it with 0x8007139F.
    pub(crate) fn hold_engine(&mut self) {
        if self.engine_keepalive.is_some() {
            return;
        }
        match crate::engines::keep_webview2_alive(&self.window) {
            Ok(view) => self.engine_keepalive = Some(view),
            // Not fatal: without it the switch just cold-starts the engine as before.
            Err(e) => self.set_error(format!("keeping the engine alive: {e}")),
        }
    }

    /// Drop the [`hold_engine`](Self::hold_engine) webview. Call it only once the tabs
    /// that should keep the engine alive exist — if none do, the engine shuts down here,
    /// which is the intended idle state.
    pub(crate) fn release_engine(&mut self) {
        self.engine_keepalive = None;
    }

    /// Kick off a background readability extraction into the Document model; the
    /// result arrives as a ReadReady/ReadFailed user event so the UI stays
    /// responsive. `replace` swaps the active read tab's doc in place (link-follow
    /// / reload) rather than opening a new tab. `record` adds a back-stack step for
    /// the page being left (false for reloads and `H`/`L` history replays).
    pub(crate) fn start_read(&mut self, target: &str, replace: bool, record: bool) {
        // Built-in pages have no network source; reloading or going back to one
        // rebuilds it.
        if target == crate::news::NEWS_URL {
            self.show_read_document(crate::news::document(), replace, record);
            return;
        }
        let proxy = self.proxy.clone();
        // A plain query (no `!bang`, not a URL) is run through the SEARCH backend,
        // which returns a clean, followable results document — readability can't parse
        // a live search-results page (it errors "failed to grab the article"). A bang
        // or a real address is fetched + run through readability as before.
        let bang = self.expand_bang(target);
        if bang.is_none() && browser_core::looks_like_query(target) {
            let query = target.to_string();
            self.set_status(format!("searching {query} …"));
            std::thread::spawn(move || {
                let event = match browser_backend_search::search_blocking(&query) {
                    Ok(doc) => UserEvent::ReadReady {
                        doc: Box::new(doc),
                        replace,
                        record,
                    },
                    Err(e) => UserEvent::ReadFailed(format!("{e:#}")),
                };
                let _ = proxy.send_event(event);
            });
        } else {
            let url = bang
                .or_else(|| browser_core::normalize_url(target))
                .unwrap_or_else(|| target.to_string());
            self.set_status(format!("reading {url} …"));
            std::thread::spawn(move || {
                let event = match fetch_read(&url) {
                    Ok(doc) => UserEvent::ReadReady {
                        doc: Box::new(doc),
                        replace,
                        record,
                    },
                    Err(e) => UserEvent::ReadFailed(e),
                };
                let _ = proxy.send_event(event);
            });
        }
        self.window.request_redraw();
    }

    /// Bring a closed read tab back as tab `id`, in an entry of its own: at once, with
    /// a placeholder page, so it can be put back where it was before its page arrives
    /// ([`UserEvent::ReadReopened`] fills it in).
    pub(crate) fn reopen_read(&mut self, url: &str, id: crate::layout::TabId) {
        let mut doc = crate::markdown::to_document(&format!("reading {url} …"), url);
        doc.title = url.to_string();
        let mut tab = native_read_tab(doc, url.to_string(), true);
        tab.id = id;
        self.place_tab_escaping_split(tab, true);
        let proxy = self.proxy.clone();
        let url = url.to_string();
        std::thread::spawn(move || {
            let doc = fetch_read(&url).map(Box::new);
            let _ = proxy.send_event(UserEvent::ReadReopened { id, url, doc });
        });
    }

    /// A reopened read tab's page arrived (or couldn't be read): show it in tab `id`,
    /// wherever that is now. Nothing to do if the tab was closed meanwhile.
    pub(crate) fn fill_reopened_read(
        &mut self,
        id: crate::layout::TabId,
        url: &str,
        doc: Result<browser_core::Document, String>,
    ) {
        let doc = doc.unwrap_or_else(|e| {
            self.set_error(format!("read failed: {e}"));
            crate::markdown::to_document(&format!("couldn't read {url}: {e}"), url)
        });
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        tab.url = doc.url.clone();
        if let Some(nr) = tab.native_mut() {
            nr.anchor = url_fragment(&doc.url);
            nr.doc = doc;
            nr.scroll = 0;
            nr.dirty = true;
            nr.caret = None;
        }
        self.window.request_redraw();
    }

    /// `:read` with no address: read the page in this tab, or on a read tab go back
    /// to the full page. A web page is read from what's loaded in the tab (after its
    /// scripts ran, signed in) by asking it for its live HTML; a no-JS tab, which
    /// can't answer, has its address fetched instead.
    pub(crate) fn read_toggle(&mut self) {
        let Some(i) = self.active else {
            self.set_status("usage: :read [-t] <url>");
            return;
        };
        let tab = &self.tabs[i];
        let url = tab.url.clone();
        if !url.starts_with("http") {
            self.set_status("usage: :read [-t] <url> (or :read on a web page to read it)");
            return;
        }
        if tab.native().is_some() {
            // Back to the full page; `H` returns to the read view.
            if tab.read {
                self.open_tab(&url, false, false);
            }
            return;
        }
        match tab.webview().filter(|_| !tab.nojs) {
            Some(view) => {
                self.read_request = Some(view.identity().id);
                let _ = view.evaluate_script(
                    "window.__post&&window.__post('read-html:'+document.documentElement.outerHTML)",
                );
                self.set_status("reading this page …");
            }
            None => self.start_read(&url, true, true),
        }
    }

    /// Extract a page's live HTML (from [`read_toggle`](Self::read_toggle)) on a
    /// worker thread and show it in place of the web tab, as a back/forward step.
    pub(crate) fn read_live_page(&mut self, url: String, html: String) {
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let event = match browser_backend_text::extract(&url, &html) {
                Ok(doc) => UserEvent::ReadReady {
                    doc: Box::new(doc),
                    replace: true,
                    record: true,
                },
                Err(e) => UserEvent::ReadFailed(format!("{e:#}")),
            };
            let _ = proxy.send_event(event);
        });
    }

    /// Render an extracted Document in an engine-free read tab (no WebView2).
    /// `replace` means "open in the current tab": if the active tab is ALREADY a read
    /// tab its document is swapped in place (link-follow/reload, keeping the tab); if
    /// it's some other tab type, that tab is replaced with a fresh read tab. Without
    /// `replace` (`:read -t`), a new read tab is opened. `record` adds a back-stack
    /// step for the page being left (false for reloads and `H`/`L` history replays).
    pub(crate) fn show_read_document(
        &mut self,
        doc: browser_core::Document,
        replace: bool,
        record: bool,
    ) {
        let url = doc.url.clone();
        // A `#fragment` link scrolls the new page to that spot once it's laid out.
        let anchor = url_fragment(&url);
        if replace {
            if let Some(i) = self.active {
                // Fast path: active is already a read tab → swap its doc, keep the tab.
                if self.tabs.get(i).is_some_and(|t| t.native().is_some()) {
                    // The page we're leaving becomes the new top of the back stack.
                    if record {
                        if let Some(entry) = nav_entry(&self.tabs[i]) {
                            nav_push(&mut self.tabs[i].nav.back, entry);
                            self.tabs[i].nav.fwd.clear();
                        }
                    }
                    let nr = self.tabs[i].native_mut().unwrap();
                    nr.doc = doc;
                    nr.scroll = 0;
                    nr.dirty = true;
                    nr.caret = None; // the text changed; drop any caret/selection
                    nr.anchor = anchor;
                    self.tabs[i].url = url;
                    self.clear_status();
                    self.window.request_redraw();
                    return;
                }
                // Active is a web/terminal tab → replace it in place with a read tab.
                // `place_tab` records the page being left, gated by `nav_replaying`.
                let mut tab = native_read_tab(doc, url, true);
                if let Some(nr) = tab.native_mut() {
                    nr.anchor = anchor;
                }
                let prev = self.nav_replaying;
                self.nav_replaying = !record;
                self.place_tab(tab, false);
                self.nav_replaying = prev;
                self.window.set_focus();
                self.clear_status();
                return;
            }
        }
        self.push_native_tab(doc, url, true);
        if let Some(nr) = self.active.and_then(|i| self.tabs[i].native_mut()) {
            nr.anchor = anchor;
        }
    }

    /// Follow a `#fragment` link that points into the read page already shown: scroll
    /// there without fetching it again, as a back/forward step (`H` returns). False
    /// when `url` is another page (or has no fragment), for the caller to load it.
    pub(crate) fn jump_in_read(&mut self, url: &str) -> bool {
        let Some(i) = self.active else { return false };
        let Some(fragment) = url_fragment(url) else {
            return false;
        };
        let tab = &self.tabs[i];
        if tab.native().is_none() || without_fragment(&tab.url) != without_fragment(url) {
            return false;
        }
        if let Some(entry) = nav_entry(tab) {
            let tab = &mut self.tabs[i];
            nav_push(&mut tab.nav.back, entry);
            tab.nav.fwd.clear();
        }
        let tab = &mut self.tabs[i];
        tab.url = url.to_string();
        if let Some(nr) = tab.native_mut() {
            if nr.doc.anchor_block(&fragment).is_none() {
                self.set_status(format!("no #{fragment} on this page"));
                return true;
            }
            nr.anchor = Some(fragment);
            // The anchor is applied by the next layout pass.
            nr.dirty = true;
        }
        self.window.request_redraw();
        true
    }

    /// Open a new engine-free native tab rendering `doc` (no WebView2 process). Used
    /// by read mode (`read = true`, tinted green + `f` hint) and the `:error(s)`
    /// pages (`read = false`). Activates and focuses the new tab.
    pub(crate) fn push_native_tab(&mut self, doc: browser_core::Document, url: String, read: bool) {
        // place_tab is split-aware: a new tab, or a split's focused pane if it's blank.
        self.place_tab(native_read_tab(doc, url, read), true);
        self.window.set_focus();
        self.clear_status();
    }

    pub(crate) fn close_active(&mut self) {
        // `x` in a glance closes the glance, back to the page behind it.
        if self.active_is_glance() {
            self.close_glance();
            return;
        }
        // The AI tab is a persistent background singleton: `x` HIDES it (switches to a
        // content tab, keeping the conversation alive) rather than destroying it.
        if self.active_is_ai() {
            self.hide_ai_tab();
            return;
        }
        let Some(i) = self.active else {
            self.set_status("no tab to close");
            return;
        };
        let before = self.layout_now();
        let mut closed: Vec<_> = self
            .reopen_info(i)
            .map(|how| (self.tabs[i].id, how))
            .into_iter()
            .collect();
        // Remember it so `u` / Ctrl+Shift+T can reopen it (internal pages are skipped
        // by record_closed). Shut a terminal down deterministically (kill shell, close
        // PTY, join reader) before dropping the tab; dropping the WebView frees the renderer.
        self.record_closed(i);
        if let Some(session) = self.tabs[i].take_term() {
            session.shutdown();
        }
        // Drop the tab and fix the pane tree (prune its leaf, collapse to single-pane
        // when one remains); focus the surviving pane.
        self.active = self.drop_tab(i);
        // The last pane of a split left empty is just the welcome screen again (the
        // welcome screen splits into empty panes — see `split_pane`). Part of the same
        // close, so `U` brings the whole split back.
        if let Some(a) = self.active {
            let content_tabs = self.tabs.iter().filter(|t| t.ai().is_none()).count();
            if content_tabs == 1 && self.tabs[a].is_blank() {
                closed.extend(self.reopen_info(a).map(|how| (self.tabs[a].id, how)));
                self.active = self.drop_tab(a);
            }
        }
        // Closing a tab must never surface the background AI singleton: if the survivor
        // we'd land on is the AI tab, step away to a real tab (or the welcome screen).
        if self
            .active
            .and_then(|a| self.tabs.get(a))
            .is_some_and(|t| t.ai().is_some())
        {
            self.focus_away_from_ai();
        }
        self.find_reset();
        self.mode = ModeKind::Normal;
        self.refresh_visibility();
        self.window.set_focus();
        self.record_layout(crate::layout::ChangeKind::Close, before, Vec::new(), closed);
    }

    /// Hide the AI tab (the `x` action on it): step focus away so the chat stays alive
    /// in the background, never destroying it. Returns to the tab we came from when the
    /// AI tab was summoned, or — if the AI tab is the only one left — to the welcome
    /// screen (`active = None`), exactly as if no tab were open.
    fn hide_ai_tab(&mut self) {
        self.focus_away_from_ai();
        self.mode = ModeKind::Normal;
        self.find_reset();
        self.window.set_focus();
        self.window.request_redraw();
    }

    /// Point `active` at a visible (non-AI) tab without destroying the AI singleton:
    /// prefer the tab active before the AI tab was summoned, else the first visible
    /// tab, else the welcome screen (`None`) when only the background AI tab remains.
    fn focus_away_from_ai(&mut self) {
        let prev = self
            .ai_prev_active
            .filter(|&i| self.tabs.get(i).is_some_and(|t| t.ai().is_none()));
        self.ai_prev_active = None;
        // Fall back to the first tab-strip entry's first pane if we've no remembered
        // spot; the welcome screen (`None`) if only the hidden AI tab remains.
        match prev.or_else(|| self.entries.first().map(|tree| tree.first_leaf())) {
            Some(idx) => self.show_tab(idx),
            None => {
                self.active = None;
                self.refresh_visibility();
            }
        }
    }

    /// Remove tab `i` from `tabs` and repair every tab-strip entry: prune its leaf,
    /// shift higher leaf indices down, and drop any entry left empty. Returns the tab
    /// index that should take focus afterwards — the most recently focused pane left in
    /// the active entry (or in the entry that slid into its place, if that entry was
    /// emptied) — or `None` when no tabs remain.
    pub(crate) fn drop_tab(&mut self, i: usize) -> Option<usize> {
        // Which entry held the tab being removed (it's the only one that can empty,
        // since every tab is a leaf of exactly one entry).
        let aw = self.active_entry();
        self.tabs.remove(i);
        self.pane_focus.remove(i);
        let mut kept = Vec::with_capacity(self.entries.len());
        for tree in std::mem::take(&mut self.entries) {
            if let Some(mut t) = tree.prune(i) {
                t.shift_after_remove(i);
                kept.push(t);
            }
        }
        self.entries = kept;
        // Other windows' strips index the same tabs: repair them too, and close a
        // detached window that just lost its last tab.
        for f in &mut self.frames {
            if let Some(strip) = f.strip.as_mut() {
                crate::frame::strip_drop_tab(strip, i);
            }
        }
        if self.frames.len() > 1 {
            self.close_empty_frames();
        }
        if self.tabs.is_empty() {
            return None;
        }
        // The focused detached window's last tab: back to the window it came from,
        // where focus lands on that window's own active tab.
        if self.entries.is_empty() && self.close_empty_focused_frame() {
            return self.active;
        }
        if self.entries.is_empty() {
            return None;
        }
        // Land on the active entry (still at index `aw` if it survived; otherwise the
        // entry that slid into that slot), clamped into range.
        let w = aw.unwrap_or(0).min(self.entries.len() - 1);
        Some(self.pane_focus.target(&self.entries[w]))
    }

    /// [`drop_tab`](Self::drop_tab) for a tab that closes on its own (its shell exited,
    /// its pop-up finished): only disturb focus if `i` had it. Then focus moves to
    /// the tab taking its place and the mode returns to Normal; otherwise the focused
    /// tab stays focused, its index adjusted for the removal. Returns whether `i` had
    /// focus.
    pub(crate) fn drop_tab_keeping_focus(&mut self, i: usize) -> bool {
        let was_active = self.active == Some(i);
        let focus_after = self.drop_tab(i);
        self.active = if was_active {
            focus_after
        } else {
            self.active.map(|a| if a > i { a - 1 } else { a })
        };
        if was_active {
            self.mode = ModeKind::Normal;
        }
        was_active
    }

    /// The tab-strip entries (one per entry), each as `(rep, panes)`: the
    /// tab to LABEL the entry by — the focused pane for the active entry, else the
    /// entry's top-left pane — and how many panes it tiles (>1 = a split). The `:ai`
    /// singleton has no entry, so it's naturally excluded. Order matches `entries`.
    pub(crate) fn entry_strip(&self) -> Vec<(usize, usize)> {
        let aw = self.active_entry();
        self.entries
            .iter()
            .enumerate()
            .map(|(wi, tree)| {
                let mut leaves = Vec::new();
                tree.leaves(&mut leaves);
                let rep = if Some(wi) == aw {
                    self.active
                        .filter(|a| leaves.contains(a))
                        .unwrap_or_else(|| tree.first_leaf())
                } else {
                    tree.first_leaf()
                };
                (rep, leaves.len())
            })
            .collect()
    }

    pub(crate) fn switch_tab(&mut self, delta: i32) {
        let n = self.entries.len() as i32;
        if n == 0 {
            return;
        }
        // Step between tab-strip entries; if the AI overlay is up (no active entry),
        // start from the first so n/p steps onto real content.
        let cur = self.active_entry().unwrap_or(0) as i32;
        let next = (cur + delta).rem_euclid(n) as usize;
        let target = self.pane_focus.target(&self.entries[next]);
        self.show_tab(target);
    }

    /// Jump directly to a zero-based tab-strip entry (bound to keys 1..9) — the AI
    /// singleton has no entry, so the digits match the visible strip.
    pub(crate) fn jump_to(&mut self, index: usize) {
        if let Some(tree) = self.entries.get(index) {
            let target = self.pane_focus.target(tree);
            self.show_tab(target);
        }
    }

    /// Show tab `target` as the active one. Its entry (the one holding it) becomes the
    /// active entry, so the whole strip switches to that entry's pane layout. A
    /// windowless target (the `:ai` singleton) simply overlays the band.
    pub(crate) fn show_tab(&mut self, target: usize) {
        self.active = Some(target);
        // Switching onto a terminal while in Normal mode = copy/vi mode; make sure
        // the engine agrees so the cursor isn't frozen (no-op outside Normal).
        self.ensure_term_vi();
        self.find_reset();
        // The previous tab's hovered-link readout doesn't belong to the new tab.
        self.hover_link = None;
        self.refresh_visibility();
        self.window.set_focus();
    }

    /// Map an x pixel on the tab bar to a zero-based tab-strip entry position (what
    /// [`jump_to`](App::jump_to) takes), for click-to-switch. Uses the same
    /// [`tab_cells`](crate::chrome::tab_cells) layout `draw_tab_bar` paints, so the
    /// click zones always agree with the pixels.
    pub(crate) fn tab_at_pixel(&self, px: f64) -> Option<usize> {
        let labels = self.tab_labels();
        let limit = self.tab_strip_w() as usize;
        let px = px.max(0.0) as usize;
        for (pos, cell) in crate::chrome::tab_cells(&self.painter, limit, &labels)
            .iter()
            .enumerate()
        {
            if px >= cell.x && px < cell.x + cell.w {
                return Some(pos);
            }
        }
        None
    }

    /// The hovered tab's button under window pixel `(x, y)`, with the entry it's on.
    /// Laid out by the same [`tab_cells`](crate::chrome::tab_cells) /
    /// [`side_rows`](crate::chrome::side_rows) that paint them, so clicks match.
    pub(crate) fn tab_button_at(&self, x: f64, y: f64) -> Option<(usize, TabButton)> {
        let pos = self.frames[self.focused].tab_hover?;
        let (x, y) = (x.max(0.0) as usize, y.max(0.0) as usize);
        let p = &self.painter;
        let ic = crate::chrome::icon_px(p);
        let labels = self.tab_labels();
        let (mute_x, close_x) = if self.sidebar_w() > 0 {
            let bottom = self.inner().1.saturating_sub(self.bar_h()) as usize;
            let rows = crate::chrome::side_rows(
                p,
                self.sidebar_w() as usize,
                self.sidebar_rows_top(),
                bottom,
                &labels,
            );
            let row = rows.get(pos)?;
            if y < row.y || y >= row.y + row.h {
                return None;
            }
            (row.mute_x, row.close_x)
        } else {
            if y >= self.tab_bar_h() as usize {
                return None;
            }
            let cells = crate::chrome::tab_cells(p, self.tab_strip_w() as usize, &labels);
            let cell = cells.get(pos)?;
            (cell.mute_x, cell.close_x)
        };
        // Each button's square, widened by its highlight's padding: easier to hit.
        let on = |bx: Option<usize>| bx.is_some_and(|bx| x + 2 >= bx && x < bx + ic + 2);
        if on(close_x) {
            Some((pos, TabButton::Close))
        } else if on(mute_x) {
            Some((pos, TabButton::Mute))
        } else {
            None
        }
    }

    /// The pointer moved to `(x, y)` (or left the window, `None`): track which
    /// tab-strip entry it's over, repainting when that changes.
    pub(crate) fn update_tab_hover(&mut self, at: Option<(f64, f64)>) {
        // `tabs.hover_buttons = false`: tabs never widen or grow buttons.
        let hover_on = self.config.setting("tabs.hover_buttons");
        let over = at.filter(|_| hover_on).and_then(|(x, y)| {
            if self.tabs.is_empty() {
                None
            } else if self.sidebar_w() > 0 {
                (x < self.sidebar_w() as f64)
                    .then(|| self.sidebar_tab_at(y))
                    .flatten()
            } else {
                (y < self.tab_bar_h() as f64)
                    .then(|| self.tab_at_pixel(x))
                    .flatten()
            }
        });
        if over != self.frames[self.focused].tab_hover {
            self.frames[self.focused].tab_hover = over;
            self.window.request_redraw();
        }
    }

    /// Click a hovered tab's button: close the whole tab, or mute/unmute it.
    pub(crate) fn press_tab_button(&mut self, pos: usize, button: TabButton) {
        match button {
            TabButton::Close => self.close_strip_entry(pos),
            TabButton::Mute => self.toggle_tab_mute(Some(pos)),
        }
        // The layout under the pointer changed: re-check what it's over.
        self.update_tab_hover(Some(self.frames[self.focused].cursor_pos));
        self.window.request_redraw();
    }

    /// Close tab-strip entry `pos` and every pane in it, as ONE layout change, so a
    /// single `U` brings the whole tab back. Focus stays where it was, unless it was
    /// in the closed tab: then it moves to the tab that takes its place.
    pub(crate) fn close_strip_entry(&mut self, pos: usize) {
        if pos >= self.entries.len() {
            return;
        }
        if self.active_is_glance() {
            self.close_glance();
        }
        let mut leaves = Vec::new();
        self.entries[pos].leaves(&mut leaves);
        let before = self.layout_now();
        let focused = self.active.filter(|a| !leaves.contains(a));
        let focused_id = focused.and_then(|a| self.tabs.get(a)).map(|t| t.id);
        let had_focus = self.active.is_some() && focused.is_none();
        let closed: Vec<_> = leaves
            .iter()
            .filter_map(|&i| self.reopen_info(i).map(|how| (self.tabs[i].id, how)))
            .collect();
        for &i in &leaves {
            self.record_closed(i);
            if let Some(session) = self.tabs[i].take_term() {
                session.shutdown();
            }
        }
        // Highest index first, so the indices still to drop stay valid. Nothing is
        // focused while dropping, so `drop_tab` doesn't chase a stale index.
        leaves.sort_unstable_by(|a, b| b.cmp(a));
        self.active = None;
        for &i in &leaves {
            self.drop_tab(i);
        }
        self.active = match focused_id {
            Some(id) => self.tabs.iter().position(|t| t.id == id),
            None if self.entries.is_empty() => None,
            None => {
                let w = pos.min(self.entries.len() - 1);
                Some(self.pane_focus.target(&self.entries[w]))
            }
        };
        if had_focus {
            self.find_reset();
            self.mode = ModeKind::Normal;
        }
        self.refresh_visibility();
        if had_focus {
            self.window.set_focus();
        }
        self.record_layout(crate::layout::ChangeKind::Close, before, Vec::new(), closed);
    }

    /// Where the clickable buttons are painted: at the right end of the top tab strip,
    /// or in a row at the top of the sidebar. None while the chrome is hidden or no
    /// tab is open (there's no strip to put them on).
    pub(crate) fn button_cells(&self) -> Vec<crate::chrome::ButtonCell> {
        let labels: Vec<String> = self.buttons().into_iter().map(|b| b.label).collect();
        if labels.is_empty() {
            return Vec::new();
        }
        let p = &self.painter;
        if self.sidebar_w() > 0 {
            let lh = p.line_height();
            return crate::chrome::button_row(p, &labels, 6, lh / 3, crate::chrome::side_row_h(p));
        }
        let h = self.tab_bar_h() as usize;
        if h == 0 {
            return Vec::new();
        }
        let x =
            (self.inner().0 as usize).saturating_sub(crate::chrome::button_row_w(p, &labels) + 6);
        crate::chrome::button_row(p, &labels, x, 0, h)
    }

    /// The width the top strip's tabs may use: the window, less the buttons.
    pub(crate) fn tab_strip_w(&self) -> u32 {
        let w = self.inner().0;
        if self.sidebar_w() > 0 {
            return w;
        }
        match self.button_cells().first() {
            Some(first) => (first.x as u32).saturating_sub(4),
            None => w,
        }
    }

    /// The y where the sidebar's tab rows start: below the button row, if any.
    pub(crate) fn sidebar_rows_top(&self) -> usize {
        let lh = self.painter.line_height();
        if self.buttons().is_empty() {
            lh / 3
        } else {
            lh / 3 + crate::chrome::side_row_h(&self.painter) + lh / 3
        }
    }

    /// The button under window pixel `(x, y)`, if any.
    pub(crate) fn button_at(&self, x: f64, y: f64) -> Option<usize> {
        let (x, y) = (x.max(0.0) as usize, y.max(0.0) as usize);
        self.button_cells()
            .iter()
            .position(|c| x >= c.x && x < c.x + c.w && y >= c.y && y < c.y + c.h)
    }

    /// Click button `i`: run its command, as if typed after `:`.
    pub(crate) fn press_button(&mut self, i: usize) {
        if let Some(button) = self.buttons().get(i) {
            let run = button.run.clone();
            self.run_command(&run);
            self.window.request_redraw();
        }
    }

    /// Map a y pixel in the vertical tab sidebar to a zero-based tab-strip entry
    /// position, laid out by the same [`side_rows`](crate::chrome::side_rows) that
    /// paints it.
    pub(crate) fn sidebar_tab_at(&self, py: f64) -> Option<usize> {
        let labels = self.tab_labels();
        let bottom = self.inner().1.saturating_sub(self.bar_h()) as usize;
        let py = py.max(0.0) as usize;
        crate::chrome::side_rows(
            &self.painter,
            self.sidebar_w() as usize,
            self.sidebar_rows_top(),
            bottom,
            &labels,
        )
        .iter()
        .position(|r| py >= r.y && py < r.y + r.h)
    }

    /// Move the active entry one slot left (-1) or right (+1) in the tab strip.
    /// Reordering the `entries` vec leaves every tab index (and each entry's pane
    /// tree) untouched, so nothing about the layout changes — just the strip order.
    pub(crate) fn move_tab(&mut self, delta: i32) {
        let Some(cur) = self.active_entry() else {
            return;
        };
        let target = cur as i32 + delta;
        if target < 0 || target as usize >= self.entries.len() {
            return;
        }
        let before = self.layout_now();
        self.entries.swap(cur, target as usize);
        self.refresh_visibility();
        self.record_layout(
            crate::layout::ChangeKind::Reorder,
            before,
            Vec::new(),
            Vec::new(),
        );
    }

    /// A press landed on the tab at strip position `pos`, at `at` (x on the top strip,
    /// y in the sidebar): arm a drag, so moving the mouse with the button held slides
    /// that tab along the strip.
    pub(crate) fn start_tab_drag(&mut self, pos: usize, at: f64) {
        self.frames[self.focused].tab_drag = Some(TabDrag {
            pos,
            last: at,
            before: self.layout_now(),
            outside: false,
        });
    }

    /// Whether a dragged tab can be thrown out of the window to detach it.
    fn drag_detach_on(&self) -> bool {
        self.config.setting("windows.drag_detach") && self.config.setting("windows.detach")
    }

    /// The pointer moved to `(x, y)`: if a tab is being dragged and the pointer has
    /// moved INTO another tab in the direction of travel, move the dragged tab there.
    /// The direction check stops a narrow tab dragged over a wide one from swapping
    /// back and forth, since after the swap the pointer is still over the wide tab.
    pub(crate) fn tab_drag_move(&mut self, x: f64, y: f64) {
        let Some(drag) = self.frames[self.focused].tab_drag.as_ref() else {
            return;
        };
        // The release can go missing when the pointer is outside the window: a move
        // with the button already up means the drag is over (no detach then).
        if !left_button_down() {
            if let Some(drag) = self.frames[self.focused].tab_drag.as_mut() {
                drag.outside = false;
            }
            self.end_tab_drag();
            return;
        }
        // Out past the window's edge: say that letting go detaches it.
        let outside = self.drag_detach_on() && dropped_outside((x, y), self.inner());
        if outside != drag.outside {
            if let Some(drag) = self.frames[self.focused].tab_drag.as_mut() {
                drag.outside = outside;
            }
            if outside {
                self.set_status("let go to detach this tab into a window of its own");
            } else {
                self.clear_status();
            }
            self.window.request_redraw();
        }
        if outside {
            return;
        }
        let Some(drag) = self.frames[self.focused].tab_drag.as_ref() else {
            return;
        };
        let (pos, last) = (drag.pos, drag.last);
        let sidebar = self.sidebar_w() > 0;
        let at = if sidebar { y } else { x };
        let over = if sidebar {
            self.sidebar_tab_at(y)
        } else {
            self.tab_at_pixel(x)
        };
        let target = over.and_then(|over| drag_step(pos, over, at - last));
        if let Some(drag) = self.frames[self.focused].tab_drag.as_mut() {
            drag.last = at;
            if let Some(to) = target {
                drag.pos = to;
            }
        }
        if let Some(to) = target {
            if pos < self.entries.len() && to < self.entries.len() {
                let moved = self.entries.remove(pos);
                self.entries.insert(to, moved);
                self.refresh_visibility();
                self.window.request_redraw();
            }
        }
    }

    /// The button was released: end the drag, and record the whole move as ONE layout
    /// change, so a single `u` puts it back. Let go out past the window's edge, the tab
    /// is detached into a window of its own, opening where it was dropped.
    pub(crate) fn end_tab_drag(&mut self) {
        let Some(drag) = self.frames[self.focused].tab_drag.take() else {
            return;
        };
        self.record_layout(
            crate::layout::ChangeKind::Reorder,
            drag.before,
            Vec::new(),
            Vec::new(),
        );
        if drag.outside {
            self.clear_status();
            self.detach_entry_at(drag.pos, cursor_on_screen());
        }
    }

    /// The pointer left the window: a tab drag goes on (it may be thrown out of the
    /// window to detach it), unless that's switched off, when it ends where it is.
    pub(crate) fn tab_drag_left(&mut self) {
        if !self.drag_detach_on() {
            self.end_tab_drag();
        }
    }

    pub(crate) fn refresh_visibility(&mut self) {
        // Every pane focus/layout change comes through here, including clicks,
        // keyboard pane movement, new splits and session restoration.
        if let Some(active) = self.active.filter(|_| self.active_entry().is_some()) {
            self.pane_focus.remember(active);
        }
        // Restored tabs build their page the first time they're on screen.
        self.load_shown_tabs();
        // The engine keepalive has done its job the moment a REAL web tab holds the
        // browser process — during a profile restore that's the first tab to come back,
        // and inside `:scratch` it's the first page you open there. Handing over here
        // (rather than at the end of the switch) means the hidden webview never
        // outlives its purpose, so an engine-free idle stays engine-free.
        if self.engine_keepalive.is_some() && self.tabs.iter().any(|t| t.webview().is_some()) {
            self.release_engine();
        }
        // A web tab is visible iff it occupies a pane; position it at that pane's
        // rect. With no split this is just the active tab filling the band.
        let (panes, _) = self.pane_layout();
        let active = self.active;
        let split = self.is_split();
        let hide_all = hide_every_page(
            self.frozen,
            self.config.setting("tabs.hide_when_minimized"),
            self.window.is_minimized(),
        );
        // Pages in other windows are theirs to place (`detach`): leave them be.
        let elsewhere = self.tabs_in_other_frames();
        for (i, tab) in self.tabs.iter().enumerate() {
            let Some(wv) = tab.webview() else { continue };
            if elsewhere.contains(&i) {
                continue;
            }
            // Frozen: every web tab stays hidden (and suspended) regardless of layout,
            // so switching tabs can't un-hide one. `:unfreeze` clears the flag.
            // Minimized with `tabs.hide_when_minimized`: hidden too, so the engine
            // tells the pages (like Chrome); restoring the window runs this again.
            if hide_all {
                let _ = wv.set_visible(false);
                continue;
            }
            match panes.iter().find(|(t, _)| *t == i) {
                Some((_, r)) => {
                    let mut rect = *r;
                    // Reserve the border ring on EVERY web pane while split (not just
                    // the focused one): the webview HWND covers our surface, so an
                    // accent border can only show in an inset gap — and insetting only
                    // the focused pane made it a hair smaller than the others, so its
                    // content reflowed each time focus moved. Insetting all of them
                    // keeps every pane a constant size; the focused one paints its ring
                    // accent, the rest leave a matching (background) gutter. Native
                    // panes draw their border on top, so they need no inset.
                    if split {
                        let b = FOCUS_BORDER;
                        rect = PaneRect {
                            x: rect.x + b,
                            y: rect.y + b,
                            w: (rect.w - 2 * b).max(1),
                            h: (rect.h - 2 * b).max(1),
                        };
                    }
                    let _ = wv.set_visible(true);
                    let _ = wv.set_bounds(engine_rect(rect));
                }
                None => {
                    let _ = wv.set_visible(false);
                }
            }
        }
        // Cache the focus-backstop facts for the event-loop timer tail. Every layout
        // mutation (open/close/switch/split/move/resize/restore) funnels through here,
        // so the idle path can read two bools instead of walking the pane tree.
        self.active_pane_is_webview = active
            .and_then(|i| self.tabs.get(i))
            .is_some_and(|t| t.webview().is_some());
        self.background_webview_visible = panes.iter().any(|(t, _)| {
            Some(*t) != active && self.tabs.get(*t).is_some_and(|tab| tab.webview().is_some())
        });
        // Start the sleep clock of each tab that just left the screen; wake the ones back.
        self.track_tab_sleep();
        self.window.request_redraw();
    }

    /// Half the visible content height, in px (the Ctrl+D / Ctrl+U scroll step).
    pub(crate) fn half_page(&self) -> i32 {
        let (_, h) = self.inner();
        ((h as i32 - self.bar_h() as i32).max(40)) / 2
    }

    pub(crate) fn scroll(&mut self, dy: i32) {
        // Engine-free read tab: move the native scroll offset, clamped to content.
        let view = self.content_view_h();
        if let Some(nr) = self.active_native_mut() {
            let max = (nr.layout.height - view).max(0);
            nr.scroll = (nr.scroll + dy).clamp(0, max);
            self.window.request_redraw();
            return;
        }
        if let Some(wv) = self.active_webview() {
            let _ = wv.evaluate_script(&format!("window.scrollBy(0,{dy});"));
        }
    }

    /// Scroll the active pane horizontally (`h`/`l`). Web tabs only: the native read
    /// layout wraps to the pane width and terminals have no horizontal overflow, so
    /// there's nothing to pan elsewhere.
    pub(crate) fn scroll_x(&mut self, dx: i32) {
        if let Some(wv) = self.active_webview() {
            let _ = wv.evaluate_script(&format!("window.scrollBy({dx},0);"));
        }
    }

    /// Jump to the top (`gg`) or bottom (`G`) of the active page/document.
    pub(crate) fn scroll_edge(&mut self, bottom: bool) {
        let view = self.content_view_h();
        if let Some(nr) = self.active_native_mut() {
            nr.scroll = if bottom {
                (nr.layout.height - view).max(0)
            } else {
                0
            };
            self.window.request_redraw();
            return;
        }
        if let Some(wv) = self.active_webview() {
            let js = if bottom {
                "window.scrollTo(0,document.body.scrollHeight);"
            } else {
                "window.scrollTo(0,0);"
            };
            let _ = wv.evaluate_script(js);
        }
    }

    /// `H` (back) / `L` (forward): walk the active tab's shell-managed history. The
    /// page being left moves onto the opposite stack, then the target is reopened in
    /// place. Unlike WebView2's own `history.back()`, this spans webview rebuilds
    /// (every `:open`/search makes a fresh engine with no prior history) and covers
    /// read tabs (which have no engine history at all) — so it goes back the full way.
    pub(crate) fn history(&mut self, forward: bool) {
        let Some(i) = self.active else { return };
        let Some(current) = self.tabs.get(i) else {
            return;
        };
        let previous_nav = current.nav.clone();
        let previous_url = current.url.clone();
        // Nothing to go to?
        let empty = {
            let Some(tab) = self.tabs.get(i) else { return };
            if forward {
                tab.nav.fwd.is_empty()
            } else {
                tab.nav.back.is_empty()
            }
        };
        if empty {
            // The shell's stack is empty, but the ENGINE's own session history may
            // still hold steps the shell never saw (SPA navigations from before the
            // pushState hook, or in-page jumps that slipped past it). Let it make
            // the step rather than refusing: the page being left goes onto the
            // opposite shell stack so the reverse key returns, and `settling`
            // suppresses recording the landing as a fresh forward step.
            let engine_can = self
                .tabs
                .get(i)
                .and_then(|t| t.webview())
                .is_some_and(|wv| wv.history().is_some_and(|history| history.can_go(forward)));
            if !engine_can {
                self.set_status(if forward {
                    "no forward history"
                } else {
                    "no back history"
                });
                return;
            }
            let tab = self.tabs.get_mut(i).unwrap();
            if let Some(cur) = nav_entry(tab) {
                if forward {
                    nav_push(&mut tab.nav.back, cur);
                } else {
                    nav_push(&mut tab.nav.fwd, cur);
                }
            }
            tab.nav.settling = true;
            self.step_native_history(i, forward, previous_nav, previous_url);
            self.window.request_redraw();
            return;
        }
        // Fast path: if this is a web tab and the ENGINE's own session history can make
        // this exact step (the adjacent page was a clicked link/form within the current
        // webview instance), let it — instant and cached, with scroll/form state intact,
        // no reload. Crossing a `:open`/search rebuild boundary (or a read tab) has no
        // engine entry to restore, so it falls through to reopening the page.
        let engine = self
            .tabs
            .get(i)
            .and_then(|t| t.webview())
            .is_some_and(|wv| wv.history().is_some_and(|history| history.can_go(forward)));

        // Pop the target and move the current page onto the opposite stack so the
        // reverse key returns to it.
        let tab = self.tabs.get_mut(i).unwrap();
        let entry = if forward {
            tab.nav.fwd.pop()
        } else {
            tab.nav.back.pop()
        }
        .unwrap();
        if let Some(cur) = nav_entry(tab) {
            if forward {
                nav_push(&mut tab.nav.back, cur);
            } else {
                nav_push(&mut tab.nav.fwd, cur);
            }
        }

        let engine = engine
            && tab.provider() == Some(entry.provider.as_str())
            && tab.private == entry.private
            && nav_entry(tab).is_some_and(|current| current.kind == entry.kind);
        if engine {
            // Pre-set the URL and settle so the engine nav's page-load doesn't record
            // the step a second time into the back stack.
            tab.url = entry.url;
            tab.nav.settling = true;
            self.step_native_history(i, forward, previous_nav, previous_url);
            self.window.request_redraw();
        } else if !self.open_entry(entry) {
            self.tabs[i].nav = previous_nav;
        }
    }

    fn step_native_history(&mut self, index: usize, forward: bool, previous: TabNav, url: String) {
        let result = self.tabs[index]
            .webview()
            .and_then(|view| view.history())
            .ok_or_else(|| "native history is unavailable".to_string())
            .and_then(|history| history.go(forward));
        if let Err(error) = result {
            self.tabs[index].nav = previous;
            self.tabs[index].url = url;
            self.set_error(error);
        }
    }

    /// Reopen a [`NavEntry`] in place as part of an `H`/`L` replay: the stacks were
    /// already adjusted by [`history`](Self::history), so recording is suppressed
    /// (`nav_replaying` for the synchronous web/place_tab paths; `record = false`
    /// threaded through the asynchronous read path).
    fn open_entry(&mut self, entry: NavEntry) -> bool {
        if entry.kind == NavKind::Read {
            match entry.read {
                Some(snapshot) => {
                    let ReadSnapshot { doc, scroll } = Arc::unwrap_or_clone(snapshot);
                    self.show_read_document(doc, true, false);
                    if let Some(i) = self.active {
                        self.tabs[i].url = entry.url;
                        if let Some(nr) = self.tabs[i].native_mut() {
                            // Back where it was, not at its anchor.
                            nr.anchor = None;
                            nr.scroll = scroll;
                        }
                    }
                }
                None => self.start_read(&entry.url, true, false),
            }
            return true;
        }
        if self.frozen {
            self.set_status("browser is frozen — :unfreeze first");
            return false;
        }
        let nojs = entry.kind == NavKind::Nojs;
        let research = entry.kind == NavKind::Research;
        let extra = if research { RESEARCH_JS } else { "" };
        match self.build_provider_view(
            &entry.provider,
            Source::Url(entry.url.clone()),
            nojs,
            extra,
            entry.private,
        ) {
            Ok((view, page)) => {
                self.nav_replaying = true;
                self.place_tab(
                    Tab {
                        id: crate::layout::TabId::new(),
                        content: TabContent::Web(view, page),
                        url: entry.url,
                        nojs,
                        research,
                        read: false,
                        private: entry.private,
                        nav: TabNav {
                            settling: true,
                            ..TabNav::default()
                        },
                    },
                    false,
                );
                self.nav_replaying = false;
                true
            }
            Err(error) => {
                self.set_error(format!("history unchanged: {error:#}"));
                false
            }
        }
    }

    /// Bare `:ads`/`:adblock` — flip ad blocking on/off.
    pub(crate) fn toggle_adblock(&mut self) {
        self.set_adblock(!self.adblock.on());
    }

    /// Turn ad blocking on or off. The redirect/popup guard (and Servo's page-side
    /// blocker) follow at once. The bundled uBlock Origin Lite is switched in every
    /// WebView2 profile — one regular tab reaches the shared profile, each private tab has
    /// its own — and it only takes hold on a page's next load, so the visible pages reload
    /// once every profile has answered ([`UserEvent::AdblockApplied`]). Failures land in
    /// `:errors`. Persisted on the next session write.
    pub(crate) fn set_adblock(&mut self, on: bool) {
        self.adblock.set(on);
        self.broadcast_adblock();
        // Engine helpers block on their own side (Servo's network blocker).
        #[cfg(windows)]
        crate::engines::remote::set_adblock(on);
        let mut views = Vec::new();
        let mut regular = false;
        for tab in &self.tabs {
            let Some(view) = tab.webview().filter(|v| v.extensions().is_some()) else {
                continue;
            };
            if !tab.private {
                if regular {
                    continue;
                }
                regular = true;
            }
            views.push(view);
        }
        let state = if on { "on" } else { "off" };
        match ublock_extensions_dir() {
            Some(dir) if !views.is_empty() => {
                let left = std::rc::Rc::new(std::cell::Cell::new(views.len()));
                for view in views {
                    let (left, proxy) = (left.clone(), self.proxy.clone());
                    crate::extensions::sync_bundled(
                        view,
                        &dir,
                        on,
                        Box::new(move |result| {
                            if let Err(e) = result {
                                let _ = proxy.send_event(UserEvent::AdblockFailed(e));
                            }
                            left.set(left.get() - 1);
                            if left.get() == 0 {
                                let _ = proxy.send_event(UserEvent::AdblockApplied);
                            }
                        }),
                    );
                }
                self.set_status(format!("adblock {state} — reloading the visible pages"));
            }
            // No WebView2 tab yet: each new one syncs itself as it's built.
            _ => self.set_status(format!("adblock {state}")),
        }
        self.window.request_redraw();
    }

    /// A link handed over by a later launch (see `external`): open it in a new tab and
    /// bring the window to the front. An empty one only brings the window forward.
    pub(crate) fn open_external(&mut self, target: &str) {
        if !target.is_empty() && crate::external::acceptable(target) {
            self.open_tab(target, self.nojs, true);
        }
        self.window.set_minimized(false);
        self.window.set_focus();
        self.reclaim_shell_focus();
        self.window.request_redraw();
    }

    /// Reload every web page in the active entry (all panes of a split), e.g. so an
    /// extension switched on or off takes hold.
    pub(crate) fn reload_visible_web_panes(&mut self) {
        let mut visible = Vec::new();
        if let Some(w) = self.active_entry() {
            self.entries[w].leaves(&mut visible);
        } else if let Some(a) = self.active {
            visible.push(a);
        }
        for i in visible {
            if let Some(view) = self.tabs.get(i).and_then(|t| t.webview()) {
                let _ = view.reload();
            }
        }
    }

    /// Push the shell's current page-side blocker state into every web tab, overriding
    /// whatever `window.__adblockDefault` each document seeded itself with. Called on
    /// every document load ([`UserEvent::SyncAdblock`]) so a tab whose webview was built
    /// in a different mode converges instead of staying frozen at its creation-time value.
    pub(crate) fn broadcast_adblock(&self) {
        let on = self.adblock.on();
        for tab in &self.tabs {
            if let Some(wv) = tab.webview() {
                let _ =
                    wv.evaluate_script(&format!("window.__setAdblock&&window.__setAdblock({on})"));
            }
        }
    }

    /// Flip a live page-feature toggle ([`FEATURES_JS`](crate::FEATURES_JS)) on every open web tab via
    /// `__setToggle` (no reload). `name` is `mute` | `css` | `video` | `scrollbar`.
    pub(crate) fn broadcast_toggle(&self, name: &str, on: bool) {
        for tab in &self.tabs {
            if let Some(wv) = tab.webview() {
                let _ = wv.evaluate_script(&format!(
                    "window.__setToggle&&window.__setToggle('{name}',{on})"
                ));
            }
        }
    }

    /// Toggle JavaScript globally. Unlike the page-feature toggles, JS can only be
    /// switched per-webview at build time, so this rebuilds the ACTIVE web tab with
    /// the new setting (a reload) and applies to newly opened tabs; background tabs
    /// adopt it when next reloaded.
    pub(crate) fn toggle_js(&mut self) {
        self.nojs = !self.nojs;
        let on = !self.nojs;
        self.set_status(format!(
            "JavaScript {} (this tab reloaded; applies to new tabs)",
            if on { "ON" } else { "OFF" }
        ));
        let Some(i) = self.active else { return };
        let Some(t) = self.tabs.get(i) else { return };
        if t.webview().is_none() {
            return; // only web tabs have JS to toggle
        }
        let url = t.url.clone();
        let research = t.research;
        let private = t.private;
        let extra = if research { RESEARCH_JS } else { "" };
        match self.build_provider_view(
            t.provider().unwrap_or("webview2"),
            Source::Url(url.clone()),
            self.nojs,
            extra,
            private,
        ) {
            Ok((webview, page)) => {
                let nojs = self.nojs;
                if let Some(session) = self.tabs[i].take_term() {
                    session.shutdown();
                }
                // A reload, not a navigation: keep the slot's back/forward history,
                // and settle so the reloaded landing isn't recorded as a new step.
                let mut nav = std::mem::take(&mut self.tabs[i].nav);
                nav.settling = true;
                let id = self.tabs[i].id;
                self.tabs[i] = Tab {
                    id,
                    content: TabContent::Web(webview, page),
                    url,
                    nojs,
                    read: false,
                    research,
                    private,
                    nav,
                };
                self.refresh_visibility();
                self.window.set_focus();
            }
            Err(e) => self.set_error(format!("failed to reload: {e:#}")),
        }
    }

    /// Reload the active tab: re-extract for an engine-free read tab, else reload
    /// the webview.
    pub(crate) fn reload_active(&mut self) {
        if let Some(tab) = self.active.and_then(|i| self.tabs.get(i)) {
            if tab.unavailable().is_some() {
                let provider = tab.provider().unwrap().to_string();
                self.switch_engine(&provider);
                return;
            }
        }
        if let Some(url) = self
            .active
            .and_then(|i| self.tabs.get(i))
            .and_then(|t| t.native())
            .map(|nr| nr.doc.url.clone())
        {
            // Internal native pages (e.g. `:error`) have nothing to re-extract.
            // A reload isn't a navigation, so it adds no back-stack step.
            if !url.starts_with("browser://") {
                self.start_read(&url, true, false);
            }
            return;
        }
        if let Some(wv) = self.active_webview() {
            let _ = wv.reload();
        }
    }
}

/// Encode `s` as a JavaScript string literal (quoted, with control/quote/`<`
/// escaped) for safe interpolation into an `evaluate_script` call.
pub(crate) fn js_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '<' => out.push_str("\\u003c"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Whether `url`'s HOST matches a known ad/tracker host in [`AD_HOSTS`] — the native
/// half of the forced-redirect guard. Only host-style entries are considered (those
/// without a `/`); the path-fragment entries (e.g. `/pagead/`) describe sub-resource
/// URLs the page-side blocker handles, not top-level destinations, so matching them
/// against a host would never fire anyway. Substring match (mirrors the page-side
/// `blocked()`), so `adservice.google.` catches `adservice.google.com`.
pub(crate) fn url_is_ad_host(url: &str) -> bool {
    let Some(host) = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
    else {
        return false;
    };
    AD_HOSTS
        .iter()
        .any(|h| !h.contains('/') && host.contains(h))
}

/// The ascii origin (`scheme://host[:port]`) of an http(s) `url`, or `""` when it can't
/// be parsed, has no host, or isn't http(s). Non-web schemes (`about:`/`data:`/`file:`)
/// deliberately yield `""` so they never read as a "different origin" in the blurred-
/// redirect check — we only block jumps between real sites.
pub(crate) fn origin_of(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(u) if u.host().is_some() && matches!(u.scheme(), "http" | "https") => {
            u.origin().ascii_serialization()
        }
        _ => String::new(),
    }
}

/// Executable/installer extensions a drive-by download must not run unprompted.
const RISKY_DOWNLOAD_EXTS: &[&str] = &[
    "exe",
    "msi",
    "msix",
    "msp",
    "scr",
    "bat",
    "cmd",
    "com",
    "cpl",
    "pif",
    "jar",
    "apk",
    "app",
    "dmg",
    "pkg",
    "deb",
    "rpm",
    "vbs",
    "vbe",
    "jse",
    "wsf",
    "wsh",
    "ps1",
    "psm1",
    "reg",
    "hta",
    "lnk",
    "gadget",
    "inf",
    "scf",
    "appx",
    "appxbundle",
];

/// The lower-cased file extension of a download, from the suggested save `path` first
/// (most reliable) then the URL's last path segment.
fn download_ext(url: &str, path: &std::path::Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .or_else(|| {
            let seg = url::Url::parse(url)
                .ok()?
                .path_segments()?
                .next_back()?
                .to_string();
            seg.rsplit_once('.')
                .map(|(_, ext)| ext.to_ascii_lowercase())
        })
}

/// Whether a download targets an executable/installer file type (see
/// [`RISKY_DOWNLOAD_EXTS`]).
pub(crate) fn is_risky_download(url: &str, path: &std::path::Path) -> bool {
    download_ext(url, path).is_some_and(|e| RISKY_DOWNLOAD_EXTS.contains(&e.as_str()))
}

/// A short human label for a blocked download: the save-path file name, else the URL's
/// last path segment, else the raw URL.
pub(crate) fn download_name(url: &str, path: &std::path::Path) -> String {
    if let Some(n) = path.file_name().and_then(|n| n.to_str()) {
        if !n.is_empty() {
            return n.to_string();
        }
    }
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.path_segments()?.next_back().map(str::to_string))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| url.to_string())
}

/// Whether `url` points at Google Translate's page-proxy (`*.translate.goog`).
pub(crate) fn is_translate_proxy(url: &str) -> bool {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.ends_with(".translate.goog")))
        .unwrap_or(false)
}

/// Reverse a `*.translate.goog` proxy URL back to the original site. Google encodes
/// the host (`.`→`-`, `-`→`--`) and appends `_x_tr_*` query params; we decode the
/// host, keep the path and any genuine query params, and drop the `_x_tr_*` ones.
/// Returns `None` if `url` isn't a translate-proxy URL we can decode.
pub(crate) fn deproxy_translate(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let encoded = parsed.host_str()?.strip_suffix(".translate.goog")?;
    // '--' is a literal '-'; a lone '-' is a '.'.
    let mut decoded = String::with_capacity(encoded.len());
    let mut chars = encoded.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '-' {
            if chars.peek() == Some(&'-') {
                chars.next();
                decoded.push('-');
            } else {
                decoded.push('.');
            }
        } else {
            decoded.push(c);
        }
    }
    let mut out = parsed.clone();
    out.set_host(Some(&decoded)).ok()?;
    // The proxy serves over its own host on 443; the original default port applies.
    let _ = out.set_port(None);
    let kept: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(k, _)| !k.starts_with("_x_tr"))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if kept.is_empty() {
        out.set_query(None);
    } else {
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in &kept {
            ser.append_pair(k, v);
        }
        out.set_query(Some(&ser.finish()));
    }
    Some(out.to_string())
}

/// Convert pane geometry to physical engine-surface bounds.
pub(crate) fn engine_rect(r: PaneRect) -> RectPx {
    RectPx {
        x: r.x,
        y: r.y,
        w: r.w.max(1) as u32,
        h: r.h.max(1) as u32,
    }
}

/// A tab being dragged to a new place in the strip (see [`App::start_tab_drag`]).
pub(crate) struct TabDrag {
    /// The dragged tab's current strip position.
    pos: usize,
    /// The pointer's last coordinate along the strip (x on top, y in the sidebar).
    last: f64,
    /// The layout when the drag began, so the whole drag is one undo step.
    before: crate::layout::Layout,
    /// The pointer is out past the window's edge: letting go there detaches the tab.
    outside: bool,
}

/// Where a tab dragged from strip position `pos` should go, given the tab `over`
/// under the pointer and the pointer's last movement `delta` along the strip: onto
/// `over` when the pointer is moving toward it, else nowhere.
fn drag_step(pos: usize, over: usize, delta: f64) -> Option<usize> {
    let toward = (over > pos && delta > 0.0) || (over < pos && delta < 0.0);
    toward.then_some(over)
}

/// Whether the left mouse button was held as of the input being handled (always true
/// off Windows, where the release isn't known to go missing). `GetKeyState`, not
/// `GetAsyncKeyState`: a move still queued from before the release must see it held,
/// or a tab let go outside the window would lose its detach to that move.
fn left_button_down() -> bool {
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

/// The pointer's position on screen (physical px), if known.
fn cursor_on_screen() -> Option<(i32, i32)> {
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

/// How far past the window's edge (physical px) a dragged tab must be let go to leave
/// the window: a little slack, so a drag that just overshoots the strip stays a move.
const DROP_OUTSIDE_SLACK: f64 = 40.0;

/// Whether a tab dragged to `pos` (window pixels, may be negative) has been taken out
/// of a window of `size`, so letting go detaches it.
fn dropped_outside(pos: (f64, f64), size: (u32, u32)) -> bool {
    let (x, y) = pos;
    let (w, h) = (size.0 as f64, size.1 as f64);
    x < -DROP_OUTSIDE_SLACK
        || y < -DROP_OUTSIDE_SLACK
        || x > w + DROP_OUTSIDE_SLACK
        || y > h + DROP_OUTSIDE_SLACK
}

#[cfg(test)]
mod tests {
    use super::{
        deproxy_translate, download_name, drag_step, dropped_outside, is_risky_download,
        is_translate_proxy, nav_push, origin_of, parse_tab_flag, url_is_ad_host, NavEntry, NavKind,
        NAV_CAP,
    };
    use std::path::Path;

    #[test]
    fn a_tab_let_go_past_the_windows_edge_is_dropped_outside() {
        let size = (1200, 800);
        // Inside, or only just over an edge: still a drag along the strip.
        assert!(!dropped_outside((600.0, 20.0), size));
        assert!(!dropped_outside((-5.0, 20.0), size));
        assert!(!dropped_outside((600.0, 805.0), size));
        // Clearly past any edge: out of the window.
        assert!(dropped_outside((600.0, -60.0), size));
        assert!(dropped_outside((-60.0, 300.0), size));
        assert!(dropped_outside((1300.0, 300.0), size));
        assert!(dropped_outside((600.0, 900.0), size));
    }

    #[test]
    fn a_dragged_tab_moves_onto_the_tab_it_is_pulled_toward() {
        // Pulled right over the next tab, or left over an earlier one: it moves there.
        assert_eq!(drag_step(1, 2, 3.0), Some(2));
        assert_eq!(drag_step(2, 0, -3.0), Some(0));
        // Still over itself: nothing to do.
        assert_eq!(drag_step(1, 1, 3.0), None);
        // A narrow tab just swapped left past a wide one is still over the wide one,
        // now to its RIGHT. Moving left must not swap it straight back.
        assert_eq!(drag_step(0, 1, -2.0), None);
        // A vertical-only wiggle (no movement along the strip) moves nothing.
        assert_eq!(drag_step(0, 1, 0.0), None);
    }

    #[test]
    fn nav_push_caps_the_stack_dropping_the_oldest() {
        let mut stack = Vec::new();
        for i in 0..NAV_CAP + 5 {
            nav_push(
                &mut stack,
                NavEntry {
                    provider: "webview2".into(),
                    url: format!("https://e/{i}"),
                    kind: NavKind::Web,
                    private: false,
                    read: None,
                },
            );
        }
        // Capped at NAV_CAP, and it's the OLDEST entries that fell off the front.
        assert_eq!(stack.len(), NAV_CAP);
        assert_eq!(stack.first().unwrap().url, "https://e/5");
        assert_eq!(
            stack.last().unwrap().url,
            format!("https://e/{}", NAV_CAP + 4)
        );
    }

    #[test]
    fn tab_flag_only_matches_whole_token() {
        // `-t` / `--tab` as a leading token → new tab, flag stripped.
        assert_eq!(parse_tab_flag("-t youtube.com"), (true, "youtube.com"));
        assert_eq!(parse_tab_flag("--tab youtube.com"), (true, "youtube.com"));
        assert_eq!(parse_tab_flag("-t"), (true, ""));
        // No flag → opens in the current tab, target untouched.
        assert_eq!(parse_tab_flag("youtube.com"), (false, "youtube.com"));
        // A target that merely starts with `-t` is NOT the flag.
        assert_eq!(parse_tab_flag("-test query"), (false, "-test query"));
        assert_eq!(parse_tab_flag("rust -t async"), (false, "rust -t async"));
    }

    #[test]
    fn parse_open_flags_handles_combined_and_separate_flags() {
        use super::parse_open_flags;
        // Single flags.
        assert_eq!(
            parse_open_flags("-t youtube.com"),
            (true, false, "youtube.com")
        );
        assert_eq!(
            parse_open_flags("-n youtube.com"),
            (false, true, "youtube.com")
        );
        // Combined (either order) and separate tokens.
        assert_eq!(
            parse_open_flags("-tn youtube.com"),
            (true, true, "youtube.com")
        );
        assert_eq!(
            parse_open_flags("-nt youtube.com"),
            (true, true, "youtube.com")
        );
        assert_eq!(
            parse_open_flags("-t -n youtube.com"),
            (true, true, "youtube.com")
        );
        // Long spellings.
        assert_eq!(
            parse_open_flags("--tab --private x.com"),
            (true, true, "x.com")
        );
        // Bare flag → empty target.
        assert_eq!(parse_open_flags("-tn"), (true, true, ""));
        // No flag → target untouched.
        assert_eq!(
            parse_open_flags("youtube.com"),
            (false, false, "youtube.com")
        );
        // Only whole LEADING tokens count.
        assert_eq!(
            parse_open_flags("-test query"),
            (false, false, "-test query")
        );
        assert_eq!(
            parse_open_flags("rust -t async"),
            (false, false, "rust -t async")
        );
        assert_eq!(
            parse_open_flags("-north pole"),
            (false, false, "-north pole")
        );
    }

    #[test]
    fn js_string_escapes_quotes_newlines_and_angle() {
        assert_eq!(super::js_string(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(super::js_string("a\nb"), r#""a\nb""#);
        // `<` becomes the unicode escape < (guard against `</script>`).
        assert!(super::js_string("x<y").contains("\\u003c"));
    }

    #[test]
    fn detects_and_deproxies_translate_urls() {
        let proxied = "https://monsterhunterrise-wiki-fextralife-com.translate.goog/Monster+Hunter+Rise+Wiki?_x_tr_sl=en&_x_tr_tl=pt&_x_tr_hl=pt-BR";
        assert!(is_translate_proxy(proxied));
        assert_eq!(
            deproxy_translate(proxied).as_deref(),
            Some("https://monsterhunterrise.wiki.fextralife.com/Monster+Hunter+Rise+Wiki")
        );
    }

    #[test]
    fn deproxy_keeps_real_query_and_decodes_literal_dashes() {
        // `my--site` decodes to `my-site` (a literal dash); `q=1` is a real param.
        let url = "https://my--site-com.translate.goog/p?q=1&_x_tr_sl=en";
        assert_eq!(
            deproxy_translate(url).as_deref(),
            Some("https://my-site.com/p?q=1")
        );
    }

    #[test]
    fn non_translate_urls_are_left_alone() {
        assert!(!is_translate_proxy("https://example.com/translate"));
        assert_eq!(deproxy_translate("https://example.com/"), None);
    }

    #[test]
    fn ad_host_redirect_guard_matches_hosts_not_paths() {
        // Host-style entries match the URL host (substring, so subdomains count).
        assert!(url_is_ad_host(
            "https://googleads.g.doubleclick.net/pagead/x"
        ));
        assert!(url_is_ad_host("http://ads.pubmatic.com/AdServer"));
        // The `adservice.google.` trailing-dot entry catches the real TLD'd host.
        assert!(url_is_ad_host("https://adservice.google.com/"));
        // Ordinary destinations are never blocked.
        assert!(!url_is_ad_host("https://example.com/article"));
        assert!(!url_is_ad_host("https://news.ycombinator.com/"));
        // Path-fragment entries (e.g. `/pagead/`) must NOT block a benign host that
        // merely has such a path — those are for the page-side sub-resource blocker.
        assert!(!url_is_ad_host("https://example.com/pagead/info"));
        // Garbage / non-http inputs don't panic and don't match.
        assert!(!url_is_ad_host("not a url"));
    }

    #[test]
    fn origin_of_isolates_web_origins() {
        assert_eq!(
            origin_of("https://animepahe.pw/play/x"),
            "https://animepahe.pw"
        );
        // Port and scheme are part of the origin; path/query are not.
        assert_eq!(
            origin_of("http://localhost:8731/a?b=1"),
            "http://localhost:8731"
        );
        // A cross-origin scam URL has a different origin than the page above.
        assert_ne!(
            origin_of("https://scam.example/win"),
            origin_of("https://animepahe.pw/")
        );
        // Non-web schemes and junk yield "" so they never count as "a different origin".
        assert_eq!(origin_of("about:blank"), "");
        assert_eq!(origin_of("file:///C:/x.html"), "");
        assert_eq!(origin_of("data:text/html,hi"), "");
        assert_eq!(origin_of("nonsense"), "");
    }

    #[test]
    fn download_guard_flags_executables_only() {
        // Executable / installer types are risky (from the save path)…
        assert!(is_risky_download(
            "https://x.test/get",
            Path::new("setup.exe")
        ));
        assert!(is_risky_download("https://x.test/a", Path::new("pkg.msi")));
        // Case-insensitive.
        assert!(is_risky_download("https://x.test/a", Path::new("s.BAT")));
        // …or inferred from the URL when the save path has no extension.
        assert!(is_risky_download(
            "https://x.test/download/installer.exe",
            Path::new("installer")
        ));
        // Ordinary downloads are allowed through.
        assert!(!is_risky_download(
            "https://x.test/a",
            Path::new("movie.mp4")
        ));
        assert!(!is_risky_download(
            "https://x.test/doc.pdf",
            Path::new("doc.pdf")
        ));
        assert!(!is_risky_download(
            "https://x.test/archive.zip",
            Path::new("archive.zip")
        ));
    }

    #[test]
    fn download_name_prefers_file_name() {
        assert_eq!(
            download_name("https://x.test/d", Path::new("C:/Users/me/setup.exe")),
            "setup.exe"
        );
        // Falls back to the URL's last segment when the path has no file name.
        assert_eq!(
            download_name("https://x.test/path/evil.exe", Path::new("")),
            "evil.exe"
        );
    }
}

/// Whether every web page is hidden regardless of the layout: while frozen, or while
/// the window is minimized and `tabs.hide_when_minimized` is on.
fn hide_every_page(frozen: bool, hide_when_minimized: bool, minimized: bool) -> bool {
    frozen || (hide_when_minimized && minimized)
}

#[cfg(test)]
mod hide_tests {
    use super::hide_every_page;

    #[test]
    fn minimizing_hides_pages_only_with_the_setting_on() {
        assert!(
            !hide_every_page(false, false, true),
            "off by default: pages stay visible"
        );
        assert!(hide_every_page(false, true, true));
        assert!(
            !hide_every_page(false, true, false),
            "restored: shown again"
        );
        assert!(
            hide_every_page(true, false, false),
            "frozen hides everything"
        );
    }
}
