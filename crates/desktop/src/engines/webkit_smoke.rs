//! The WebKit helper's integration check: start the browser as `--webkit-host` and drive the
//! real engine over the engine helper protocol, as the browser does. Opt-in, because it needs
//! WebKit installed (`:engine install webkit`, or `BROWSER_WEBKIT_ENGINE` naming the folder
//! of an unpacked build):
//!
//! ```text
//! cargo build -p browser
//! cargo test -p browser webkit_helper -- --ignored
//! ```
//!
//! It uses a throwaway profile, and nothing shows on the screen. Check the keyboard by hand,
//! with two WebKit panes side by side: Windows gives it only to the program in front.
use std::time::{Duration, Instant};

use windows::{
    core::{w, HSTRING},
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, WPARAM},
        System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        },
        UI::WindowsAndMessaging::{
            FindWindowExW, GetDlgItem, SendMessageW, IDCANCEL, IDOK, WM_COMMAND, WM_SETTEXT,
        },
    },
};

use super::{
    remote::protocol::{Command, Event, VERSION},
    smoke::{resize, serve, Helper},
};

/// A strict policy, so the check covers pages that forbid injected scripts.
const HEADERS: &str = "Content-Security-Policy: default-src 'none'; script-src 'nonce-t'; style-src 'unsafe-inline'\r\n";
const FIXTURE: &str = "<!doctype html><meta charset=utf-8><title>Smoke</title>\
<script nonce=t>window.seen = [typeof window.__smoke, typeof window.__post, navigator.webdriver].join();\
document.documentElement.dataset.seen = window.seen;</script>\
<style>body{margin:0}#b,#l,#w,#d{position:absolute;left:20px;width:120px;height:40px}\
#b{top:80px}#l{top:160px;background:#ccc}#w{top:240px}#d{top:320px}</style>\
<button id=b name=__post>Test</button><a id=l target=_blank rel=noopener href='/popup'>popup</a>\
<button id=w>later</button><a id=d href='/file'>file</a>\
<script nonce=t>b.onclick = e => { b.textContent = e.isTrusted ? 'trusted' : 'untrusted'; };\
w.onclick = () => { const o = window.open(''); w.textContent = o ? 'opened' : 'blocked'; o.location = '/later'; };\
const say = (k, v) => document.documentElement.dataset[k] = String(v);\
window.addEventListener('hashchange', e => { const q = new URL(e.newURL).hash;\
if (q === '#alert') { alert('hello'); say('said', 'alerted'); }\
if (q === '#confirm') say('said', confirm('sure?'));\
if (q === '#prompt') say('said', prompt('name?', 'first'));\
if (q === '#where') navigator.geolocation.getCurrentPosition(() => say('said', 'found'), e => say('said', 'refused ' + e.code));\
});</script>";

/// The addresses that answer something else.
fn others(request: &str) -> Option<String> {
    let path = request.split(' ').nth(1)?;
    match path {
        "/file" => Some("HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Disposition: attachment; filename=a.zip\r\nContent-Length: 2\r\nConnection: close\r\n\r\nPK".into()),
        // `me:secret`, as browsers send it.
        "/private" if !request.contains("Basic bWU6c2VjcmV0") => Some("HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"here\"\r\nContent-Length: 2\r\nConnection: close\r\n\r\nno".into()),
        _ => None,
    }
}

/// Answer the dialog over the page in `window`: type into its fields and press a button.
fn answer(window: isize, fields: &[&str], ok: bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let window = HWND(window as *mut _);
    unsafe {
        let dialog = loop {
            let found = FindWindowExW(Some(window), None, w!("BrowserWebKitDialog"), None);
            if let Ok(dialog) = found {
                break dialog;
            }
            assert!(Instant::now() < deadline, "no dialog");
            std::thread::sleep(Duration::from_millis(20));
        };
        for (id, text) in (100..).zip(fields) {
            let field = GetDlgItem(Some(dialog), id).expect("a field");
            let text = HSTRING::from(*text);
            SendMessageW(
                field,
                WM_SETTEXT,
                None,
                Some(LPARAM(text.as_ptr() as isize)),
            );
        }
        let button = if ok { IDOK } else { IDCANCEL };
        SendMessageW(dialog, WM_COMMAND, Some(WPARAM(button.0 as usize)), None);
    }
}

/// End the page processes among `pids`.
fn end_pages(pids: &[u32]) -> usize {
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE;
    let mut ended = 0;
    for pid in pids {
        unsafe {
            let Ok(process) = OpenProcess(access, false, *pid) else {
                continue;
            };
            let (mut name, mut length) = ([0u16; 512], 512);
            let text = windows::core::PWSTR(name.as_mut_ptr());
            let _ = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, text, &mut length);
            let name = String::from_utf16_lossy(&name[..length as usize]);
            if name.ends_with("WebKitWebProcess.exe") {
                TerminateProcess(process, 1).unwrap();
                ended += 1;
            }
            let _ = CloseHandle(process);
        }
    }
    ended
}

#[test]
#[ignore = "needs WebKit installed"]
fn webkit_helper() {
    let profile = std::env::temp_dir().join(format!("browser-webkit-smoke-{}", std::process::id()));
    let url = serve(HEADERS, FIXTURE, others);
    let mut helper = Helper::start("webkit", &profile);
    helper.wait("hello", |e| match &e.body {
        Event::Hello { protocol, engine } => {
            assert_eq!((*protocol, engine.as_str()), (VERSION, "webkit"));
            Some(())
        }
        _ => None,
    });

    let first = helper.open(1, &url);
    // Before the document has any script, so before the page can do anything.
    assert_eq!(helper.query(1, "window.early").as_deref(), Ok("true"));
    // The page's first script saw none of its names, and no sign of being controlled.
    let seen = "document.documentElement.dataset.seen";
    assert_eq!(
        helper.query(1, seen).as_deref(),
        Ok("undefined,undefined,false")
    );
    // Nor does the shell's script see the page's.
    assert_eq!(
        helper.query(1, "typeof window.seen").as_deref(),
        Ok("undefined")
    );
    assert_eq!(
        helper.query(1, "typeof window.__post").as_deref(),
        Ok("function")
    );
    assert!(helper
        .query(1, "nothing.here")
        .unwrap_err()
        .contains("nothing"));
    println!("PASS the init script runs first, in a world the page can't see, under a strict CSP");

    let agent = helper.query(1, "navigator.userAgent").unwrap();
    let version = super::webkit::release::VERSION;
    let (webkit, _) = version.rsplit_once('.').unwrap();
    assert!(
        agent.starts_with("Mozilla/5.0 (Windows NT 10.0;")
            && agent.ends_with(&format!("Version/{webkit} Safari/605.1.15")),
        "{agent}"
    );
    println!("PASS sites see Safari");

    helper.send(Some(1), Command::Click { x: 80.0, y: 100.0 });
    helper.until(1, "document.getElementById('b').textContent", "trusted");
    let eval = |script: &str| Command::Eval {
        script: script.into(),
    };
    helper.send(Some(1), eval("window.__post('ping é')"));
    helper.wait("message", |e| match &e.body {
        Event::Message { body } if body == "ping é" => Some(()),
        _ => None,
    });
    println!("PASS trusted clicks and page messages");

    // Another host is another site: the page gets a new process, and our script with it.
    let second_url = format!("{}second", url.replace("127.0.0.1", "localhost"));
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
    helper.until(1, "window.__smoke + location.pathname", "true/second");
    helper.send(Some(1), Command::Go { forward: false });
    helper.history(1, (false, true));
    helper.until(1, "window.__smoke + location.pathname", "true/");
    helper.send(Some(1), eval("window.__post('back')"));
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
    helper.until(1, "innerWidth", &(width / 2.0).round().to_string());
    helper.send(Some(1), Command::Click { x: 80.0, y: 100.0 });
    helper.until(1, "document.getElementById('b').textContent", "trusted");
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
    // A window the page opens empty first, as sign-in buttons do.
    helper.send(Some(1), Command::Click { x: 80.0, y: 260.0 });
    helper.wait("a later new-window", |e| match &e.body {
        Event::NewWindow { url } if url.ends_with("/later") => Some(()),
        _ => None,
    });
    helper.until(1, "document.getElementById('w').textContent", "opened");
    println!("PASS links to a new window go to the browser");

    let said = "document.documentElement.dataset.said";
    for (ask, fields, ok, heard) in [
        ("alert", &[][..], true, "alerted"),
        ("confirm", &[], true, "true"),
        ("confirm", &[], false, "false"),
        ("prompt", &["second é"], true, "second é"),
        ("prompt", &[], true, "first"),
        ("prompt", &["second"], false, "null"),
    ] {
        helper.send(Some(1), eval(&format!("location.hash = '{ask}'")));
        answer(first, fields, ok);
        helper.until(1, said, heard);
        helper.send(
            Some(1),
            eval("location.hash = ''; delete document.documentElement.dataset.said"),
        );
    }
    helper.send(Some(1), eval("location.hash = 'where'"));
    helper.until(1, said, "refused 1");
    println!("PASS alerts and questions are answered, and where the user is stays private");

    helper.send(Some(1), Command::Click { x: 80.0, y: 330.0 });
    helper.wait("a notice", |e| match &e.body {
        Event::Notice { text } if text.contains("download") => Some(()),
        _ => None,
    });
    helper.until(1, "location.pathname", "/");
    let go = |url: String| Command::Navigate { url };
    helper.send(Some(1), go(format!("{url}private")));
    answer(first, &["me", "wrong"], true);
    answer(first, &["me", "secret"], true);
    helper.until(1, "location.pathname + document.title", "/privateSmoke");
    println!("PASS downloads are refused, and signing in works");

    // Nobody listens there.
    let gone = "http://127.0.0.1:9/gone";
    helper.send(Some(1), go(gone.into()));
    helper.wait("the address that failed", |e| match &e.body {
        Event::Url { url } if url == gone => Some(()),
        _ => None,
    });
    helper.until(1, "document.title", "Couldn't open the page");
    // Trying again tries that address, not the page about it.
    helper.send(Some(1), eval("document.title = 'old'"));
    helper.send(Some(1), Command::Reload);
    helper.until(1, "document.title", "Couldn't open the page");
    helper.until(1, "document.body.textContent.includes('/gone')", "true");
    helper.send(Some(1), go("javascript:alert(1)".into()));
    helper.wait("a refusal", |e| match &e.body {
        Event::Notice { text } if text.contains("can't open javascript:") => Some(()),
        _ => None,
    });
    let file = profile.join("page.html");
    std::fs::write(&file, "<title>From a file</title>").unwrap();
    let file = url::Url::from_file_path(&file).unwrap();
    helper.send(Some(1), go(file.into()));
    helper.until(1, "document.title", "From a file");
    println!("PASS failed loads say so, and files open");

    let second = helper.open(2, &url);
    assert_ne!(first, second, "each page has its own window");
    // The first window is still closing as the third one opens.
    helper.send(Some(1), Command::Close);
    let third = helper.open(3, &url);
    assert!(third != second, "each page has its own window");
    helper.until(2, "1 + 1", "2");
    helper.send(Some(3), Command::Zoom { percent: 200 });
    helper.until(3, "innerWidth < 500", "true");
    helper.until(2, "innerWidth > 700", "true");
    println!("PASS pages share one helper, each with its own window");

    helper.send(Some(3), eval("window.__post('x'.repeat(20000000))"));
    helper.until(3, "1 + 1", "2");
    println!("PASS a huge message doesn't end the page");

    assert!(end_pages(&helper.pids.take()) > 0);
    helper.wait("crashed", |e| {
        matches!(e.body, Event::Crashed { .. }).then_some(())
    });
    assert!(helper.child.try_wait().unwrap().is_none());
    helper.open(4, &url);
    println!("PASS a page crash is reported and the helper lives on");

    helper.send(None, Command::Quit);
    helper.ends();
    // The next helper gets the same profile, even right after the last one closed.
    let mut again = Helper::start("webkit", &profile);
    again.open(1, &url);
    // The browser can also just disappear.
    again.stdin = None;
    again.ends();
    println!("PASS the helper quits, and the profile can be used again");
    let _ = std::fs::remove_dir_all(&profile);
}
