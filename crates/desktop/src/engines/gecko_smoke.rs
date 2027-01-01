//! The Gecko helper's integration check: start the browser as `--gecko-host` and drive a
//! real Firefox over the engine helper protocol, as the browser does. Opt-in, because it
//! needs Firefox and opens windows:
//!
//! ```text
//! cargo build -p browser
//! cargo test -p browser gecko_helper -- --ignored
//! ```
//!
//! It uses a throwaway Firefox profile, never the user's. Check the keyboard by hand, with
//! two Gecko panes side by side: Windows gives it only to the program in front.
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
<script nonce=t>window.initRanFirst = window.__smoke === true;</script>\
<style>body{margin:0}#b,#l{position:absolute;left:20px;width:120px;height:40px}\
#b{top:80px}#l{top:160px;background:#ccc}</style>\
<button id=b>Test</button><a id=l target=_blank rel=noopener href='/popup'>popup</a>\
<script nonce=t>b.onclick = e => { b.textContent = e.isTrusted ? 'trusted' : 'untrusted'; };</script>";

struct Helper {
    child: Child,
    stdin: ChildStdin,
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
        let stdin = child.stdin.take().unwrap();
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
        self.stdin.write_all(line.as_bytes()).unwrap();
        self.stdin.flush().unwrap();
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
                init: "window.__smoke = true;".into(),
            },
        );
        let handle = self.wait("ready", |e| match &e.body {
            Event::Ready {
                surface: Surface::Window { handle },
            } if e.view == Some(view) => Some(*handle as isize),
            _ => None,
        });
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

/// `browser.exe` of this build, next to the `deps` folder tests run from.
/// Size a page's window as the browser does, without Firefox's own frame.
fn resize(handle: isize, width: i32, height: i32) {
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{
            SetWindowLongPtrW, SetWindowPos, GWL_STYLE, SWP_FRAMECHANGED, SWP_NOACTIVATE,
            SWP_NOZORDER, WS_POPUP, WS_VISIBLE,
        },
    };
    let hwnd = HWND(handle as *mut _);
    let flags = SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOZORDER;
    unsafe {
        SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE).0 as isize);
        SetWindowPos(hwnd, None, 0, 0, width, height, flags).unwrap();
    }
}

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
#[ignore = "needs Firefox and opens windows"]
fn gecko_helper() {
    let exe = browser_exe();
    let profile = std::env::temp_dir().join(format!("browser-gecko-smoke-{}", std::process::id()));
    let url = fixture();
    let mut helper = Helper::start(&exe, &profile);
    helper.wait("hello", |e| match &e.body {
        Event::Hello { protocol, engine } => {
            assert_eq!((*protocol, engine.as_str()), (VERSION, "gecko"));
            Some(())
        }
        _ => None,
    });

    let first = helper.open(1, &url);
    assert_eq!(helper.query(1, "initRanFirst").as_deref(), Ok("true"));
    println!("PASS the init script runs before the page's own, under a strict CSP");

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
    again.send(Some(1), Command::Close);
    again.ends();
    println!("PASS the helper quits, and the profile can be used again");
    let _ = std::fs::remove_dir_all(&profile);
}
