//! The application shell state: [`App`] itself, the cross-thread [`UserEvent`]s,
//! the modal [`ModeKind`], window geometry/zoom/fullscreen, focus reclaim,
//! status/error reporting, wheel routing, teardown, and session save/restore.

use std::rc::Rc;
use std::time::{Duration, Instant};

pub(crate) use browser_engine::ExtensionInfo as ExtInfo;
use browser_engine::{EngineView, RectPx};
use tao::event_loop::EventLoopProxy;
use tao::keyboard::ModifiersState;
use tao::window::Window;

use crate::draw::Painter;
use crate::find::FindState;
use crate::hints::NativeHint;
use crate::pages::{now_hms, Level, LogEntry, LOG_CAP};
use crate::panes::{PaneNode, PaneRect};
use crate::status::Tone;
use crate::tabs::{NativeRead, Tab};
use crate::{
    read_view, session, BAR_H, BASE_PX, SIDEBAR_W, TAB_BAR_H, ZOOM_MAX, ZOOM_MIN, ZOOM_STEP,
};

/// How long the `Ctrl+W` pane prefix stays armed for its follow-up key. Past this a
/// stale prefix is dropped and the next key is handled normally, so a forgotten
/// `Ctrl+W` can't hijack an unrelated keypress later. (150ms is too tight for the
/// deliberate release-Ctrl-then-Shift+key chord — a missed window would fire the raw
/// key, e.g. `H` = history-back — so this is a hair longer.)
pub(crate) const WINDOW_PREFIX_TIMEOUT: Duration = Duration::from_millis(500);

/// How long the `y` yank prefix stays armed before a stray `y` is forgotten. Much
/// longer than [`WINDOW_PREFIX_TIMEOUT`]: that one is a modifier chord you finish in
/// one motion, while `yf`/`yy` are two ordinary letters, and the second is often typed
/// after a beat of looking at the page. Bounded anyway so a forgotten `y` can't eat a
/// later key — and the command bar shows the prefix while it's live.
pub(crate) const YANK_PREFIX_TIMEOUT: Duration = Duration::from_millis(2000);

/// How long a lone `g` waits for the second `g` of `gg` (jump to top) — vim's own
/// default `timeoutlen`. A stale `g` is dropped so it can't turn a much later `g`
/// into a jump.
pub(crate) const GO_PREFIX_TIMEOUT: Duration = Duration::from_millis(1000);

/// A Normal-mode prefix key waiting for the key that completes it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum KeyPrefix {
    /// `Ctrl+W`: the next key picks a pane action — h/j/k/l move focus, Shift+H/J/K/L
    /// resize, s/v split (vim-window style).
    Window,
    /// `y`: the next key picks what to yank — `f` hints the links and copies the
    /// picked address, `y` copies this page's URL.
    Yank,
    /// `g`: a second `g` jumps to the top (`gg`, as in vim); any other key drops the
    /// prefix and runs its own binding.
    Go,
}

impl KeyPrefix {
    /// How long the prefix stays armed; a stale one is dropped so it can't eat a
    /// later key.
    pub(crate) fn timeout(self) -> Duration {
        match self {
            KeyPrefix::Window => WINDOW_PREFIX_TIMEOUT,
            KeyPrefix::Yank => YANK_PREFIX_TIMEOUT,
            KeyPrefix::Go => GO_PREFIX_TIMEOUT,
        }
    }
}

/// Auto-leave the repeatable pane-resize mode after this much keyboard inactivity, so
/// a later `j`/`k` (meant to scroll) doesn't silently resize instead.
pub(crate) const PANE_RESIZE_TIMEOUT: Duration = Duration::from_millis(1000);

/// How long the focus-reclaim poll stands down after the page reports a pointer press.
/// Long enough to cover a deliberate press (people hold the button, especially when a
/// control seems unresponsive) plus the click report that follows it; short enough that
/// a page which traps focus without ever completing a click is only ours again a beat
/// later. See [`App::reclaim_focus_tick`].
pub(crate) const GESTURE_GRACE: Duration = Duration::from_millis(600);

/// Events posted from webview IPC back into the event loop.
pub(crate) enum UserEvent {
    #[cfg(all(windows, feature = "servo-engine"))]
    Servo(crate::engines::servo::Event),
    /// An engine helper process said something (see `engines::remote`).
    #[cfg(windows)]
    Remote(crate::engines::remote::Event),
    /// Callback from one live view incarnation; never a tab index.
    Engine {
        view: browser_engine::ViewId,
        event: Box<UserEvent>,
    },
    /// Leave insert/passthrough: move focus from the page back to the shell.
    ExitToNormal,
    /// Focus left the field being typed in: leaves Insert unless
    /// `modes.leave_insert_on_blur` is off.
    InsertBlur,
    /// Esc in Insert, seen by the engine's key hook — which lets the page have it too,
    /// so whatever the page tied to the field (a search popup) closes. Leaving Insert
    /// takes keyboard focus off the page, and done at once that drops the Esc before
    /// the page sees it, so the shell waits a beat ([`InsertEscapeDue`](Self::InsertEscapeDue)).
    /// In a main frame the page script usually ends Insert first, once the page has
    /// handled the key; this covers fields in iframes.
    InsertEscape,
    /// [`InsertEscape`](Self::InsertEscape)'s beat is up: leave Insert if still in it.
    InsertEscapeDue,
    /// Reclaim keyboard focus for the shell (e.g. after a page finishes loading
    /// and WebView2 has grabbed focus), unless the page should keep focus.
    FocusShell,
    /// A document started loading: push the shell's CURRENT blocker state into it.
    ///
    /// `ADBLOCK_JS` seeds its `on` flag from `window.__adblockDefault`, which is baked
    /// into the initialization script when the WEBVIEW is built — but that script re-runs
    /// on every document the webview ever loads, so the baked value outlives the state it
    /// captured. `:adblock off` only reached the document that was open at the time
    /// (`__setAdblock`), and the next reload resurrected the creation-time value: blocking
    /// stayed on in that tab forever, and only a brand-new tab picked the change up.
    /// Re-asserting here makes the toggle stick across reloads and navigations.
    SyncAdblock,
    /// The page grabbed keyboard focus (a click or a script `.focus()`) while in
    /// Normal mode — bounce it back so shell keys keep working (SPA focus trap).
    GrabFocus,
    /// A hint was activated (or the page asked to end hint mode).
    ExitHint,
    /// A hint selected an editable element: focus it and enter Insert.
    HintEdit,
    /// A scroll hint selected a DOM container, or its target is no longer available.
    ScrollSelected,
    ScrollExit,
    /// A hint was activated in new-tab mode (`F`): open this URL in a new tab.
    HintOpen(String),
    /// A hint was activated in copy mode (`yf`): put this link address on the
    /// clipboard instead of going there, and return the shell to Normal.
    HintCopy(String),
    /// A zap hint hid a box; how many are hidden on the page now.
    HintZapped(usize),
    /// Zapped boxes came back: how many, and how many are still hidden.
    ZapUndone(usize, usize),
    /// Hint mode picked a control: click it at `(x, y)` (CSS px) as trusted input, so
    /// the page treats it as a user gesture. See [`EngineView::trusted_click`].
    HintClick(f64, f64),
    /// The engine process rendering this page died. The pane becomes a placeholder
    /// that keeps the URL; `:reload` builds a fresh view. Only Servo reports it so far.
    #[cfg_attr(not(all(windows, feature = "servo-engine")), allow(dead_code))]
    EngineCrashed(String),
    /// The view's engine hit a problem it recovers from by itself (a GPU or helper
    /// process restarted, the page stopped responding): logged for `:warn`.
    EngineWarning(String),
    /// The page's right-click menu asked for its developer tools.
    Inspect,
    /// The page's right-click menu asked to view its source.
    ViewSource,
    /// An update check finished; `manual` for `:update`, not the launch check.
    UpdateChecked {
        release: Result<crate::update::Release, String>,
        manual: bool,
    },
    /// A release was downloaded and verified: to install `now`, or on quit.
    UpdateDownloaded {
        result: Result<crate::update::Staged, String>,
        now: bool,
    },
    /// Time for the periodic update check.
    UpdateCheckDue,
    /// A web pane was clicked (pointerdown): focus the pane under the cursor.
    PaneClick,
    /// A web pane was Ctrl+dragged: take it out into a window of its own that follows
    /// the pointer (see `detach.rs`).
    PaneDrag,
    /// A `:read` extraction finished: render this Document in an engine-free read
    /// tab. `replace` swaps the active read tab's doc in place (link-follow/reload)
    /// instead of opening a new tab. `record` adds a back-stack step for the page
    /// being left (false for reloads and `H`/`L` history replays).
    ReadReady {
        doc: Box<browser_core::Document>,
        replace: bool,
        record: bool,
    },
    /// A `:read` extraction failed.
    ReadFailed(String),
    /// A reopened read tab's page, for tab `id`'s placeholder (see
    /// [`App::reopen_read`]); `Err` says why `url` couldn't be read.
    ReadReopened {
        id: crate::layout::TabId,
        url: String,
        doc: Result<Box<browser_core::Document>, String>,
    },
    /// A page sent its live HTML for a plain `:read` (see [`App::read_toggle`]).
    ReadHtml(String),
    /// Redirect the active tab to this URL (e.g. de-proxying a `translate.goog`
    /// navigation back to the original site).
    Navigate(String),
    /// The blocker stopped a forced/auto redirect (a scripted cross-origin jump
    /// with no user gesture, an ad-host navigation, or a `<meta refresh>` jump) →
    /// note it in the status bar. Carries the target URL that was suppressed.
    RedirectBlocked(String),
    /// The blocker denied a scripted new window / pop-up (a popunder to a scam tab,
    /// `window.open`, or `target=_blank` while adblock is on) → note it in the status
    /// bar. Carries the target URL (or `about:blank` for a shell popunder).
    PopupBlocked(String),
    /// A new-window request the popup guard judged legitimate — a real click on a
    /// `target=_blank`/new-tab link (carries a trusted `nav-intent` gesture, destination
    /// not an ad domain). New tabs here are shell-managed rather than OS popups, so the
    /// native window is suppressed and the URL re-opened as a managed tab. Carries the URL.
    OpenPopupTab(String),
    /// Open this address in a glance over the focused page (a `q` hint, the
    /// right-click menu, or a plain click with `:glance clicks on`).
    GlanceOpen(String),
    /// A click on the dimmed page behind the glance: close it.
    GlanceClose,
    /// A link was dragged into the browser (onto a page that didn't take it, or onto
    /// the shell's own areas): open it in a new tab on the default engine.
    DroppedLink(String),
    /// A page opened a pop-up that must stay tied to it (a sized sign-in window, or a
    /// blank one its script fills in): the engine built it as a view and queued it —
    /// give it a pane beside its opener. See [`crate::engines::take_popups`].
    PopupPane,
    /// A pop-up pane's page closed its window (`window.close()`): close the pane.
    PopupClosed,
    /// A later launch handed this browser an address (a link opened from another app):
    /// open it as a new tab and come to the front. Empty: just come to the front.
    OpenExternal(String),
    /// Something happened to a download: a page started one (ask the user), progress, or
    /// its end. From any tab — downloads don't belong to the tab on screen.
    Download(crate::downloads::DownloadEvent),
    /// A site asks for a permission ("download multiple files", camera, …); the engine
    /// holds the request until [`answer_permission`](crate::engines::answer_permission).
    PermissionAsk {
        id: u64,
        url: String,
        /// What it wants, finishing "`<site>` wants to …".
        what: String,
    },
    /// An optional engine package finished downloading (or failed); see
    /// `engines::packages`.
    #[cfg(windows)]
    EnginePackage(crate::engines::packages::Done),
    /// How one of the browser's own downloads is going (see `progress`).
    Transfer {
        key: &'static str,
        transfer: crate::progress::Transfer,
    },
    /// The network blocklist engine finished compiling and is now live.
    BlocklistReady,
    /// The bundled ad blocker (uBO Lite) couldn't be installed, enabled or disabled in a
    /// WebView2 profile. Carries the reason; logged to `:errors`.
    AdblockFailed(String),
    /// `:ads` finished switching the bundled ad blocker in every profile: reload the
    /// visible pages so the change takes hold.
    AdblockApplied,
    /// The async `GetBrowserExtensions` query finished — carries the installed extensions
    /// (id/name/enabled). The shell caches them and (re)renders the `:extensions` picker.
    ExtensionsListed {
        request: u64,
        view: browser_engine::ViewId,
        result: Result<Vec<ExtInfo>, String>,
    },
    /// A `:te` command finished: combined output and exit code.
    TermDone {
        cmd: String,
        output: String,
        code: Option<i32>,
    },
    /// Raw output bytes from a terminal's PTY → feed to its native VT engine.
    TermOutput {
        id: u64,
        data: Vec<u8>,
    },
    /// The terminal's shell exited (pty-host stdout EOF) → close that tab.
    TermClosed {
        id: u64,
    },
    /// Web selection mode yanked text → copy it and return the shell to Normal.
    CaretYank(String),
    /// A page's right-click menu copied something (the selection, a link or image
    /// address) → put this text on the clipboard. Separate from
    /// [`CaretYank`](Self::CaretYank), it keeps the current mode. A short one-liner is
    /// echoed verbatim ("copied https://…"), which is the point of copying an address.
    ClipCopy(String),
    /// Web caret mode exited (Esc with no selection) → return the shell to Normal.
    CaretExit,
    /// The page entered (`true`) or left (`false`) HTML fullscreen (e.g. YouTube's
    /// fullscreen button) → match the window's fullscreen so the page fills the screen.
    PageFullscreen(bool),
    /// The page hid (`true`) or showed the cursor under a pointer that isn't moving
    /// (see [`App::sync_page_cursor`]).
    PageCursor(bool),
    /// One Groq round finished for the `:ai` tab with this id: a final answer or
    /// tool-calls to run ([`crate::ai::AiStep`]) — or an error. `convo`/`round` carry
    /// the running conversation so [`ai_reply`](App::ai_reply) can continue the
    /// agentic loop (run actions → feed results back → ask again).
    AiReply {
        id: u64,
        /// The turn it answers (see `AiState::turn`).
        turn: u64,
        convo: Vec<serde_json::Value>,
        round: u32,
        result: Result<crate::ai::AiStep, String>,
    },
    /// A Groq round for the `:ai` tab `id` was rate-limited and retries in `secs`.
    AiWaiting {
        id: u64,
        turn: u64,
        secs: u64,
    },
    /// Esc reached a focused page in Normal mode (see [`crate::shellkeys`]): pull
    /// keyboard focus back to the shell.
    ReclaimNormal,
    /// A key reached a focused page in Normal mode and the page handed it back
    /// (`shell-key:`): take focus back, then replay the key into the shell.
    ReplayToShell(crate::shellkeys::KeyReplay),
    /// A Normal-mode click hit a page control (button/menu/link): let the page keep
    /// keyboard focus so its popover stays open (don't bounce focus back).
    PageHold,
    /// A Normal-mode click hit a text field: enter Insert so keys type into the page.
    PageEdit,
    /// The page pointer moved onto (or off) a link: show its href on the right of the
    /// command bar. Carries the URL, or empty when the pointer left the link.
    LinkHover(String),
    /// The page's URL changed WITHOUT a document load — an SPA navigation
    /// (`history.pushState`, back/forward `popstate`, hash jump). Sync the shell's
    /// stored URL; `record` pushes the page being left onto the back stack so `H`
    /// returns to it (false for `replaceState`, which adds no history entry).
    UrlChanged {
        record: bool,
    },
    /// A WebView2 browsing-data clear finished (`:clear cookies`/`cache`/`all`).
    /// `label` describes the requested clear (empty suppresses successful bonus
    /// reports). `ai_id` is the `:ai` tab that initiated it, if any: the
    /// confirmation goes into that chat, and the status bar is used only when that tab
    /// isn't the one on screen.
    DataCleared {
        label: String,
        ai_id: Option<u64>,
        result: Result<(), String>,
    },
    /// A background terminal-scheme download (`install_scheme` / `:theme install`)
    /// finished: `Ok` carries the installed scheme's display name (the shell applies
    /// it), `Err` a human-readable reason — possibly a "did you mean …" candidate
    /// list. `ai_id` routes the outcome into the initiating `:ai` chat.
    SchemeInstalled {
        ai_id: Option<u64>,
        result: Result<String, String>,
    },
    /// Something painted outside the event loop changed (a favicon finished decoding):
    /// repaint. Carries nothing — the state is already in the tab it belongs to.
    Redraw,
    /// `Ctrl+Alt+Shift+R` pressed while a page had focus (the brick-proof panic
    /// button, see [`crate::shellkeys`]): reset all customization to defaults.
    RestoreDefaults,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ModeKind {
    Normal,
    Command,
    /// Light "type into a page field" mode. The page has focus and types, but this is
    /// self-limiting: Esc leaves, and it auto-exits the moment focus leaves the field
    /// (clicking/tabbing away) or the page navigates — it's for filling in inputs and
    /// search boxes. Ctrl+V pastes into the field as normal; to reach the sticky
    /// [`Passthrough`](ModeKind::Passthrough) you leave Insert first, then press Ctrl+V.
    /// Entered with `i`, a click in a text field, or a hint on an editable element.
    /// Web tabs only (a terminal / the `:ai` field have no lighter mode — `i` there goes
    /// straight to Passthrough).
    Insert,
    /// Sticky "every keystroke goes to the content" mode: a web page (keys → page), a
    /// native terminal (keys → PTY), or the `:ai` field. Unlike [`Insert`](ModeKind::Insert)
    /// it persists through clicks, focus changes, fullscreen and navigation — the point
    /// is full app control (e.g. a YouTube player). It leaves ONLY on Ctrl+S or Shift+Esc
    /// (a terminal also keeps plain Esc for the shell; the AI field also leaves on Esc).
    /// Entered with `Ctrl+V` (or `i` on a terminal / the `:ai` field).
    Passthrough,
    /// hjkl resize the window; Esc exits. Entered with `:resize`.
    Resize,
    /// hjkl move the window across the desktop; Esc exits. Entered with `:move`.
    Move,
    /// Repeatable pane-resize: hjkl slide the focused pane's dividers, over and over,
    /// until Esc/another key or a short idle timeout. Entered with Ctrl+W then
    /// Shift+H/J/K/L so you don't re-press the chord for each nudge.
    PaneResize,
    /// Move-pane: the focused pane is highlighted yellow and hjkl swap it with its
    /// neighbours to rearrange the split; Enter commits, Esc reverts to the original
    /// arrangement. Entered with `Ctrl+W` then a tab number (pull another tab into the
    /// split) or `Ctrl+W m` (grab the focused pane). See [`pane_move_orig`](App::pane_move_orig).
    PaneMove,
    /// Link hints are shown; typed characters select one. Entered with `f`.
    Hint,
    /// Vim scrolling is locked to the container selected by `s`; Escape releases it.
    Scroll,
    /// Caret/visual selection inside the current scroll target; returns to Scroll.
    ScrollCaret,
    /// Find-in-page: `/` opened a search prompt. Typing searches live; Enter keeps
    /// the highlights and returns to Normal (where `n`/`N` step through matches).
    Find,
    /// Caret/visual browsing on a WEB tab (`v`/`V`): the shell forwards vim motions
    /// to an injected page caret that moves/extends a real DOM Selection; `y` yanks,
    /// `Esc` collapses then exits. (Engine-free read tabs use `NativeRead.caret`.)
    Caret,
    /// The bar asks a yes/no question for the engine — a site's permission request, or
    /// whether to save a download: y/Enter yes, n/Esc no. See [`ask_next`](App::ask_next).
    Ask,
}

pub(crate) struct App {
    /// The focused browser window: the same window as `frames[focused].window`,
    /// swapped when focus moves to another frame. Redraws, focus and sizing that
    /// follow the keyboard go here.
    pub(crate) window: Rc<Window>,
    /// The browser's windows (see [`crate::frame`]): the first, plus any `:detach`ed.
    pub(crate) frames: Vec<crate::frame::Frame>,
    /// Which of `frames` has the keyboard.
    pub(crate) focused: usize,
    /// The id the next new window gets (see [`Frame::id`](crate::frame::Frame::id)).
    pub(crate) next_frame_id: u64,
    /// Windows to create once the current event is done (they need the event loop).
    pub(crate) frame_requests: Vec<crate::frame::FrameRequest>,
    /// A window being carried by its tab, following the pointer (see `detach.rs`).
    pub(crate) carry: Option<crate::frame::Carry>,
    /// Windows a restored session saved, made on the next event (they need the loop).
    pub(crate) pending_frames: Vec<crate::frame::PendingFrame>,
    pub(crate) painter: Painter,
    pub(crate) proxy: EventLoopProxy<UserEvent>,

    pub(crate) mode: ModeKind,
    /// The command bar's editable line (`:` commands, `/` searches), with its caret
    /// and selection.
    pub(crate) cmdline: crate::cmdline::LineEdit,
    /// Accumulated label characters while in Hint mode.
    pub(crate) hint_input: String,
    /// What the current hint does with its target: follow it (`f`), open it in a
    /// new tab (`F`, or a label char typed uppercase mid-pick), or copy its
    /// address (`yf`). Badges carry the cue — UPPERCASE for new-tab, cyan for copy.
    pub(crate) hint_act: crate::hints::HintAct,
    /// Placed hint labels for an engine-free read tab (web tabs hint via JS).
    pub(crate) native_hints: Vec<NativeHint>,
    /// The command bar's status message; it clears itself after a few seconds (the
    /// event loop wakes then and calls [`expire_status_flash`](Self::expire_status_flash)).
    pub(crate) status: crate::status::Status,
    /// The tab that was active just before the `:ai` tab was summoned, so closing the
    /// AI tab returns there (rather than to a stray blank pane). `None` = the welcome
    /// screen. See [`hide_ai_tab`](Self::hide_ai_tab).
    pub(crate) ai_prev_active: Option<usize>,
    /// Session log: every status message, warning and error (text + level + the
    /// command that triggered it + a wall-clock timestamp), newest last. Read with
    /// `:msg` (everything), `:warn` and `:err`; capped to avoid unbounded growth.
    pub(crate) log: Vec<LogEntry>,
    /// The command line currently executing (`:open foo`), so a failure it raises
    /// can be attributed to it in the error log. `None` outside `run_command`.
    pub(crate) current_command: Option<String>,
    /// Find-in-page state (the `/` search and its matches).
    pub(crate) find: FindState,
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active: Option<usize>,
    /// Current keyboard modifier state (tracked via ModifiersChanged).
    pub(crate) modifiers: ModifiersState,
    /// When true, new tabs are opened with JavaScript disabled.
    pub(crate) nojs: bool,
    /// Ad blocking: on/off, the flag shared with
    /// every tab. Changed through [`set_adblock`](Self::set_adblock) so open
    /// tabs follow; persisted.
    pub(crate) adblock: crate::adblock::Adblock,
    /// Monotonic request token: stale extension-list responses must not replace a
    /// newer picker. Each picker owns its source view and its own cached items.
    pub(crate) extension_request: u64,
    /// This session's downloads and the "save it?" questions still to ask (`:downloads`).
    pub(crate) downloads: crate::downloads::Downloads,
    /// Sites' permission requests still to ask about (see `prompts`).
    pub(crate) permissions: crate::prompts::Permissions,
    /// The uBlock-style network blocklist engine ([`blocklist`](crate::blocklist)),
    /// shared (cloned `Arc`) into every tab's navigation handler. It blocks navigations
    /// to known ad/redirect/malware domains BY NAME — the race-free primary guard, the
    /// way Brave/uBlock do it. `None` until it finishes compiling just after launch.
    pub(crate) blocker: crate::blocklist::SharedBlocker,
    /// Live page-feature toggles ([`FEATURES_JS`](crate::FEATURES_JS)), applied to every web tab without
    /// a reload. `mute` keeps all media muted; `no_css` disables every stylesheet;
    /// `no_video` strips `<video>`/player embeds (like `:research`, but toggleable);
    /// `no_scrollbar` hides the pages' scrollbars (`:scrollbar`).
    /// Session-only (reset to off each launch) — except `no_scrollbar`, a lasting
    /// preference persisted with `:w`. (Pop-up blocking moved under `:ads`.)
    pub(crate) mute: bool,
    pub(crate) no_css: bool,
    pub(crate) no_video: bool,
    pub(crate) no_scrollbar: bool,
    /// Shell command for `:te` (program + args), set via `:config`.
    pub(crate) term_command: Vec<String>,
    /// Search-engine URL template (`%s` = query) for a non-URL `:open`. Defaults
    /// to Google; change it with `:search <template>`.
    pub(crate) search_template: String,
    /// Monotonic id for routing PTY output to the right terminal tab.
    pub(crate) next_term_id: u64,
    /// Groq API key for the `:ai` tab, loaded once at startup and persisted after
    /// the user pastes it. `None` until entered (the AI tab shows a key field).
    pub(crate) groq_key: Option<String>,
    /// Monotonic id for routing async Groq replies to the right `:ai` tab.
    pub(crate) next_ai_id: u64,
    /// Model id used by the `:ai` tab (Groq), set with `:model` and persisted.
    pub(crate) ai_model: String,
    /// Past `:ai` conversations (newest last), persisted to disk. `H`/`L` on an AI
    /// tab step through these; new AI tabs start as a fresh draft.
    pub(crate) ai_chats: Vec<crate::ai::AiChat>,
    /// Browser (chrome) zoom factor (1.0 = 100%). Scales the native chrome and the
    /// terminal font — the shell UI, not page content. Bound to `Ctrl +/-/0`.
    pub(crate) zoom: f64,
    /// Web content zoom factor (1.0 = 100%). Scales the page inside each web tab's
    /// WebView2 only, independent of the chrome/terminal [`zoom`](Self::zoom). Bound
    /// to plain `+/-` (and `Shift +/-`).
    pub(crate) content_zoom: f64,
    /// Blink state for the command-bar cursor (toggled on a timer in Command mode).
    pub(crate) cursor_on: bool,
    /// Terminal grid resizes waiting to settle (see
    /// [`sync_active_term_size`](Self::sync_active_term_size)); the event loop wakes
    /// at its deadline.
    pub(crate) term_resize: crate::term::ResizeDebounce,
    pub(crate) quit: bool,
    /// Whether `teardown` has already run. It fires from multiple places (window
    /// close, `:quit`, then `LoopDestroyed`); without this guard the second call would
    /// re-save the session with the now-cleared tab list, wiping the good snapshot.
    pub(crate) torn_down: bool,
    /// `:res` resource monitor: the previous per-pid (cpu_100ns, io_bytes) sample
    /// for computing CPU%/disk rate, and when that sample was taken. The monitor
    /// always auto-refreshes; `refresh_res` just freezes while text is selected.
    pub(crate) res_prev: std::collections::HashMap<u32, (u64, u64)>,
    pub(crate) res_at: Instant,
    /// The open glance, if any: a link floating over the page it came from
    /// (see [`crate::glance`]).
    pub(crate) glance: Option<crate::glance::Glance>,
    /// The href of the link the page pointer is currently hovering, reported live by
    /// the page bridge. Shown right-aligned in the Normal-mode command bar (like a
    /// browser status bar); `None` when the pointer isn't over a link.
    pub(crate) hover_link: Option<String>,
    /// True while a left-drag is selecting text in the command/find line (mouse
    /// highlight). Set on a press inside the bar, cleared on release.
    pub(crate) bar_dragging: bool,
    /// Horizontal scroll (px) applied to the command line on the last frame, so a
    /// mouse click in the bar can map a pixel x back to a caret byte offset.
    pub(crate) bar_cmd_scroll: i32,
    /// Normal mode, but a click on a page control (button/menu/link) left keyboard
    /// focus in the page so its popover stays open instead of being blurred shut.
    /// While set, the shell stops reclaiming focus; menu keys (arrows, Enter, Space,
    /// Tab) still reach the page, and Esc or any other key takes the keyboard back
    /// (see [`crate::shellkeys`]). Cleared the moment the shell next holds the keyboard.
    pub(crate) page_focus_yielded: bool,
    /// The view a plain `:read` asked for its live HTML; its answer is only taken
    /// while this is set, so a page can't turn itself into a read view.
    pub(crate) read_request: Option<browser_engine::ViewId>,
    /// When the page last reported a pointer press. For a short grace after it the
    /// focus-reclaim poll stands down — see [`reclaim_focus_tick`](Self::reclaim_focus_tick).
    pub(crate) page_gesture_at: Option<Instant>,
    /// The `:ai` tab id currently running a tool-call, so an async action's
    /// completion (e.g. a WebView2 data wipe) can route its confirmation back to that
    /// chat. Set only for the duration of [`ai_reply`](App::ai_reply)'s dispatch.
    pub(crate) acting_ai: Option<u64>,
    /// Persisted customization (aliases, …) the user/AI tune at runtime. Reset to
    /// defaults by [`restore_defaults`](App::restore_defaults). See [`config`](crate::config).
    pub(crate) config: crate::config::Config,
    /// The live chrome theme, resolved from `config.theme` by
    /// [`rebuild_theme`](Self::rebuild_theme). Read at paint time for the bar
    /// colours/height and accent; reset by [`restore_defaults`](Self::restore_defaults).
    pub(crate) theme: crate::draw::Theme,
    /// When passthrough was last left, so the `s` of the Ctrl+S that left it can't
    /// arrive a beat later as a Normal-mode `s` (scroll hints). See
    /// [`crate::keys::leave_chord_straggler`].
    pub(crate) left_passthrough_at: Option<Instant>,
    /// When the terminal cursor's blink cycle last restarted: typing, output and
    /// focus restart it with the cursor showing, and it stops blinking (stays shown)
    /// [`BLINK_TIMEOUT`](crate::term::BLINK_TIMEOUT) after.
    pub(crate) term_blink_at: Instant,
    /// Visited URLs with their visit times, most recent first. Drives command-bar
    /// autocomplete for `:open <partial>` and `:history`; persisted in the session.
    pub(crate) visited: crate::visited::Visited,
    /// Pages kept for later with `:save`, newest first — the `:saved` picker's list.
    /// Loaded once at startup and rewritten on every change, from its own file rather
    /// than the session or config (see [`bookmarks`](crate::bookmarks)), so profile
    /// switches and `:restore` leave it alone.
    pub(crate) saved: Vec<crate::bookmarks::Bookmark>,
    /// Recently-closed restorable tabs (kind + url), newest last. `U` /
    /// Ctrl+Shift+T pops the most recent and reopens it. Internal pages (the error/
    /// res/version vim tabs, `browser://…`) are never recorded.
    pub(crate) closed_tabs: Vec<crate::layout::ClosedTab>,
    /// tmux-style tab-strip "windows": one pane tree per tab-bar entry, each tiling
    /// the content band with leaves that reference distinct tab indices. A standalone
    /// (unsplit) tab is a lone `Leaf`; `:split`/`:vsplit` grows the ACTIVE window's
    /// tree with a new pane rather than adding a strip entry — so a split's panes are
    /// "contained in one tab", like tmux. The active window is the one whose tree holds
    /// the active tab (see [`active_entry`](Self::active_entry)); the `:ai` singleton
    /// has no window (it overlays the whole band when summoned). Every non-AI tab is a
    /// leaf in exactly one window.
    pub(crate) entries: Vec<PaneNode>,
    /// Last focused pane in each window, retained while another window is shown.
    pub(crate) pane_focus: crate::panes::PaneFocus,
    /// The Normal-mode prefix key (`Ctrl+W` or `y`) waiting for its second key, and
    /// when it was pressed. The next key consumes it, or it's dropped once older than
    /// [`KeyPrefix::timeout`].
    pub(crate) pending_prefix: Option<(KeyPrefix, Instant)>,
    /// Layout changes `U` can undo and `R` redo.
    pub(crate) layout_history: crate::layout::LayoutHistory,
    /// A newer release found by an update check, shown in the status bar until
    /// installed (`:update install`).
    pub(crate) update_available: Option<crate::update::Release>,
    /// An update downloaded in the background (`auto` mode), installed when the
    /// browser quits.
    pub(crate) staged_update: Option<crate::update::Staged>,
    /// `:update install` is downloading the update right now, so running it again
    /// says so instead of starting a second download.
    pub(crate) update_installing: bool,
    /// Mode, active tab and tab count as last written to the diagnostic log, so the
    /// event loop can log each change once, wherever it came from.
    pub(crate) logged_state: (ModeKind, Option<usize>, usize),
    /// Until when the bar says the staged update installs when you quit; it clears
    /// itself like a status message (the event loop wakes then and calls
    /// [`expire_staged_note`](Self::expire_staged_note)).
    pub(crate) staged_note_until: Option<Instant>,
    /// This process was launched with `--scratch`: a throwaway slate for poking at a
    /// dev build. Run-scoped and never persisted — it redirects
    /// [`current_session_path`](Self::current_session_path) to its own file, so
    /// neither the live session, a profile, nor the `:scratch` slate can be written.
    pub(crate) cli_scratch: bool,
    /// Last keypress handled in [`PaneResize`](ModeKind::PaneResize) mode; the mode
    /// auto-exits once this ages past [`PANE_RESIZE_TIMEOUT`].
    pub(crate) pane_resize_at: Instant,
    /// While in [`PaneMove`](ModeKind::PaneMove): a snapshot of `(windows, active)` taken
    /// when the pane was grabbed, so Esc can restore the exact prior arrangement (undoing
    /// both a pulled-in tab and any swaps). `None` outside move mode.
    pub(crate) pane_move_orig: Option<(Vec<PaneNode>, Option<usize>)>,
    /// Cached by `refresh_visibility()`: the focused pane shows a webview, which can
    /// trap keyboard focus on click — arms the fast (300 ms) focus backstop.
    pub(crate) active_pane_is_webview: bool,
    /// Cached by `refresh_visibility()`: a webview is visible in some *non-focused*
    /// pane. It can still steal focus on a stray click, but that's rare — a slow
    /// (1 s) backstop tier is enough, so a focused native pane stays near-idle.
    pub(crate) background_webview_visible: bool,
    /// Scrollback lines kept per terminal (memory scales with it; see
    /// [`pty_term::DEFAULT_SCROLLBACK`](crate::pty_term::DEFAULT_SCROLLBACK)).
    pub(crate) term_scrollback: usize,
    /// The live `:te` terminal style (fg/bg + ANSI palette), resolved from
    /// `config.term` by [`rebuild_term_style`](Self::rebuild_term_style).
    pub(crate) term_style: crate::pty_term::TermStyle,
    /// A dedicated painter for terminal grids when `config.term` sets a custom font
    /// and/or size; `None` = terminals render with the UI painter as before. Its px
    /// tracks the browser zoom (see [`set_zoom`](Self::set_zoom)). Use
    /// [`term_paint`](Self::term_paint) to read whichever applies.
    pub(crate) term_painter: Option<crate::draw::Painter>,
    /// Set while an `H`/`L` history replay is reopening a page in place, so the
    /// synchronous navigation paths ([`place_tab`](Self::place_tab)) don't re-record
    /// the page being left (the stacks were already adjusted by [`history`](Self::history)). The
    /// asynchronous read path is gated separately by `ReadReady.record`.
    pub(crate) nav_replaying: bool,
    /// Pending vi find-char in a terminal's copy mode: `(forward, till)` while
    /// waiting for the target character after `f`/`F`/`t`/`T`. The next key is the
    /// target; cleared once consumed (or on Esc). See [`key_term_vi`](App::key_term_vi).
    pub(crate) term_find_pending: Option<(bool, bool)>,
    /// A hidden, blank webview held ONLY to keep the WebView2 browser process (and so
    /// the whole live profile: session cookies, rotating auth tokens, service workers,
    /// warm caches) alive while a profile switch tears every tab down and rebuilds it.
    /// See [`hold_engine`](Self::hold_engine) / [`release_engine`](Self::release_engine).
    /// `None` outside a switch — and for the duration of `:scratch`, which is a detour
    /// you're expected to come back from.
    pub(crate) engine_keepalive: Option<Box<dyn EngineView>>,
    /// The terminal id of the editor tab a bare `:theme` opened on config.toml, if
    /// one is live: when that terminal closes, the config is re-read and applied
    /// (the edit → save → quit loop). See [`edit_theme_config`](App::edit_theme_config).
    pub(crate) config_edit_term: Option<u64>,
    /// The query of a scheme download currently in flight, so a repeated
    /// `install_scheme` (e.g. the AI calling twice in one turn) is rejected instead
    /// of double-downloading. Cleared by [`finish_scheme_install`](App::finish_scheme_install).
    pub(crate) installing_scheme: Option<String>,
    /// The last terminal find-char (`target, forward, till`) so `;`/`,` can repeat it
    /// (in the same / opposite direction), like vim.
    pub(crate) term_last_find: Option<(char, bool, bool)>,
    /// The terminal tab a left-drag is currently selecting in, with the pane rect the
    /// drag started over. Held for the whole gesture so the selection keeps extending
    /// when the pointer wanders outside that pane (or off the window).
    /// See [`term_select_start`](App::term_select_start).
    pub(crate) term_drag: Option<(usize, PaneRect)>,
    /// Click-streak tracker for the terminal's double/triple-click selection:
    /// `(when, x, y, count)` of the last press. A press near the same spot within
    /// [`MULTI_CLICK`](crate::term::MULTI_CLICK) grows `count` (2 = word, 3 = line).
    pub(crate) term_clicks: Option<(Instant, f64, f64, u8)>,
    /// A mouse button whose press went to a terminal program (it reads the mouse),
    /// so its drag and release go there too. See
    /// [`term_mouse_press`](App::term_mouse_press).
    pub(crate) term_mouse_held: Option<crate::term::TermMouseHeld>,
    /// The terminal and cell the last button-less motion report named, so a program
    /// tracking every motion (DEC 1003) hears once per cell crossed.
    pub(crate) term_mouse_hover: Option<(usize, (u32, u32))>,
    /// Wheel movement over a terminal not yet turned into whole lines or notches
    /// (a precision touchpad sends fractions). See [`take_wheel_steps`](crate::term::take_wheel_steps).
    pub(crate) term_wheel_acc: f64,
    /// The terminal and link the pointer is over while Ctrl is held (drawn underlined).
    pub(crate) term_link_hover: Option<(
        usize,
        (
            alacritty_terminal::index::Point,
            alacritty_terminal::index::Point,
        ),
    )>,
    /// Hint mode was entered from a terminal's Passthrough (Ctrl+Shift+O): Esc goes
    /// back to typing in it.
    pub(crate) hint_back_to_passthrough: bool,
    /// Text an input method just committed (and when), so the same characters
    /// arriving again as key events aren't typed twice. See
    /// [`is_ime_echo`](App::is_ime_echo).
    pub(crate) ime_committed: Option<(String, Instant)>,
    /// Where the IME composition window was last placed (window pixels).
    pub(crate) ime_pos: Option<(i32, i32)>,
    /// When the window was last painted, for pacing output-driven repaints.
    pub(crate) last_draw: Instant,
    /// A repaint terminal output asked for, held until this frame slot (see
    /// [`request_term_redraw`](App::request_term_redraw)).
    pub(crate) term_redraw_at: Option<Instant>,
    /// True while the browser is frozen (`:freeze`): every web tab's view is dropped so
    /// the engine exits; the content band shows a frozen notice instead of
    /// the pages. `:unfreeze` rebuilds them. See [`freeze`](crate::freeze).
    pub(crate) frozen: bool,
    /// How long each hidden web tab has been off screen, and which are asleep.
    pub(crate) sleep_clock: crate::sleep::SleepClock,
    /// The browser's own running downloads (an update, an engine), for the status bar.
    pub(crate) transfers: crate::progress::Transfers,
    /// The engines ticked on the open engine picker (`engines::picker`).
    pub(crate) engine_picks: Vec<&'static str>,
    /// True while a session restore is placing its tabs: [`TabContent::Unloaded`](crate::tabs::TabContent::Unloaded) tabs
    /// stay unbuilt even as each one briefly becomes the active tab, so only the tabs
    /// actually on screen once the restore lands load their pages.
    pub(crate) defer_tab_loads: bool,
    /// The HUD (tab strip / sidebar + command bar) is hidden with `;` — see
    /// [`chrome_hidden`](App::chrome_hidden). Not saved: a fresh launch shows it.
    pub(crate) hud_hidden: bool,
}

/// Put `text` on the system clipboard (best-effort; failures are ignored).
pub(crate) fn clipboard_set(text: &str) {
    if let Ok(mut cb) = arboard::Clipboard::new() {
        let _ = cb.set_text(text.to_string());
    }
}

/// Read UTF-8 text from the system clipboard, or `None` if unavailable/non-text.
pub(crate) fn clipboard_get() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

/// Wall-clock now as Unix-epoch seconds (UTC) — the stamp for visited-history
/// entries and the reference point for `:clear … <period>` time windows.
pub(crate) fn now_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Format a "quick maths" result: drop the decimal point for whole numbers,
/// otherwise show up to 6 decimal places with trailing zeros trimmed.
pub(crate) fn format_number(n: f64) -> String {
    if n == n.trunc() && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        let s = format!("{n:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

impl App {
    pub(crate) fn inner(&self) -> (u32, u32) {
        let s = self.frames[self.focused].window.inner_size();
        (s.width.max(1), s.height.max(1))
    }

    /// Scale a base (zoom-1.0) pixel metric by the current zoom factor.
    pub(crate) fn scaled(&self, base: u32) -> u32 {
        (base as f64 * self.zoom).round().max(1.0) as u32
    }

    /// Whether the window is in borderless fullscreen (`:f` / `:fullscreen`).
    pub(crate) fn is_fullscreen(&self) -> bool {
        self.window.fullscreen().is_some()
    }

    /// Whether the native chrome (tab bar + command/status bar) is hidden right now.
    ///
    /// `;` (the HUD toggle) decides — window fullscreen (`:f`) doesn't hide anything by
    /// itself. Hidden, it stays hidden through the modes whose state shows on the page
    /// itself (typing in a field, hints, the page caret), so the page doesn't jump each
    /// time one starts. The bar comes back for typing in it (`:`, `/`) and for anything
    /// else whose state only the bar shows — above all passthrough, so on a fullscreen
    /// video the `[PASS]` tag still tells you keys are going to the page.
    ///
    /// The one automatic case is a PAGE going fullscreen (YouTube's fullscreen button):
    /// the video fills the screen without bars in Normal mode, as in any browser.
    pub(crate) fn chrome_hidden(&self) -> bool {
        match self.mode {
            ModeKind::Normal => {
                self.hud_hidden
                    || (self.frames[self.focused].fs_from_page
                        && self.is_fullscreen()
                        && self.config.setting("ui.page_fullscreen_hides_bars"))
            }
            ModeKind::Insert | ModeKind::Hint | ModeKind::Caret => self.hud_hidden,
            _ => false,
        }
    }

    /// `;` — hide or show the HUD (tab strip / sidebar and command bar) and refit the
    /// panes to the space it frees or takes.
    pub(crate) fn toggle_hud(&mut self) {
        self.hud_hidden = !self.hud_hidden;
        self.relayout_active();
        self.window.request_redraw();
    }

    /// Width of the vertical tab sidebar: 0 unless the tabs are on the side
    /// (`:sidebar`), a tab is open, and the chrome is showing. At most half the window,
    /// so a tiny window still has room for the page.
    pub(crate) fn sidebar_w(&self) -> u32 {
        if !self.theme.sidebar || self.entries.is_empty() || self.chrome_hidden() {
            0
        } else {
            self.scaled(SIDEBAR_W).min(self.inner().0 / 2)
        }
    }

    /// Command/status bar height at the current zoom (0 when chrome is hidden).
    pub(crate) fn bar_h(&self) -> u32 {
        if self.chrome_hidden() {
            0
        } else {
            // Apply the theme's bar-height multiplier on top of the zoom scaling, with a
            // small floor so a tiny percent can't make the bar unusable.
            let base = self.scaled(BAR_H) as f32;
            ((base * self.theme.bar_scale).round() as u32).max(12)
        }
    }

    /// Re-resolve the live [`Theme`](crate::draw::Theme) from `config.theme` — called at
    /// startup and after any appearance change or `:restore`. A garbled colour string is
    /// ignored per-field (that slot keeps its default), so a bad value never blanks the UI.
    pub(crate) fn rebuild_theme(&mut self) {
        let mut t = crate::draw::Theme::default();
        let tc = &self.config.theme;
        if let Some(pct) = tc.bar_height_pct {
            t.bar_scale = (pct as f32 / 100.0).clamp(0.5, 3.0);
        }
        if let Some(c) = tc.bar_bg.as_deref().and_then(crate::draw::parse_color) {
            t.bar_bg = c;
        }
        if let Some(c) = tc.bar_fg.as_deref().and_then(crate::draw::parse_color) {
            t.bar_fg = c;
        }
        if let Some(c) = tc.accent.as_deref().and_then(crate::draw::parse_color) {
            t.accent = c;
        }
        if let Some(c) = tc.bg.as_deref().and_then(crate::draw::parse_color) {
            t.bg = c;
        }
        t.sidebar = tc.tabs.as_deref() == Some("side");
        self.theme = t;
    }

    /// The base (zoom-1.0) px size for the terminal font: the configured override,
    /// or the UI font size so terminals match the chrome by default.
    pub(crate) fn term_base_px(&self) -> f32 {
        self.config.term.font_px.unwrap_or(BASE_PX).clamp(6.0, 72.0)
    }

    /// Re-resolve the `:te` terminal style (colours + optional custom font/size) from
    /// `config.term` — called at startup and after `theme`/`:restore`. Like
    /// [`rebuild_theme`](Self::rebuild_theme), every bad field degrades to its default
    /// (an uninstalled font falls back to the built-in face at the configured size)
    /// so a stale config never breaks the terminal. Ends by re-fitting every visible
    /// terminal grid, since the cell size may have changed.
    pub(crate) fn rebuild_term_style(&mut self) {
        let tc = &self.config.term;
        // Built-in schemes first, then the downloaded ones (`install_scheme`).
        let mut st = tc
            .scheme
            .as_deref()
            .and_then(|n| {
                crate::pty_term::scheme(n).or_else(|| crate::config::load_custom_scheme(n))
            })
            .unwrap_or_default();
        if let Some(c) = tc.bg.as_deref().and_then(crate::draw::parse_color) {
            st.bg = c;
        }
        if let Some(c) = tc.fg.as_deref().and_then(crate::draw::parse_color) {
            st.fg = c;
        }
        self.term_style = st;
        self.term_painter = if tc.font.is_none() && tc.font_px.is_none() {
            None // no override: terminals share the UI painter (and its zoom) as before
        } else {
            let path = tc.font.as_deref().and_then(crate::draw::find_font);
            let px = self.term_base_px() * self.zoom as f32;
            crate::draw::Painter::with_primary(path.as_deref(), px).ok()
        };
        self.sync_active_term_size();
        self.window.request_redraw();
    }

    /// Tab-bar height: present only while at least one *visible* tab is open and chrome
    /// is shown. The background `:ai` singleton doesn't appear in the strip, so a lone
    /// hidden AI tab leaves the bar at zero height (welcome screen stays clean).
    pub(crate) fn tab_bar_h(&self) -> u32 {
        // The strip shows one entry per window; with none (only the AI overlay, or
        // nothing open) it collapses to zero height so the welcome screen stays clean.
        let no_visible_tabs = self.entries.is_empty();
        if no_visible_tabs || self.chrome_hidden() || self.theme.sidebar {
            0
        } else {
            self.scaled(TAB_BAR_H)
        }
    }

    /// Bounds for a content webview: full width, between the tab bar and command bar.
    pub(crate) fn content_rect(&self) -> RectPx {
        let (w, h) = self.inner();
        let top = self.tab_bar_h();
        let side = self.sidebar_w();
        RectPx {
            x: side as i32,
            y: top as i32,
            w: w.saturating_sub(side).max(1),
            h: h.saturating_sub(top + self.bar_h()),
        }
    }

    pub(crate) fn on_resize(&mut self, _w: u32, _h: u32) {
        self.refresh_visibility();
        self.window.request_redraw();
    }

    /// Re-fit every visible web pane to the current chrome layout and repaint. Called
    /// on transitions that change which bars are visible without resizing the window —
    /// entering/leaving the command bar while fullscreen — so pages grow to fill the
    /// freed space (or shrink to make room for the bar).
    pub(crate) fn relayout_active(&mut self) {
        self.refresh_visibility();
    }

    /// Top/bottom y of the FOCUSED pane (the whole content band when not split) —
    /// drives the active tab's scroll clamp, hint placement, and terminal rows.
    pub(crate) fn content_y_bounds(&self) -> (i32, i32) {
        let r = self.focused_pane_rect();
        (r.y, r.y + r.h)
    }

    /// Visible height of the content band, in px (>= 1).
    pub(crate) fn content_view_h(&self) -> i32 {
        let (top, bottom) = self.content_y_bounds();
        (bottom - top).max(1)
    }

    /// How many text `(columns, rows)` fit in the focused pane, at least 1×1: the
    /// viewport a vim buffer or the read caret scrolls within (monospace cells,
    /// matching the 8px side margins the panes are painted with).
    pub(crate) fn focused_text_grid(&self) -> (usize, usize) {
        let w = self.focused_pane_rect().w.max(1);
        let cw = self.painter.measure("M").max(1);
        let line_h = self.painter.line_height().max(1);
        let cols = (((w as usize).saturating_sub(16)) / cw).max(1);
        let rows = (self.content_view_h() as usize / line_h).max(1);
        (cols, rows)
    }

    /// (Re)build the active read tab's native layout when the width, zoom, or the
    /// document itself changed; then clamp the scroll to the new content height.
    /// Cheap no-op when the cache is still valid (called every frame).
    pub(crate) fn refresh_read_layout(&mut self) {
        let px = self.painter.px();
        let max_chars = self.config.read_max_chars();
        // Lay out every visible read pane to ITS pane width (so a split read tab
        // wraps to its column); with no split this is just the active read tab.
        let (panes, _) = self.pane_layout();
        for (tab, rect) in panes {
            let is_read = matches!(self.tabs.get(tab), Some(t) if t.native().is_some());
            if !is_read {
                continue;
            }
            let cw = rect.w;
            let view = rect.h;
            // Split borrow: `painter` and this tab's `native` are disjoint fields.
            let painter = &self.painter;
            let nr = self.tabs[tab].native_mut().unwrap();
            if !nr.dirty && nr.layout_w == cw && (nr.layout_px - px).abs() < f32::EPSILON {
                continue;
            }
            // Leave an 8px margin on each side (matches the draw offset).
            nr.layout = read_view::layout(&nr.doc, cw - 16, max_chars, painter);
            nr.layout_w = cw;
            nr.layout_px = px;
            nr.dirty = false;
            // Re-wrapping changed the visual lines: refresh the caret's grid in place,
            // keeping its cursor/selection (clamped) so caret mode survives resize/zoom.
            if let Some(caret) = nr.caret.as_mut() {
                caret.set_lines(nr.layout.text_lines().to_vec());
            }
            if let Some(text) = nr.jump.take() {
                if let Some(row) = nr
                    .layout
                    .text_lines()
                    .iter()
                    .position(|l| l.contains(&text))
                {
                    nr.scroll = row as i32 * nr.layout.line_h;
                }
            }
            if let Some(fragment) = nr.anchor.take() {
                let line = nr.doc.anchor_block(&fragment);
                if let Some(&line) = line.and_then(|b| nr.layout.block_lines.get(b)) {
                    nr.scroll = line as i32 * nr.layout.line_h;
                }
            }
            let max = (nr.layout.height - view).max(0);
            nr.scroll = nr.scroll.clamp(0, max);
        }
    }

    // --- zoom -----------------------------------------------------------------

    pub(crate) fn zoom_by(&mut self, steps: i32) {
        self.set_zoom(self.zoom + steps as f64 * ZOOM_STEP);
    }

    pub(crate) fn zoom_reset(&mut self) {
        self.set_zoom(1.0);
    }

    /// Set the browser (chrome) zoom and apply it to the native layers: the chrome
    /// font (painter). Native terminals scale with the painter too — their grid is
    /// re-sized to the new cell count on the next draw (`sync_active_term_size`).
    /// Bar/tab-bar heights scale, so every visible pane is re-laid-out to fit. Web
    /// page content is *not* touched here — that's [`set_content_zoom`](Self::set_content_zoom).
    pub(crate) fn set_zoom(&mut self, factor: f64) {
        let z = ((factor.clamp(ZOOM_MIN, ZOOM_MAX)) * 100.0).round() / 100.0;
        self.zoom = z;
        self.painter.set_px(BASE_PX * z as f32);
        // The custom terminal painter (if any) tracks the same zoom on its own base size.
        let term_px = self.term_base_px() * z as f32;
        if let Some(tp) = &mut self.term_painter {
            tp.set_px(term_px);
        }
        // Tab/command bars changed height → refit every visible pane. This must go
        // through `refresh_visibility` (not a single `set_bounds` on the active
        // webview to the whole content band): under a split the active webview only
        // owns its pane's rect, so bounding it to the full band overlapped the other
        // panes and effectively unsplit the view until the next relayout.
        self.refresh_visibility();
        self.set_status(format!("browser zoom {}%", (z * 100.0).round() as i32));
        self.window.request_redraw();
    }

    pub(crate) fn content_zoom_by(&mut self, steps: i32) {
        self.set_content_zoom(self.content_zoom + steps as f64 * ZOOM_STEP);
    }

    pub(crate) fn content_zoom_reset(&mut self) {
        self.set_content_zoom(1.0);
    }

    /// Set the web-content zoom and apply it to every web tab's WebView2. This only
    /// scales page content — the chrome/terminal font is the separate browser
    /// [`zoom`](Self::zoom), so the bars don't move and no relayout is needed.
    pub(crate) fn set_content_zoom(&mut self, factor: f64) {
        let z = ((factor.clamp(ZOOM_MIN, ZOOM_MAX)) * 100.0).round() / 100.0;
        self.content_zoom = z;
        for tab in &self.tabs {
            if let Some(wv) = tab.webview() {
                let _ = wv.zoom(z);
            }
        }
        self.set_status(format!("content zoom {}%", (z * 100.0).round() as i32));
        self.window.request_redraw();
    }

    /// Pull keyboard focus back to the shell window. After a click, the top-level
    /// window is still foreground (only the *child* webview HWND grabbed keyboard
    /// focus), and tao's `set_focus` is a no-op when already foreground — so we
    /// must `SetFocus` the parent HWND directly to take the keyboard off the child.
    #[cfg(windows)]
    pub(crate) fn reclaim_shell_focus(&self) {
        use tao::platform::windows::WindowExtWindows;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
        let hwnd = self.window.hwnd();
        unsafe {
            let _ = SetFocus(Some(HWND(hwnd as *mut core::ffi::c_void)));
        }
    }

    #[cfg(not(windows))]
    pub(crate) fn reclaim_shell_focus(&self) {
        self.window.set_focus();
    }

    /// Start or stop the focus trace (see [`crate::focus_trace`]) to match the
    /// `log.focus` setting.
    pub(crate) fn apply_focus_trace(&self) {
        #[cfg(windows)]
        let root = {
            use tao::platform::windows::WindowExtWindows;
            self.window.hwnd()
        };
        #[cfg(not(windows))]
        let root = 0;
        crate::focus_trace::apply(root, self.config.setting("log.focus"));
    }

    /// Backstop for the click-focus trap (TODO #1). In Normal mode the shell must
    /// own the keyboard, but a click can hand keyboard focus to the webview child
    /// and lock the user out of shell keys (`:` / `Esc` / `hjkl`) until they alt-tab.
    /// The injected `BRIDGE_JS` bounces most clicks back immediately, but it misses
    /// cases — clicks inside cross-origin iframes (no `window.ipc` there) and
    /// re-steals within its throttle window. This runs on a low-frequency timer
    /// (only while a web tab is active in Normal mode) and pulls focus back whenever
    /// we're the foreground app yet the shell window doesn't hold keyboard focus.
    /// No-op when we already have focus, so it's idle the rest of the time.
    #[cfg(windows)]
    pub(crate) fn reclaim_focus_tick(&self) {
        use tao::platform::windows::WindowExtWindows;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        // A click on a page control deliberately left focus in the page so its menu
        // stays open; don't fight that. The page hands the keyboard back on
        // the first key that isn't for the menu.
        if self.page_focus_yielded {
            return;
        }
        // A pointer press is in progress (or just was). Reclaiming focus in the middle
        // of a gesture blurs the page under the user's finger, which cancels whatever
        // popover the pressed control was opening. The bridge's click-time report
        // decides who should hold the keyboard a few ms later, so just stand down until
        // then — this poll is only the backstop for pages the bridge can't reach
        // (cross-origin iframes, no-JS tabs), and those never report a gesture at all.
        if self
            .page_gesture_at
            .is_some_and(|t| t.elapsed() < GESTURE_GRACE)
        {
            return;
        }
        let hwnd = HWND(self.window.hwnd() as *mut core::ffi::c_void);
        unsafe {
            // Don't fight for focus while the user has switched to another app.
            if GetForegroundWindow() != hwnd {
                return;
            }
            // Already own keyboard focus → nothing to reclaim (the common case).
            if GetFocus() == hwnd {
                return;
            }
            let _ = SetFocus(Some(hwnd));
        }
    }

    #[cfg(not(windows))]
    pub(crate) fn reclaim_focus_tick(&self) {}

    /// Apply the cursor a page asked for under a still pointer. WebView2 sets the
    /// cursor itself on mouse input, but a change it makes while the pointer rests
    /// (YouTube hiding it in fullscreen) only shows while the page has keyboard focus,
    /// which in Normal mode is the shell. The shell's own thread can set it, so do it
    /// here; the next mouse move hands the cursor back to the page.
    #[cfg(windows)]
    pub(crate) fn sync_page_cursor(&self, hidden: bool) {
        use tao::platform::windows::WindowExtWindows;
        use windows::Win32::Foundation::{HWND, POINT};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetAncestor, GetCursorPos, GetForegroundWindow, LoadCursorW, SetCursor,
            WindowFromPoint, GA_ROOT, IDC_ARROW,
        };
        let hwnd = HWND(self.window.hwnd() as *mut core::ffi::c_void);
        unsafe {
            let mut pt = POINT::default();
            if GetForegroundWindow() != hwnd || GetCursorPos(&mut pt).is_err() {
                return;
            }
            // Only over a page: a child window of ours, not the shell's own bars.
            let under = WindowFromPoint(pt);
            if under == hwnd || GetAncestor(under, GA_ROOT) != hwnd {
                return;
            }
            let cursor = if hidden {
                None
            } else {
                LoadCursorW(None, IDC_ARROW).ok()
            };
            SetCursor(cursor);
        }
    }

    #[cfg(not(windows))]
    pub(crate) fn sync_page_cursor(&self, _hidden: bool) {}

    /// The key mode published for keys that arrive while a web page has focus (see
    /// [`crate::shellkeys`]). Terminal/AI passthrough keep the shell focused, and
    /// everything else maps to `OTHER`.
    pub(crate) fn key_mode(&self) -> u8 {
        use crate::shellkeys::*;
        match self.mode {
            // Insert is web-only, so the page always holds focus here.
            ModeKind::Insert => MODE_INSERT,
            ModeKind::Passthrough if self.active_webview().is_some() => MODE_PASSTHROUGH,
            ModeKind::Normal if self.active_webview().is_some() => MODE_NORMAL_WEB,
            _ => MODE_OTHER,
        }
    }

    /// Esc was pressed while a page control held the keyboard (yielded Normal): pull
    /// focus back to the shell (which also blurs the page, closing its menu) and clear
    /// the yield so every Normal-mode key works again.
    pub(crate) fn reclaim_from_page(&mut self) {
        self.page_focus_yielded = false;
        self.page_gesture_at = None;
        self.set_page_mode("normal");
        self.reclaim_shell_focus();
        self.window.request_redraw();
    }

    /// The OS cursor position in window client (physical) pixels — needed for
    /// pane-click routing, since CursorMoved isn't delivered while the pointer is
    /// over a child webview, leaving `cursor_pos` stale there.
    #[cfg(windows)]
    pub(crate) fn cursor_client_pos(&self) -> Option<(i32, i32)> {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut pt = POINT::default();
        unsafe { GetCursorPos(&mut pt).ok()? };
        // `inner_position` is the client area's top-left in screen (physical) pixels,
        // so subtracting it turns the screen cursor into client coordinates — matching
        // the pane rects — without needing the Win32 GDI feature for ScreenToClient.
        let origin = self.window.inner_position().ok()?;
        Some((pt.x - origin.x, pt.y - origin.y))
    }

    #[cfg(not(windows))]
    pub(crate) fn cursor_client_pos(&self) -> Option<(i32, i32)> {
        Some((
            self.frames[self.focused].cursor_pos.0 as i32,
            self.frames[self.focused].cursor_pos.1 as i32,
        ))
    }

    /// Re-assert the current content zoom on the active web tab (e.g. after a
    /// navigation, which can reset the WebView2 zoom factor). No-op for terminal tabs.
    pub(crate) fn apply_active_zoom(&self) {
        if let Some(tab) = self.active.and_then(|i| self.tabs.get(i)) {
            if tab.term().is_none() {
                if let Some(wv) = tab.webview() {
                    let _ = wv.zoom(self.content_zoom);
                }
            }
        }
    }

    // --- tab access -----------------------------------------------------------

    pub(crate) fn active_webview(&self) -> Option<&dyn EngineView> {
        self.active
            .and_then(|i| self.tabs.get(i))
            .and_then(|t| t.webview())
    }

    /// Select the active web context, or the default provider's persistent context
    /// when a native page initiates a profile operation. Never fall through to a
    /// private view or an unrelated provider.
    pub(crate) fn any_webview(&self) -> Option<&dyn EngineView> {
        self.active_webview().or_else(|| {
            self.tabs.iter().filter_map(|t| t.webview()).find(|view| {
                view.identity().provider == self.default_engine()
                    && view.identity().storage == browser_engine::StorageMode::Persistent
            })
        })
    }

    /// Mutable access to the active engine-free read tab's state, if any.
    pub(crate) fn active_native_mut(&mut self) -> Option<&mut NativeRead> {
        self.active
            .and_then(|i| self.tabs.get_mut(i))
            .and_then(|t| t.native_mut())
    }

    /// The active tab's vim text buffer, when it's a native pager page.
    pub(crate) fn active_vim(&self) -> Option<&crate::vim::TextBuffer> {
        self.tabs.get(self.active?)?.vim()
    }

    pub(crate) fn active_vim_mut(&mut self) -> Option<&mut crate::vim::TextBuffer> {
        self.tabs.get_mut(self.active?)?.vim_mut()
    }

    /// Whether the active tab is an engine-free `:error`/`:errors` vim tab.
    pub(crate) fn active_is_vim(&self) -> bool {
        self.active_vim().is_some()
    }

    pub(crate) fn active_url(&self) -> Option<&str> {
        self.active
            .and_then(|i| self.tabs.get(i))
            .map(|t| t.url.as_str())
    }

    /// The live URL of the active web tab (from WebView2, so it reflects in-page
    /// navigation), falling back to the stored URL. `None` for terminal tabs.
    pub(crate) fn current_url(&self) -> Option<String> {
        let tab = self.tabs.get(self.active?)?;
        if tab.term().is_some() {
            return None;
        }
        // Engine-free read tab: the stored url is the canonical document URL.
        let Some(wv) = tab.webview() else {
            return Some(tab.url.clone());
        };
        if let Ok(u) = wv.url() {
            if u.starts_with("http") {
                return Some(u);
            }
        }
        Some(tab.url.clone())
    }

    /// Refresh the stored URL of the active web tab from its live WebView2 URL,
    /// so the status bar tracks navigation. Skips terminal/internal/html tabs
    /// (their live URL is a data:/about: URL, not a real address).
    pub(crate) fn refresh_active_url(&mut self) {
        self.refresh_active_url_record(true);
    }

    /// [`refresh_active_url`](Self::refresh_active_url) with control over back-stack
    /// recording: `record = false` only syncs the shown URL (a `replaceState` rewrite
    /// isn't a page worth returning to).
    pub(crate) fn refresh_active_url_record(&mut self, record: bool) {
        if let Some(index) = self.active {
            self.refresh_tab_url_record(index, record);
        }
    }

    pub(crate) fn refresh_tab_url_record(&mut self, index: usize, record: bool) {
        let mut visited = None;
        if let Some(tab) = self.tabs.get_mut(index) {
            // A source view doesn't navigate, and WebView2 reports its address without
            // the `view-source:` prefix, which would turn it back into the page.
            if tab.term().is_some() || tab.url.starts_with("view-source:") {
                return;
            }
            let Some(wv) = tab.webview() else { return };
            if let Ok(u) = wv.url() {
                if u.starts_with("http") {
                    // A changed live URL is a real in-webview navigation (clicked
                    // link, form submit, redirect): push the page being left onto
                    // the back stack so `H` returns to it — unless this is the open's
                    // own landing (`settling`), which would record a phantom entry.
                    if u != tab.url {
                        // Private tabs promise no trace, so their addresses stay out.
                        crate::journal::log(
                            "nav",
                            if tab.private {
                                format!("tab {index} (private) navigated")
                            } else {
                                format!("tab {index}: {} -> {u}", tab.url)
                            },
                        );
                        if tab.nav.settling {
                            tab.nav.settling = false;
                        } else if record {
                            if let Some(entry) = crate::tabs::nav_entry(tab) {
                                crate::tabs::nav_push(&mut tab.nav.back, entry);
                                tab.nav.fwd.clear();
                            }
                        }
                    } else if tab.nav.settling {
                        // The load landed EXACTLY on the stored URL — the settle is
                        // over. Without this the still-set flag would swallow the
                        // NEXT real navigation instead of recording it (the "H says
                        // no back history after one click" hole).
                        tab.nav.settling = false;
                    }
                    tab.url = u.clone();
                    // Private tabs keep the visited list untouched (no autocomplete
                    // or `:history` trace) — the URL sync above still happens.
                    if !tab.private {
                        visited = Some(u);
                    }
                }
            }
        }
        if let Some(u) = visited {
            self.record_history(&u);
        }
    }

    /// Record a visited URL for autocomplete and `:history`, stamped now.
    pub(crate) fn record_history(&mut self, url: &str) {
        if self.config.setting("history.record") {
            let cap = self.config.number("history.size") as usize;
            self.visited.record(url, now_epoch(), cap);
        }
    }

    pub(crate) fn resize_window(&self, dw: i32, dh: i32) {
        let s = self.window.inner_size();
        let w = (s.width as i32 + dw).max(240) as u32;
        let h = (s.height as i32 + dh).max(160) as u32;
        self.window
            .set_inner_size(tao::dpi::PhysicalSize::new(w, h));
    }

    pub(crate) fn move_window(&self, dx: i32, dy: i32) {
        if let Ok(p) = self.window.outer_position() {
            self.window
                .set_outer_position(tao::dpi::PhysicalPosition::new(p.x + dx, p.y + dy));
        }
    }

    /// The work area (the screen minus the taskbar) of the screen the window is on, in
    /// physical pixels: what `:resize 50%` and `:move center` measure against.
    #[cfg(windows)]
    pub(crate) fn work_area(&self) -> Option<crate::geometry::Rect> {
        use tao::platform::windows::WindowExtWindows;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };
        let hwnd = HWND(self.window.hwnd() as *mut core::ffi::c_void);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            GetMonitorInfoW(monitor, &mut info).ok().ok()?;
        }
        let r = info.rcWork;
        Some(crate::geometry::Rect {
            x: r.left,
            y: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
        })
    }

    #[cfg(not(windows))]
    pub(crate) fn work_area(&self) -> Option<crate::geometry::Rect> {
        let m = self.window.current_monitor()?;
        let (p, s) = (m.position(), m.size());
        Some(crate::geometry::Rect {
            x: p.x,
            y: p.y,
            w: s.width as i32,
            h: s.height as i32,
        })
    }

    /// Fullscreen and maximized windows ignore a new size or place: back to a normal
    /// window first.
    fn unmaximize(&mut self) {
        if self.window.fullscreen().is_some() {
            self.window.set_fullscreen(None);
            self.frames[self.focused].fs_from_page = false;
        }
        if self.window.is_maximized() {
            self.window.set_maximized(false);
        }
    }

    /// `:resize 1200x800` / `:resize 50%x80%` (see [`crate::geometry`]).
    pub(crate) fn resize_window_to(&mut self, arg: &str) {
        let (w, h) = match crate::geometry::parse_size(arg) {
            Ok(size) => size,
            Err(e) => return self.set_error(e),
        };
        let Some(work) = self.work_area() else {
            return self.set_error("can't tell how big this screen is");
        };
        self.unmaximize();
        let s = self.window.inner_size();
        let (w, h) = crate::geometry::resized((s.width as i32, s.height as i32), w, h, work);
        self.window
            .set_inner_size(tao::dpi::PhysicalSize::new(w as u32, h as u32));
        self.set_status(format!("window {w}×{h}"));
    }

    /// `:move 100 50` / `:move 10% 5%` / `:move center` (see [`crate::geometry`]).
    pub(crate) fn move_window_to(&mut self, arg: &str) {
        let to = match crate::geometry::parse_move(arg) {
            Ok(to) => to,
            Err(e) => return self.set_error(e),
        };
        let Some(work) = self.work_area() else {
            return self.set_error("can't tell where this screen is");
        };
        self.unmaximize();
        // Place what you see: Windows keeps an invisible resize border around the
        // window (outside the client area), which would leave a gap at a snapped edge.
        let (Ok(outer), Ok(inner)) = (self.window.outer_position(), self.window.inner_position())
        else {
            return self.set_error("can't tell where the window is");
        };
        let s = self.window.inner_size();
        let (x, y) = crate::geometry::moved(
            (inner.x, inner.y),
            (s.width as i32, s.height as i32),
            to,
            work,
        );
        self.window
            .set_outer_position(tao::dpi::PhysicalPosition::new(
                x - (inner.x - outer.x),
                y - (inner.y - outer.y),
            ));
        self.set_status(format!("window at {x}, {y}"));
    }

    pub(crate) fn toggle_fullscreen(&mut self) {
        use tao::window::Fullscreen;
        if self.window.fullscreen().is_some() {
            self.window.set_fullscreen(None);
        } else {
            self.window
                .set_fullscreen(Some(Fullscreen::Borderless(None)));
        }
        // A manual toggle owns the fullscreen state — clear the page-initiated flag
        // so a later page fs-exit doesn't fight it.
        self.frames[self.focused].fs_from_page = false;
        // A manual fullscreen keeps the bars (`;` hides them); a page fullscreen it
        // replaces may have hidden them, so refit explicitly — the window resize
        // usually relayouts, but not if the inner size didn't change.
        self.relayout_active();
    }

    /// Sync the window's fullscreen to the page's HTML fullscreen (YouTube's button).
    /// Entering fullscreens the window (so the page fills the screen and the bars
    /// hide); leaving exits — but only if WE entered it for the page, so a manual
    /// `:f` fullscreen isn't undone when an unrelated element leaves fullscreen.
    pub(crate) fn set_page_fullscreen(&mut self, on: bool) {
        use tao::window::Fullscreen;
        if on {
            // `ui.page_fullscreen` off: the page fills its own pane and the window
            // stays as it is.
            if !self.is_fullscreen() && self.config.setting("ui.page_fullscreen") {
                self.window
                    .set_fullscreen(Some(Fullscreen::Borderless(None)));
                self.frames[self.focused].fs_from_page = true;
                self.relayout_active();
            }
        } else if self.frames[self.focused].fs_from_page {
            self.window.set_fullscreen(None);
            self.frames[self.focused].fs_from_page = false;
            self.relayout_active();
        }
    }

    // --- commands -------------------------------------------------------------

    /// Set an informational status message (rendered dim) and log it for `:msg`.
    /// Like every status, it clears itself after
    /// [`STATUS_TIMEOUT`](crate::status::STATUS_TIMEOUT).
    pub(crate) fn set_status(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        self.record(Level::Msg, &msg);
        self.status.show(msg, Tone::Info, Instant::now());
    }

    /// Show a status message made of coloured pieces (a rendered `:ai` answer).
    pub(crate) fn flash_status_segments(&mut self, segments: Vec<(String, crate::draw::Rgb)>) {
        let text: String = segments.iter().map(|(t, _)| t.as_str()).collect();
        self.record(Level::Msg, &text);
        self.status.show_segments(segments, Instant::now());
    }

    /// Show a warning (amber) and log it for `:warn`: something went wrong around
    /// you without failing outright — a blocked pop-up, an engine helper restarting.
    pub(crate) fn set_warning(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        self.record(Level::Warn, &msg);
        self.status.show(msg, Tone::Warn, Instant::now());
    }

    /// Show `msg` in red WITHOUT logging it — for a short pointer to a failure whose
    /// detail the caller logs itself (a background `:ai` error: the bar says "see the
    /// :ai tab", `:err` gets the actual error).
    pub(crate) fn alert_status(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        crate::journal::log("status", format!("alert: {msg}"));
        self.status.show(msg, Tone::Error, Instant::now());
    }

    /// Add a message to the session log (`:msg`, and `:warn` / `:err` by level)
    /// without showing it. The same message repeated back to back is logged once.
    pub(crate) fn record(&mut self, level: Level, msg: &str) {
        if msg.trim().is_empty() {
            return;
        }
        // Every message goes to the diagnostic log, repeats included (they're timing
        // information there).
        let area = match level {
            Level::Msg => "msg",
            Level::Warn => "warn",
            Level::Err => "error",
        };
        crate::journal::log(area, msg);
        if self
            .log
            .last()
            .is_some_and(|e| e.level == level && e.message == msg)
        {
            return;
        }
        self.log.push(LogEntry {
            time: now_hms(),
            command: self.current_command.clone(),
            level,
            message: msg.to_string(),
        });
        if self.log.len() > LOG_CAP {
            let overflow = self.log.len() - LOG_CAP;
            self.log.drain(0..overflow);
        }
    }

    /// Clear a transient status flash once its deadline has passed. Called on the
    /// event-loop timer wake; a no-op until then or when no flash is pending.
    pub(crate) fn expire_status_flash(&mut self) {
        if self.status.expired(Instant::now()) {
            self.clear_status();
            self.window.request_redraw();
        }
    }

    /// "Quick maths": if the command-bar line is an arithmetic expression, return
    /// its formatted result. Gated on the presence of a maths operator so plain
    /// inputs (a lone number, a URL, a command) don't show a spurious result.
    pub(crate) fn math_preview(&self) -> Option<String> {
        let line = self.cmdline.text().trim();
        if !self.config.setting("cmdline.math") || !line.contains(['+', '-', '*', '/', '%', '^']) {
            return None;
        }
        browser_core::math_eval(line).map(format_number)
    }

    /// Clear the status line.
    pub(crate) fn clear_status(&mut self) {
        self.status.clear();
    }

    /// Record a failure: show it in the status bar (red) and log it for `:err`.
    pub(crate) fn set_error(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        self.record(Level::Err, &msg);
        self.status.show(msg, Tone::Error, Instant::now());
    }

    /// Mouse-wheel scroll. `dy_lines` > 0 means the wheel rolled up (toward older
    /// terminal output / the top of a page). Routes to the terminal's scrollback or
    /// the native read-tab scroll offset; web tabs handle the wheel themselves.
    pub(crate) fn on_wheel(&mut self, dy_lines: f64) {
        // Scroll the pane UNDER the cursor (web panes get the wheel via their own
        // HWND, so they never reach here — only native panes and the bars do).
        let Some((tab, rect)) = self.pane_at_pixel(
            self.frames[self.focused].cursor_pos.0,
            self.frames[self.focused].cursor_pos.1,
        ) else {
            return;
        };
        if self.tabs.get(tab).is_some_and(|t| t.term().is_some()) {
            self.term_wheel(tab, rect, dy_lines);
            return;
        }
        // Native read pane: scroll its own pixel offset, clamped to its pane height.
        if let Some(nr) = self.tabs.get_mut(tab).and_then(|t| t.native_mut()) {
            let dy = (-dy_lines * 80.0).round() as i32;
            if dy != 0 {
                let max = (nr.layout.height - rect.h).max(0);
                nr.scroll = (nr.scroll + dy).clamp(0, max);
                self.window.request_redraw();
            }
            return;
        }
        // AI pane: move the vim buffer's top by whole lines (and drop "follow" unless
        // we land back at the very bottom).
        let line_h = self.painter.line_height().max(1);
        if let Some(ai) = self.tabs.get_mut(tab).and_then(|t| t.ai_mut()) {
            let rows = (rect.h as usize / line_h).max(1);
            let n = ai.buf.lines.len();
            let max_top = n.saturating_sub(rows) as isize;
            let lines = (-dy_lines * 3.0).round() as isize;
            let top = (ai.buf.top as isize + lines).clamp(0, max_top.max(0)) as usize;
            ai.buf.top = top;
            ai.follow = top as isize >= max_top;
            self.window.request_redraw();
        }
    }

    /// Shut down terminals (kill shells, close PTYs, join readers) and drop every
    /// webview before exiting — so WebView2 processes and ConPTYs close cleanly
    /// rather than leaving a stuck thread that deadlocks process teardown.
    pub(crate) fn teardown(&mut self) {
        // Idempotent: only the first call tears down (see `torn_down`). The session is
        // NOT auto-saved here — saving is explicit (`:w`), vim-style, so just
        // closing the window or `:quit` leaves the last written session untouched.
        if self.torn_down {
            return;
        }
        self.torn_down = true;
        crate::journal::log(
            "exit",
            format!("shutting down with {} tabs open", self.tabs.len()),
        );
        // A downloaded update installs once this process has exited.
        self.install_staged_update();
        // Vanish NOW: dropping the webviews and joining PTY readers below can take
        // a beat, and destroying the webview children mid-way exposes the parent's
        // painted background (the "default page flashes for a second on quit" bug).
        // Hidden, the rest of the shutdown is invisible and the close feels instant.
        self.window.set_visible(false);
        // Any pinned-open engine goes with the tabs — nothing must outlive teardown and
        // keep a WebView2 process up after the window is gone.
        self.release_engine();
        for tab in &mut self.tabs {
            if let Some(session) = tab.take_term() {
                session.shutdown();
            }
        }
        self.tabs.clear();
        // Windows reference tab indices; drop them in lock-step so a stray post-quit
        // redraw can't index the now-empty tab list through a stale window.
        self.entries.clear();
        self.active = None;
        for strip in self.frames.iter_mut().filter_map(|f| f.strip.as_mut()) {
            strip.entries.clear();
            strip.active = None;
        }
        crate::journal::log("exit", "shutdown complete");
    }

    /// Write the open tabs + UI state to the current session file so the next launch
    /// restores them — `session.toml`, or the active profile / scratch stash (see
    /// [`current_session_path`](Self::current_session_path)). Explicit only: run by
    /// `:w` (vim-style) and by a profile switch, never automatically on exit.
    /// No-op during headless test runs so they don't clobber a real session.
    pub(crate) fn save_session(&self) {
        // Once quitting has started the tabs are already gone: a save now (an update
        // download finishing mid-quit did exactly this) would write an EMPTY layout
        // over the session you saved.
        if self.torn_down || std::env::var("BROWSER_TEST_QUIT_MS").is_ok() {
            crate::journal::log(
                "session",
                if self.torn_down {
                    "save refused: the browser is already shutting down (its tabs are gone)"
                } else {
                    "save skipped: headless test run"
                },
            );
            return;
        }
        let Some(path) = self.current_session_path() else {
            return;
        };
        session::save_to(&path, &self.snapshot_session());
    }

    /// Build the [`Session`](session::Session) snapshot of everything restorable:
    /// the tabs, the pane layout, the window placement and the UI state. Internal
    /// pages (`browser://…`, the `:error(s)` log) and private tabs are session-specific
    /// and skipped.
    pub(crate) fn snapshot_session(&self) -> session::Session {
        let mut tabs = Vec::new();
        let mut active = 0;
        // Maps each LIVE tab index to its position in `tabs` (the SAVED index), or `None`
        // for tabs that aren't persisted (internal pages). Used to re-express the pane
        // layout in saved-index terms so it survives the restore's re-indexing.
        let mut live_to_saved = vec![None; self.tabs.len()];
        for (i, tab) in self.tabs.iter().enumerate() {
            // Internal pages are session-specific; private tabs must leave no trace,
            // and a glance is a passing look, not a tab.
            if Some(i) == self.glance_index()
                || tab.url.starts_with("browser://")
                || (tab.vim().is_some() && tab.unavailable().is_none())
                || tab.private
            {
                continue;
            }
            let kind = if tab.term().is_some() {
                "term"
            } else if tab.read || tab.native().is_some() {
                "read"
            } else if tab.research {
                "research"
            } else if tab.nojs {
                "nojs"
            } else {
                "open"
            };
            if Some(i) == self.active {
                active = tabs.len();
            }
            live_to_saved[i] = Some(tabs.len());
            // A terminal remembers its shell's working directory (OSC report or
            // live process read — see TermSession::cwd) so restore reopens it there.
            let cwd = tab
                .term()
                .filter(|_| self.config.setting("term.restore_cwd"))
                .and_then(|s| s.cwd())
                .unwrap_or_default();
            tabs.push(session::SavedTab {
                provider: tab.provider().unwrap_or("webview2").into(),
                kind: kind.to_string(),
                url: tab.url.clone(),
                cwd,
            });
        }
        // Encode each strip entry's split tree (dropping entries whose tabs were all
        // skipped), so `:w` remembers the layout and reopening restores it. The session
        // file keeps calling them `windows`. Every window's entries go in, the first
        // window's first: detached windows reopen as tabs of the first, after its own.
        // Each other window also notes which of those entries are its own, its
        // placement and where its tabs came from, so it reopens as a window.
        let mut windows = Vec::new();
        let mut frames = Vec::new();
        for (k, frame) in self.frames.iter().enumerate() {
            let strip: &[PaneNode] = if k == self.focused {
                &self.entries
            } else {
                frame.strip.as_ref().map_or(&[], |s| s.entries.as_slice())
            };
            let mut mine = Vec::new();
            for tree in strip {
                if let Some(encoded) = crate::panes::encode_entry(tree, &live_to_saved) {
                    mine.push(windows.len());
                    windows.push(encoded);
                }
            }
            if k == 0 {
                continue;
            }
            let (Ok(p), size) = (frame.window.outer_position(), frame.window.inner_size()) else {
                continue;
            };
            let origin = frame.origin;
            frames.push(session::FrameSave {
                x: p.x,
                y: p.y,
                w: size.width,
                h: size.height,
                entries: mine,
                origin_window: origin
                    .and_then(|o| self.frames.iter().position(|f| f.id == o.frame)),
                origin_index: origin.map_or(0, |o| o.index),
            });
        }
        // Remember the first window's placement (outer position + inner size) so it
        // reopens exactly where it was.
        let first = &self.frames[0].window;
        let window = first.outer_position().ok().map(|p| {
            let s = first.inner_size();
            session::WindowGeom {
                x: p.x,
                y: p.y,
                w: s.width,
                h: s.height,
            }
        });
        let (history, history_at) = self.visited.to_saved();
        session::Session {
            // The profile this file belongs to (empty for the default session and
            // the scratch stash) — what `:profiles` lists.
            name: self.config.profile.clone().unwrap_or_default(),
            zoom: self.zoom,
            content_zoom: self.content_zoom,
            nojs: self.nojs,
            no_scrollbar: self.no_scrollbar,
            adblock_mode: self.adblock.session_name().to_string(),
            search_template: self.search_template.clone(),
            term_command: self.term_command.clone(),
            active,
            history,
            history_at,
            windows,
            window,
            frames,
            tabs,
        }
    }

    /// Reopen the tabs + UI state saved by a previous run. Read tabs are re-fetched
    /// (so they may arrive slightly out of order, since fetching is async) and
    /// terminals are reopened fresh.
    pub(crate) fn restore_session(&mut self, s: session::Session) {
        // The tabs coming back aren't "opened" for `u`.
        let paused = std::mem::replace(&mut self.layout_history.paused, true);
        self.restore_session_tabs(s);
        self.layout_history.paused = paused;
    }

    fn restore_session_tabs(&mut self, s: session::Session) {
        self.search_template = s.search_template;
        if !s.term_command.is_empty() {
            self.term_command = s.term_command;
        }
        self.visited = crate::visited::Visited::from_saved(s.history, s.history_at);
        self.nojs = s.nojs;
        // Set BEFORE the tabs are opened below, so each restored webview bakes the
        // hidden-scrollbar state into its `__featureDefaults` init script.
        self.no_scrollbar = s.no_scrollbar;
        // Adopt the saved ad-blocker state (default: on). Tabs restored below bring the
        // bundled extension to this state as they're built; here we just set the shared
        // flag (no webviews exist yet, so the full `set_adblock` sweep would be a no-op).
        self.adblock.restore(&s.adblock_mode);
        // Compared against the LIVE zoom, not 1.0: at startup that's the same thing,
        // but a profile switch must also step a zoomed-in chrome back DOWN to a
        // profile saved at 100%.
        if (s.zoom - self.zoom).abs() > f64::EPSILON {
            self.set_zoom(s.zoom);
        }
        // Web tabs restored below re-assert this via `apply_active_zoom`, but keep the
        // field in sync now so it's already correct when they're built.
        self.content_zoom = s.content_zoom.clamp(ZOOM_MIN, ZOOM_MAX);
        // Maps each SAVED tab index to the LIVE index it restored to (`None` for a tab
        // that isn't created synchronously — a `read` tab is re-fetched on a thread and
        // arrives later as its own window). Drives the pane-layout rebuild below.
        let mut saved_to_live = vec![None; s.tabs.len()];
        // Each placed tab is briefly the active one; don't let that load it. Only the
        // tabs on screen once the restore lands load (`load_shown_tabs`, at the end).
        self.defer_tab_loads = true;
        for (si, tab) in s.tabs.iter().enumerate() {
            let before = self.tabs.len();
            // Each restored tab is a NEW tab (push), so they don't replace each other.
            match tab.kind.as_str() {
                "term" => {
                    let cwd = (!tab.cwd.is_empty() && self.config.setting("term.restore_cwd"))
                        .then_some(tab.cwd.as_str());
                    self.open_terminal_at(cwd)
                }
                "read" => self.start_read(&tab.url, false, true),
                _ => self.restore_web_tab(tab),
            }
            if self.tabs.len() > before {
                saved_to_live[si] = Some(self.tabs.len() - 1);
            }
        }
        // Rebuild the saved split layout. Each opened tab currently sits in its own
        // standalone window; replace that flat list with the decoded pane trees, then
        // append a window for any tab no tree covered (belt-and-suspenders, and async
        // `read` tabs which restore standalone).
        if !s.windows.is_empty() {
            // Which rebuilt entry each saved one became (some may not decode), so the
            // saved windows below find theirs.
            let mut saved_to_entry = vec![None; s.windows.len()];
            let mut rebuilt: Vec<PaneNode> = Vec::new();
            for (pos, enc) in s.windows.iter().enumerate() {
                if let Some(tree) = crate::panes::decode_entry(enc, &saved_to_live) {
                    saved_to_entry[pos] = Some(rebuilt.len());
                    rebuilt.push(tree);
                }
            }
            // The other windows reopen once the event loop can make them; until then
            // their entries wait in the first window. Each is known by its first tab.
            self.pending_frames = s
                .frames
                .iter()
                .map(|f| crate::frame::PendingFrame {
                    geom: (f.x, f.y, f.w, f.h),
                    entries: f
                        .entries
                        .iter()
                        .filter_map(|&pos| saved_to_entry.get(pos).copied().flatten())
                        .filter_map(|e| self.tabs.get(rebuilt[e].first_leaf()).map(|t| t.id))
                        .collect(),
                    origin_window: f.origin_window,
                    origin_index: f.origin_index,
                })
                .collect();
            if !self.pending_frames.is_empty() {
                self.frame_requests
                    .push(crate::frame::FrameRequest::Restore);
            }
            let mut covered = vec![false; self.tabs.len()];
            let mut leaves = Vec::new();
            for w in &rebuilt {
                w.leaves(&mut leaves);
            }
            for l in leaves {
                if let Some(c) = covered.get_mut(l) {
                    *c = true;
                }
            }
            for (i, tab) in self.tabs.iter().enumerate() {
                if !covered[i] && tab.ai().is_none() {
                    rebuilt.push(PaneNode::Leaf(i));
                }
            }
            self.entries = rebuilt;
        }
        // Prefer the saved active tab's new index; fall back to the first tab that
        // actually opened. Nothing opened synchronously (an all-`read` session, or an
        // empty profile) leaves the focus alone — landing on index 0 could surface the
        // background `:ai` tab, which a profile switch keeps alive.
        let landing = saved_to_live
            .get(s.active)
            .copied()
            .flatten()
            .or_else(|| saved_to_live.iter().flatten().copied().next())
            .filter(|&i| i < self.tabs.len());
        self.defer_tab_loads = false;
        if let Some(active) = landing {
            self.active = Some(active);
        }
        // Builds the restored tabs that are on screen now; the rest wait until shown.
        self.refresh_visibility();
        // A bulk restore must land in Normal mode. Reopening a saved TERMINAL calls the
        // same `open_terminal` a user would (which drops straight into passthrough so
        // you can type at the shell) — but nobody asked to type here, and with a web tab
        // ending up active that left every key going to the PAGE: the "command bar is
        // frozen until I alt-tab" symptom, on any session holding a `:te` tab.
        if self.mode != ModeKind::Normal {
            self.mode = ModeKind::Normal;
            self.set_page_mode("normal");
            self.ensure_term_vi();
            self.reclaim_shell_focus();
        }
        self.clear_status();
        self.window.request_redraw();
    }
}
