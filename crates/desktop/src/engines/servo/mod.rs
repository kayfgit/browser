//! Servo, hosted in its own process: this build of the browser started as
//! `--servo-host` (see `host`) serves every Servo page of a browser, and that browser
//! drives it over the engine helper protocol (`engines::remote`, `engines::servo_client`).
//! One runtime serves all the host's pages; page content runs in Servo's content
//! processes (see `run_content_process` and `watchdog`).
mod bridge;
mod bridge_protocol;
mod host;
mod input;
mod native;
mod netblock;
mod page;
mod watchdog;

pub(crate) use host::run_if_host;

use super::PageEventProxy;
use crate::UserEvent;
use browser_engine::{EngineView, RectPx, ViewId, ViewIdentity};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use servo::{RenderingContext, Servo, ServoBuilder, WebView, WebViewBuilder};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
    sync::{atomic::AtomicBool, Arc},
    time::Instant,
};
use tao::{
    event_loop::{EventLoopProxy, EventLoopWindowTarget},
    platform::windows::{WindowBuilderExtWindows, WindowExtWindows},
    window::{Window, WindowBuilder},
};

// Construction is synchronous, scoped to event dispatch on the host's UI thread. No
// target reference escapes the scope or needs a fabricated lifetime.
scoped_tls::scoped_thread_local!(static TARGET: EventLoopWindowTarget<UserEvent>);
fn with_target<R>(target: &EventLoopWindowTarget<UserEvent>, f: impl FnOnce() -> R) -> R {
    TARGET.set(target, f)
}
thread_local! {
    // Servo has process-global initialization (verified on 0.5); retain it until the
    // host exits.
    static RUNTIME: RefCell<Option<Rc<Servo>>> = const { RefCell::new(None) };
    static VIEWS: RefCell<HashMap<ViewId, Weak<State>>> = RefCell::new(HashMap::new());
}

/// A line in the host's diagnostic log.
fn log(text: &str) {
    crate::journal::log("servo", text);
}

pub(crate) enum Event {
    Wake,
    Frame(ViewId),
    Cursor(ViewId, servo::Cursor),
    Menu(ViewId),
    Reply {
        view: ViewId,
        epoch: u64,
        result: Result<String, String>,
    },
    Fault {
        view: ViewId,
        epoch: u64,
        error: String,
    },
    /// A content process exited abnormally; some pages may be dead (see `watchdog`).
    ContentCrashed {
        code: u32,
    },
    /// The result of a protocol `query` (see `host`).
    Answer {
        view: ViewId,
        id: u64,
        result: Result<String, String>,
    },
    /// The answer to a liveness check sent after a content process died.
    Alive {
        view: ViewId,
        alive: bool,
    },
}
fn post(proxy: &EventLoopProxy<UserEvent>, event: Event) {
    let _ = proxy.send_event(UserEvent::Servo(event));
}
#[derive(Clone)]
struct Waker(EventLoopProxy<UserEvent>);
impl servo::EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn servo::EventLoopWaker> {
        Box::new(self.clone())
    }
    fn wake(&self) {
        post(&self.0, Event::Wake);
    }
}

struct State {
    page: page::ServoPage,
    window: Rc<Window>,
    proxy: EventLoopProxy<UserEvent>,
    scoped: PageEventProxy,
    navigation: Rc<bridge::Navigation>,
    bridge: RefCell<bridge::Bridge>,
    input: RefCell<input::Input>,
    menu: Rc<RefCell<Option<servo::ContextMenu>>>,
    cursor: Cell<servo::Cursor>,
    visible: Cell<bool>,
    painted: Cell<bool>,
    frame_pending: Rc<Cell<bool>>,
    /// While set, a liveness check is outstanding; no answer by then means dead.
    alive_by: Cell<Option<Instant>>,
    crashed: Cell<bool>,
}
impl State {
    /// Report this page dead, once: its tab becomes a crash placeholder.
    fn crashed(&self, reason: String) {
        self.alive_by.set(None);
        if !self.crashed.replace(true) {
            let _ = self.scoped.send_event(UserEvent::EngineCrashed(reason));
        }
    }
}
struct Delegate {
    id: ViewId,
    proxy: EventLoopProxy<UserEvent>,
    scoped: PageEventProxy,
    page: crate::tabs::PageState,
    navigation: Rc<bridge::Navigation>,
    menu: Rc<RefCell<Option<servo::ContextMenu>>>,
    frame_pending: Rc<Cell<bool>>,
    /// Ad blocking (`:ads`) and the list engine, for [`netblock`].
    adblock_on: std::sync::Arc<std::sync::atomic::AtomicBool>,
    blocker: crate::blocklist::SharedBlocker,
}
impl servo::WebViewDelegate for Delegate {
    fn load_web_resource(&self, webview: WebView, load: servo::WebResourceLoad) {
        netblock::filter(&self.adblock_on, &self.blocker, &webview, load);
    }
    fn notify_new_frame_ready(&self, _: WebView) {
        // Servo repeats this notification on every pump until the frame is
        // painted. Keep one outstanding request through presentation: posting
        // another event on every pump starves Windows' lower-priority WM_PAINT.
        if !self.frame_pending.replace(true) {
            post(&self.proxy, Event::Frame(self.id));
        }
    }
    fn notify_cursor_changed(&self, _: WebView, cursor: servo::Cursor) {
        post(&self.proxy, Event::Cursor(self.id, cursor));
    }
    fn notify_load_status_changed(&self, _: WebView, status: servo::LoadStatus) {
        self.navigation.status(status);
        if matches!(status, servo::LoadStatus::HeadParsed) {
            if let Some(page) = view(self.id).filter(|p| !p.visible.get()) {
                page.page
                    .raw()
                    .evaluate_javascript(page::visibility_script(true), |_| {});
            }
        }
        match status {
            servo::LoadStatus::Started => {
                self.page.begin_load();
                let _ = self.scoped.send_event(UserEvent::SyncAdblock);
            }
            servo::LoadStatus::Complete => {
                self.page.end_load();
                let _ = self.scoped.send_event(UserEvent::FocusShell);
            }
            _ => {}
        }
        let _ = self.scoped.send_event(UserEvent::Redraw);
    }
    fn notify_url_changed(&self, _: WebView, _: url::Url) {
        let _ = self
            .scoped
            .send_event(UserEvent::UrlChanged { record: true });
    }
    fn notify_page_title_changed(&self, _: WebView, _: Option<String>) {
        let _ = self.scoped.send_event(UserEvent::Redraw);
    }
    fn show_console_message(&self, _: WebView, level: servo::ConsoleLogLevel, message: String) {
        // Page warnings and errors go to the diagnostic log; plain console chatter
        // would flood it.
        let lvl = format!("{level:?}");
        if lvl.contains("Warn") || lvl.contains("Error") {
            crate::journal::log("console", format!("[{lvl}] {message}"));
        }
        // Diagnostics only: BROWSER_SERVO_CONSOLE_LOG names a file for page console output.
        if let Some(path) = std::env::var_os("BROWSER_SERVO_CONSOLE_LOG") {
            use std::io::Write;
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = writeln!(file, "[{level:?}] {message}");
            }
        }
    }
    fn notify_fullscreen_state_changed(&self, _: WebView, fullscreen: bool) {
        let _ = self
            .scoped
            .send_event(UserEvent::PageFullscreen(fullscreen));
    }
    fn notify_crashed(&self, _: WebView, reason: String, _: Option<String>) {
        self.page.end_load();
        if let Some(page) = view(self.id) {
            page.crashed(format!("the page crashed: {reason}"));
        }
    }
    fn show_embedder_control(&self, _: WebView, control: servo::EmbedderControl) {
        if let servo::EmbedderControl::ContextMenu(menu) = control {
            *self.menu.borrow_mut() = Some(menu);
            post(&self.proxy, Event::Menu(self.id));
        }
    }
    fn hide_embedder_control(&self, _: WebView, id: servo::EmbedderControlId) {
        let mut menu = self.menu.borrow_mut();
        if menu.as_ref().is_some_and(|m| m.id() == id) {
            menu.take();
        }
    }
}

/// What a new page needs.
struct PageArgs<'a> {
    url: url::Url,
    /// The shell's scripts for every top-level document (composed by the browser).
    init: &'a str,
    bounds: RectPx,
    proxy: EventLoopProxy<UserEvent>,
    adblock_on: Arc<AtomicBool>,
    blocker: crate::blocklist::SharedBlocker,
}

/// Create a page in a window of its own, a child of `parent` (the host's hidden
/// window) until the browser takes it into a pane.
fn build(
    parent: &Rc<Window>,
    args: PageArgs<'_>,
    identity: ViewIdentity,
) -> anyhow::Result<Rc<State>> {
    if !TARGET.is_set() {
        anyhow::bail!("Servo view creation requires the UI event-loop scope");
    }
    let bounds = args.bounds;
    let window = Rc::new(TARGET.with(|target| {
        WindowBuilder::new()
            .with_parent_window(parent.hwnd())
            .with_decorations(false)
            .with_resizable(false)
            .with_undecorated_shadow(false)
            .with_visible(false)
            .with_inner_size(tao::dpi::PhysicalSize::new(
                bounds.w.max(1),
                bounds.h.max(1),
            ))
            .build(target)
    })?);
    let context = Rc::new(
        servo::WindowRenderingContext::new(
            window.display_handle()?,
            window.window_handle()?,
            dpi::PhysicalSize::new(bounds.w.max(1), bounds.h.max(1)),
        )
        .map_err(|e| anyhow::anyhow!("Servo graphics initialization: {e:?}"))?,
    );
    context
        .make_current()
        .map_err(|e| anyhow::anyhow!("Servo GL context: {e:?}"))?;
    let runtime = RUNTIME.with(|slot| -> anyhow::Result<Rc<Servo>> {
        if let Some(runtime) = slot.borrow().as_ref().cloned() {
            return Ok(runtime);
        }
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let multiprocess = std::env::var_os("BROWSER_SERVO_SINGLE_PROCESS").is_none();
        if multiprocess {
            // Before the first content process exists. Without it, hard crashes go
            // unnoticed, but pages still run isolated.
            if let Err(error) = watchdog::start(args.proxy.clone()) {
                log(&format!("Servo crash watchdog unavailable: {error}"));
            }
        }
        let dir = storage_dir()?;
        std::fs::create_dir_all(&dir)?;
        let runtime = Rc::new(
            ServoBuilder::default()
                .opts(servo::Opts {
                    config_dir: Some(dir),
                    // Page scripts and layout run in content processes (see
                    // `run_content_process`), so a page that crashes them takes down
                    // only its own pane. BROWSER_SERVO_SINGLE_PROCESS=1 keeps
                    // everything in the host for debugging.
                    multiprocess,
                    ..Default::default()
                })
                .preferences(web_preferences())
                .event_loop_waker(Box::new(Waker(args.proxy.clone())))
                .build(),
        );
        *slot.borrow_mut() = Some(runtime.clone());
        Ok(runtime)
    })?;
    let scripts = Rc::new(servo::UserContentManager::new(&runtime));
    // Standard APIs Servo lacks, filled in for every document and frame.
    if std::env::var_os("BROWSER_SERVO_NO_COMPAT").is_none() {
        scripts.add_script(Rc::new(include_str!("compat.js").to_string().into()));
    }
    // Diagnostics: BROWSER_SERVO_NO_SCRIPTS=1 loads pages without any of the shell's
    // scripts (no hints or modes), to tell a site's own problems from ours.
    if std::env::var_os("BROWSER_SERVO_NO_SCRIPTS").is_none() {
        scripts.add_script(Rc::new(args.init.to_string().into()));
    }
    if std::env::var_os("BROWSER_SERVO_CONSOLE_LOG").is_some() {
        // Uncaught errors don't reach the console by themselves.
        scripts.add_script(Rc::new(
            "addEventListener('error', e => console.error('[uncaught] ' + e.message + ' @ ' + e.filename + ':' + e.lineno + ':' + e.colno));
addEventListener('unhandledrejection', e => console.error('[unhandled rejection] ' + (e.reason && (e.reason.stack || e.reason))));"
                .to_string()
                .into(),
        ));
    }
    let id = identity.id;
    let scoped = PageEventProxy::new(args.proxy.clone(), id);
    let navigation = Rc::new(bridge::Navigation::default());
    let menu = Rc::new(RefCell::new(None));
    let frame_pending = Rc::new(Cell::new(false));
    let status = crate::tabs::PageState::default();
    status.begin_load();
    let raw = WebViewBuilder::new(&runtime, context.clone())
        .url(args.url)
        .hidpi_scale_factor(euclid::Scale::new(window.scale_factor() as f32))
        .user_content_manager(scripts)
        .delegate(Rc::new(Delegate {
            id,
            proxy: args.proxy.clone(),
            scoped: scoped.clone(),
            page: status.clone(),
            navigation: navigation.clone(),
            menu: menu.clone(),
            frame_pending: frame_pending.clone(),
            adblock_on: args.adblock_on.clone(),
            blocker: args.blocker.clone(),
        }))
        .build();
    let page = page::ServoPage::new(
        identity,
        raw,
        runtime,
        context,
        window.clone(),
        parent.clone(),
    );
    page.set_bounds(bounds).map_err(anyhow::Error::msg)?;
    let state = Rc::new(State {
        page,
        window,
        proxy: args.proxy,
        scoped,
        navigation: navigation.clone(),
        bridge: RefCell::new(bridge::Bridge::new(navigation, id)),
        input: RefCell::new(Default::default()),
        menu,
        cursor: Cell::new(servo::Cursor::Default),
        visible: Cell::new(false),
        painted: Cell::new(false),
        frame_pending,
        alive_by: Cell::new(None),
        crashed: Cell::new(false),
    });
    VIEWS.with(|views| {
        views.borrow_mut().insert(id, Rc::downgrade(&state));
    });
    Ok(state)
}

/// Web platform features Servo implements but leaves off by default; its own browser
/// turns these on as "experimental web platform features". Common sites need them:
/// GitHub breaks without IntersectionObserver, and YouTube loads thumbnails with it.
/// APIs that would need a permission prompt (notifications, permissions, protocol
/// handlers, reading the clipboard) stay off: the shell has no UI to answer one.
fn web_preferences() -> servo::Preferences {
    let mut p = servo::Preferences {
        dom_intersection_observer_enabled: true,
        dom_adoptedstylesheet_enabled: true,
        dom_fontface_enabled: true,
        dom_indexeddb_enabled: true,
        dom_exec_command_enabled: true,
        dom_offscreen_canvas_enabled: true,
        dom_sanitizer_enabled: true,
        dom_storage_manager_api_enabled: true,
        layout_columns_enabled: true,
        layout_container_queries_enabled: true,
        layout_css_alpha_color_function_enabled: true,
        layout_css_attr_enabled: true,
        layout_css_ellipse_corners_enabled: true,
        layout_css_progress_function_enabled: true,
        layout_variable_fonts_enabled: true,
        ..Default::default()
    };
    // Diagnostics: BROWSER_SERVO_PREFS="name=value,..." overrides any Servo preference.
    if let Ok(spec) = std::env::var("BROWSER_SERVO_PREFS") {
        for item in spec.split(',').filter(|s| !s.trim().is_empty()) {
            let Some((name, value)) = item.split_once('=') else {
                continue;
            };
            let value = match value.trim() {
                "true" => servo::PrefValue::Bool(true),
                "false" => servo::PrefValue::Bool(false),
                v => v
                    .parse()
                    .map(servo::PrefValue::Int)
                    .unwrap_or_else(|_| servo::PrefValue::Str(v.into())),
            };
            // Servo panics on an unknown name; report it instead.
            let set = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                p.set_value(name.trim(), value)
            }));
            if set.is_err() {
                log(&format!("BROWSER_SERVO_PREFS: unknown preference {name}"));
            }
        }
    }
    p
}
/// In multi-process mode Servo relaunches this executable as
/// `browser --content-process <token>` to run page scripts and layout. Returns true
/// when this process was one of those; it has then already run to completion.
pub(crate) fn run_content_process() -> bool {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("--content-process") {
        return false;
    }
    let Some(token) = args.next() else {
        return false;
    };
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    servo::run_content_process(token);
    true
}

fn storage_dir() -> anyhow::Result<std::path::PathBuf> {
    // Explicit test override never changes the normal WebView2 profile.
    if let Some(dir) = std::env::var_os("BROWSER_SERVO_DATA_DIR") {
        return Ok(dir.into());
    }
    let dir = directories::ProjectDirs::from("", "", "browser")
        .ok_or_else(|| anyhow::anyhow!("No browser data directory"))?;
    Ok(dir.data_dir().join("engines").join("servo"))
}
fn views() -> Vec<Rc<State>> {
    VIEWS.with(|views| {
        let mut views = views.borrow_mut();
        views.retain(|_, view| view.strong_count() > 0);
        views.values().filter_map(Weak::upgrade).collect()
    })
}

/// The IDs of Servo's live content processes (its pages run in them), for `:res`.
pub(crate) fn content_pids() -> Vec<u32> {
    watchdog::content_pids()
}

fn view(id: ViewId) -> Option<Rc<State>> {
    VIEWS.with(|views| views.borrow().get(&id).and_then(Weak::upgrade))
}

/// Called after all pages have been dropped, before the host exits.
pub(crate) fn shutdown() {
    let Some(runtime) = RUNTIME.with(|slot| slot.borrow_mut().take()) else {
        return;
    };
    // Servo 0.6 waits, without a time limit, for every page to confirm it closed, and
    // a page whose content process died never does. By now the session, terminals and
    // any pending update are taken care of, so a stuck shutdown just ends the process.
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watch = done.clone();
    let _ = std::thread::Builder::new()
        .name("servo-shutdown-limit".into())
        .spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(5));
            if !watch.load(std::sync::atomic::Ordering::Acquire) {
                log("Servo shutdown exceeded its limit; exiting");
                std::process::exit(0);
            }
        });
    drop(runtime);
    done.store(true, std::sync::atomic::Ordering::Release);
}
