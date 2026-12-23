//! The shell's private script world in a WebView2 page.
//!
//! The shell's scripts run in an isolated world: they share the document with the page but
//! not `window`, so the page can't see, call or replace anything they define, and can't
//! send the shell a message. DevTools protocol calls set it up, none of which a page can
//! detect (`Runtime.enable`, which it can, is never used):
//!
//! * `Page.addScriptToEvaluateOnNewDocument` runs the scripts at the start of every
//!   document. It needs `Page.enable`.
//! * A binding, a function that sends a string here, is added to each new document's world
//!   as soon as the document starts ([`connect`]). Messages before that wait in the page
//!   (`scripts/world.js`), scripts from the shell wait in [`Shared::waiting`].
//! * [`World::run`] evaluates the shell's scripts in that world.
//!
//! Worlds are addressed by a number each page process hands out itself, so while a
//! navigation moves the page to another process an old number can name the new page's own
//! world. Neither direction relies on it: messages carry a secret token only the private
//! scripts know, and scripts do nothing unless they find that world's secret name.
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, VecDeque},
    rc::Rc,
};

use browser_engine::EngineResult;
use serde_json::{json, Value};
use webview2_com::{
    take_pwstr, CallDevToolsProtocolMethodCompletedHandler, ContentLoadingEventHandler,
    DOMContentLoadedEventHandler, DevToolsProtocolEventReceivedEventHandler,
    ExecuteScriptCompletedHandler,
    Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2_2},
    NavigationCompletedEventHandler,
};
use windows_core061::{Interface, HSTRING, PWSTR};
use wry::{WebView, WebViewExtWindows};

use super::data::cdp;

const WORLD_JS: &str = include_str!("../../../scripts/world.js");

/// What the world is called in DevTools' console.
const NAME: &str = "browser";

/// Scripts kept for a page that hasn't connected yet; the oldest go first.
const WAITING_MAX: usize = 256;

pub(super) struct World {
    core: ICoreWebView2,
    shared: Rc<Shared>,
}

struct Shared {
    /// The secret name of the function that connects the world, which also marks it.
    connect: String,
    /// The binding's secret name.
    binding: String,
    /// The current document's world, once connected.
    ready: Cell<Option<i64>>,
    /// The attempt to connect in progress, if any. Each attempt has its own number, so a
    /// late answer meant for an earlier document is recognised.
    attempt: Cell<Option<u64>>,
    attempts: Cell<u64>,
    /// Whether this document's scripts were already asked to start (see [`start_scripts`]).
    started: Cell<bool>,
    waiting: RefCell<VecDeque<String>>,
}

impl World {
    /// Run `script` in the private world: now, or once the document being loaded is
    /// connected.
    pub(super) fn run(&self, script: &str) -> EngineResult {
        match self.shared.ready.get() {
            Some(world) => run_in(&self.core, &self.shared, world, script),
            None => {
                let mut waiting = self.shared.waiting.borrow_mut();
                if waiting.len() == WAITING_MAX {
                    waiting.pop_front();
                }
                waiting.push_back(script.into());
                Ok(())
            }
        }
    }
}

/// An unguessable name (122 random bits).
pub(super) fn secret() -> Result<String, String> {
    let id = unsafe { windows::Win32::System::Com::CoCreateGuid() }
        .map_err(|e| e.message().to_string())?;
    Ok(format!("_{:032x}", id.to_u128()))
}

/// Every `window.__name` in `scripts`: the variables of the shell's scripts.
fn shell_names(scripts: &[&str]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for script in scripts {
        for (at, prefix) in script.match_indices("window.__") {
            let name = &script[at + prefix.len() - 2..];
            let end = name
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(name.len());
            names.insert(name[..end].to_string());
        }
    }
    // Checked before it is defined, to tell a first run from a second.
    names.remove("__post");
    names
}

/// The whole script for the private world. Top frame only: keys, focus and messages are
/// about the page, not its frames.
fn compose(scripts: &str, shared: &Shared, token: &str, guard: &str) -> String {
    let names = shell_names(&[scripts, crate::HINT_JS, crate::SCROLL_JS, WORLD_JS]);
    format!(
        "if (window === window.top) {{\n({WORLD_JS})({}, {}, {}, {}, {});\n{scripts}\n}}",
        json!(names),
        json!(shared.binding),
        json!(token),
        json!(shared.connect),
        json!(guard),
    )
}

/// Set up the private world of a web view that hasn't loaded anything yet: `scripts` run
/// at the start of every document, and `on_message` gets what they post. `guard` is the
/// secret name shared with the page-side pop-up guard.
pub(super) fn install(
    webview: &WebView,
    scripts: &str,
    guard: &str,
    on_message: impl Fn(&str) + 'static,
) -> Result<World, String> {
    let core = unsafe { webview.controller().CoreWebView2() }.map_err(|e| e.to_string())?;
    let token = secret()?;
    let shared = Rc::new(Shared {
        connect: secret()?,
        binding: secret()?,
        ready: Cell::new(None),
        attempt: Cell::new(None),
        attempts: Cell::new(0),
        started: Cell::new(false),
        waiting: Default::default(),
    });
    listen(&core, shared.binding.clone(), token.clone(), on_message)
        .and_then(|()| watch_documents(&core, &shared))
        .map_err(|e| e.to_string())?;
    // Waited for: the first page may start in another process, which only gets the script
    // if the browser process knows about it by then.
    let source = compose(scripts, &shared, &token, guard);
    call(&core, "Page.enable", json!({}))?;
    call(
        &core,
        "Page.addScriptToEvaluateOnNewDocument",
        json!({ "source": source, "worldName": NAME }),
    )?;
    Ok(World { core, shared })
}

/// Call a DevTools method and wait for it (as wry does while it builds a web view).
fn call(core: &ICoreWebView2, method: &str, params: Value) -> Result<(), String> {
    let (core, name) = (core.clone(), HSTRING::from(method));
    let params = HSTRING::from(params.to_string());
    CallDevToolsProtocolMethodCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            core.CallDevToolsProtocolMethod(&name, &params, &handler)
                .map_err(Into::into)
        }),
        Box::new(|result, _| result),
    )
    .map_err(|e| format!("{method}: {e}"))
}

/// Pass on what the private world posts.
fn listen(
    core: &ICoreWebView2,
    binding: String,
    token: String,
    on_message: impl Fn(&str) + 'static,
) -> windows_core061::Result<()> {
    let handler = DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut json = PWSTR::null();
        unsafe { args.ParameterObjectAsJson(&mut json) }?;
        if let Some(message) = authentic(&take_pwstr(json), &binding, &token) {
            on_message(&message);
        }
        Ok(())
    }));
    let mut registration = 0i64;
    unsafe {
        core.GetDevToolsProtocolEventReceiver(&HSTRING::from("Runtime.bindingCalled"))?
            .add_DevToolsProtocolEventReceived(&handler, &mut registration)
    }
}

/// The message in a `Runtime.bindingCalled` event, if the private world sent it.
fn authentic(event: &str, binding: &str, token: &str) -> Option<String> {
    let event: Value = serde_json::from_str(event).ok()?;
    if event["name"].as_str()? != binding {
        return None;
    }
    let message = event["payload"].as_str()?.strip_prefix(token)?;
    Some(message.to_string())
}

/// Connect every new document: as it starts, and again later in the load if that failed.
fn watch_documents(core: &ICoreWebView2, shared: &Rc<Shared>) -> windows_core061::Result<()> {
    let new = shared.clone();
    let started = ContentLoadingEventHandler::create(Box::new(move |core, _| {
        if let Some(core) = core {
            new.started.set(false);
            connect(&core, &new);
        }
        Ok(())
    }));
    let parsed = shared.clone();
    let parsed = DOMContentLoadedEventHandler::create(Box::new(move |core, _| {
        if let Some(core) = core {
            ensure_connected(&core, &parsed);
        }
        Ok(())
    }));
    let done = shared.clone();
    let done = NavigationCompletedEventHandler::create(Box::new(move |core, _| {
        if let Some(core) = core {
            ensure_connected(&core, &done);
        }
        Ok(())
    }));
    let mut registration = 0i64;
    unsafe {
        core.add_ContentLoading(&started, &mut registration)?;
        core.add_NavigationCompleted(&done, &mut registration)?;
        if let Ok(core) = core.cast::<ICoreWebView2_2>() {
            core.add_DOMContentLoaded(&parsed, &mut registration)?;
        }
    }
    Ok(())
}

fn ensure_connected(core: &ICoreWebView2, shared: &Rc<Shared>) {
    if shared.ready.get().is_none() && shared.attempt.get().is_none() {
        connect(core, shared);
    }
}

/// Find the current document's private world, give it the binding, connect it and run what
/// was waiting. Any step can fail because the page moved on; the next document starts over.
fn connect(core: &ICoreWebView2, shared: &Rc<Shared>) {
    let attempt = shared.attempts.get() + 1;
    shared.attempts.set(attempt);
    shared.attempt.set(Some(attempt));
    shared.ready.set(None);
    step(core, shared, attempt, "Page.getFrameTree", json!({}), {
        move |core, shared, tree| {
            // The world exists already; asking to create it is how to learn its number.
            let world = json!({ "frameId": tree["frameTree"]["frame"]["id"], "worldName": NAME });
            step(core, shared, attempt, "Page.createIsolatedWorld", world, {
                move |core, shared, world| {
                    let Some(world) = world["executionContextId"].as_i64() else {
                        shared.attempt.set(None);
                        return;
                    };
                    bind(core, shared, attempt, world);
                }
            });
        }
    });
}

fn bind(core: &ICoreWebView2, shared: &Rc<Shared>, attempt: u64, world: i64) {
    let binding = json!({ "name": shared.binding, "executionContextId": world });
    step(core, shared, attempt, "Runtime.addBinding", binding, {
        move |core, shared, _| {
            let connect = json!(shared.connect);
            let script = json!({
                "contextId": world,
                "expression":
                    format!("typeof window[{connect}]==='function'&&(window[{connect}](),true)"),
            });
            step(core, shared, attempt, "Runtime.evaluate", script, {
                move |core, shared, answer| {
                    shared.attempt.set(None);
                    if answer["result"]["value"] == json!(true) {
                        shared.ready.set(Some(world));
                        let waiting = std::mem::take(&mut *shared.waiting.borrow_mut());
                        for script in waiting {
                            let _ = run_in(core, shared, world, &script);
                        }
                    } else if !shared.started.replace(true) {
                        start_scripts(core, shared);
                    }
                }
            });
        }
    });
}

/// One DevTools call of connection `attempt`; `then` runs only if it succeeded and the
/// attempt is still the current one.
fn step(
    core: &ICoreWebView2,
    shared: &Rc<Shared>,
    attempt: u64,
    method: &str,
    params: Value,
    then: impl FnOnce(&ICoreWebView2, &Rc<Shared>, Value) + 'static,
) {
    let (next, state) = (core.clone(), shared.clone());
    let sent = cdp(core, method, params.to_string(), move |answer| {
        if state.attempt.get() != Some(attempt) {
            return;
        }
        match answer.ok().and_then(|a| serde_json::from_str(&a).ok()) {
            Some(answer) => then(&next, &state, answer),
            None => state.attempt.set(None),
        }
    });
    if sent.is_err() {
        shared.attempt.set(None);
    }
}

/// With JavaScript off, a document's scripts wait for the first script the host itself
/// runs in the page. Run an empty one, then connect.
fn start_scripts(core: &ICoreWebView2, shared: &Rc<Shared>) {
    let (next, state) = (core.clone(), shared.clone());
    let done = ExecuteScriptCompletedHandler::create(Box::new(move |_, _| {
        ensure_connected(&next, &state);
        Ok(())
    }));
    let _ = unsafe { core.ExecuteScript(&HSTRING::from("0"), &done) };
}

/// Run `script` in `world`, or nothing at all if that isn't this page's private world.
fn run_in(core: &ICoreWebView2, shared: &Rc<Shared>, world: i64, script: &str) -> EngineResult {
    let expression = format!(
        "if(typeof window[{}]==='function'){{\n{script}\n;void 0}}else'gone'",
        json!(shared.connect)
    );
    let params = json!({ "contextId": world, "expression": expression });
    let (next, state) = (core.clone(), shared.clone());
    cdp(
        core,
        "Runtime.evaluate",
        params.to_string(),
        move |answer| {
            let ran = answer.is_ok_and(|a| {
                serde_json::from_str::<Value>(&a)
                    .is_ok_and(|a| a["result"]["value"] != json!("gone"))
            });
            // The script was for a document that's gone. If no new one announced itself,
            // reconnect, so the next script works.
            if !ran && state.ready.get() == Some(world) {
                connect(&next, &state);
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_private_world_can_send_messages() {
        let event = |name: &str, payload: &str| {
            json!({ "name": name, "payload": payload, "executionContextId": 2 }).to_string()
        };
        let read = |e: String| authentic(&e, "bind", "token:");
        assert_eq!(
            read(event("bind", "token:inspect")).as_deref(),
            Some("inspect")
        );
        assert_eq!(read(event("bind", "inspect")), None);
        assert_eq!(read(event("bind", "tokem:inspect")), None);
        assert_eq!(read(event("other", "token:inspect")), None);
        assert_eq!(read("not json".into()), None);
    }

    #[test]
    fn secrets_are_long_and_never_repeat() {
        let made: BTreeSet<String> = (0..100).map(|_| secret().unwrap()).collect();
        assert_eq!(made.len(), 100);
        assert!(made.iter().all(|s| s.len() == 33));
    }

    #[test]
    fn every_variable_of_the_shell_scripts_is_found() {
        let names = shell_names(&["window.__a=1;if(window.__b2_c)window.__a()", "x.__no"]);
        assert_eq!(names.into_iter().collect::<Vec<_>>(), ["__a", "__b2_c"]);
        let names = shell_names(&[crate::BRIDGE_JS, crate::HINT_JS, crate::SCROLL_JS]);
        for name in ["__mode", "__settings", "__hintMode", "__scrollMove"] {
            assert!(names.contains(name), "{name}");
        }
        assert!(!names.contains("__post"));
    }

    /// A page that looks for the shell's side of it and tries to use it.
    const HOSTILE: &str = r##"<!doctype html><title>t</title>
<form id=__settings></form><a id=__mode name=__post href=#>x</a>
<script>
window.found = Object.getOwnPropertyNames(window).filter((n) => /^__?[0-9a-z]/.test(n));
const names = ['__copySelection', '__hintInput', '__find', '__setAdblock', '__glanceDim'];
window.found.push(...names.filter((n) => typeof window[n] === 'function'));
try { window.ipc.postMessage('inspect'); } catch (e) {}
try { chrome.webview.postMessage('inspect'); } catch (e) {}
window.popup = String(window.open('https://ads.example/pop'));
history.pushState(null, '', '?pushed');
</script>"##;

    fn serve() -> u16 {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                std::thread::spawn(move || {
                    let _ = stream.read(&mut [0u8; 4096]);
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                         Connection: close\r\n\r\n{HOSTILE}",
                        HOSTILE.len()
                    );
                });
            }
        });
        port
    }

    /// Run the message loop until `done`, or fail.
    fn until(what: &str, done: impl Fn() -> bool) {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
        };
        let start = std::time::Instant::now();
        while !done() {
            assert!(start.elapsed().as_secs() < 20, "timed out: {what}");
            let mut message = MSG::default();
            while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    #[ignore = "requires an installed WebView2 runtime; creates hidden isolated views"]
    fn runtime_a_page_cannot_reach_the_shells_scripts() {
        use tao::platform::windows::EventLoopBuilderExtWindows;
        let mut builder = tao::event_loop::EventLoopBuilder::<()>::new();
        builder.with_any_thread(true);
        let event_loop = builder.build();
        let window = tao::window::WindowBuilder::new()
            .with_visible(false)
            .build(&event_loop)
            .unwrap();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/engine-tests")
            .join(secret().unwrap());
        std::fs::create_dir_all(&dir).unwrap();
        let mut context = wry::WebContext::new(Some(dir));
        let port = serve();
        for no_js in [false, true] {
            let guard = secret().unwrap();
            let mut builder = wry::WebViewBuilder::new_with_web_context(&mut context)
                .with_visible(false)
                .with_initialization_script_for_main_only(
                    crate::scripts::pop_guard(Some(&guard), true),
                    false,
                );
            if no_js {
                builder = builder.with_javascript_disabled();
            }
            let view = builder.build_as_child(&window).unwrap();
            let got: Rc<RefCell<Vec<String>>> = Default::default();
            let sink = got.clone();
            let scripts = format!("{}\n{}", crate::NAVGUARD_JS, crate::BRIDGE_JS);
            let world = install(&view, &scripts, &guard, move |message| {
                sink.borrow_mut().push(message.into());
            })
            .unwrap();
            let seen = |message: &str| got.borrow().iter().any(|m| m == message);
            // 127.0.0.1 and localhost are different sites, so the page changes process.
            for host in ["127.0.0.1", "localhost", "127.0.0.1"] {
                got.borrow_mut().clear();
                view.load_url(&format!("http://{host}:{port}/")).unwrap();
                until("the document's world", || {
                    world.shared.ready.get().is_none()
                });
                // Asked for while the page loads, in this order.
                let here = json!(host);
                world.run("window.__mode='insert'").unwrap();
                world
                    .run(&format!(
                        "if(location.hostname==={here})\
                         window.__post('mode '+window.__mode+' '+String(window.__settings))"
                    ))
                    .unwrap();
                until("the scripts that waited", || seen("mode insert undefined"));
                if no_js {
                    continue;
                }
                until("the page's address change", || seen("url-changed"));
                until("the blocked pop-up", || {
                    seen("popup-blocked:https://ads.example/pop")
                });
                assert!(!seen("inspect"), "the page's own messages must not arrive");
                let answer: Rc<RefCell<String>> = Default::default();
                let page = answer.clone();
                let handler = ExecuteScriptCompletedHandler::create(Box::new(move |_, json| {
                    *page.borrow_mut() = json;
                    Ok(())
                }));
                let script = HSTRING::from("[found.join(), popup, history.pushState.toString()]");
                unsafe { world.core.ExecuteScript(&script, &handler) }.unwrap();
                until("the page's findings", || !answer.borrow().is_empty());
                assert_eq!(
                    *answer.borrow(),
                    r#"["","null","function pushState() { [native code] }"]"#
                );
            }
        }
    }
}
