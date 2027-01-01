//! The Gecko helper's integration check: start the browser as `--gecko-host` and drive a
//! real Firefox over the engine helper protocol, as the browser does. Opt-in, because it
//! needs Gecko installed (`:engine install gecko`, or `BROWSER_GECKO_FIREFOX` naming an
//! unpacked `firefox.exe`):
//!
//! ```text
//! cargo build -p browser
//! cargo test -p browser gecko_helper -- --ignored
//! ```
//!
//! It uses a throwaway profile, and nothing shows on the screen: that no window ever does is
//! one of the checks. Check the keyboard by hand, with two Gecko panes side by side: Windows
//! gives it only to the program in front.
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command as Process, Stdio},
    sync::mpsc::{channel, Receiver},
    time::{Duration, Instant},
};

use super::remote::protocol::{decode, encode, Command, Envelope, Event, Surface, VERSION};

/// A strict policy, so the check covers pages that forbid injected scripts.
const POLICY: &str = "default-src 'none'; script-src 'nonce-t'; style-src 'unsafe-inline'";
const FIXTURE: &str = "<!doctype html><meta charset=utf-8><title>Smoke</title>\
<script nonce=t>window.seen = [typeof window.__smoke, typeof window.__post, navigator.webdriver].join();</script>\
<style>body{margin:0}#b,#l{position:absolute;left:20px;width:120px;height:40px}\
#b{top:80px}#l{top:160px;background:#ccc}</style>\
<button id=b name=__post>Test</button><a id=l target=_blank rel=noopener href='/popup'>popup</a>\
<script nonce=t>b.onclick = e => { b.textContent = e.isTrusted ? 'trusted' : 'untrusted'; };</script>";

struct Helper {
    child: Child,
    /// The browser's end of the pipe, until it goes away.
    stdin: Option<ChildStdin>,
    events: Receiver<Envelope<Event>>,
    next_query: u64,
}

impl Helper {
    fn start(exe: &Path, profile: &Path) -> Helper {
        let mut child = Process::new(exe)
            .arg("--gecko-host")
            .env("BROWSER_GECKO_DATA_DIR", profile)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("starting the Gecko helper");
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (tx, events) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                eprintln!("helper> {line}");
                if let Some(event) = decode::<Envelope<Event>>(&line) {
                    if tx.send(event).is_err() {
                        break;
                    }
                }
            }
        });
        Helper {
            child,
            stdin,
            events,
            next_query: 1,
        }
    }

    fn send(&mut self, view: Option<u64>, body: Command) {
        let line = encode(&Envelope { view, body });
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    /// Wait for the first event `pick` accepts, skipping the rest.
    fn wait<T>(&self, what: &str, mut pick: impl FnMut(&Envelope<Event>) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self
                .events
                .recv_timeout(left)
                .unwrap_or_else(|e| panic!("waiting for {what}: {e}"));
            if let Event::NewWindow { url } = &event.body {
                assert!(!url.starts_with("about:"), "not a page's own: {url}");
            }
            if let Some(found) = pick(&event) {
                return found;
            }
        }
    }

    fn query(&mut self, view: u64, script: &str) -> Result<String, String> {
        let id = self.next_query;
        self.next_query += 1;
        self.send(
            Some(view),
            Command::Query {
                id,
                script: script.into(),
            },
        );
        self.wait(script, |e| match &e.body {
            Event::Answer {
                id: got,
                value,
                error,
            } if *got == id => Some(value.clone().ok_or(error.clone().unwrap_or_default())),
            _ => None,
        })
    }

    /// Ask until `script` answers `want`.
    fn until(&mut self, view: u64, script: &str, want: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut last = Err(String::new());
        while Instant::now() < deadline {
            last = self.query(view, script);
            if last.as_deref() == Ok(want) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("{script} never answered {want:?} (last: {last:?})");
    }

    fn open(&mut self, view: u64, url: &str) -> isize {
        self.send(
            Some(view),
            Command::Open {
                url: url.into(),
                init: "window.__smoke = true; window.early = !document.documentElement;".into(),
            },
        );
        let handle = self.wait("ready", |e| match &e.body {
            Event::Ready {
                surface: Surface::Window { handle },
            } if e.view == Some(view) => Some(*handle as isize),
            _ => None,
        });
        adopt(handle);
        self.send(Some(view), Command::Show { visible: true });
        self.until(view, "document.title", "Smoke");
        handle
    }

    fn history(&self, view: u64, want: (bool, bool)) {
        self.wait(&format!("history {want:?}"), |e| match e.body {
            Event::History { back, forward } if e.view == Some(view) => {
                ((back, forward) == want).then_some(())
            }
            _ => None,
        });
    }

    fn ends(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the helper didn't quit");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn fixture() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Security-Policy: {POLICY}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{FIXTURE}",
                FIXTURE.len()
            );
        }
    });
    url
}

/// The browser's window, which pages' windows go into: off the screen, on a thread that
/// answers Windows as a real one does.
fn pane() -> isize {
    use std::sync::OnceLock;
    use windows::{
        core::w,
        Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DispatchMessageW, GetMessageW, MSG, WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
        },
    };
    static PANE: OnceLock<isize> = OnceLock::new();
    *PANE.get_or_init(|| {
        let (made, window) = channel();
        std::thread::spawn(move || unsafe {
            let window = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                w!("Static"),
                w!("pane"),
                WS_POPUP | WS_VISIBLE,
                -3000,
                -3000,
                1000,
                800,
                None,
                None,
                None,
                None,
            );
            made.send(window.unwrap().0 as isize).unwrap();
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                DispatchMessageW(&message);
            }
        });
        window.recv().unwrap()
    })
}

/// Take a page's window as the browser does (`remote::client`).
fn adopt(handle: isize) {
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{
            SetParent, SetWindowLongPtrW, ShowWindow, GWL_STYLE, SW_SHOWNA, WS_CHILD,
        },
    };
    let hwnd = HWND(handle as *mut _);
    unsafe {
        SetWindowLongPtrW(hwnd, GWL_STYLE, WS_CHILD.0 as isize);
        SetParent(hwnd, Some(HWND(pane() as *mut _))).unwrap();
        let _ = ShowWindow(hwnd, SW_SHOWNA);
    }
    resize(handle, 800, 600);
}

/// Size a page's window as the browser does.
fn resize(handle: isize, width: i32, height: i32) {
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{SetWindowPos, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOZORDER},
    };
    let flags = SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOZORDER;
    unsafe { SetWindowPos(HWND(handle as *mut _), None, 0, 0, width, height, flags).unwrap() };
}

/// Watches for Firefox windows a user would see: on the desktop instead of in a pane.
struct Watch {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<Vec<String>>>,
}

impl Watch {
    fn start() -> Watch {
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let before = firefox_windows();
        let thread = std::thread::spawn(move || {
            let mut seen = Vec::new();
            while !stopped.load(Ordering::Relaxed) {
                for window in firefox_windows() {
                    if !before.contains(&window) && !seen.contains(&window) {
                        seen.push(window);
                    }
                }
                std::thread::sleep(Duration::from_millis(3));
            }
            seen
        });
        Watch {
            stop,
            thread: Some(thread),
        }
    }

    fn seen(mut self) -> Vec<String> {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap()
    }
}

/// The visible top-level windows of Firefox's classes.
fn firefox_windows() -> Vec<String> {
    use windows::{
        core::BOOL,
        Win32::{
            Foundation::{HWND, LPARAM},
            UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, IsWindowVisible},
        },
    };
    unsafe extern "system" fn add(window: HWND, list: LPARAM) -> BOOL {
        let mut class = [0u16; 64];
        let len = GetClassNameW(window, &mut class) as usize;
        let class = String::from_utf16_lossy(&class[..len]);
        if class.starts_with("Mozilla") && IsWindowVisible(window).as_bool() {
            (*(list.0 as *mut Vec<String>)).push(format!("{class} {:?}", window.0));
        }
        BOOL(1)
    }
    let mut found = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(add), LPARAM(&mut found as *mut _ as isize));
    }
    found
}

/// `browser.exe` of this build, next to the `deps` folder tests run from.
fn browser_exe() -> PathBuf {
    let test = std::env::current_exe().unwrap();
    let exe = test
        .ancestors()
        .skip(1)
        .map(|dir| dir.join("browser.exe"))
        .find(|exe| exe.is_file());
    exe.expect("browser.exe: run `cargo build -p browser` first")
}

#[test]
#[ignore = "needs Gecko installed"]
fn gecko_helper() {
    let exe = browser_exe();
    let profile = std::env::temp_dir().join(format!("browser-gecko-smoke-{}", std::process::id()));
    let url = fixture();
    let watch = Watch::start();
    let mut helper = Helper::start(&exe, &profile);
    helper.wait("hello", |e| match &e.body {
        Event::Hello { protocol, engine } => {
            assert_eq!((*protocol, engine.as_str()), (VERSION, "gecko"));
            Some(())
        }
        _ => None,
    });

    let first = helper.open(1, &url);
    // Before the document has any element, so before any script of the page's.
    assert_eq!(helper.query(1, "window.early").as_deref(), Ok("true"));
    // The page's first script saw none of its names, and no sign of being controlled.
    assert_eq!(
        helper.query(1, "window.wrappedJSObject.seen").as_deref(),
        Ok("undefined,undefined,false")
    );
    assert_eq!(
        helper.query(1, "typeof window.__post").as_deref(),
        Ok("function")
    );
    println!("PASS the init script runs first, in a world the page can't see, under a strict CSP");

    let agent = format!(
        "rv:{0}) Gecko/20100101 Firefox/{0}",
        super::gecko::release::VERSION
            .split('.')
            .take(1)
            .map(|major| format!("{major}.0"))
            .collect::<String>()
    );
    assert!(helper
        .query(1, "navigator.userAgent")
        .unwrap()
        .ends_with(&agent));
    println!("PASS sites see an ordinary Firefox");

    helper.send(Some(1), Command::Click { x: 80.0, y: 100.0 });
    helper.until(1, "document.getElementById('b').textContent", "trusted");
    helper.send(
        Some(1),
        Command::Eval {
            script: "window.__post('ping')".into(),
        },
    );
    helper.wait("message", |e| match &e.body {
        Event::Message { body } if body == "ping" => Some(()),
        _ => None,
    });
    println!("PASS trusted clicks and page messages");

    let second_url = format!("{url}second");
    helper.send(
        Some(1),
        Command::Navigate {
            url: second_url.clone(),
        },
    );
    helper.wait("url", |e| match &e.body {
        Event::Url { url } if *url == second_url => Some(()),
        _ => None,
    });
    helper.history(1, (true, false));
    helper.send(Some(1), Command::Go { forward: false });
    helper.history(1, (false, true));
    helper.until(1, "location.pathname", "/");
    // Firefox kept that page in memory; its link to the browser must have survived.
    helper.send(
        Some(1),
        Command::Eval {
            script: "window.__post('back')".into(),
        },
    );
    helper.wait("a message after going back", |e| match &e.body {
        Event::Message { body } if body == "back" => Some(()),
        _ => None,
    });
    helper.send(Some(1), Command::Reload);
    helper.wait("load-end", |e| {
        matches!(e.body, Event::LoadEnd).then_some(())
    });
    println!("PASS navigation, history and reload");

    helper.until(1, "document.title", "Smoke");
    let width: f64 = helper.query(1, "innerWidth").unwrap().parse().unwrap();
    helper.send(Some(1), Command::Zoom { percent: 200 });
    helper.until(1, "innerWidth", &((width / 2.0).round()).to_string());
    helper.send(Some(1), Command::Zoom { percent: 100 });
    helper.until(1, "innerWidth", &width.to_string());
    helper.send(Some(1), Command::Show { visible: false });
    helper.until(1, "document.visibilityState", "hidden");
    helper.send(Some(1), Command::Show { visible: true });
    helper.until(1, "document.visibilityState", "visible");
    println!("PASS zoom and hiding");

    resize(first, 240, 200);
    helper.until(1, "innerWidth <= 240 && innerHeight <= 200", "true");
    resize(first, 800, 600);
    helper.until(1, "innerWidth > 700", "true");
    println!("PASS a page fits a narrow pane");

    helper.send(Some(1), Command::Click { x: 80.0, y: 180.0 });
    let opener = helper.wait("new-window", |e| match &e.body {
        Event::NewWindow { url } if url.ends_with("/popup") => e.view,
        _ => None,
    });
    assert_eq!(opener, 1);
    println!("PASS links to a new window go to the browser");

    let second = helper.open(2, &url);
    assert_ne!(first, second, "each page has its own window");
    // The first window is still closing as the third one opens.
    helper.send(Some(1), Command::Close);
    let third = helper.open(3, &url);
    assert!(
        third != first && third != second,
        "each page has its own window"
    );
    helper.until(2, "1 + 1", "2");
    helper.send(Some(3), Command::Zoom { percent: 200 });
    helper.until(3, "devicePixelRatio >= 2", "true");
    helper.until(2, "devicePixelRatio < 2", "true");
    println!("PASS pages share one helper, each with its own window");

    helper.send(
        Some(3),
        Command::Eval {
            script: "window.__post('x'.repeat(20000000))".into(),
        },
    );
    helper.until(3, "1 + 1", "2");
    println!("PASS a huge message doesn't end Firefox");

    // End the page's own process: the page crashes, the helper doesn't.
    helper.send(
        Some(3),
        Command::Navigate {
            url: "about:crashcontent".into(),
        },
    );
    helper.wait("crashed", |e| {
        (matches!(e.body, Event::Crashed { .. }) && e.view == Some(3)).then_some(())
    });
    assert!(helper.child.try_wait().unwrap().is_none());
    println!("PASS a page crash is reported and the helper lives on");

    helper.send(None, Command::Quit);
    helper.ends();
    // The next helper gets the same profile, even right after the last one closed.
    let mut again = Helper::start(&exe, &profile);
    again.open(1, &url);
    // The browser can also just disappear.
    again.stdin = None;
    again.ends();
    println!("PASS the helper quits, and the profile can be used again");
    assert_eq!(watch.seen(), Vec::<String>::new());
    println!("PASS no Firefox window ever showed on the desktop");
    let _ = std::fs::remove_dir_all(&profile);
}
