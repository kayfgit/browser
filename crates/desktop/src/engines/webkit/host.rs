//! The WebKit helper (`browser --webkit-host`): loads WebKit into this process and shows
//! every WebKit page of a browser, each in a window of its own that the browser places in
//! a pane.
//!
//! WebKit starts its own processes for pages, the network and graphics; this one only has
//! the windows. Everything runs on one thread, WebKit's callbacks too, as it wants.
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    fs::File,
    io::{BufRead, Write},
    path::{Path, PathBuf},
    ptr::null,
    rc::Rc,
    sync::{Arc, Mutex},
};

use anyhow::Context;
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{GetStockObject, HBRUSH, WHITE_BRUSH},
        System::Ole::OleInitialize,
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetAncestor,
                GetClientRect, GetForegroundWindow, GetMessageW, GetWindowLongPtrW, PostMessageW,
                PostQuitMessage, RegisterClassW, SendMessageW, SetWindowLongPtrW, SetWindowPos,
                ShowWindow, TranslateMessage, GA_ROOT, GWLP_USERDATA, MSG, SWP_NOACTIVATE,
                SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNA,
                WINDOWPOS, WINDOW_EX_STYLE, WM_APP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
                WM_SIZE, WM_WINDOWPOSCHANGED, WNDCLASSW, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
                WS_POPUP,
            },
        },
    },
};

use super::{
    api::{self, address, api, string, table, text, Owned, Ref},
    dialog::{Answer, Dialog, Done, Question},
    release,
};
use crate::engines::remote::{
    job::Job,
    profile,
    protocol::{self, Command, Envelope, Event, Surface, VERSION},
};

const CLASS: PCWSTR = w!("BrowserWebKitPage");
/// Commands are waiting.
const WM_COMMANDS: u32 = WM_APP + 1;
/// Windows that pages opened and we turned into tabs are over.
const WM_POPUPS: u32 = WM_APP + 2;
/// Most windows of pages that don't say yet where they go.
const MAX_POPUPS: usize = 4;

/// The library that runs the shell's scripts in the page processes (`bundle.rs`).
const BUNDLE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/webkit_bundle.dll"));

// Places in WebKit's tables of callbacks (the structs in its headers), and their sizes.
const NAVIGATION: (i32, usize) = (3, 27);
const DECIDE_ACTION: usize = 0;
const DECIDE_RESPONSE: usize = 1;
const DID_START: usize = 3;
const DID_FAIL_EARLY: usize = 5;
const DID_COMMIT: usize = 6;
const DID_FINISH: usize = 7;
const DID_FAIL: usize = 8;
const DID_MOVE_WITHIN: usize = 11;
const CAN_SIGN_IN: usize = 13;
const SIGN_IN: usize = 14;
const PROCESS_ENDED: usize = 21;
const DOWNLOAD_FROM_MENU: usize = 26;
const UI: (i32, usize) = (13, 72);
const CLOSE: usize = 2;
const CHOOSE_FILES: usize = 28;
const NEW_PAGE: usize = 57;
const ALERT: usize = 58;
const CONFIRM: usize = 59;
const PROMPT: usize = 60;
const STATE: (i32, usize) = (0, 21);
const PROCESS_SWAPPED: usize = 20;
const MESSAGES: (i32, usize) = (0, 2);
const MESSAGE: usize = 0;
const ASKED: usize = 1;

// WebKit's own errors that aren't the page's fault: we refused it, or something replaced it.
const INTERRUPTED_BY_POLICY: i32 = 102;
const CANCELLED: i32 = 302;
/// Why a page process ended: because we closed it.
const ENDED_BY_US: u32 = 2;
/// Keep as little in memory as WebKit can: a few pages would take gigabytes otherwise.
const SMALLEST_CACHE: u32 = 0;
/// How long WebKit keeps a password: until the helper ends.
const FOR_SESSION: u32 = 1;
/// Ways of signing in that take a name and a password: the site's choice, basic, digest.
const PASSWORD_SCHEMES: std::ops::RangeInclusive<u32> = 1..=3;

/// Commands from the browser, with the page each is for.
type Commands = Arc<Mutex<VecDeque<Envelope<Command>>>>;

/// Run as the WebKit helper if this process was started as one. Returns true when it was
/// (and has finished).
pub(crate) fn run_if_helper() -> bool {
    if std::env::args().nth(1).as_deref() != Some(super::HOST_FLAG) {
        return false;
    }
    say(
        None,
        Event::Hello {
            protocol: VERSION,
            engine: "webkit".into(),
        },
    );
    if let Err(error) = run() {
        say(
            None,
            Event::Notice {
                text: format!("WebKit: {error:#}"),
            },
        );
    }
    true
}

/// Tell the browser.
fn say(view: Option<u64>, event: Event) {
    let line = protocol::encode(&Envelope { view, body: event });
    if line.len() > protocol::MAX_LINE {
        return;
    }
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(line.as_bytes());
    let _ = out.flush();
}

/// What all pages share.
struct Host {
    /// A hidden window: commands arrive there, and new pages wait in it.
    hidden: HWND,
    /// Why there's no engine, if there isn't.
    engine: Result<Engine, String>,
    views: RefCell<HashMap<u64, Rc<View>>>,
    popups: RefCell<Vec<Popup>>,
    commands: Commands,
    /// WebKit's processes, as last told to the browser.
    processes: RefCell<Vec<u32>>,
}

/// WebKit, ready to make pages.
struct Engine {
    context: Owned,
    store: Owned,
    preferences: Owned,
    scripts: Owned,
    /// Held so that no other helper uses the profile.
    _profile: File,
    job: Job,
}

/// One page of the browser's.
struct View {
    id: u64,
    /// The window the browser places; the page's own fills it.
    window: HWND,
    inner: HWND,
    view: Owned,
    /// Belongs to `view`.
    page: Ref,
    /// The shell's scripts, for every process the page gets.
    init: String,
    zoom: Cell<f64>,
    visible: Cell<bool>,
    url: RefCell<String>,
    history: Cell<(bool, bool)>,
    /// Queries the page hasn't answered yet.
    asked: RefCell<HashSet<u64>>,
    /// What the page asks the user; the first is on show.
    questions: RefCell<VecDeque<(Question, Done)>>,
    dialog: RefCell<Option<Dialog>>,
}

/// A window a page opened before it said where that goes. It becomes a tab, or nothing.
struct Popup {
    opener: u64,
    view: Owned,
    page: Ref,
    over: bool,
}

thread_local! {
    static HOST: RefCell<Option<Rc<Host>>> = const { RefCell::new(None) };
}

fn host() -> Option<Rc<Host>> {
    HOST.with(|host| host.borrow().clone())
}

fn view(id: u64) -> Option<Rc<View>> {
    host()?.views.borrow().get(&id).cloned()
}

fn run() -> anyhow::Result<()> {
    unsafe { OleInitialize(None)? };
    register();
    let hidden = window(None).context("a window")?;
    let commands = Commands::default();
    read_commands(commands.clone(), hidden);
    let host = Rc::new(Host {
        hidden,
        engine: Engine::start().map_err(|error| format!("WebKit couldn't start: {error:#}")),
        views: RefCell::default(),
        popups: RefCell::default(),
        commands,
        processes: RefCell::default(),
    });
    HOST.with(|slot| *slot.borrow_mut() = Some(host.clone()));
    let mut message = MSG::default();
    unsafe {
        let _ = PostMessageW(Some(hidden), WM_COMMANDS, WPARAM(0), LPARAM(0));
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            if host.dialog_takes(&message) {
                continue;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    let views: Vec<_> = host.views.borrow_mut().drain().collect();
    for (_, view) in views {
        view.close();
    }
    host.popups.borrow_mut().clear();
    if let Ok(engine) = &host.engine {
        engine.job.end_others();
    }
    // Not through WebKit's own clean-up, which expects its processes to be there.
    let _ = std::io::stdout().flush();
    std::process::exit(0);
}

/// Hand the browser's commands to the window's thread. The end of them means quit.
fn read_commands(commands: Commands, hidden: HWND) {
    let hidden = hidden.0 as isize;
    std::thread::spawn(move || {
        let put = |command| {
            commands.lock().unwrap().push_back(command);
            unsafe {
                let to = Some(HWND(hidden as *mut _));
                let _ = PostMessageW(to, WM_COMMANDS, WPARAM(0), LPARAM(0));
            }
        };
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Some(command) = protocol::decode::<Envelope<Command>>(&line) {
                put(command);
            }
        }
        put(Envelope::helper(Command::Quit));
        // Whatever WebKit is doing then, this doesn't outlive the browser.
        std::thread::sleep(std::time::Duration::from_secs(5));
        std::process::exit(0);
    });
}

impl Engine {
    fn start() -> anyhow::Result<Engine> {
        let dll = super::engine().context(super::NOT_INSTALLED)?;
        let job = Job::enter()?;
        let data = profile::dir("webkit", "BROWSER_WEBKIT_DATA_DIR")?;
        let lock = profile::hold(&data, "WebKit")?;
        let bundle = unpack_bundle(dll.parent().context("the engine's folder")?)?;
        api::load(&dll).context("loading WebKit")?;
        let api = api();
        unsafe {
            let settings = Owned::new((api.WKWebsiteDataStoreConfigurationCreate)());
            for (set, name) in [
                (
                    api.WKWebsiteDataStoreConfigurationSetNetworkCacheDirectory,
                    "cache",
                ),
                (
                    api.WKWebsiteDataStoreConfigurationSetIndexedDBDatabaseDirectory,
                    "indexeddb",
                ),
                (
                    api.WKWebsiteDataStoreConfigurationSetLocalStorageDirectory,
                    "localstorage",
                ),
                (
                    api.WKWebsiteDataStoreConfigurationSetCacheStorageDirectory,
                    "cachestorage",
                ),
                (
                    api.WKWebsiteDataStoreConfigurationSetGeneralStorageDirectory,
                    "storage",
                ),
                (
                    api.WKWebsiteDataStoreConfigurationSetServiceWorkerRegistrationDirectory,
                    "serviceworkers",
                ),
                (
                    api.WKWebsiteDataStoreConfigurationSetResourceLoadStatisticsDirectory,
                    "statistics",
                ),
                (
                    api.WKWebsiteDataStoreConfigurationSetCookieStorageFile,
                    "cookies.db",
                ),
                (
                    api.WKWebsiteDataStoreConfigurationSetMediaKeysStorageDirectory,
                    "mediakeys",
                ),
                (
                    api.WKWebsiteDataStoreConfigurationSetWebSQLDatabaseDirectory,
                    "websql",
                ),
            ] {
                set(settings.get(), string(&path_text(&data.join(name))?).get());
            }
            let store = (api.WKWebsiteDataStoreCreateWithConfiguration)(settings.get());

            let settings = Owned::new((api.WKContextConfigurationCreate)());
            let bundle = string(&path_text(&bundle)?);
            (api.WKContextConfigurationSetInjectedBundlePath)(settings.get(), bundle.get());
            // Processes kept ready for the next page take a lot of memory.
            (api.WKContextConfigurationSetPrewarmsProcessesAutomatically)(settings.get(), false);
            (api.WKContextConfigurationSetUsesWebProcessCache)(settings.get(), false);
            let context = (api.WKContextCreateWithConfiguration)(settings.get());
            (api.WKContextSetCacheModel)(context, SMALLEST_CACHE);
            let client = table(MESSAGES.0, MESSAGES.1, 0, &[(ASKED, init_for as Ref)]);
            (api.WKContextSetInjectedBundleClient)(context, client.as_ptr());

            let preferences = (api.WKPreferencesCreate)();
            // This WebKit can't: better that sites know.
            (api.WKPreferencesSetFullScreenEnabled)(preferences, false);
            // Only a click or a key opens windows.
            (api.WKPreferencesSetJavaScriptCanOpenWindowsAutomatically)(preferences, false);
            Ok(Engine {
                context: Owned::new(context),
                store: Owned::new(store),
                preferences: Owned::new(preferences),
                scripts: Owned::new((api.WKUserContentControllerCreate)()),
                _profile: lock,
                job,
            })
        }
    }

    fn page_settings(&self) -> Owned {
        let api = api();
        unsafe {
            let settings = Owned::new((api.WKPageConfigurationCreate)());
            (api.WKPageConfigurationSetWebsiteDataStore)(settings.get(), self.store.get());
            (api.WKPageConfigurationSetContext)(settings.get(), self.context.get());
            (api.WKPageConfigurationSetPreferences)(settings.get(), self.preferences.get());
            (api.WKPageConfigurationSetUserContentController)(settings.get(), self.scripts.get());
            settings
        }
    }
}

fn path_text(path: &Path) -> anyhow::Result<String> {
    let text = path.to_str().context("a folder with an unusual name")?;
    Ok(text.to_owned())
}

/// Put our library beside the engine, named after its contents: another browser window, of
/// this version or another, may be using one already.
fn unpack_bundle(dir: &Path) -> anyhow::Result<PathBuf> {
    let hash = crate::update::sha256_hex(BUNDLE);
    let path = dir.join(format!("browser-{}.dll", &hash[..16]));
    if std::fs::read(&path).is_ok_and(|there| there == BUNDLE) {
        return Ok(path);
    }
    let new = dir.join(format!("browser-{}.tmp", std::process::id()));
    std::fs::write(&new, BUNDLE).context("unpacking the page scripts' library")?;
    std::fs::rename(&new, &path).context("unpacking the page scripts' library")?;
    // Those of other versions, unless they're in use.
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("browser-") && name.ends_with(".dll") && entry.path() != path {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    Ok(path)
}

impl Host {
    fn commands(&self) {
        loop {
            let next = self.commands.lock().unwrap().pop_front();
            let Some(Envelope { view: id, body }) = next else {
                return;
            };
            match (id, body) {
                (_, Command::Quit) => unsafe { PostQuitMessage(0) },
                (Some(id), Command::Open { url, init }) => self.open(id, &url, init),
                (Some(id), Command::Close) => {
                    let view = self.views.borrow_mut().remove(&id);
                    if let Some(view) = view {
                        view.close();
                    }
                }
                (Some(id), command) => {
                    if let Some(view) = view(id) {
                        view.run(command);
                    }
                }
                (None, _) => {}
            }
        }
    }

    fn open(&self, id: u64, url: &str, init: String) {
        let made = match &self.engine {
            Ok(engine) => View::new(id, engine, init).map_err(|error| format!("WebKit: {error:#}")),
            Err(reason) => Err(reason.clone()),
        };
        match made {
            Ok(view) => {
                let handle = view.window.0 as i64;
                self.views.borrow_mut().insert(id, view.clone());
                let surface = Surface::Window { handle };
                view.say(Event::Ready { surface });
                view.navigate(url);
            }
            Err(reason) => say(Some(id), Event::Crashed { reason }),
        }
    }

    /// Whether `message` is a key for a dialog, which has then handled it.
    fn dialog_takes(&self, message: &MSG) -> bool {
        let views: Vec<_> = self.views.borrow().values().cloned().collect();
        views.iter().any(|view| {
            // Handling it may end the dialog, so nothing may hold on to the slot.
            let dialog = view.dialog.borrow().as_ref().map(Dialog::handle);
            dialog.is_some_and(|dialog| dialog.takes(message))
        })
    }

    /// Name WebKit's processes to the browser, for its `:resources`, if they've changed.
    fn processes(&self) {
        let Ok(engine) = &self.engine else { return };
        let mut pids = engine.job.pids();
        pids.retain(|pid| *pid != std::process::id());
        if *self.processes.borrow() != pids {
            self.processes.replace(pids.clone());
            say(None, Event::Processes { pids });
        }
    }

    /// Close the windows that turned into tabs.
    fn clear_popups(&self) {
        let over = {
            let mut popups = self.popups.borrow_mut();
            let (over, open) = std::mem::take(&mut *popups)
                .into_iter()
                .partition::<Vec<_>, _>(|popup| popup.over);
            *popups = open;
            over
        };
        drop(over);
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        unsafe {
            (api().WKPageClose)(self.page);
            let _ = DestroyWindow((api().WKViewGetWindow)(self.view.get()));
        }
    }
}

impl View {
    fn new(id: u64, engine: &Engine, init: String) -> anyhow::Result<Rc<View>> {
        let api = api();
        let window = window(None)?;
        let (width, height) = size(window);
        let area = RECT {
            right: width,
            bottom: height,
            ..Default::default()
        };
        unsafe {
            let settings = engine.page_settings();
            let view = Owned::new((api.WKViewCreate)(&area, settings.get(), window));
            anyhow::ensure!(!view.get().is_null(), "no page");
            (api.WKViewSetIsInWindow)(view.get(), true);
            let page = (api.WKViewGetPage)(view.get());
            // So that sites take it for the Safari it is, not for an unknown program.
            let safari = format!("Version/{} Safari/605.1.15", release::WEBKIT);
            (api.WKPageSetApplicationNameForUserAgent)(page, string(&safari).get());
            listen(id, page);
            SetWindowLongPtrW(window, GWLP_USERDATA, id as isize);
            Ok(Rc::new(View {
                id,
                window,
                inner: (api.WKViewGetWindow)(view.get()),
                view,
                page,
                init,
                zoom: Cell::new(1.0),
                visible: Cell::new(false),
                url: RefCell::default(),
                history: Cell::default(),
                asked: RefCell::default(),
                questions: RefCell::default(),
                dialog: RefCell::default(),
            }))
        }
    }

    fn say(&self, event: Event) {
        say(Some(self.id), event);
    }

    fn close(&self) {
        // Refuses whatever the page still asks, which would wait forever otherwise.
        let waiting = std::mem::take(&mut *self.questions.borrow_mut());
        let dialog = self.dialog.borrow_mut().take();
        drop(dialog);
        for (_, done) in waiting {
            done(None);
        }
        if let Some(host) = host() {
            let mine = |popup: &mut Popup| popup.over |= popup.opener == self.id;
            host.popups.borrow_mut().iter_mut().for_each(mine);
            host.clear_popups();
        }
        unsafe {
            (api().WKPageClose)(self.page);
            let _ = DestroyWindow(self.window);
        }
    }

    fn run(&self, command: Command) {
        let (api, page) = (api(), self.page);
        unsafe {
            match command {
                Command::Navigate { url } => self.navigate(&url),
                Command::Reload => (api.WKPageReload)(page),
                Command::Go { forward: true } => (api.WKPageGoForward)(page),
                Command::Go { forward: false } => (api.WKPageGoBack)(page),
                Command::Zoom { percent } => {
                    self.zoom.set(f64::from(percent) / 100.0);
                    (api.WKPageSetPageZoomFactor)(page, self.zoom.get());
                }
                Command::Focus => self.focus(),
                Command::Eval { script } => self.tell("eval", &script),
                Command::Query { id, script } => {
                    self.asked.borrow_mut().insert(id);
                    self.tell("query", &format!("{id}\n{script}"));
                }
                Command::Click { x, y } => self.click(x, y),
                Command::Show { visible } => {
                    self.visible.set(visible);
                    // It's in the browser's window by now.
                    (api.WKViewWindowAncestryDidChange)(self.view.get());
                    let _ = ShowWindow(self.inner, if visible { SW_SHOWNA } else { SW_HIDE });
                }
                // `Host` has these. There's no ad blocking here.
                Command::Open { .. } | Command::Close | Command::Quit | Command::Adblock { .. } => {
                }
            }
        }
    }

    /// Send our library in the page's process a message.
    fn tell(&self, name: &str, body: &str) {
        let (name, body) = (string(name), string(body));
        unsafe { (api().WKPagePostMessageToInjectedBundle)(self.page, name.get(), body.get()) };
    }

    fn navigate(&self, to: &str) {
        match api::url(to).filter(|_| allowed(to)) {
            Some(url) => unsafe { (api().WKPageLoadURL)(self.page, url.get()) },
            None => {
                self.say(Event::LoadEnd);
                self.say(Event::Notice {
                    text: format!("WebKit can't open {to}"),
                });
            }
        }
    }

    /// Give the page, or the dialog over it, the keyboard.
    fn focus(&self) {
        if let Some(dialog) = &*self.dialog.borrow() {
            dialog.focus();
            return;
        }
        unsafe {
            let _ = SetFocus(Some(self.inner));
            self.wake();
        }
    }

    /// Have WebKit look again at whether its window is the active one. It asks only when
    /// its top-level window says so or when it's shown, and that window is in the browser's
    /// process, out of its reach.
    unsafe fn wake(&self) {
        (api().WKViewWindowAncestryDidChange)(self.view.get());
        let shown = WINDOWPOS {
            hwnd: self.inner,
            flags: SWP_SHOWWINDOW | SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            ..Default::default()
        };
        let shown = LPARAM(&shown as *const WINDOWPOS as isize);
        SendMessageW(self.inner, WM_WINDOWPOSCHANGED, None, Some(shown));
    }

    /// Click at a point in CSS pixels, with the mouse input Windows would send: to the page
    /// it's the user's. The keyboard stays where it was.
    fn click(&self, x: f64, y: f64) {
        unsafe {
            let scale = f64::from(GetDpiForWindow(self.inner)) / 96.0 * self.zoom.get();
            let (x, y) = ((x * scale).round() as i32, (y * scale).round() as i32);
            let at = Some(LPARAM((((y & 0xffff) << 16) | (x & 0xffff)) as isize));
            let had = GetFocus();
            SendMessageW(self.inner, WM_MOUSEMOVE, Some(WPARAM(0)), at);
            SendMessageW(self.inner, WM_LBUTTONDOWN, Some(WPARAM(1)), at);
            SendMessageW(self.inner, WM_LBUTTONUP, Some(WPARAM(0)), at);
            if had != self.inner {
                let _ = SetFocus((!had.is_invalid()).then_some(had));
            }
        }
    }

    /// The page moved on: tell where it is now.
    fn moved(&self) {
        let now = address(unsafe { (api().WKPageCopyActiveURL)(self.page) });
        if !now.is_empty() && self.url.replace(now.clone()) != now {
            self.say(Event::Url { url: now });
        }
        self.history();
    }

    fn history(&self) {
        let api = api();
        let now = unsafe {
            (
                (api.WKPageCanGoBack)(self.page),
                (api.WKPageCanGoForward)(self.page),
            )
        };
        if self.history.replace(now) != now {
            let (back, forward) = now;
            self.say(Event::History { back, forward });
        }
    }

    /// A page didn't load. WebKit shows nothing then, so say why in its place.
    fn failed(&self, error: Ref) {
        let api = api();
        self.say(Event::LoadEnd);
        unsafe {
            let own = text(Owned::new((api.WKErrorCopyDomain)(error)).get()).starts_with("WebKit");
            let code = (api.WKErrorGetErrorCode)(error);
            if error.is_null() || own && matches!(code, INTERRUPTED_BY_POLICY | CANCELLED) {
                return;
            }
            let at = address((api.WKErrorCopyFailingURL)(error));
            let why = text(Owned::new((api.WKErrorCopyLocalizedDescription)(error)).get());
            // A load the page or the user stopped.
            let Some(url) = api::url(&at).filter(|_| !why.is_empty()) else {
                return;
            };
            let page = string(&error_page(&at, &why));
            (api.WKPageLoadAlternateHTMLString)(self.page, page.get(), null(), url.get());
        }
    }

    /// The page's process is gone, and with it what it was asked.
    fn forget_queries(&self) {
        for id in self.asked.take() {
            self.say(Event::Answer {
                id,
                value: None,
                error: Some("the page went away".into()),
            });
        }
    }

    /// Ask the user something for the page; the answer goes to `done`.
    fn ask(&self, question: Question, done: Done) {
        self.questions.borrow_mut().push_back((question, done));
        self.next_question();
    }

    fn next_question(&self) {
        if self.dialog.borrow().is_some() {
            return;
        }
        let Some((question, done)) = self.questions.borrow_mut().pop_front() else {
            return;
        };
        let (id, typing) = (self.id, !question.fields.is_empty());
        let over = Box::new(move |answer| {
            done(answer);
            if let Some(view) = view(id) {
                view.answered(typing);
            }
        });
        let Ok(dialog) = Dialog::show(self.window, &question, over) else {
            return;
        };
        *self.dialog.borrow_mut() = Some(dialog);
        unsafe {
            let _ = EnableWindow(self.inner, false);
            // Typing into a page is the browser's Insert mode, which then gives us the
            // keyboard.
            self.post(if typing { "page-edit" } else { "page-hold" });
            if self.visible.get() && GetForegroundWindow() == GetAncestor(self.window, GA_ROOT) {
                self.focus();
            }
        }
    }

    fn answered(&self, typing: bool) {
        let dialog = self.dialog.borrow_mut().take();
        if dialog.is_none() {
            return;
        }
        unsafe {
            let _ = EnableWindow(self.inner, true);
        }
        drop(dialog);
        self.post(if typing { "insert-blur" } else { "grab-focus" });
        self.next_question();
    }

    /// Tell the shell something the way its own scripts do.
    fn post(&self, body: &str) {
        self.say(Event::Message { body: body.into() });
    }

    /// The window has a new size.
    fn fit(&self) {
        let (width, height) = size(self.window);
        let flags = SWP_NOZORDER | SWP_NOACTIVATE;
        unsafe {
            let _ = SetWindowPos(self.inner, None, 0, 0, width, height, flags);
        }
        if let Some(dialog) = &*self.dialog.borrow() {
            dialog.fit();
        }
    }
}

/// Whether the browser may show `url` here.
fn allowed(url: &str) -> bool {
    let scheme = url.split(':').next().unwrap_or_default();
    let known = ["http", "https", "file", "data", "blob"];
    url == "about:blank" || known.iter().any(|known| scheme.eq_ignore_ascii_case(known))
}

/// Whether a link to `url` is for another program.
fn for_other_programs(url: &str) -> bool {
    let scheme = url.split(':').next().unwrap_or_default();
    let known = ["mailto", "tel", "magnet"];
    known.iter().any(|known| scheme.eq_ignore_ascii_case(known))
}

/// What's shown instead of a page that didn't load.
fn error_page(url: &str, why: &str) -> String {
    format!(
        "<!doctype html><meta charset=utf-8><meta name=color-scheme content=\"light dark\">\
         <title>Couldn't open the page</title>\
         <body style=\"font:16px/1.5 Segoe UI,sans-serif;max-width:40em;margin:15vh auto;padding:0 2em\">\
         <h1 style=\"font-size:1.4em\">Couldn't open the page</h1>\
         <p style=\"overflow-wrap:anywhere\">{}<p style=\"opacity:.7\">{}",
        escaped(url),
        escaped(why)
    )
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;")
}

// --- windows ---------------------------------------------------------------------

fn register() {
    unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            lpszClassName: CLASS,
            hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0),
            ..Default::default()
        });
    }
}

/// A window nobody sees until the browser takes it into a pane.
fn window(parent: Option<HWND>) -> windows::core::Result<HWND> {
    let style = WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS;
    let none = WINDOW_EX_STYLE::default();
    unsafe {
        CreateWindowExW(
            none,
            CLASS,
            w!("WebKit"),
            style,
            0,
            0,
            800,
            600,
            parent,
            None,
            None,
            None,
        )
    }
}

fn size(window: HWND) -> (i32, i32) {
    let mut area = RECT::default();
    unsafe {
        let _ = GetClientRect(window, &mut area);
    }
    (area.right, area.bottom)
}

extern "system" fn window_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_COMMANDS => {
            if let Some(host) = host() {
                host.commands();
            }
            LRESULT(0)
        }
        WM_POPUPS => {
            if let Some(host) = host() {
                host.clear_popups();
            }
            LRESULT(0)
        }
        WM_SIZE => {
            let id = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as u64;
            if let Some(view) = view(id) {
                view.fit();
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, message, w, l) },
    }
}

// --- what WebKit tells us ----------------------------------------------------------
//
// Each callback gets the number of its page last, which is how `listen` registers it.

/// Have WebKit tell us about `page`, number `id`.
unsafe fn listen(id: u64, page: Ref) {
    let api = api();
    let navigation = table(
        NAVIGATION.0,
        NAVIGATION.1,
        id,
        &[
            (DECIDE_ACTION, decide_action as Ref),
            (DECIDE_RESPONSE, decide_response as Ref),
            (DID_START, did_start as Ref),
            (DID_FAIL_EARLY, did_fail as Ref),
            (DID_COMMIT, did_commit as Ref),
            (DID_FINISH, did_finish as Ref),
            (DID_FAIL, did_fail as Ref),
            (DID_MOVE_WITHIN, did_move_within as Ref),
            (CAN_SIGN_IN, can_sign_in as Ref),
            (SIGN_IN, sign_in as Ref),
            (PROCESS_ENDED, process_ended as Ref),
            (DOWNLOAD_FROM_MENU, download_from_menu as Ref),
        ],
    );
    (api.WKPageSetPageNavigationClient)(page, navigation.as_ptr());
    let ui = table(
        UI.0,
        UI.1,
        id,
        &[
            (CLOSE, close as Ref),
            (CHOOSE_FILES, choose_files as Ref),
            (NEW_PAGE, new_page as Ref),
            (ALERT, alert as Ref),
            (CONFIRM, confirm as Ref),
            (PROMPT, prompt as Ref),
        ],
    );
    (api.WKPageSetPageUIClient)(page, ui.as_ptr());
    let state = table(
        STATE.0,
        STATE.1,
        id,
        &[(PROCESS_SWAPPED, process_swapped as Ref)],
    );
    (api.WKPageSetPageStateClient)(page, state.as_ptr());
    let messages = table(MESSAGES.0, MESSAGES.1, id, &[(MESSAGE, message as Ref)]);
    (api.WKPageSetPageInjectedBundleClient)(page, messages.as_ptr());
}

/// A page got a new process: our library there asks for the page's scripts.
unsafe extern "C" fn init_for(_context: Ref, _name: Ref, page: Ref, script: *mut Ref, _info: Ref) {
    let found = host().and_then(|host| {
        let views = host.views.borrow();
        let view = views.values().find(|view| view.page == page);
        view.map(|view| string(&view.init))
    });
    // A page that isn't a tab gets none.
    *script = found.map_or(null(), Owned::into_raw);
}

/// Our library in page `id` says something.
unsafe extern "C" fn message(_page: Ref, name: Ref, body: Ref, id: u64) {
    let Some(view) = view(id) else { return };
    let (name, body) = (text(name), text(body));
    if name == "post" {
        view.say(Event::Message { body });
        return;
    }
    let mut parts = body.splitn(3, '\n');
    let (Some(id), Some(worked), Some(text)) = (parts.next(), parts.next(), parts.next()) else {
        return;
    };
    let Ok(id) = id.parse() else { return };
    if view.asked.borrow_mut().remove(&id) {
        let (value, error) = match worked {
            "1" => (Some(text.to_owned()), None),
            _ => (None, Some(text.to_owned())),
        };
        view.say(Event::Answer { id, value, error });
    }
}

unsafe fn address_of(action: Ref) -> String {
    let request = Owned::new((api().WKNavigationActionCopyRequest)(action));
    if request.get().is_null() {
        return String::new();
    }
    address((api().WKURLRequestCopyURL)(request.get()))
}

/// Page `id` wants to go somewhere.
unsafe extern "C" fn decide_action(_page: Ref, action: Ref, listener: Ref, _data: Ref, id: u64) {
    let api = api();
    let refused = view(id).is_some_and(|view| {
        if (api.WKNavigationActionShouldPerformDownload)(action) {
            view.say(no_downloads());
            return true;
        }
        let url = address_of(action);
        if for_other_programs(&url) {
            view.say(Event::NewWindow { url });
            return true;
        }
        false
    });
    if refused {
        (api.WKFramePolicyListenerIgnore)(listener);
    } else {
        (api.WKFramePolicyListenerUse)(listener);
    }
}

/// Something arrived for page `id`: show it, unless it's a file to keep.
unsafe extern "C" fn decide_response(_page: Ref, got: Ref, listener: Ref, _data: Ref, id: u64) {
    let api = api();
    let response = Owned::new((api.WKNavigationResponseCopyResponse)(got));
    let file = (api.WKURLResponseIsAttachment)(response.get());
    if (api.WKNavigationResponseCanShowMIMEType)(got) && !file {
        (api.WKFramePolicyListenerUse)(listener);
        return;
    }
    if let Some(view) = view(id) {
        view.say(no_downloads());
    }
    (api.WKFramePolicyListenerIgnore)(listener);
}

fn no_downloads() -> Event {
    Event::Notice {
        text: "WebKit can't download files here: open the page in WebView2 for that".into(),
    }
}

unsafe extern "C" fn download_from_menu(_page: Ref, download: Ref, id: u64) {
    unsafe extern "C" fn cancelled(_data: Ref, _context: Ref) {}
    (api().WKDownloadCancel)(download, null(), cancelled as Ref);
    say(Some(id), no_downloads());
}

unsafe extern "C" fn did_start(_page: Ref, _navigation: Ref, _data: Ref, id: u64) {
    say(Some(id), Event::LoadStart);
}

unsafe extern "C" fn did_commit(_page: Ref, _navigation: Ref, _data: Ref, id: u64) {
    if let Some(view) = view(id) {
        view.moved();
    }
}

unsafe extern "C" fn did_finish(_page: Ref, _navigation: Ref, _data: Ref, id: u64) {
    if let Some(view) = view(id) {
        view.moved();
        view.say(Event::LoadEnd);
    }
    if let Some(host) = host() {
        host.processes();
    }
}

unsafe extern "C" fn did_fail(_page: Ref, _navigation: Ref, error: Ref, _data: Ref, id: u64) {
    if let Some(view) = view(id) {
        view.failed(error);
    }
}

unsafe extern "C" fn did_move_within(_page: Ref, _nav: Ref, _kind: u32, _data: Ref, id: u64) {
    if let Some(view) = view(id) {
        view.moved();
    }
}

unsafe extern "C" fn process_swapped(id: u64) {
    if let Some(view) = view(id) {
        view.forget_queries();
    }
}

unsafe extern "C" fn process_ended(_page: Ref, reason: u32, id: u64) {
    if reason == ENDED_BY_US {
        return;
    }
    if let Some(view) = view(id) {
        view.forget_queries();
        view.say(Event::Crashed {
            reason: "its WebKit page process stopped".into(),
        });
    }
}

/// Page `id` called `window.close()`.
unsafe extern "C" fn close(_page: Ref, id: u64) {
    say(
        Some(id),
        Event::Crashed {
            reason: "the page closed itself".into(),
        },
    );
}

/// Page `id` opens a window: a tab of the browser's. If it doesn't say yet where that goes,
/// it gets a real one out of sight until it does.
unsafe extern "C" fn new_page(
    _page: Ref,
    settings: Ref,
    action: Ref,
    _features: Ref,
    id: u64,
) -> Ref {
    let Some(host) = host() else { return null() };
    let url = address_of(action);
    if !url.is_empty() && url != "about:blank" {
        open_tab(id, url);
        return null();
    }
    let api = api();
    let area = RECT {
        right: 800,
        bottom: 600,
        ..Default::default()
    };
    let view = Owned::new((api.WKViewCreate)(&area, settings, host.hidden));
    if view.get().is_null() {
        return null();
    }
    let page = (api.WKViewGetPage)(view.get());
    let client = table(
        NAVIGATION.0,
        NAVIGATION.1,
        page as u64,
        &[(DECIDE_ACTION, decide_popup as Ref)],
    );
    (api.WKPageSetPageNavigationClient)(page, client.as_ptr());
    let client = table(UI.0, UI.1, page as u64, &[(CLOSE, popup_closed as Ref)]);
    (api.WKPageSetPageUIClient)(page, client.as_ptr());
    let popup = Popup {
        opener: id,
        view,
        page,
        over: false,
    };
    let mut popups = host.popups.borrow_mut();
    popups.push(popup);
    let too_many = popups.len().saturating_sub(MAX_POPUPS);
    for old in popups.iter_mut().take(too_many) {
        old.over = true;
    }
    let _ = PostMessageW(Some(host.hidden), WM_POPUPS, WPARAM(0), LPARAM(0));
    (api.WKRetain)(page)
}

fn open_tab(opener: u64, url: String) {
    if allowed(&url) || for_other_programs(&url) {
        say(Some(opener), Event::NewWindow { url });
    } else {
        let text = "WebKit: this kind of link can't open in a tab".into();
        say(Some(opener), Event::Notice { text });
    }
}

/// A window out of sight says where it goes: that becomes the tab.
unsafe extern "C" fn decide_popup(page: Ref, action: Ref, listener: Ref, _data: Ref, _id: u64) {
    let url = address_of(action);
    if url.is_empty() || url == "about:blank" {
        (api().WKFramePolicyListenerUse)(listener);
        return;
    }
    (api().WKFramePolicyListenerIgnore)(listener);
    if let Some(opener) = end_popup(page) {
        open_tab(opener, url);
    }
}

unsafe extern "C" fn popup_closed(page: Ref, _id: u64) {
    end_popup(page);
}

/// The window `page` is done. Returns whose it was, the first time.
fn end_popup(page: Ref) -> Option<u64> {
    let host = host()?;
    let mut popups = host.popups.borrow_mut();
    let popup = popups.iter_mut().find(|p| p.page == page && !p.over)?;
    popup.over = true;
    unsafe {
        // Once WebKit is done telling us about it.
        let _ = PostMessageW(Some(host.hidden), WM_POPUPS, WPARAM(0), LPARAM(0));
    }
    Some(popup.opener)
}

/// Where page `id` is, for its dialogs.
fn origin(id: u64) -> String {
    let url = view(id).map(|view| view.url.borrow().clone());
    let url = url.and_then(|url| url::Url::parse(&url).ok());
    let host = url.and_then(|url| url.host_str().map(str::to_owned));
    host.map_or("This page says".into(), |host| format!("{host} says"))
}

/// Have the user answer for page `id`.
fn ask(id: u64, question: &str, field: Option<String>, cancel: bool, done: Done) {
    let question = Question {
        from: origin(id),
        text: question.into(),
        fields: field.into_iter().map(|text| (text, false)).collect(),
        cancel,
    };
    match view(id) {
        Some(view) => view.ask(question, done),
        None => done(None),
    }
}

unsafe extern "C" fn alert(_: Ref, say: Ref, _frame: Ref, _origin: Ref, reply: Ref, id: u64) {
    let reply = Owned::keep(reply);
    let done = move |_| (api().WKPageRunJavaScriptAlertResultListenerCall)(reply.get());
    ask(id, &text(say), None, false, Box::new(done));
}

unsafe extern "C" fn confirm(_: Ref, say: Ref, _frame: Ref, _origin: Ref, reply: Ref, id: u64) {
    let reply = Owned::keep(reply);
    let done = move |answer: Answer| {
        (api().WKPageRunJavaScriptConfirmResultListenerCall)(reply.get(), answer.is_some());
    };
    ask(id, &text(say), None, true, Box::new(done));
}

unsafe extern "C" fn prompt(
    _page: Ref,
    say: Ref,
    first: Ref,
    _frame: Ref,
    _origin: Ref,
    reply: Ref,
    id: u64,
) {
    let reply = Owned::keep(reply);
    let done = move |answer: Answer| {
        let typed = answer.map(|fields| string(&fields.concat()));
        let typed = typed.as_ref().map_or(null(), Owned::get);
        (api().WKPageRunJavaScriptPromptResultListenerCall)(reply.get(), typed);
    };
    ask(id, &text(say), Some(text(first)), true, Box::new(done));
}

/// Whether a server's question is one for the user: a name and a password. WebKit deals
/// with the others, and refuses servers with bad certificates.
unsafe extern "C" fn can_sign_in(_page: Ref, space: Ref, _id: u64) -> bool {
    PASSWORD_SCHEMES.contains(&(api().WKProtectionSpaceGetAuthenticationScheme)(space))
}

unsafe extern "C" fn sign_in(_page: Ref, challenge: Ref, id: u64) {
    let api = api();
    let space = (api.WKAuthenticationChallengeGetProtectionSpace)(challenge);
    let host = text(Owned::new((api.WKProtectionSpaceCopyHost)(space)).get());
    let reply = Owned::keep((api.WKAuthenticationChallengeGetDecisionListener)(
        challenge,
    ));
    // The challenge has the listener, which is no use without it.
    let challenge = Owned::keep(challenge);
    let done = move |answer: Answer| {
        let api = self::api();
        let _ = &challenge;
        let Some([name, password]) = answer.as_deref() else {
            (api.WKAuthenticationDecisionListenerCancel)(reply.get());
            return;
        };
        let (name, password) = (string(name), string(password));
        let made = (api.WKCredentialCreate)(name.get(), password.get(), FOR_SESSION);
        let credential = Owned::new(made);
        (api.WKAuthenticationDecisionListenerUseCredential)(reply.get(), credential.get());
    };
    let question = Question {
        from: host,
        text: "This site wants a name and a password.".into(),
        fields: vec![(String::new(), false), (String::new(), true)],
        cancel: true,
    };
    match view(id) {
        Some(view) => view.ask(question, Box::new(done)),
        None => done(None),
    }
}

/// Page `id` has a button that takes files.
unsafe extern "C" fn choose_files(_page: Ref, _frame: Ref, wants: Ref, reply: Ref, id: u64) {
    let api = api();
    let many = (api.WKOpenPanelParametersGetAllowsMultipleFiles)(wants);
    let folder = (api.WKOpenPanelParametersGetAllowsDirectories)(wants);
    let reply = Owned::keep(reply);
    let window = view(id).map(|view| view.window);
    let paths = window.map(|window| super::files::choose(window, many, folder));
    let urls: Vec<Owned> = paths
        .unwrap_or_default()
        .iter()
        .filter_map(|path| api::url(url::Url::from_file_path(path).ok()?.as_str()))
        .collect();
    if urls.is_empty() {
        (api.WKOpenPanelResultListenerCancel)(reply.get());
        return;
    }
    let urls: Vec<Ref> = urls.iter().map(Owned::get).collect();
    let urls = Owned::new((api.WKArrayCreate)(urls.as_ptr(), urls.len()));
    (api.WKOpenPanelResultListenerChooseFiles)(reply.get(), urls.get(), null());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses_open_here() {
        for url in [
            "https://example.com/",
            "HTTP://example.com",
            "file:///C:/a.html",
            "data:text/html,hi",
            "about:blank",
        ] {
            assert!(allowed(url), "{url}");
        }
        for url in ["javascript:alert(1)", "about:config", "mailto:a@b.c", ""] {
            assert!(!allowed(url), "{url}");
        }
        assert!(for_other_programs("mailto:a@b.c") && !for_other_programs("https://b.c"));
    }

    #[test]
    fn an_error_page_shows_an_address_as_text() {
        let page = error_page("http://a/<script>&amp;", "<b>no</b>");
        assert!(page.contains("http://a/&lt;script>&amp;amp;") && page.contains("&lt;b>no"));
    }

    #[test]
    fn our_library_is_put_beside_the_engine_once() {
        let dir = std::env::temp_dir().join(format!("browser-webkit-dll-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("browser-0123.dll"), "another version's").unwrap();
        std::fs::write(dir.join("WebKit2.dll"), "the engine").unwrap();
        let path = unpack_bundle(&dir).unwrap();
        assert!(BUNDLE.starts_with(b"MZ") && std::fs::read(&path).unwrap() == BUNDLE);
        assert_eq!(unpack_bundle(&dir).unwrap(), path);
        let mut left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        left.sort();
        assert_eq!(left, [dir.join("WebKit2.dll"), path]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
