//! Driving an engine helper over the protocol as the browser does, for the checks that run
//! a real engine ([`super::gecko_smoke`], [`super::webkit_smoke`]). Nothing shows on the
//! screen.
use std::{
    cell::RefCell,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command as Process, Stdio},
    sync::mpsc::{channel, Receiver},
    time::{Duration, Instant},
};

use super::remote::protocol::{decode, encode, Command, Envelope, Event, Surface};

pub(super) struct Helper {
    pub(super) child: Child,
    /// The browser's end of the pipe, until it goes away.
    pub(super) stdin: Option<ChildStdin>,
    events: Receiver<Envelope<Event>>,
    next_query: u64,
    /// The engine's own processes, as it last said.
    pub(super) pids: RefCell<Vec<u32>>,
}

impl Helper {
    /// Start the helper of engine `id` with a profile of its own.
    pub(super) fn start(id: &str, profile: &Path) -> Helper {
        let mut child = Process::new(browser_exe())
            .arg(format!("--{id}-host"))
            .env(format!("BROWSER_{}_DATA_DIR", id.to_uppercase()), profile)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("starting the helper");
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
            pids: RefCell::default(),
        }
    }

    pub(super) fn send(&mut self, view: Option<u64>, body: Command) {
        let line = encode(&Envelope { view, body });
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    /// Wait for the first event `pick` accepts, skipping the rest.
    pub(super) fn wait<T>(
        &self,
        what: &str,
        mut pick: impl FnMut(&Envelope<Event>) -> Option<T>,
    ) -> T {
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
            if let Event::Processes { pids } = &event.body {
                self.pids.replace(pids.clone());
            }
            if let Some(found) = pick(&event) {
                return found;
            }
        }
    }

    pub(super) fn query(&mut self, view: u64, script: &str) -> Result<String, String> {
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

    /// Ask until `script` answers `want`. Counts answers, not seconds: an engine that isn't
    /// in memory yet can take longer over its first one than a page would over them all.
    pub(super) fn until(&mut self, view: u64, script: &str, want: &str) {
        let mut last = Err(String::new());
        for _ in 0..100 {
            last = self.query(view, script);
            if last.as_deref() == Ok(want) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("{script} never answered {want:?} (last: {last:?})");
    }

    pub(super) fn open(&mut self, view: u64, url: &str) -> isize {
        self.send(
            Some(view),
            Command::Open {
                url: url.into(),
                init: "window.__smoke = true; window.early = !document.scripts.length;".into(),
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

    pub(super) fn history(&self, view: u64, want: (bool, bool)) {
        self.wait(&format!("history {want:?}"), |e| match e.body {
            Event::History { back, forward } if e.view == Some(view) => {
                ((back, forward) == want).then_some(())
            }
            _ => None,
        });
    }

    pub(super) fn ends(&mut self) {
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

/// Serve `page`, with `headers` besides the usual, on an address of this computer's. `other`
/// sees each request first and may give a whole response itself.
pub(super) fn serve(
    headers: &'static str,
    page: &'static str,
    other: fn(&str) -> Option<String>,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
            let mut request = [0u8; 4096];
            let read = stream.read(&mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..read]);
            let response = other(&request).unwrap_or_else(|| {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{page}",
                    page.len()
                )
            });
            let _ = stream.write_all(response.as_bytes());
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
pub(super) fn adopt(handle: isize) {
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
pub(super) fn resize(handle: isize, width: i32, height: i32) {
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{SetWindowPos, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOZORDER},
    };
    let flags = SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOZORDER;
    unsafe { SetWindowPos(HWND(handle as *mut _), None, 0, 0, width, height, flags).unwrap() };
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
