//! The Servo helper (`browser --servo-host`): one process serving every Servo page of a
//! browser, driven over the engine helper protocol (`engines::remote::protocol`,
//! `docs/engine-protocol.md`).
//!
//! Each page gets a window of its own, created as a child of a hidden window here and
//! taken into a pane by the browser (`ready` with a window surface). Input reaches the
//! page's window directly; the shell's keys come back through the page bridge
//! (`message` events), as they do for every engine.
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    io::{BufRead, Write},
    rc::Rc,
    sync::{atomic::Ordering, Arc, Mutex},
    time::{Duration, Instant},
};

use browser_engine::{EngineView, RectPx, StorageMode, ViewId, ViewIdentity};
use servo::JSValue;
use tao::{
    event::{Event as TaoEvent, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    platform::windows::WindowExtWindows,
    window::WindowBuilder,
};

use super::{build, native, page, post, views, Event, PageArgs, State};
use crate::engines::remote::protocol::{self, Command, Envelope, Event as Out, Surface, VERSION};
use crate::UserEvent;

/// The argument that starts this executable as the Servo helper.
pub(crate) const HOST_FLAG: &str = "--servo-host";

/// How long the helper may take to quit: a little more than [`super::shutdown`] allows
/// Servo itself.
const QUIT_LIMIT: Duration = Duration::from_secs(6);

/// Run as the Servo helper if this process was started as one. Returns true when it
/// was (and has finished).
pub(crate) fn run_if_host() -> bool {
    if std::env::args().nth(1).as_deref() != Some(HOST_FLAG) {
        return false;
    }
    if let Err(e) = run() {
        eprintln!("servo host: {e:#}");
        std::process::exit(1);
    }
    true
}

fn emit(view: Option<u64>, event: Out) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(protocol::encode(&Envelope { view, body: event }).as_bytes());
    let _ = out.flush();
}

/// One page and what the browser last heard about it.
struct Page {
    state: Rc<State>,
    url: String,
    history: (bool, bool),
}

#[derive(Default)]
struct Pages {
    by_wire: HashMap<u64, Page>,
    wire_of: HashMap<ViewId, u64>,
    processes: Vec<u32>,
}

impl Pages {
    fn wire(&self, id: ViewId) -> Option<u64> {
        self.wire_of.get(&id).copied()
    }
    fn of_window(&self, window: tao::window::WindowId) -> Option<(u64, Rc<State>)> {
        self.by_wire
            .iter()
            .find(|(_, p)| p.state.window.id() == window)
            .map(|(w, p)| (*w, p.state.clone()))
    }
    fn remove(&mut self, wire: u64) {
        if let Some(page) = self.by_wire.remove(&wire) {
            self.wire_of.remove(&page.state.page.identity().id);
        }
    }
}

/// A JavaScript result as the text `answer` carries.
fn js_text(value: JSValue) -> String {
    match value {
        JSValue::String(s) => s,
        JSValue::Boolean(b) => b.to_string(),
        JSValue::Number(n) => n.to_string(),
        JSValue::Undefined => "undefined".into(),
        JSValue::Null => "null".into(),
        other => format!("{other:?}"),
    }
}

fn run() -> anyhow::Result<()> {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    // Pages are children of this hidden window until the browser takes them.
    let parent = Rc::new(
        WindowBuilder::new()
            .with_visible(false)
            .with_decorations(false)
            .build(&event_loop)?,
    );
    let commands = Arc::new(Mutex::new(VecDeque::<Envelope<Command>>::new()));
    {
        let commands = commands.clone();
        let proxy = proxy.clone();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if let Some(cmd) = protocol::decode::<Envelope<Command>>(&line) {
                    if matches!(cmd.body, Command::Quit) {
                        break;
                    }
                    commands.lock().unwrap().push_back(cmd);
                    post(&proxy, Event::Wake);
                }
            }
            // Told to quit, or the browser is gone: so is this.
            native::close_menus();
            commands
                .lock()
                .unwrap()
                .push_back(Envelope::helper(Command::Quit));
            post(&proxy, Event::Wake);
            // Whatever keeps the main thread from acting on that, don't outlive the
            // browser: nobody is left to end this process.
            std::thread::sleep(QUIT_LIMIT);
            super::log("the Servo helper didn't quit in time; exiting");
            std::process::exit(0);
        });
    }
    let blocker = crate::blocklist::new_shared();
    crate::blocklist::spawn_build(blocker.clone(), proxy.clone());
    let adblock_on = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let pages = RefCell::new(Pages::default());
    emit(
        None,
        Out::Hello {
            protocol: VERSION,
            engine: "servo".into(),
        },
    );

    event_loop.run(move |event, target, control_flow| {
        let mut pages = pages.borrow_mut();
        let queued: Vec<_> = commands.lock().unwrap().drain(..).collect();
        for Envelope { view, body } in queued {
            if matches!(body, Command::Quit) {
                pages.by_wire.clear();
                pages.wire_of.clear();
                super::shutdown();
                *control_flow = ControlFlow::Exit;
                return;
            }
            if let Command::Adblock { on } = body {
                adblock_on.store(on, Ordering::Relaxed);
                continue;
            }
            let Some(wire) = view else { continue };
            if let Command::Open { url, init } = body {
                let opened = url::Url::parse(&url)
                    .map_err(anyhow::Error::from)
                    .and_then(|url| {
                        let identity = ViewIdentity {
                            id: ViewId::allocate(),
                            provider: "servo".into(),
                            storage: StorageMode::Persistent,
                        };
                        let args = PageArgs {
                            url,
                            init: &init,
                            bounds: RectPx {
                                x: 0,
                                y: 0,
                                w: 800,
                                h: 600,
                            },
                            proxy: proxy.clone(),
                            adblock_on: adblock_on.clone(),
                            blocker: blocker.clone(),
                        };
                        super::with_target(target, || build(&parent, args, identity))
                    });
                match opened {
                    Ok(state) => {
                        emit(
                            Some(wire),
                            Out::Ready {
                                surface: Surface::Window {
                                    handle: state.window.hwnd() as i64,
                                },
                            },
                        );
                        pages.wire_of.insert(state.page.identity().id, wire);
                        pages.by_wire.insert(
                            wire,
                            Page {
                                state,
                                url: String::new(),
                                history: (false, false),
                            },
                        );
                    }
                    Err(e) => emit(
                        Some(wire),
                        Out::Crashed {
                            reason: format!("Servo couldn't open the page: {e:#}"),
                        },
                    ),
                }
                continue;
            }
            if matches!(body, Command::Close) {
                pages.remove(wire);
                continue;
            }
            let Some(state) = pages.by_wire.get(&wire).map(|p| p.state.clone()) else {
                continue;
            };
            let page = &state.page;
            let result = match body {
                Command::Navigate { url } => page.load_url(&url),
                Command::Reload => page.reload(),
                Command::Go { forward } => page.history().map_or(Ok(()), |h| h.go(forward)),
                Command::Zoom { percent } => page.zoom(f64::from(percent) / 100.0),
                Command::Focus => page.focus(),
                Command::Eval { script } => page.evaluate_script(&script),
                Command::Click { x, y } => page.trusted_click(x, y),
                Command::Show { visible } => {
                    show(&state, visible);
                    Ok(())
                }
                Command::Query { id, script } => {
                    let proxy = proxy.clone();
                    let view = page.identity().id;
                    page.raw().evaluate_javascript(script, move |result| {
                        post(
                            &proxy,
                            Event::Answer {
                                view,
                                id,
                                result: result.map(js_text).map_err(|e| format!("{e:?}")),
                            },
                        );
                    });
                    Ok(())
                }
                Command::Open { .. } | Command::Close | Command::Quit | Command::Adblock { .. } => {
                    Ok(())
                }
            };
            if let Err(text) = result {
                emit(Some(wire), Out::Notice { text });
            }
        }

        match event {
            TaoEvent::UserEvent(UserEvent::Servo(ev)) => on_servo(&pages, ev),
            TaoEvent::UserEvent(UserEvent::Engine { view, event }) => {
                let Some(wire) = pages.wire(view) else { return };
                match *event {
                    // Sent as a load starts (see `Delegate::notify_load_status_changed`).
                    UserEvent::SyncAdblock => emit(Some(wire), Out::LoadStart),
                    UserEvent::FocusShell => emit(Some(wire), Out::LoadEnd),
                    UserEvent::PageFullscreen(on) => emit(Some(wire), Out::Fullscreen { on }),
                    UserEvent::EngineCrashed(reason) => {
                        emit(Some(wire), Out::Crashed { reason });
                    }
                    _ => {}
                }
            }
            TaoEvent::RedrawRequested(window) => {
                if let Some((_, state)) = pages.of_window(window) {
                    if state.visible.get() && state.page.paint().is_ok() {
                        state.frame_pending.set(false);
                        state.painted.set(true);
                    }
                }
            }
            TaoEvent::WindowEvent {
                window_id, event, ..
            } => {
                if let Some((_, state)) = pages.of_window(window_id) {
                    if !matches!(event, WindowEvent::Destroyed) {
                        state
                            .input
                            .borrow_mut()
                            .handle(state.page.raw(), &state.window, event);
                    }
                }
            }
            _ => {}
        }

        // Pump Servo and the page bridges; report what changed.
        let runtime = super::RUNTIME.with(|slot| slot.borrow().as_ref().cloned());
        if let Some(runtime) = runtime {
            runtime.spin_event_loop();
        }
        let mut due: Option<Instant> = None;
        let mut soonest = |at: Instant| due = Some(due.map_or(at, |d: Instant| d.min(at)));
        for (wire, page) in pages.by_wire.iter_mut() {
            let state = &page.state;
            if let Some(by) = state.alive_by.get() {
                if Instant::now() >= by {
                    state.crashed("its Servo content process stopped".into());
                } else {
                    soonest(by);
                }
            }
            native::refresh_cursor(&state.window, state.cursor.get());
            {
                // A shown page's bridge is polled briskly, a hidden one's slowly.
                let mut bridge = state.bridge.borrow_mut();
                bridge.tick(state.page.raw(), &state.proxy, state.visible.get());
                soonest(bridge.wakeup());
            }
            let url = state.page.url().unwrap_or_default();
            if url != page.url {
                page.url = url.clone();
                emit(Some(*wire), Out::Url { url });
            }
            let history = state
                .page
                .history()
                .map(|h| (h.can_go(false), h.can_go(true)))
                .unwrap_or_default();
            if history != page.history {
                page.history = history;
                emit(
                    Some(*wire),
                    Out::History {
                        back: history.0,
                        forward: history.1,
                    },
                );
            }
        }
        let processes = super::content_pids();
        if processes != pages.processes {
            pages.processes = processes.clone();
            emit(None, Out::Processes { pids: processes });
        }
        if !matches!(*control_flow, ControlFlow::Exit) {
            *control_flow = match due {
                Some(at) => {
                    ControlFlow::WaitUntil(at.max(Instant::now() + Duration::from_millis(1)))
                }
                None => ControlFlow::Wait,
            };
        }
    });
}

/// Show or hide a page: Servo stops rendering a hidden page and its scripts hear
/// `visibilitychange`. The browser shows and hides the window itself.
fn show(state: &State, visible: bool) {
    if state.visible.replace(visible) == visible {
        return;
    }
    let view = state.page.raw();
    if visible {
        view.show();
        state.window.request_redraw();
    } else {
        view.hide();
    }
    view.evaluate_javascript(page::visibility_script(!visible), |_| {});
}

/// Act on one of Servo's own events.
fn on_servo(pages: &Pages, event: Event) {
    let page_of = |id: ViewId| -> Option<(u64, Rc<State>)> {
        let wire = pages.wire(id)?;
        Some((wire, pages.by_wire.get(&wire)?.state.clone()))
    };
    match event {
        Event::Wake => {}
        Event::Frame(id) => {
            if let Some((_, state)) = page_of(id) {
                if state.visible.get() {
                    state.window.request_redraw();
                }
            }
        }
        Event::Cursor(id, cursor) => {
            if let Some((_, state)) = page_of(id) {
                state.cursor.set(cursor);
                native::refresh_cursor(&state.window, cursor);
            }
        }
        Event::Menu(id) => {
            if let Some((wire, state)) = page_of(id) {
                let menu = state.menu.borrow_mut().take();
                if let Some(menu) = menu {
                    if let Err(e) = native::show_context_menu(&state.window, menu) {
                        emit(
                            Some(wire),
                            Out::Notice {
                                text: e.to_string(),
                            },
                        );
                    }
                }
            }
        }
        Event::Reply {
            view,
            epoch,
            result,
        } => {
            if let Some((wire, state)) = page_of(view) {
                match state.bridge.borrow_mut().reply(epoch, result) {
                    Ok(messages) => {
                        for body in messages {
                            emit(Some(wire), Out::Message { body });
                        }
                    }
                    Err(e) => emit(
                        Some(wire),
                        Out::Notice {
                            text: format!("Servo bridge: {e}; reload to retry"),
                        },
                    ),
                }
            }
        }
        Event::Answer { view, id, result } => {
            if let Some((wire, _)) = page_of(view) {
                let (value, error) = match result {
                    Ok(v) => (Some(v), None),
                    Err(e) => (None, Some(e)),
                };
                emit(Some(wire), Out::Answer { id, value, error });
            }
        }
        Event::ContentCrashed { code } => {
            super::log(&format!("Servo content process exited with {code:#x}"));
            // Which pages it ran isn't reported: ask each page that isn't already
            // being asked; only dead ones fail to answer.
            for state in views() {
                if state.crashed.get() || state.alive_by.get().is_some() {
                    continue;
                }
                state
                    .alive_by
                    .set(Some(Instant::now() + Duration::from_secs(3)));
                let proxy = state.proxy.clone();
                let id = state.page.identity().id;
                state.page.raw().evaluate_javascript("1", move |result| {
                    post(
                        &proxy,
                        Event::Alive {
                            view: id,
                            alive: result.is_ok(),
                        },
                    );
                });
            }
        }
        Event::Alive { view, alive } => {
            if let Some((_, state)) = page_of(view) {
                if alive {
                    state.alive_by.set(None);
                } else {
                    state.crashed("its Servo content process stopped".into());
                }
            }
        }
        Event::Fault { view, epoch, error } => {
            if let Some((wire, state)) = page_of(view) {
                if epoch == state.navigation.epoch.get() {
                    emit(Some(wire), Out::Notice { text: error });
                }
            }
        }
    }
}
