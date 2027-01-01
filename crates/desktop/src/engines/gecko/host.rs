//! The Gecko helper (`browser --gecko-host`): starts Firefox and serves every Gecko page
//! of a browser, driven over the engine helper protocol (`docs/engine-protocol.md`).
//!
//! It drives Firefox over WebDriver BiDi. Each page is a Firefox window with one tab. A
//! window has two BiDi contexts: the page, and the "chrome" around it (Firefox's own
//! interface), for what BiDi can't do to a page: zoom, hiding, the window's handle and
//! whether back and forward lead anywhere. Firefox allows that only when started with
//! `MOZ_REMOTE_ALLOW_SYSTEM_ACCESS`. Its port is open to this PC alone, and it takes one
//! connection, which is this helper's.
use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::{BufRead, BufReader, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::mpsc::{channel, Receiver, Sender},
    time::{Duration, Instant},
};

use anyhow::Context;
use serde_json::{json, Value};

use super::{
    bidi::{self, Bidi},
    window,
};
use crate::engines::remote::protocol::{self, Command, Envelope, Event, Surface, VERSION};

/// How long Firefox may take to start, and to answer while a page is being set up.
const START_LIMIT: Duration = Duration::from_secs(40);
const REPLY_LIMIT: Duration = Duration::from_secs(15);
/// How long Firefox may take to close; the browser ends the helper after three seconds.
const CLOSE_LIMIT: Duration = Duration::from_millis(2500);
/// How long the helper may outlive the browser, whatever it's doing.
const QUIT_LIMIT: Duration = Duration::from_secs(5);
/// How long to wait for the previous helper to let go of the profile.
const PROFILE_LIMIT: Duration = Duration::from_secs(8);

/// Firefox's settings for its life in a pane (`user.js`).
const PREFERENCES: &str = r#"// Written by the browser at every start.
user_pref("toolkit.legacyUserProfileCustomizations.stylesheets", true);
user_pref("browser.tabs.inTitlebar", 0);
user_pref("browser.startup.page", 0);
// The user's own Firefox updates the program they share.
user_pref("app.update.disabledForTesting", true);
user_pref("browser.newtab.preload", false);
user_pref("browser.aboutwelcome.enabled", false);
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("browser.sessionstore.resume_from_crash", false);
user_pref("browser.tabs.warnOnClose", false);
user_pref("datareporting.policy.dataSubmissionEnabled", false);
user_pref("signon.rememberSignons", false);
// Keep Firefox's safety checks (Safe Browsing), which remote control turns off.
user_pref("remote.prefs.recommended", false);
// New windows open as background tabs, which the helper hands to the browser.
user_pref("browser.link.open_newwindow", 3);
user_pref("browser.link.open_newwindow.restriction", 0);
user_pref("browser.tabs.loadDivertedInBackground", true);
// A fullscreen video fills the pane's window, not the monitor.
user_pref("full-screen-api.ignore-widgets", true);
// Zoom is the browser's, not remembered per site here.
user_pref("browser.zoom.siteSpecific", false);
// Take the helper's word for which window is active. Windows tells only top-level ones, and
// without it a page in a pane has no caret, drop-down lists or keys.
user_pref("focusmanager.testmode", true);
// The browser says when a page is hidden; a child window only looks covered.
user_pref("widget.windows.window_occlusion_tracking.enabled", false);
"#;
/// Only the page shows: no tabs, toolbars, sidebar or link addresses. Firefox keeps its windows wider than
/// a narrow pane otherwise.
const STYLE: &str = "#navigator-toolbox, #sidebar-main, #sidebar-box, \
#sidebar-launcher-splitter, #sidebar-splitter, #statuspanel { display: none !important; }
:root, body { min-width: 0 !important; min-height: 0 !important; }\n";

/// The channels `window.__post` and [`WATCH`] send on.
const PAGE_CHANNEL: &str = "page";
const WINDOW_CHANNEL: &str = "window";

/// Connects a page's `window.__post` to the helper.
const LINK: &str = "window.__post = (message) => send(String(message));";

// What the helper runs in a window's chrome.
const HANDLE: &str = "docShell.treeOwner.QueryInterface(Ci.nsIInterfaceRequestor)\
.getInterface(Ci.nsIBaseWindow).nativeHandle";
/// Firefox's own shortcuts (close tab, new window, …) would act on a window that's only
/// a pane. Those for editing text stay.
const NO_SHORTCUTS: &str = "for (const key of document.querySelectorAll('key')) {\
 if (!key.closest('#editMenuKeys')) key.setAttribute('disabled', 'true'); }";
/// Reports what happens to a window's page ([`Report`]) the way Firefox's own toolbar
/// learns of it. BiDi's navigation events leave out going back to a page Firefox kept in
/// memory. The blank page a window starts with isn't somewhere to go back to.
const WATCH: &str = "(send) => {
  const { STATE_START, STATE_STOP, STATE_IS_NETWORK } = Ci.nsIWebProgressListener;
  let blank = true;
  const tell = (report) => send(JSON.stringify(report));
  const at = (url) => tell({
    is: 'at', url, back: !blank && gBrowser.canGoBack, forward: gBrowser.canGoForward,
  });
  gBrowser.addProgressListener({
    onLocationChange(progress, request, uri) {
      if (progress.isTopLevel && !(blank && uri.spec === 'about:blank')) at(uri.spec);
    },
    onStateChange(progress, request, flags) {
      if (!progress.isTopLevel || !(flags & STATE_IS_NETWORK)) return;
      if (flags & STATE_START) tell({ is: 'loading' });
      if (!(flags & STATE_STOP)) return;
      const url = gBrowser.currentURI.spec;
      if (blank && url !== 'about:blank') {
        gBrowser.selectedBrowser.purgeSessionHistory();
        blank = false;
        at(url);
      }
      tell({ is: 'loaded' });
    },
  });
  gBrowser.addEventListener('oop-browser-crashed', () => tell({ is: 'crashed' }));
  addEventListener('mousedown', () => window.focus(), true);
}";
const FOCUS: &str = "window.focus(); gBrowser.selectedBrowser.focus()";
const PROCESSES: &str = "ChromeUtils.requestProcInfo()\
.then(main => [main.pid, ...main.children.map(child => child.pid)].join(' '))";

/// Run as the Gecko helper if this process was started as one. Returns true when it was
/// (and has finished).
pub(crate) fn run_if_helper() -> bool {
    if std::env::args().nth(1).as_deref() != Some(super::HOST_FLAG) {
        return false;
    }
    let (inputs, queue) = channel();
    read_commands(inputs.clone());
    emit(
        None,
        Event::Hello {
            protocol: VERSION,
            engine: "gecko".into(),
        },
    );
    match Host::start(inputs, queue) {
        Ok(mut host) => host.run(),
        Err((error, queue)) => refuse(&queue, &format!("Gecko couldn't start: {error:#}")),
    }
    true
}

/// What the helper acts on.
enum Input {
    Command(Envelope<Command>),
    Firefox(Value),
    /// The connection to Firefox ended.
    FirefoxGone,
}

fn emit(view: Option<u64>, body: Event) {
    let line = protocol::encode(&Envelope { view, body });
    // The browser would skip it anyway.
    if line.len() > protocol::MAX_LINE {
        return;
    }
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(line.as_bytes());
    let _ = out.flush();
}

fn read_commands(inputs: Sender<Input>) {
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let Some(command) = protocol::decode::<Envelope<Command>>(&line) else {
                continue;
            };
            if matches!(command.body, Command::Quit) {
                break;
            }
            let _ = inputs.send(Input::Command(command));
        }
        // Told to quit, or the browser is gone: so is this, whatever Firefox is doing.
        let _ = inputs.send(Input::Command(Envelope::helper(Command::Quit)));
        std::thread::sleep(QUIT_LIMIT);
        std::process::exit(0);
    });
}

/// Firefox didn't start: tell every page, until the browser closes them.
fn refuse(queue: &Receiver<Input>, reason: &str) {
    while let Ok(input) = queue.recv() {
        let Input::Command(Envelope { view, body }) = input else {
            continue;
        };
        match body {
            Command::Open { .. } => emit(
                view,
                Event::Crashed {
                    reason: reason.into(),
                },
            ),
            Command::Quit => return,
            _ => {}
        }
    }
}

/// A Firefox window, by the names it goes by.
#[derive(Clone)]
struct Window {
    /// The page's BiDi context.
    page: String,
    /// The context of Firefox's interface around it.
    chrome: String,
    /// BiDi's name for the window.
    client: String,
    handle: isize,
}

struct Page {
    window: Window,
    url: String,
    history: (bool, bool),
}

/// What [`WATCH`] says about a page.
#[derive(Debug, PartialEq, serde::Deserialize)]
#[serde(tag = "is", rename_all = "lowercase")]
enum Report {
    At {
        url: String,
        back: bool,
        forward: bool,
    },
    Loading,
    Loaded,
    Crashed,
}

/// What to do with the reply to a command.
enum Pending {
    Answer {
        view: u64,
        id: u64,
    },
    Processes,
    /// Say so if it failed.
    Notice(u64),
    /// The same, and the page is no longer loading.
    Navigation(u64),
    Nothing,
}

struct Host {
    bidi: Bidi,
    queue: Receiver<Input>,
    /// Arrived while waiting for a reply; next in line.
    waiting: VecDeque<Input>,
    pending: HashMap<u64, Pending>,
    pages: HashMap<u64, Page>,
    /// Tabs a page opened (by context), until their address is known.
    popups: HashMap<String, u64>,
    /// The window Firefox started with, for the first page.
    spare: Option<Window>,
    processes: Vec<u32>,
    job: window::Job,
    firefox: Child,
    /// Held so that no other Firefox uses the profile.
    _profile: File,
}

/// Where Gecko's Firefox profile lives: cookies and sites' data, apart from the user's
/// own Firefox. `BROWSER_GECKO_DATA_DIR` overrides it, for tests.
fn profile_dir() -> anyhow::Result<PathBuf> {
    if let Some(dir) = std::env::var_os("BROWSER_GECKO_DATA_DIR") {
        return Ok(dir.into());
    }
    let data = crate::session::local_data_dir().context("no data folder")?;
    Ok(data.join("gecko"))
}

/// Write the profile's settings and take hold of it: Firefox refuses to share one.
fn prepare_profile(dir: &Path) -> anyhow::Result<File> {
    std::fs::create_dir_all(dir.join("chrome")).context("creating the Gecko profile")?;
    let until = Instant::now() + PROFILE_LIMIT;
    let lock = loop {
        // The previous helper holds it until its Firefox has closed.
        let held = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(dir.join("browser.lock"));
        match held {
            Ok(file) => break file,
            Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => anyhow::bail!("another browser window is using the Gecko profile"),
        }
    };
    std::fs::write(dir.join("user.js"), PREFERENCES).context("writing Gecko's settings")?;
    std::fs::write(dir.join("chrome").join("userChrome.css"), STYLE)?;
    Ok(lock)
}

/// Start Firefox and wait for the address it can be driven at.
fn start_firefox(profile: &Path) -> anyhow::Result<(Child, String)> {
    let exe = super::firefox().context(super::NOT_INSTALLED)?;
    let mut firefox = std::process::Command::new(&exe)
        .args(["--no-remote", "--wait-for-browser", "--profile"])
        .arg(profile)
        .args(["--remote-debugging-port", "0", "about:blank"])
        .env("MOZ_REMOTE_ALLOW_SYSTEM_ACCESS", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting Firefox ({})", exe.display()))?;
    let stderr = firefox.stderr.take().context("Firefox's output")?;
    let (found, address) = channel();
    std::thread::spawn(move || {
        // Read on to the end: a full pipe would stop Firefox.
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if let Some(at) = listening_at(&line) {
                let _ = found.send(at.to_string());
            }
        }
    });
    let address = address
        .recv_timeout(START_LIMIT)
        .context("Firefox didn't open its remote control port")?;
    Ok((firefox, address))
}

/// The address in Firefox's `WebDriver BiDi listening on ws://127.0.0.1:1234`.
fn listening_at(line: &str) -> Option<&str> {
    let (_, address) = line.split_once("WebDriver BiDi listening on ")?;
    Some(address.trim())
}

/// The function BiDi runs at the start of every document of a page: it connects
/// `window.__post` to the helper, then runs the shell's scripts.
fn preload(init: &str) -> String {
    format!("(send) => {{\nif (window !== window.top) return;\n{LINK}\n{init}\n}}")
}

/// A channel argument for a script: calling it sends a `script.message`.
fn channel_argument(name: &str) -> Value {
    json!({ "type": "channel", "value": { "channel": name } })
}

impl Host {
    /// On failure, hands back the queue, so the browser can still be told.
    fn start(
        inputs: Sender<Input>,
        queue: Receiver<Input>,
    ) -> Result<Host, (anyhow::Error, Receiver<Input>)> {
        let before = window::foreground();
        let job = match window::Job::enter() {
            Ok(job) => job,
            Err(error) => return Err((error.context("grouping Firefox with the helper"), queue)),
        };
        let begin = || -> anyhow::Result<_> {
            let profile_dir = profile_dir()?;
            let profile = prepare_profile(&profile_dir)?;
            let parking = window::Parking::open(job, Vec::new());
            let (firefox, address) = start_firefox(&profile_dir)?;
            let bidi = bidi::connect(&address, move |message| {
                let _ = inputs.send(message.map_or(Input::FirefoxGone, Input::Firefox));
            })?;
            Ok((profile, parking, firefox, bidi))
        };
        let (profile, parking, firefox, bidi) = match begin() {
            Ok(started) => started,
            Err(error) => {
                job.end_others();
                return Err((error, queue));
            }
        };
        let mut host = Host {
            bidi,
            queue,
            waiting: VecDeque::new(),
            pending: HashMap::new(),
            pages: HashMap::new(),
            popups: HashMap::new(),
            spare: None,
            processes: Vec::new(),
            job,
            firefox,
            _profile: profile,
        };
        let ready = host.begin_session();
        drop(parking);
        match ready {
            Ok(window) => {
                window::give_back_foreground(window.handle, before);
                host.spare = Some(window);
                Ok(host)
            }
            Err(error) => {
                // The commands that came meanwhile are still to be answered.
                let (again, queue) = channel();
                for input in host.waiting.drain(..).chain(host.queue.try_iter()) {
                    let _ = again.send(input);
                }
                job.end_others();
                std::thread::spawn(move || {
                    while let Ok(input) = host.queue.recv() {
                        let _ = again.send(input);
                    }
                });
                Err((error, queue))
            }
        }
    }

    fn begin_session(&mut self) -> anyhow::Result<Window> {
        // Alerts and questions are the user's to answer, not remote control's.
        let wanted = json!({ "unhandledPromptBehavior": { "default": "ignore" } });
        self.call(
            "session.new",
            json!({ "capabilities": { "alwaysMatch": wanted } }),
        )?;
        let events = ["browsingContext", "script.message"];
        self.call("session.subscribe", json!({ "events": events }))?;
        let tree = self.call("browsingContext.getTree", json!({}))?;
        self.identify(&tree["contexts"][0])
    }

    /// Send a command and wait for its result. Only for setting up windows: a page that
    /// hangs must never hold up the others.
    fn call(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        let id = self.bidi.send(method, params)?;
        let until = Instant::now() + REPLY_LIMIT;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let input = self
                .queue
                .recv_timeout(left)
                .with_context(|| format!("Firefox didn't answer {method}"))?;
            match input {
                Input::Firefox(message) if message["id"] == id => {
                    let result = bidi::outcome(&message);
                    return result.cloned().map_err(anyhow::Error::msg);
                }
                Input::FirefoxGone => {
                    self.waiting.push_back(Input::FirefoxGone);
                    anyhow::bail!("Firefox closed");
                }
                other => self.waiting.push_back(other),
            }
        }
    }

    /// Send a command without waiting; `pending` says what its reply is for.
    fn send(&mut self, method: &str, params: Value, pending: Pending) {
        // A failure to send means Firefox is gone, which the reading side reports.
        if let Ok(id) = self.bidi.send(method, params) {
            self.pending.insert(id, pending);
        }
    }

    /// Run `script` in a page or in the interface around it.
    fn evaluate(&mut self, context: &str, script: &str, pending: Pending) {
        self.send("script.evaluate", evaluation(context, script), pending);
    }

    /// The names of the window holding the page `context` (from BiDi's tree).
    fn identify(&mut self, context: &Value) -> anyhow::Result<Window> {
        let text = |key: &str| context[key].as_str().map(str::to_string);
        let page = text("context").context("Firefox has no page")?;
        let client = text("clientWindow").context("Firefox's page has no window")?;
        let tree = self
            .call("browsingContext.getTree", json!({ "moz:scope": "chrome" }))
            .context("this needs a newer Firefox")?;
        let chrome = tree["contexts"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c["clientWindow"] == client)
            .and_then(|c| c["context"].as_str())
            .context("Firefox's window has no interface")?
            .to_string();
        let reply = self.call("script.evaluate", evaluation(&chrome, HANDLE))?;
        let handle = reply["result"]["value"]
            .as_str()
            .and_then(|text| isize::from_str_radix(text.trim_start_matches("0x"), 16).ok())
            .context("Firefox's window has no handle")?;
        Ok(Window {
            page,
            chrome,
            client,
            handle,
        })
    }

    fn new_window(&mut self) -> anyhow::Result<Window> {
        let before = window::foreground();
        let placed = self.pages.values().map(|p| p.window.handle).collect();
        let parking = window::Parking::open(self.job, placed);
        let created = self.call("browsingContext.create", json!({ "type": "window" }))?;
        let root = json!({ "root": created["context"], "maxDepth": 0 });
        let window = self
            .call("browsingContext.getTree", root)
            .and_then(|tree| self.identify(&tree["contexts"][0]));
        drop(parking);
        match &window {
            Ok(window) => window::give_back_foreground(window.handle, before),
            Err(_) => self.discard(&created["context"]),
        }
        window
    }

    /// Close a window or tab that no page of the browser is for.
    fn discard(&mut self, context: &Value) {
        let params = json!({ "context": context });
        self.send("browsingContext.close", params, Pending::Nothing);
    }

    fn open(&mut self, view: u64, url: String, init: &str) -> anyhow::Result<()> {
        let window = match self.spare.take() {
            Some(window) => window,
            None => self.new_window()?,
        };
        if let Err(error) = self.set_up(&window, view, init) {
            self.discard(&json!(window.page));
            return Err(error);
        }
        emit(
            Some(view),
            Event::Ready {
                surface: Surface::Window {
                    handle: window.handle as i64,
                },
            },
        );
        self.pages.insert(
            view,
            Page {
                window,
                url: String::new(),
                history: (false, false),
            },
        );
        self.command(view, Command::Navigate { url });
        Ok(())
    }

    /// Connect a window's page and interface to the helper.
    fn set_up(&mut self, window: &Window, view: u64, init: &str) -> anyhow::Result<()> {
        self.call(
            "script.addPreloadScript",
            json!({
                "functionDeclaration": preload(init),
                "arguments": [channel_argument(PAGE_CHANNEL)],
                "contexts": [window.page],
            }),
        )?;
        self.evaluate(&window.chrome, NO_SHORTCUTS, Pending::Notice(view));
        self.call(
            "script.callFunction",
            json!({
                "functionDeclaration": WATCH,
                "arguments": [channel_argument(WINDOW_CHANNEL)],
                "target": { "context": window.chrome },
                "awaitPromise": false,
            }),
        )?;
        Ok(())
    }

    fn run(&mut self) {
        loop {
            let next = self.waiting.pop_front();
            let Some(input) = next.or_else(|| self.queue.recv().ok()) else {
                return;
            };
            match input {
                Input::FirefoxGone => return,
                Input::Firefox(message) => self.on_message(&message),
                Input::Command(Envelope { view, body }) => match (view, body) {
                    (_, Command::Quit) => return self.quit(),
                    (Some(view), Command::Open { url, init }) => {
                        if let Err(error) = self.open(view, url, &init) {
                            let reason = format!("Gecko couldn't open the page: {error:#}");
                            emit(Some(view), Event::Crashed { reason });
                        }
                    }
                    (Some(view), Command::Close) => {
                        let Some(page) = self.pages.remove(&view) else {
                            continue;
                        };
                        if self.pages.is_empty() {
                            return self.quit();
                        }
                        let params = json!({ "context": page.window.page });
                        self.send("browsingContext.close", params, Pending::Notice(view));
                    }
                    (Some(view), command) => self.command(view, command),
                    // Gecko has no ad blocker to switch.
                    (None, _) => {}
                },
            }
        }
    }

    /// Close Firefox properly, so it saves cookies. What's left of it ends with this
    /// process (see [`window::Job`]).
    fn quit(&mut self) {
        let _ = self.bidi.send("browser.close", json!({}));
        let until = Instant::now() + CLOSE_LIMIT;
        while matches!(self.firefox.try_wait(), Ok(None)) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Do what the browser asks of an open page.
    fn command(&mut self, view: u64, command: Command) {
        let Some(page) = self.pages.get(&view) else {
            return;
        };
        let Window {
            page: context,
            chrome,
            handle,
            ..
        } = page.window.clone();
        let notice = Pending::Notice(view);
        match command {
            Command::Navigate { url } => self.send(
                "browsingContext.navigate",
                json!({ "context": context, "url": url, "wait": "none" }),
                Pending::Navigation(view),
            ),
            Command::Reload => self.send(
                "browsingContext.reload",
                json!({ "context": context, "wait": "none" }),
                notice,
            ),
            Command::Go { forward } => self.send(
                "browsingContext.traverseHistory",
                json!({ "context": context, "delta": if forward { 1 } else { -1 } }),
                notice,
            ),
            Command::Zoom { percent } => {
                let zoom = f64::from(percent) / 100.0;
                let script = format!("gBrowser.selectedBrowser.fullZoom = {zoom}; 0");
                self.evaluate(&chrome, &script, notice);
            }
            Command::Focus => {
                window::focus(handle);
                self.evaluate(&chrome, FOCUS, notice);
            }
            Command::Eval { script } => self.send(
                "script.evaluate",
                json!({
                    "expression": script,
                    "target": { "context": context },
                    "awaitPromise": false,
                }),
                notice,
            ),
            Command::Click { x, y } => {
                let click = json!([
                    { "type": "pointerMove", "x": x.round(), "y": y.round() },
                    { "type": "pointerDown", "button": 0 },
                    { "type": "pointerUp", "button": 0 },
                ]);
                let mouse = json!({ "type": "pointer", "id": "mouse", "actions": click });
                self.send(
                    "input.performActions",
                    json!({ "context": context, "actions": [mouse] }),
                    notice,
                );
            }
            Command::Show { visible } => {
                let script = format!("gBrowser.selectedBrowser.docShellIsActive = {visible}; 0");
                self.evaluate(&chrome, &script, notice);
            }
            Command::Query { id, script } => {
                self.evaluate(&context, &script, Pending::Answer { view, id });
            }
            Command::Open { .. } | Command::Close | Command::Quit | Command::Adblock { .. } => {}
        }
    }

    fn on_message(&mut self, message: &Value) {
        if let Some(id) = message["id"].as_u64() {
            if let Some(pending) = self.pending.remove(&id) {
                self.on_reply(pending, message);
            }
            return;
        }
        let Some(method) = message["method"].as_str() else {
            return;
        };
        let params = &message["params"];
        if method == "script.message" {
            let context = params["source"]["context"].as_str().unwrap_or_default();
            let body = params["data"]["value"].as_str().unwrap_or_default();
            // The page's own scripts can send on its channel, never on the window's.
            if params["channel"] == PAGE_CHANNEL {
                if let Some(view) = self.view_of(context) {
                    emit(Some(view), Event::Message { body: body.into() });
                }
            } else if let (Some(view), Ok(report)) =
                (self.view_of_chrome(context), serde_json::from_str(body))
            {
                self.on_report(view, report);
            }
            return;
        }
        let context = params["context"].as_str().unwrap_or_default();
        let url = params["url"].as_str().unwrap_or_default();
        if method == "browsingContext.contextCreated" {
            self.on_context(params, context, url);
            return;
        }
        if let Some(view) = self.popups.get(context).copied() {
            match method {
                "browsingContext.navigationStarted" => self.hand_over(view, context, url),
                "browsingContext.contextDestroyed" => {
                    self.popups.remove(context);
                }
                _ => {}
            }
            return;
        }
        let Some(view) = self.view_of(context) else {
            return;
        };
        match method {
            "browsingContext.downloadWillBegin" => {
                let name = params["suggestedFilename"].as_str().unwrap_or("a file");
                emit(Some(view), Event::LoadEnd);
                emit(
                    Some(view),
                    Event::Notice {
                        text: format!("Firefox is downloading {name} to its downloads folder"),
                    },
                );
            }
            "browsingContext.contextDestroyed" => {
                self.pages.remove(&view);
                let reason = "the page closed its window".into();
                emit(Some(view), Event::Crashed { reason });
            }
            _ => {}
        }
    }

    /// The page whose BiDi context is `context`. Frames have contexts of their own, which
    /// aren't pages.
    fn view_of(&self, context: &str) -> Option<u64> {
        self.pages
            .iter()
            .find(|(_, page)| page.window.page == context)
            .map(|(view, _)| *view)
    }

    fn view_of_chrome(&self, context: &str) -> Option<u64> {
        self.pages
            .iter()
            .find(|(_, page)| page.window.chrome == context)
            .map(|(view, _)| *view)
    }

    /// A new context: if it's a tab or window a page opened, the browser should have it
    /// instead. A Shift+click opens a window of its own, which doesn't say from where.
    fn on_context(&mut self, params: &Value, context: &str, url: &str) {
        let spare = self.spare.as_ref().is_some_and(|w| w.page == context);
        if !params["parent"].is_null() || spare || self.view_of(context).is_some() {
            return;
        }
        let window = params["clientWindow"].as_str().unwrap_or_default();
        let opener = self
            .pages
            .iter()
            .find(|(_, page)| page.window.client == window)
            .map(|(view, _)| *view)
            .or_else(|| self.pages.keys().max().copied());
        let Some(view) = opener else { return };
        self.popups.insert(context.into(), view);
        self.hand_over(view, context, url);
    }

    /// Hand a tab to the browser once its address is known. Firefox's own pages (`about:`)
    /// aren't something a page opened.
    fn hand_over(&mut self, view: u64, context: &str, url: &str) {
        if url.is_empty() || url.starts_with("about:") {
            return;
        }
        self.popups.remove(context);
        self.discard(&json!(context));
        match crate::page_trust::page_link(url) {
            Some(url) => emit(Some(view), Event::NewWindow { url }),
            None => {
                let text = "Gecko: this kind of link can't open in a tab".into();
                emit(Some(view), Event::Notice { text });
            }
        }
    }

    fn on_report(&mut self, view: u64, report: Report) {
        let Some(page) = self.pages.get_mut(&view) else {
            return;
        };
        match report {
            Report::At { url, back, forward } => {
                if page.url != url {
                    page.url = url.clone();
                    emit(Some(view), Event::Url { url });
                }
                if page.history != (back, forward) {
                    page.history = (back, forward);
                    emit(Some(view), Event::History { back, forward });
                }
            }
            Report::Loading => emit(Some(view), Event::LoadStart),
            Report::Loaded => {
                emit(Some(view), Event::LoadEnd);
                let Window {
                    page: context,
                    chrome,
                    ..
                } = page.window.clone();
                // Firefox cuts a page's channel when it leaves it, and doesn't run the
                // preload script again on going back to one it kept in memory.
                self.send(
                    "script.callFunction",
                    json!({
                        "functionDeclaration": format!("(send) => {{ {LINK} }}"),
                        "arguments": [channel_argument(PAGE_CHANNEL)],
                        "target": { "context": context },
                        "awaitPromise": false,
                    }),
                    Pending::Notice(view),
                );
                self.evaluate(&chrome, PROCESSES, Pending::Processes);
            }
            Report::Crashed => {
                let reason = "its Firefox content process stopped".into();
                emit(Some(view), Event::Crashed { reason });
            }
        }
    }

    fn on_reply(&mut self, pending: Pending, reply: &Value) {
        match pending {
            Pending::Nothing => {}
            Pending::Notice(view) | Pending::Navigation(view) => {
                let Err(text) = bidi::outcome(reply) else {
                    return;
                };
                // A navigation another one overtook, or a page closed meanwhile.
                let expected = text.contains("NS_BINDING_ABORTED")
                    || text.starts_with("no such frame")
                    || !self.pages.contains_key(&view);
                if !expected {
                    if matches!(pending, Pending::Navigation(_)) {
                        emit(Some(view), Event::LoadEnd);
                    }
                    let text = format!("Gecko: {text}");
                    emit(Some(view), Event::Notice { text });
                }
            }
            Pending::Answer { view, id } => {
                let (value, error) = match bidi::script_text(reply) {
                    Ok(value) => (Some(value), None),
                    Err(error) => (None, Some(error)),
                };
                emit(Some(view), Event::Answer { id, value, error });
            }
            Pending::Processes => {
                let Ok(text) = bidi::script_text(reply) else {
                    return;
                };
                let pids: Vec<u32> = text.split(' ').filter_map(|p| p.parse().ok()).collect();
                if pids != self.processes {
                    self.processes = pids.clone();
                    emit(None, Event::Processes { pids });
                }
            }
        }
    }
}

fn evaluation(context: &str, script: &str) -> Value {
    json!({
        "expression": script,
        "target": { "context": context },
        "awaitPromise": true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firefox_says_where_it_listens() {
        assert_eq!(
            listening_at("WebDriver BiDi listening on ws://127.0.0.1:50123\r"),
            Some("ws://127.0.0.1:50123")
        );
        assert_eq!(listening_at("*** You are running in headless mode."), None);
    }

    #[test]
    fn window_reports_are_read() {
        let read = |text| serde_json::from_str::<Report>(text).ok();
        assert_eq!(
            read(r#"{"is":"at","url":"https://a.test/","back":true,"forward":false}"#),
            Some(Report::At {
                url: "https://a.test/".into(),
                back: true,
                forward: false
            })
        );
        assert_eq!(read(r#"{"is":"loaded"}"#), Some(Report::Loaded));
        assert_eq!(read("shell-key:x"), None);
    }

    #[test]
    fn a_profile_serves_one_helper_at_a_time() {
        let dir = std::env::temp_dir().join(format!("browser-gecko-{}", std::process::id()));
        let held = prepare_profile(&dir).unwrap();
        assert!(File::open(dir.join("browser.lock")).is_err());
        assert!(dir.join("user.js").is_file());
        // Once let go, the next one gets it.
        drop(held);
        assert!(prepare_profile(&dir).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
