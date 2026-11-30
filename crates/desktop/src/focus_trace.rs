//! The focus trace: which app is in front and which window holds the keyboard,
//! written to the diagnostic log ([`crate::journal`]) as the `focus` area.
//!
//! It exists to catch a bug that can't be reproduced on demand: after switching
//! back to the browser, `:` and `hjkl` sometimes do nothing until a click. The
//! keys never reach the browser then, so the key log is silent; this trace shows
//! where they went instead (a page's window, another program, or no window).
//!
//! Two system events are watched (`SetWinEventHook`, delivered on the UI thread):
//! the foreground window changing, and keyboard focus moving between windows.
//! Only changes that involve the browser are written: it coming to the front, the
//! program that took the front from it, and where its keyboard goes while it's in
//! front. Program names and window classes only, never window titles. The
//! `log.focus` setting switches it off.

/// Where a window is, as far as the browser's keyboard is concerned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// The browser's own window: shell keys work.
    Shell,
    /// A window inside the browser (a page, an engine's view), and its program.
    Inside { class: String, exe: String },
    /// Another program's window.
    Outside { class: String, exe: String },
    /// No window at all.
    Nothing,
}

impl Place {
    fn ours(&self) -> bool {
        matches!(self, Place::Shell | Place::Inside { .. })
    }

    fn describe(&self) -> String {
        match self {
            Place::Shell => "the browser window".into(),
            Place::Inside { class, exe } => format!("a window inside the browser: {class} ({exe})"),
            Place::Outside { class, exe } => format!("{exe} ({class})"),
            Place::Nothing => "no window".into(),
        }
    }
}

/// Turns foreground and keyboard-focus changes into log lines, keeping only the
/// ones that involve the browser and dropping a line that repeats the last one.
#[derive(Default)]
pub(crate) struct Tracker {
    front: bool,
    last: Option<String>,
}

impl Tracker {
    pub(crate) fn new(front: bool) -> Self {
        Tracker { front, last: None }
    }

    /// The foreground window is now `place`.
    pub(crate) fn foreground(&mut self, place: &Place) -> Option<String> {
        let front = place.ours();
        let was = std::mem::replace(&mut self.front, front);
        let msg = match (was, front) {
            (false, true) => "the browser is in front".to_string(),
            (true, false) => format!("the browser lost the front to {}", place.describe()),
            _ => return None,
        };
        self.emit(msg)
    }

    /// Keyboard focus moved to `place`. Where another program's keyboard goes while
    /// the browser is in the background isn't the browser's business.
    pub(crate) fn keyboard(&mut self, place: &Place) -> Option<String> {
        if !place.ours() && !self.front {
            return None;
        }
        self.emit(format!("keyboard -> {}", place.describe()))
    }

    fn emit(&mut self, msg: String) -> Option<String> {
        if self.last.as_deref() == Some(msg.as_str()) {
            return None;
        }
        self.last = Some(msg.clone());
        Some(msg)
    }
}

#[cfg(windows)]
pub(crate) use win::apply;

/// Switch the trace on or off (no focus tracing off Windows yet).
#[cfg(not(windows))]
pub(crate) fn apply(_root: isize, _on: bool) {}

#[cfg(windows)]
mod win {
    use std::cell::RefCell;

    use windows::Win32::Foundation::{CloseHandle, HWND};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo,
        GetWindowThreadProcessId, CHILDID_SELF, EVENT_OBJECT_FOCUS, EVENT_SYSTEM_FOREGROUND,
        GA_ROOT, GUITHREADINFO, OBJID_CLIENT, WINEVENT_OUTOFCONTEXT,
    };

    use super::{Place, Tracker};

    struct State {
        hooks: [HWINEVENTHOOK; 2],
        tracker: Tracker,
    }

    // Out-of-context WinEvent callbacks run on the thread that set the hook (the UI
    // thread, which pumps messages), so the state lives there.
    thread_local! {
        static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    }

    /// Start (or stop) tracing for the browser window `root`. Call on the UI thread.
    pub(crate) fn apply(root: isize, on: bool) {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            match (on, s.is_some()) {
                (true, false) => {
                    let root = HWND(root as *mut core::ffi::c_void);
                    let hook = |event| unsafe {
                        SetWinEventHook(
                            event,
                            event,
                            None,
                            Some(callback),
                            0,
                            0,
                            WINEVENT_OUTOFCONTEXT,
                        )
                    };
                    let hooks = [hook(EVENT_SYSTEM_FOREGROUND), hook(EVENT_OBJECT_FOCUS)];
                    let front = unsafe { GetForegroundWindow() } == root;
                    *s = Some(State {
                        hooks,
                        tracker: Tracker::new(front),
                    });
                    crate::journal::log("focus", "tracing which window holds the keyboard");
                }
                (false, true) => {
                    if let Some(state) = s.take() {
                        for h in state.hooks {
                            if !h.is_invalid() {
                                let _ = unsafe { UnhookWinEvent(h) };
                            }
                        }
                    }
                }
                _ => {}
            }
        });
    }

    unsafe extern "system" fn callback(
        _hook: HWINEVENTHOOK,
        event: u32,
        _hwnd: HWND,
        id_object: i32,
        id_child: i32,
        _thread: u32,
        _time: u32,
    ) {
        // Keyboard focus moving between windows comes as the client object itself;
        // focus moving between things INSIDE a window (a page's links and fields,
        // accessibility events) carries a child id, and isn't wanted.
        if event == EVENT_OBJECT_FOCUS
            && (id_object != OBJID_CLIENT.0 || id_child != CHILDID_SELF as i32)
        {
            return;
        }
        // An event only says something changed. The window it names can be stale: the
        // Alt+Tab switcher reports itself (as the foreground, and as holding the
        // keyboard) as it closes, AFTER the window it switched to. So each event just
        // prompts a look at who is in front and holds the keyboard right now.
        let lines = STATE.with(|s| {
            let mut s = s.try_borrow_mut().ok()?;
            let state = s.as_mut()?;
            // Any of the browser's windows (several with `:detach`), and the pages inside.
            let ours = |w: HWND| !w.is_invalid() && in_browser(w);
            let front = unsafe { GetForegroundWindow() };
            let front_ours = ours(front);
            // Still behind: what other programs do isn't ours to look at.
            if !front_ours && !state.tracker.front {
                return None;
            }
            let mut lines = Vec::new();
            lines.extend(state.tracker.foreground(&place(front, front_ours)));
            if front_ours {
                let focus = keyboard_focus(front);
                lines.extend(state.tracker.keyboard(&place(focus, ours(focus))));
            }
            Some(lines)
        });
        for line in lines.into_iter().flatten() {
            crate::journal::log("focus", line);
        }
    }

    /// The window holding the keyboard in `front`'s thread (null: none does).
    fn keyboard_focus(front: HWND) -> HWND {
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let thread = unsafe { GetWindowThreadProcessId(front, None) };
        if unsafe { GetGUIThreadInfo(thread, &mut info) }.is_ok() {
            info.hwndFocus
        } else {
            HWND::default()
        }
    }

    /// Whether `w` is one of the browser's windows or inside one: its top-level window
    /// belongs to this process.
    fn in_browser(w: HWND) -> bool {
        let top = unsafe { GetAncestor(w, GA_ROOT) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(top, Some(&mut pid)) };
        pid == std::process::id()
    }

    fn place(hwnd: HWND, ours: bool) -> Place {
        if hwnd.is_invalid() {
            return Place::Nothing;
        }
        if ours && unsafe { GetAncestor(hwnd, GA_ROOT) } == hwnd {
            return Place::Shell;
        }
        let (class, exe) = (class_name(hwnd), exe_name(hwnd));
        if ours {
            Place::Inside { class, exe }
        } else {
            Place::Outside { class, exe }
        }
    }

    fn class_name(hwnd: HWND) -> String {
        let mut buf = [0u16; 128];
        let n = unsafe { GetClassNameW(hwnd, &mut buf) };
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }

    /// The file name of the program that owns `hwnd`, or `?`.
    fn exe_name(hwnd: HWND) -> String {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        let name = (|| unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut path = [0u16; 1024];
            let mut len = path.len() as u32;
            let ok = QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(path.as_mut_ptr()),
                &mut len,
            )
            .is_ok();
            let _ = CloseHandle(process);
            ok.then(|| {
                let full = String::from_utf16_lossy(&path[..len as usize]);
                full.rsplit(['\\', '/']).next().unwrap_or(&full).to_string()
            })
        })();
        name.unwrap_or_else(|| "?".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Place {
        Place::Inside {
            class: "Chrome_RenderWidgetHostHWND".into(),
            exe: "msedgewebview2.exe".into(),
        }
    }

    fn other() -> Place {
        Place::Outside {
            class: "Chrome_WidgetWin_1".into(),
            exe: "claude.exe".into(),
        }
    }

    #[test]
    fn logs_the_browser_coming_and_going_and_who_took_the_front() {
        let mut t = Tracker::new(true);
        assert_eq!(
            t.foreground(&other()).as_deref(),
            Some("the browser lost the front to claude.exe (Chrome_WidgetWin_1)")
        );
        // Moving between other programs isn't logged.
        assert_eq!(t.foreground(&other()), None);
        assert_eq!(
            t.foreground(&Place::Shell).as_deref(),
            Some("the browser is in front")
        );
        assert_eq!(t.foreground(&Place::Shell), None);
    }

    #[test]
    fn logs_where_the_browsers_keyboard_goes() {
        let mut t = Tracker::new(true);
        assert_eq!(
            t.keyboard(&page()).as_deref(),
            Some("keyboard -> a window inside the browser: Chrome_RenderWidgetHostHWND (msedgewebview2.exe)")
        );
        // The same place twice in a row is one line.
        assert_eq!(t.keyboard(&page()), None);
        assert_eq!(
            t.keyboard(&Place::Shell).as_deref(),
            Some("keyboard -> the browser window")
        );
        assert_eq!(
            t.keyboard(&Place::Nothing).as_deref(),
            Some("keyboard -> no window")
        );
    }

    #[test]
    fn other_programs_keyboard_is_left_alone_while_the_browser_is_behind() {
        let mut t = Tracker::new(false);
        assert_eq!(t.keyboard(&other()), None);
        // While the browser is in front, its keyboard leaving for another program is
        // exactly what the trace is for.
        let mut t = Tracker::new(true);
        assert_eq!(
            t.keyboard(&other()).as_deref(),
            Some("keyboard -> claude.exe (Chrome_WidgetWin_1)")
        );
        // The browser's own windows getting the keyboard are logged even before the
        // foreground change is (the two events can arrive in either order).
        let mut t = Tracker::new(false);
        assert_eq!(
            t.keyboard(&Place::Shell).as_deref(),
            Some("keyboard -> the browser window")
        );
    }

    #[test]
    fn a_repeat_after_something_else_is_logged_again() {
        let mut t = Tracker::new(true);
        assert!(t.keyboard(&Place::Shell).is_some());
        assert!(t.foreground(&other()).is_some());
        assert!(t.foreground(&Place::Shell).is_some());
        assert!(t.keyboard(&Place::Shell).is_some());
    }
}
