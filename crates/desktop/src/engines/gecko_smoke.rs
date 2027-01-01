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
use std::time::Duration;

use super::{
    remote::protocol::{Command, Event, VERSION},
    smoke::{resize, serve, Helper},
};

/// A strict policy, so the check covers pages that forbid injected scripts.
const HEADERS: &str = "Content-Security-Policy: default-src 'none'; script-src 'nonce-t'; style-src 'unsafe-inline'\r\n";
const FIXTURE: &str = "<!doctype html><meta charset=utf-8><title>Smoke</title>\
<script nonce=t>window.seen = [typeof window.__smoke, typeof window.__post, navigator.webdriver].join();</script>\
<style>body{margin:0}#b,#l{position:absolute;left:20px;width:120px;height:40px}\
#b{top:80px}#l{top:160px;background:#ccc}</style>\
<button id=b name=__post>Test</button><a id=l target=_blank rel=noopener href='/popup'>popup</a>\
<script nonce=t>b.onclick = e => { b.textContent = e.isTrusted ? 'trusted' : 'untrusted'; };</script>";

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

#[test]
#[ignore = "needs Gecko installed"]
fn gecko_helper() {
    let profile = std::env::temp_dir().join(format!("browser-gecko-smoke-{}", std::process::id()));
    let url = serve(HEADERS, FIXTURE, |_| None);
    let watch = Watch::start();
    let mut helper = Helper::start("gecko", &profile);
    helper.wait("hello", |e| match &e.body {
        Event::Hello { protocol, engine } => {
            assert_eq!((*protocol, engine.as_str()), (VERSION, "gecko"));
            Some(())
        }
        _ => None,
    });

    let first = helper.open(1, &url);
    // Before the document has any script, so before the page can do anything.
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
    let mut again = Helper::start("gecko", &profile);
    again.open(1, &url);
    // The browser can also just disappear.
    again.stdin = None;
    again.ends();
    println!("PASS the helper quits, and the profile can be used again");
    assert_eq!(watch.seen(), Vec::<String>::new());
    println!("PASS no Firefox window ever showed on the desktop");
    let _ = std::fs::remove_dir_all(&profile);
}
