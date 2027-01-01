//! The browser's side of an engine helper: start it, talk to it, place its pages'
//! windows in panes, and turn its events into the shell's.
//!
//! A [`Helper`] is one running helper process; it can serve many pages, each a
//! [`State`] behind an [`EngineView`]. Pages hold the helper (`Rc`), so the helper
//! quits when its last page is gone. If the process dies, every page it served gets
//! the crash placeholder.
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader, Write},
    rc::{Rc, Weak},
    sync::Mutex,
};

use browser_engine::{EngineResult, EngineView, History, RectPx, ViewIdentity};
use tao::{event_loop::EventLoopProxy, platform::windows::WindowExtWindows, window::Window};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND},
    System::Threading::{GetProcessId, TerminateProcess, WaitForSingleObject},
    UI::{
        Input::KeyboardAndMouse::SetFocus,
        WindowsAndMessaging::{
            SetParent, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_STYLE, SWP_FRAMECHANGED,
            SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_SHOWNA, WS_CHILD, WS_CLIPCHILDREN,
            WS_CLIPSIBLINGS,
        },
    },
};

use super::{
    memory::{self, Ceiling},
    protocol::{self, Command, Envelope, Surface},
};
use crate::engines::{events::decode_page_message, PageEventProxy};
use crate::{App, UserEvent};

/// What differs between engines that run as helpers.
pub(crate) struct EngineSpec {
    /// The provider id (`trident`), for logs and `:resources`.
    pub(crate) id: &'static str,
    /// Why a page shows the crash placeholder when its helper stops.
    pub(crate) stopped: &'static str,
    /// Said once per run, when the engine's first page appears.
    pub(crate) first_notice: Option<&'static str>,
    /// An environment variable naming a file to record everything helpers say.
    pub(crate) log_env: Option<&'static str>,
}

/// A started helper process, before the client takes it over.
pub(crate) struct Process {
    pub(crate) process: HANDLE,
    pub(crate) stdin: File,
    pub(crate) stdout: File,
}

/// What a helper's reader thread hands the UI thread.
pub(crate) enum Event {
    Line(u64, Envelope<protocol::Event>),
    /// The helper's output ended: it quit or crashed.
    Exited(u64),
}

pub(crate) struct Helper {
    id: u64,
    spec: &'static EngineSpec,
    stdin: Mutex<File>,
    process: HANDLE,
    /// How much memory it may take, unless that's switched off.
    ceiling: Option<Ceiling>,
    views: RefCell<HashMap<u64, Weak<State>>>,
    next_view: Cell<u64>,
    /// The processes it said it started for pages (`processes`).
    children: RefCell<Vec<u32>>,
}

thread_local! {
    static HELPERS: RefCell<HashMap<u64, Weak<Helper>>> = RefCell::new(HashMap::new());
    /// Engines that have shown their `first_notice` this run.
    static NOTICED: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
}

impl Helper {
    /// `reason`, and that the helper ran out of the memory it may use if it did.
    fn why(&self, reason: &str) -> String {
        match &self.ceiling {
            Some(ceiling) if ceiling.hit() => format!(
                "{reason}: it hit its {} memory limit (:set engines.memory_percent)",
                ceiling.size()
            ),
            _ => reason.into(),
        }
    }

    fn send(&self, msg: &Envelope<Command>) -> EngineResult {
        let mut stdin = self
            .stdin
            .lock()
            .map_err(|_| "engine helper pipe poisoned")?;
        stdin
            .write_all(protocol::encode(msg).as_bytes())
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("the {} helper is gone: {e}", self.spec.id))
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        HELPERS.with(|h| h.borrow_mut().remove(&self.id));
        let _ = self.send(&Envelope::helper(Command::Quit));
        // Closing stdin also tells it to quit; if it hangs anyway, end it.
        let process = self.process.0 as isize;
        std::thread::spawn(move || unsafe {
            let process = HANDLE(process as *mut _);
            if WaitForSingleObject(process, 3000).0 != 0 {
                let _ = TerminateProcess(process, 1);
            }
            let _ = CloseHandle(process);
        });
    }
}

/// Take over a started helper: read its events on a thread of their own.
pub(crate) fn start(
    spec: &'static EngineSpec,
    process: Process,
    proxy: EventLoopProxy<UserEvent>,
) -> Rc<Helper> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let percent = crate::config::live().number("engines.memory_percent");
    let ceiling = memory::share(percent).and_then(|bytes| {
        Ceiling::over(process.process, bytes)
            .inspect_err(|e| crate::journal::log(spec.id, format!("no memory ceiling: {e}")))
            .ok()
    });
    let helper = Rc::new(Helper {
        id,
        spec,
        stdin: Mutex::new(process.stdin),
        process: process.process,
        ceiling,
        views: RefCell::new(HashMap::new()),
        next_view: Cell::new(1),
        children: RefCell::new(Vec::new()),
    });
    HELPERS.with(|h| h.borrow_mut().insert(id, Rc::downgrade(&helper)));
    read_events(spec, process.stdout, proxy, id);
    helper
}

/// The running helper of engine `id`, to open another page in (engines whose helper
/// serves many pages).
pub(crate) fn running(id: &str) -> Option<Rc<Helper>> {
    HELPERS.with(|helpers| {
        helpers
            .borrow()
            .values()
            .filter_map(Weak::upgrade)
            .find(|h| h.spec.id == id)
    })
}

/// Tell every helper that ad blocking was switched on or off.
pub(crate) fn set_adblock(on: bool) {
    let helpers: Vec<_> = HELPERS.with(|h| h.borrow().values().filter_map(Weak::upgrade).collect());
    for helper in helpers {
        let _ = helper.send(&Envelope::helper(Command::Adblock { on }));
    }
}

/// The page state one view of a helper has on the browser's side.
struct State {
    identity: ViewIdentity,
    helper: Rc<Helper>,
    /// The number this page goes by on the wire.
    wire: u64,
    page: crate::tabs::PageState,
    scoped: PageEventProxy,
    /// The browser window the page sits in (changes when its tab is detached).
    parent: Cell<HWND>,
    hwnd: Cell<Option<HWND>>,
    bounds: Cell<RectPx>,
    visible: Cell<bool>,
    url: RefCell<String>,
    back: Cell<bool>,
    forward: Cell<bool>,
}

impl State {
    fn send(&self, command: Command) -> EngineResult {
        self.helper.send(&Envelope::to(self.wire, command))
    }

    fn place(&self) {
        let Some(hwnd) = self.hwnd.get() else { return };
        let r = self.bounds.get();
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                r.x,
                r.y,
                r.w.max(1) as i32,
                r.h.max(1) as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(
                hwnd,
                if self.visible.get() {
                    SW_SHOWNA
                } else {
                    SW_HIDE
                },
            );
        }
    }

    /// Take the page's window: a popup until now, it becomes a child of the browser's.
    fn adopt(&self, surface: Surface) {
        let Surface::Window { handle } = surface;
        let hwnd = HWND(handle as isize as *mut _);
        unsafe {
            SetWindowLongPtrW(
                hwnd,
                GWL_STYLE,
                (WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS).0 as isize,
            );
            let _ = SetParent(hwnd, Some(self.parent.get()));
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.hwnd.set(Some(hwnd));
        self.place();
    }
}

struct View(Rc<State>);

impl Drop for View {
    fn drop(&mut self) {
        let state = &self.0;
        state.helper.views.borrow_mut().remove(&state.wire);
        let _ = state.send(Command::Close);
    }
}

/// Open a page in `helper`, showing `url` and running `init` in every top-level
/// document. Its window arrives with the helper's `ready`.
pub(crate) fn open(
    helper: &Rc<Helper>,
    parent: &Rc<Window>,
    proxy: EventLoopProxy<UserEvent>,
    identity: ViewIdentity,
    bounds: RectPx,
    url: String,
    init: String,
) -> anyhow::Result<(Box<dyn EngineView>, crate::tabs::PageState)> {
    let wire = helper.next_view.get();
    helper.next_view.set(wire + 1);
    let page = crate::tabs::PageState::default();
    page.begin_load();
    let id = identity.id;
    let state = Rc::new(State {
        identity,
        helper: helper.clone(),
        wire,
        page: page.clone(),
        scoped: PageEventProxy::new(proxy, id),
        parent: Cell::new(HWND(parent.hwnd() as *mut _)),
        hwnd: Cell::new(None),
        bounds: Cell::new(bounds),
        visible: Cell::new(false),
        url: RefCell::new(url.clone()),
        back: Cell::new(false),
        forward: Cell::new(false),
    });
    helper
        .views
        .borrow_mut()
        .insert(wire, Rc::downgrade(&state));
    state
        .send(Command::Open { url, init })
        .map_err(anyhow::Error::msg)?;
    Ok((Box::new(View(state)), page))
}

impl EngineView for View {
    fn identity(&self) -> &ViewIdentity {
        &self.0.identity
    }
    fn load_url(&self, url: &str) -> EngineResult {
        self.0.send(Command::Navigate { url: url.into() })
    }
    fn reload(&self) -> EngineResult {
        self.0.send(Command::Reload)
    }
    fn url(&self) -> EngineResult<String> {
        Ok(self.0.url.borrow().clone())
    }
    fn set_bounds(&self, rect: RectPx) -> EngineResult {
        self.0.bounds.set(rect);
        self.0.place();
        Ok(())
    }
    fn set_visible(&self, visible: bool) -> EngineResult {
        if self.0.visible.replace(visible) != visible {
            let _ = self.0.send(Command::Show { visible });
        }
        self.0.place();
        Ok(())
    }
    fn has_picture(&self) -> bool {
        self.0.hwnd.get().is_some()
    }
    fn zoom(&self, factor: f64) -> EngineResult {
        self.0.send(Command::Zoom {
            percent: (factor * 100.0).round() as i32,
        })
    }
    fn focus(&self) -> EngineResult {
        self.0.send(Command::Focus)
    }
    fn focus_parent(&self) -> EngineResult {
        unsafe { SetFocus(Some(self.0.parent.get())) }
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    fn reparent(&self, parent: isize) -> EngineResult {
        // The page's window is our child (`adopt`): hand it to the other browser window.
        // The helper doesn't care which window that is, so nothing goes over the wire.
        let parent = HWND(parent as *mut _);
        self.0.parent.set(parent);
        if let Some(hwnd) = self.0.hwnd.get() {
            unsafe { SetParent(hwnd, Some(parent)) }.map_err(|e| e.to_string())?;
        }
        self.0.place();
        Ok(())
    }
    fn evaluate_script(&self, script: &str) -> EngineResult {
        self.0.send(Command::Eval {
            script: script.into(),
        })
    }
    fn trusted_click(&self, x: f64, y: f64) -> EngineResult {
        self.0.send(Command::Click { x, y })
    }
    fn history(&self) -> Option<&dyn History> {
        Some(self)
    }
}

impl History for View {
    fn can_go(&self, forward: bool) -> bool {
        if forward {
            self.0.forward.get()
        } else {
            self.0.back.get()
        }
    }
    fn go(&self, forward: bool) -> EngineResult {
        self.0.send(Command::Go { forward })
    }
}

/// The process IDs of the running helpers of engine `id` and the processes they
/// started for pages, so `:resources` can tell them apart from the browser itself
/// (they may be copies of the same executable).
pub(crate) fn helper_pids(id: &str) -> Vec<u32> {
    HELPERS.with(|helpers| {
        helpers
            .borrow()
            .values()
            .filter_map(Weak::upgrade)
            .filter(|h| h.spec.id == id)
            .flat_map(|h| {
                let mut pids = h.children.borrow().clone();
                pids.push(unsafe { GetProcessId(h.process) });
                pids
            })
            .filter(|&pid| pid != 0)
            .collect()
    })
}

/// Forward a helper's events to the UI thread until its output ends.
fn read_events(
    spec: &'static EngineSpec,
    stdout: File,
    proxy: EventLoopProxy<UserEvent>,
    helper: u64,
) {
    std::thread::spawn(move || {
        let mut log = spec.log_env.and_then(std::env::var_os).and_then(|path| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok()
        });
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if let Some(log) = log.as_mut() {
                let _ = writeln!(log, "[helper {helper}] {line}");
            }
            crate::journal::log(spec.id, format!("[helper {helper}] {line}"));
            if let Some(event) = protocol::decode::<Envelope<protocol::Event>>(&line) {
                if proxy
                    .send_event(UserEvent::Remote(Event::Line(helper, event)))
                    .is_err()
                {
                    return;
                }
            }
        }
        let _ = proxy.send_event(UserEvent::Remote(Event::Exited(helper)));
    });
}

/// Act on a helper's event (UI thread).
pub(crate) fn on_event(app: &mut App, event: Event) {
    let (helper_id, line) = match event {
        Event::Line(id, line) => (id, Some(line)),
        Event::Exited(id) => (id, None),
    };
    let Some(helper) = HELPERS.with(|h| h.borrow().get(&helper_id).and_then(Weak::upgrade)) else {
        return;
    };
    let Some(Envelope { view, body }) = line else {
        // Every page it served is dead. (A helper that quit because its last page
        // closed has no pages left to tell.)
        let pages: Vec<_> = helper
            .views
            .borrow()
            .values()
            .filter_map(Weak::upgrade)
            .collect();
        let reason = helper.why(helper.spec.stopped);
        for state in pages {
            state.page.end_load();
            let _ = state
                .scoped
                .send_event(UserEvent::EngineCrashed(reason.clone()));
        }
        return;
    };
    use protocol::Event as E;
    let Some(view) = view else {
        match body {
            E::Hello { protocol, .. } if protocol != protocol::VERSION => app.set_error(format!(
                "the {} helper speaks engine protocol {protocol}, the browser {}",
                helper.spec.id,
                protocol::VERSION
            )),
            E::Notice { text } => app.set_status(text),
            E::Processes { pids } => *helper.children.borrow_mut() = pids,
            _ => {}
        }
        return;
    };
    let Some(state) = helper.views.borrow().get(&view).and_then(Weak::upgrade) else {
        return;
    };
    let send = |event: UserEvent| {
        let _ = state.scoped.send_event(event);
    };
    match body {
        E::Hello { .. } | E::Processes { .. } | E::Answer { .. } => {}
        E::Ready { surface } => {
            state.adopt(surface);
            // The shell stops drawing in the pane (`has_picture`).
            send(UserEvent::Redraw);
            if let Some(notice) = helper.spec.first_notice {
                if !NOTICED.with(|n| {
                    let mut n = n.borrow_mut();
                    let seen = n.contains(&helper.spec.id);
                    n.push(helper.spec.id);
                    seen
                }) {
                    app.set_warning(notice);
                }
            }
        }
        E::LoadStart => {
            state.page.begin_load();
            send(UserEvent::Redraw);
        }
        E::LoadEnd => {
            state.page.end_load();
            send(UserEvent::Redraw);
        }
        E::Url { url } => {
            if *state.url.borrow() != url {
                *state.url.borrow_mut() = url;
                send(UserEvent::UrlChanged { record: true });
            }
        }
        E::History { back, forward } => {
            state.back.set(back);
            state.forward.set(forward);
        }
        E::Message { body } => {
            if let Some(event) = decode_page_message(&body) {
                send(event);
            }
        }
        E::NewWindow { url } => send(UserEvent::HintOpen(url)),
        E::Notice { text } => app.set_status(text),
        E::Fullscreen { on } => send(UserEvent::PageFullscreen(on)),
        E::Crashed { reason } => {
            state.page.end_load();
            send(UserEvent::EngineCrashed(state.helper.why(&reason)));
        }
    }
}
