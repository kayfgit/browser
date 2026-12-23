//! The Servo helper's integration check: start a Servo build as `--servo-host` and
//! drive it over the engine helper protocol, as the browser does. Opt-in (it needs a
//! Servo build): `run-servo.ps1 -Action Smoke [-Scenario Default|Crash|Menu|Visit]`, or
//! `cargo test -p browser servo_helper -- --ignored` with `BROWSER_SERVO_HOST` set.
//!
//! - `Default`: pages open with a window surface, scripts answer queries, a trusted
//!   click lands, page messages arrive, one helper serves two pages, closing one
//!   leaves the other working, and `quit` ends the helper.
//! - `Crash`: killing the content processes gives the pages a `crashed` event and
//!   leaves the helper alive.
//! - `Menu`: with a page's right-click menu open, the helper still quits when it is
//!   told to and when the browser goes away; and a stuck one still ends by itself.
//! - `Visit`: loads `BROWSER_SERVO_SMOKE_URL` and answers the probe script in
//!   `BROWSER_SERVO_SMOKE_PROBE` (default: the title), for looking into a site.
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    process::{Child, ChildStdin, Command as Process, Stdio},
    sync::mpsc::{channel, Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

use super::remote::protocol::{decode, encode, Command, Envelope, Event, Surface, VERSION};

const FIXTURE: &str = "<!doctype html><meta charset=utf-8><title>Smoke</title><input id=field><button id=button style='position:absolute;left:20px;top:80px;width:120px;height:40px' onclick=\"this.textContent=event.isTrusted?'trusted':'untrusted'\">Test</button><p>Servo helper fixture</p>";

struct Helper {
    child: Child,
    /// `None` once the browser's side of the pipe is closed.
    stdin: Option<ChildStdin>,
    events: Receiver<Envelope<Event>>,
    next_query: u64,
    /// The latest `processes` list, whatever was being waited for when it came.
    processes: std::cell::RefCell<Vec<u32>>,
}

impl Helper {
    fn start(exe: &str, data_dir: &std::path::Path) -> Helper {
        let mut child = Process::new(exe)
            .arg("--servo-host")
            .env("BROWSER_SERVO_DATA_DIR", data_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("starting the Servo helper");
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
            processes: Default::default(),
        }
    }

    fn send(&mut self, view: Option<u64>, body: Command) {
        let line = encode(&Envelope { view, body });
        eprintln!("helper< {}", line.trim_end());
        let stdin = self.stdin.as_mut().expect("the helper's stdin is open");
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    /// Wait for the first event `pick` accepts, skipping the rest.
    fn wait<T>(
        &self,
        what: &str,
        secs: u64,
        mut pick: impl FnMut(&Envelope<Event>) -> Option<T>,
    ) -> T {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(event) => {
                    if let Event::Processes { pids } = &event.body {
                        *self.processes.borrow_mut() = pids.clone();
                    }
                    if let Some(found) = pick(&event) {
                        return found;
                    }
                }
                Err(RecvTimeoutError::Timeout) => panic!("timed out waiting for {what}"),
                Err(RecvTimeoutError::Disconnected) => {
                    panic!("the helper exited waiting for {what}")
                }
            }
        }
    }

    /// Run `script` in page `view` and return its answer (retrying while the page is
    /// still loading).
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
        self.wait(&format!("answer {id}"), 30, |e| match &e.body {
            Event::Answer {
                id: got,
                value,
                error,
            } if *got == id && e.view == Some(view) => Some(match (value, error) {
                (Some(v), _) => Ok(v.clone()),
                (_, Some(err)) => Err(err.clone()),
                _ => Err("empty answer".into()),
            }),
            _ => None,
        })
    }

    /// Ask until `script` answers `want`, or fail after `secs`.
    fn until(&mut self, view: u64, script: &str, want: &str, secs: u64) {
        let deadline = Instant::now() + Duration::from_secs(secs);
        let mut last = Err(String::new());
        while Instant::now() < deadline {
            last = self.query(view, script);
            if last.as_deref() == Ok(want) {
                return;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        panic!("{script} never answered {want:?} (last: {last:?})");
    }

    /// Open page `view`; returns its window.
    fn open(&mut self, view: u64, url: &str) -> isize {
        self.send(
            Some(view),
            Command::Open {
                url: url.into(),
                // Servo's message transport plus a marker, as the browser composes it.
                init: format!(
                    "if(window === window.top) {{
{}
window.__smoke = true;
}}",
                    include_str!("servo/bridge.js")
                ),
            },
        );
        let surface = self.wait("ready", 60, |e| match &e.body {
            Event::Ready { surface } if e.view == Some(view) => Some(surface.clone()),
            _ => None,
        });
        let Surface::Window { handle } = surface;
        assert_ne!(handle, 0, "a window surface has a real window");
        self.send(Some(view), Command::Show { visible: true });
        handle as isize
    }

    /// Fail unless the helper process ends within `secs`.
    fn ends_within(&mut self, secs: u64, why: &str) {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the helper didn't quit: {why}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Stop the thread that runs a page's window, for good.
fn freeze_window_thread(window: isize) {
    use windows::Win32::{
        Foundation::HWND,
        System::Threading::{OpenThread, SuspendThread, THREAD_SUSPEND_RESUME},
        UI::WindowsAndMessaging::GetWindowThreadProcessId,
    };
    unsafe {
        let id = GetWindowThreadProcessId(HWND(window as *mut _), None);
        let thread = OpenThread(THREAD_SUSPEND_RESUME, false, id).unwrap();
        assert_ne!(
            SuspendThread(thread),
            u32::MAX,
            "suspending the main thread"
        );
    }
}

/// Right-click a page's window, as the mouse does, until its menu is open.
fn open_menu(window: isize) {
    use windows::Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::WindowsAndMessaging::{
            GetGUIThreadInfo, GetWindowThreadProcessId, PostMessageW, GUITHREADINFO,
            GUI_POPUPMENUMODE, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP,
        },
    };
    let window = HWND(window as *mut _);
    let at = LPARAM((200 << 16) | 200);
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        for message in [WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP] {
            unsafe { PostMessageW(Some(window), message, WPARAM(0), at) }.unwrap();
        }
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(100));
            let mut info = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            let thread = unsafe { GetWindowThreadProcessId(window, None) };
            if unsafe { GetGUIThreadInfo(thread, &mut info) }.is_ok()
                && info.flags.0 & GUI_POPUPMENUMODE.0 != 0
            {
                return;
            }
        }
    }
    panic!("the page's menu never opened");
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
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{FIXTURE}",
                FIXTURE.len()
            );
        }
    });
    url
}

fn content_pids(helper: &Helper) -> Vec<u32> {
    let seen = helper.processes.borrow().clone();
    if !seen.is_empty() {
        return seen;
    }
    helper.wait("processes", 30, |e| match &e.body {
        Event::Processes { pids } if !pids.is_empty() => Some(pids.clone()),
        _ => None,
    })
}

#[test]
#[ignore = "needs a Servo build: BROWSER_SERVO_HOST"]
fn servo_helper() {
    let Ok(exe) = std::env::var("BROWSER_SERVO_HOST") else {
        eprintln!("BROWSER_SERVO_HOST isn't set; nothing to test");
        return;
    };
    let scenario = std::env::var("BROWSER_SERVO_SMOKE_SCENARIO").unwrap_or_default();
    let data = std::env::temp_dir().join(format!("browser-servo-smoke-{}", std::process::id()));
    let mut helper = Helper::start(&exe, &data);
    helper.wait("hello", 30, |e| match &e.body {
        Event::Hello { protocol, engine } => {
            assert_eq!(*protocol, VERSION);
            assert_eq!(engine, "servo");
            Some(())
        }
        _ => None,
    });

    match scenario.as_str() {
        "Visit" => {
            let url = std::env::var("BROWSER_SERVO_SMOKE_URL")
                .expect("Visit needs BROWSER_SERVO_SMOKE_URL");
            let probe = match std::env::var("BROWSER_SERVO_SMOKE_PROBE") {
                Ok(path) => std::fs::read_to_string(path).expect("reading the probe script"),
                Err(_) => "document.title".into(),
            };
            helper.open(1, &url);
            helper.wait("load-end", 120, |e| {
                matches!(e.body, Event::LoadEnd).then_some(())
            });
            println!("PROBE {:?}", helper.query(1, &probe));
        }
        "Menu" => {
            let url = fixture();
            let window = helper.open(1, &url);
            helper.until(1, "document.title", "Smoke", 60);
            open_menu(window);
            helper.send(None, Command::Quit);
            helper.ends_within(4, "told to, with a menu open");
            println!("PASS an open menu doesn't keep the helper from quitting when told to");

            helper = Helper::start(&exe, &data);
            let window = helper.open(1, &url);
            helper.until(1, "document.title", "Smoke", 60);
            open_menu(window);
            helper.stdin = None;
            helper.ends_within(4, "the browser is gone, with a menu open");
            println!("PASS an open menu doesn't keep the helper running without the browser");

            helper = Helper::start(&exe, &data);
            let window = helper.open(1, &url);
            helper.until(1, "document.title", "Smoke", 60);
            freeze_window_thread(window);
            helper.stdin = None;
            helper.ends_within(10, "the browser is gone and its main thread is stuck");
            println!("PASS a stuck helper ends without the browser");
            let _ = std::fs::remove_dir_all(&data);
            return;
        }
        "Crash" => {
            let url = fixture();
            helper.open(1, &url);
            helper.until(1, "document.title", "Smoke", 60);
            let host = helper.child.id();
            let pids: Vec<u32> = content_pids(&helper)
                .into_iter()
                .filter(|&p| p != host)
                .collect();
            assert!(
                !pids.is_empty(),
                "no Servo content process: multi-process mode is off"
            );
            for pid in pids {
                let _ = Process::new("taskkill")
                    .args(["/F", "/PID", &pid.to_string()])
                    .output();
            }
            helper.wait("crashed", 30, |e| {
                (matches!(e.body, Event::Crashed { .. }) && e.view == Some(1)).then_some(())
            });
            assert!(
                helper.child.try_wait().unwrap().is_none(),
                "a page crash must not take the helper down"
            );
            println!("PASS crashed pages are reported and the helper lives on");
        }
        _ => {
            let url = fixture();
            helper.open(1, &url);
            helper.until(1, "document.title", "Smoke", 60);
            assert_eq!(
                helper.query(1, "window.__smoke === true").as_deref(),
                Ok("true"),
                "the init script ran"
            );
            // A real click, as hints send it, is trusted input.
            helper.send(Some(1), Command::Click { x: 80.0, y: 100.0 });
            helper.until(
                1,
                "document.getElementById('button').textContent",
                "trusted",
                20,
            );
            // Page messages: the page's own `__post` reaches the browser.
            helper.send(
                Some(1),
                Command::Eval {
                    script: "window.__post && window.__post('smoke-ping')".into(),
                },
            );
            helper.wait("message", 20, |e| match &e.body {
                Event::Message { body } if body == "smoke-ping" => Some(()),
                _ => None,
            });
            // One helper, two pages.
            helper.open(2, &url);
            helper.until(2, "document.title", "Smoke", 60);
            helper.send(Some(1), Command::Close);
            helper.until(2, "1 + 1", "2", 20);
            println!("PASS pages, queries, trusted clicks, page messages, two pages in one helper");
        }
    }
    helper.send(None, Command::Quit);
    helper.ends_within(15, "told to");
    let _ = std::fs::remove_dir_all(&data);
}
