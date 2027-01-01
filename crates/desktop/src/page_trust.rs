//! What a web page may ask of the shell.
//!
//! In Servo and Trident the page scripts talk to the shell over a channel the page itself
//! can also use, so a message proves nothing about who sent it: a page can claim that a
//! key was pressed, a menu item clicked or text copied. (In WebView2, Gecko and WebKit the scripts
//! and their channel are out of the page's reach, see `engines::webview2::world`; the
//! checks are the same.) Every such claim is therefore checked against something the page can't
//! influence before the shell acts on it:
//!
//! * **A key handed back** (`shell-key:`) must match a key Windows reported as pressed
//!   while a page held the keyboard ([`confirm_key`]). Each press counts once.
//! * **Copying, opening, inspecting** need a mouse click a moment ago, or a request the
//!   shell itself made ([`ask_copy`]).
//! * **Answers to a mode** (hints, selection, insert) only count while the shell is in
//!   that mode.
//!
//! Keys come from raw input (`WM_INPUT`), which tao already subscribes to and which
//! Windows delivers only while the browser is in front. They are held in memory for a few
//! seconds and never written anywhere. Clicks come from `WM_PARENTNOTIFY`, which Windows
//! sends a window when a page inside it is clicked (raw mouse input doesn't arrive while
//! the pointer is over a page).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::app::{ModeKind, UserEvent};
use crate::shellkeys::KeyReplay;

/// How long a key press can wait for the page to hand it back: a busy page gets to its
/// keys late.
const KEY_WAIT: Duration = Duration::from_secs(5);
/// How long after a click a page may act on it.
const CLICK_WAIT: Duration = Duration::from_secs(2);
/// Most key presses remembered at once.
const MAX_PRESSES: usize = 64;

/// A key Windows reported as pressed while a page held the keyboard.
#[derive(Clone, Copy, Debug)]
struct Press {
    vk: u16,
    scan: u16,
    shift: bool,
    ctrl: bool,
    at: Instant,
}

/// The input Windows reported, kept just long enough to check a page's claims.
#[derive(Default)]
pub(crate) struct Witness {
    presses: VecDeque<Press>,
    clicked: Option<Instant>,
    /// When the mouse button was last seen held while a link was over a page.
    dragged: Option<Instant>,
    copy_asked: Option<Instant>,
    /// Whether Shift and Ctrl are held, as far as the reports say.
    shift: bool,
    ctrl: bool,
}

impl Witness {
    fn press(&mut self, press: Press) {
        if self.presses.len() == MAX_PRESSES {
            self.presses.pop_front();
        }
        self.presses.push_back(press);
    }

    /// The key to replay for a page's claim, or `None` if no such key was pressed.
    /// Uses up the press, and everything before it (keys the page kept).
    fn confirm(&mut self, claim: KeyReplay, now: Instant) -> Option<KeyReplay> {
        let fresh = |p: &Press| now.saturating_duration_since(p.at) < KEY_WAIT;
        let same = |p: &Press| p.vk == claim.vk || (p.scan != 0 && p.scan == claim.scan);
        let i = self.presses.iter().position(|p| fresh(p) && same(p))?;
        let press = self.presses.drain(..=i).next_back()?;
        // The page reports the modifiers as they were at the press; it can't add any.
        Some(KeyReplay {
            shift: claim.shift && press.shift,
            ctrl: claim.ctrl && press.ctrl,
            ..claim
        })
    }

    fn clicked(&self, now: Instant) -> bool {
        lately(self.clicked, now)
    }
}

fn lately(at: Option<Instant>, now: Instant) -> bool {
    at.is_some_and(|at| now.saturating_duration_since(at) < CLICK_WAIT)
}

/// Whether the shell acts on `event`, which a page may have made up. `clicked`: the
/// mouse was used on a page a moment ago. `copy_asked`: the shell asked for the selection.
pub(crate) fn allows(event: &UserEvent, mode: ModeKind, clicked: bool, copy_asked: bool) -> bool {
    let hint = mode == ModeKind::Hint;
    match event {
        UserEvent::ExitHint | UserEvent::HintEdit | UserEvent::HintCopy(_) => hint,
        // Also on the page's right-click menu, and glance-on-click.
        UserEvent::HintOpen(_) | UserEvent::GlanceOpen(_) => hint || clicked,
        UserEvent::CaretYank(_) | UserEvent::CaretExit => {
            matches!(mode, ModeKind::Caret | ModeKind::ScrollCaret)
        }
        UserEvent::ExitToNormal => matches!(mode, ModeKind::Insert | ModeKind::Passthrough),
        UserEvent::InsertBlur => mode == ModeKind::Insert,
        UserEvent::ClipCopy(_) => clicked || copy_asked,
        UserEvent::DroppedLink(_)
        | UserEvent::Inspect
        | UserEvent::ViewSource
        | UserEvent::PaneDrag => clicked,
        // It closes an open command line, and what is typed next would then run as
        // Normal-mode keys.
        UserEvent::PaneClick => clicked || !matches!(mode, ModeKind::Command | ModeKind::Find),
        _ => true,
    }
}

/// A link a page asks the shell to open: web and contact links only, never a file or
/// one of the shell's own pages.
pub(crate) fn page_link(url: &str) -> Option<String> {
    let scheme = url.split_once(':')?.0;
    ["http", "https", "mailto", "tel", "magnet"]
        .iter()
        .any(|ok| scheme.eq_ignore_ascii_case(ok))
        .then(|| url.to_string())
}

thread_local! {
    // Raw input and page messages are both handled on the UI thread.
    static WITNESS: RefCell<Witness> = RefCell::default();
}

/// The shell is about to ask the page for its selection: the next `clip:` is the answer.
pub(crate) fn ask_copy() {
    WITNESS.with_borrow_mut(|w| w.copy_asked = Some(Instant::now()));
}

/// [`allows`] with the evidence at hand; what is refused is logged.
pub(crate) fn may(event: &UserEvent, mode: ModeKind) -> bool {
    absorb_pending();
    let now = Instant::now();
    // A page says a link is being dragged over it: note it if the button is held.
    if matches!(event, UserEvent::LinkDrag) {
        if button_held() {
            WITNESS.with_borrow_mut(|w| w.dragged = Some(now));
        }
        return false;
    }
    let (clicked, dragged, asked) = WITNESS.with_borrow(|w| {
        (
            w.clicked(now),
            lately(w.dragged, now),
            lately(w.copy_asked, now),
        )
    });
    let clicked = clicked
        || match event {
            // Still being dragged, however long ago it began.
            UserEvent::PaneDrag => button_held(),
            // The drag may have started long ago, or in another program.
            UserEvent::DroppedLink(_) => dragged,
            _ => false,
        };
    let ok = allows(event, mode, clicked, asked);
    if matches!(event, UserEvent::ClipCopy(_)) {
        WITNESS.with_borrow_mut(|w| w.copy_asked = None);
    }
    if !ok {
        refused(match event {
            UserEvent::ClipCopy(_) | UserEvent::CaretYank(_) | UserEvent::HintCopy(_) => "a copy",
            UserEvent::HintOpen(_) | UserEvent::GlanceOpen(_) | UserEvent::DroppedLink(_) => {
                "opening a link"
            }
            _ => "a mode change or menu action",
        });
    }
    ok
}

/// The key to give the shell for a page's `shell-key:` claim, or `None` when no such
/// key was pressed while a page held the keyboard.
pub(crate) fn confirm_key(claim: KeyReplay) -> Option<KeyReplay> {
    absorb_pending();
    let key = WITNESS.with_borrow_mut(|w| w.confirm(claim, Instant::now()));
    if key.is_none() {
        refused("a key press");
    }
    key
}

/// Log a refusal, at most one a second: a page could repeat itself forever.
fn refused(what: &str) {
    thread_local! {
        static LAST: Cell<Option<Instant>> = const { Cell::new(None) };
    }
    if LAST
        .get()
        .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
    {
        LAST.set(Some(Instant::now()));
        crate::journal::log(
            "page",
            format!("refused {what} the page asked for: nothing the user did matches"),
        );
    }
}

#[cfg(windows)]
use win::{absorb_pending, button_held};
#[cfg(windows)]
pub(crate) use win::{watch, watch_clicks};

#[cfg(not(windows))]
fn absorb_pending() {}
#[cfg(not(windows))]
fn button_held() -> bool {
    false
}

#[cfg(windows)]
mod win {
    use std::time::Instant;

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, GetFocus, VK_CONTROL, VK_LBUTTON, VK_SHIFT,
    };
    use windows::Win32::UI::Input::{
        GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTHEADER, RID_INPUT, RIM_TYPEKEYBOARD,
    };
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, GetWindowThreadProcessId, PeekMessageW, MSG, PM_REMOVE, WM_INPUT,
        WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_NCDESTROY, WM_PARENTNOTIFY,
        WM_POINTERDOWN, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    use super::{Press, WITNESS};
    use crate::shellkeys;

    /// Tells this module's window procedure from any other on the same window.
    const SUBCLASS: usize = 0x7472_7573;

    /// Look at one message on its way to the event loop. Install with tao's message hook.
    pub(crate) fn watch(msg: *const core::ffi::c_void) {
        // SAFETY: tao passes the `MSG` it just took from the queue.
        let msg = unsafe { &*msg.cast::<MSG>() };
        if msg.message == WM_INPUT {
            note(msg);
        }
    }

    /// Take the input reports still in the queue. Windows hands out other messages
    /// first, so a page's claim could otherwise overtake the press that proves it.
    pub(super) fn absorb_pending() {
        let mut msg = MSG::default();
        // SAFETY: takes only this thread's own WM_INPUT messages. `DefWindowProcW` frees
        // the report, as it must be after each one.
        unsafe {
            while PeekMessageW(&mut msg, None, WM_INPUT, WM_INPUT, PM_REMOVE).as_bool() {
                note(&msg);
                DefWindowProcW(msg.hwnd, msg.message, msg.wParam, msg.lParam);
            }
        }
    }

    /// Watch `window` for clicks on the pages inside it. Call on its own thread.
    pub(crate) fn watch_clicks(window: isize) {
        // SAFETY: the procedure needs no data and removes itself with the window.
        let _ = unsafe {
            SetWindowSubclass(
                HWND(window as *mut core::ffi::c_void),
                Some(on_message),
                SUBCLASS,
                0,
            )
        };
    }

    unsafe extern "system" fn on_message(
        window: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        match msg {
            // The low word is what happened to the child: a press, or a window coming
            // or going.
            WM_PARENTNOTIFY
                if matches!(
                    wparam.0 as u32 & 0xFFFF,
                    WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_POINTERDOWN
                ) =>
            {
                WITNESS.with_borrow_mut(|w| w.clicked = Some(Instant::now()));
            }
            WM_NCDESTROY => {
                // SAFETY: undoes `watch_clicks` on the same window.
                let _ = unsafe { RemoveWindowSubclass(window, Some(on_message), SUBCLASS) };
            }
            _ => {}
        }
        // SAFETY: hands the message on unchanged.
        unsafe { DefSubclassProc(window, msg, wparam, lparam) }
    }

    /// Whether the left mouse button is held right now.
    pub(super) fn button_held() -> bool {
        down(VK_LBUTTON.0)
    }

    fn down(vk: u16) -> bool {
        // SAFETY: only reads the key state.
        (unsafe { GetAsyncKeyState(i32::from(vk)) } as u16 & 0x8000) != 0
    }

    /// Whether the keyboard is with a page: its window belongs to the engine's process.
    fn page_has_keyboard() -> bool {
        // SAFETY: plain window queries on this thread.
        unsafe {
            let focus = GetFocus();
            let mut pid = 0;
            if focus != HWND::default() {
                GetWindowThreadProcessId(focus, Some(&mut pid));
            }
            pid != GetCurrentProcessId()
        }
    }

    fn note(msg: &MSG) {
        let mut raw = RAWINPUT::default();
        let mut size = std::mem::size_of::<RAWINPUT>() as u32;
        // SAFETY: `raw` is a RAWINPUT and `size` its size; the handle comes with the message.
        let got = unsafe {
            GetRawInputData(
                HRAWINPUT(msg.lParam.0 as *mut core::ffi::c_void),
                RID_INPUT,
                Some((&raw mut raw).cast()),
                &mut size,
                std::mem::size_of::<RAWINPUTHEADER>() as u32,
            )
        };
        if got == 0 || got == u32::MAX {
            return;
        }
        if raw.header.dwType == RIM_TYPEKEYBOARD.0 {
            // SAFETY: the header says this is a keyboard report.
            let key = unsafe { raw.data.keyboard };
            // The shell's own replays prove nothing.
            if key.ExtraInformation == shellkeys::REPLAY_TAG {
                return;
            }
            let pressed = matches!(key.Message, WM_KEYDOWN | WM_SYSKEYDOWN);
            let released = matches!(key.Message, WM_KEYUP | WM_SYSKEYUP);
            if !pressed && !released {
                return;
            }
            WITNESS.with_borrow_mut(|w| {
                // Modifiers are followed through the reports, in step with the keys: by
                // the time a quick `:` gets here, Shift may be up again.
                if key.VKey == VK_SHIFT.0 {
                    w.shift = pressed;
                } else if key.VKey == VK_CONTROL.0 {
                    w.ctrl = pressed;
                } else if pressed
                    && shellkeys::mode() == shellkeys::MODE_NORMAL_WEB
                    && page_has_keyboard()
                {
                    let press = Press {
                        vk: key.VKey,
                        scan: key.MakeCode,
                        shift: w.shift || down(VK_SHIFT.0),
                        ctrl: w.ctrl || down(VK_CONTROL.0),
                        at: Instant::now(),
                    };
                    shellkeys::debug_log(|| format!("pressed in a page vk={:#x}", press.vk));
                    w.press(press);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const J: u16 = 0x4A;
    const COLON: u16 = 0xBA;

    fn key(vk: u16, shift: bool, ctrl: bool) -> KeyReplay {
        KeyReplay::from_vk(vk, shift, ctrl)
    }

    fn pressed(vk: u16, shift: bool, at: Instant) -> Press {
        Press {
            vk,
            scan: key(vk, false, false).scan,
            shift,
            ctrl: false,
            at,
        }
    }

    #[test]
    fn a_page_cannot_press_a_key_nobody_pressed() {
        let now = Instant::now();
        let mut w = Witness::default();
        assert_eq!(w.confirm(key(COLON, true, false), now), None);
        // Another key being pressed doesn't vouch for it.
        w.press(pressed(J, false, now));
        assert_eq!(w.confirm(key(COLON, true, false), now), None);
        assert_eq!(w.confirm(key(0x5B, false, false), now), None); // the Windows key
    }

    #[test]
    fn a_real_press_is_handed_back_once() {
        let now = Instant::now();
        let mut w = Witness::default();
        w.press(pressed(COLON, true, now));
        let claim = key(COLON, true, false);
        assert_eq!(w.confirm(claim, now), Some(claim));
        assert_eq!(w.confirm(claim, now), None);
    }

    #[test]
    fn fast_typing_is_handed_back_in_order() {
        let now = Instant::now();
        let mut w = Witness::default();
        for vk in [COLON, J, J] {
            w.press(pressed(vk, vk == COLON, now));
        }
        assert!(w.confirm(key(COLON, true, false), now).is_some());
        assert!(w.confirm(key(J, false, false), now).is_some());
        assert!(w.confirm(key(J, false, false), now).is_some());
        assert!(w.confirm(key(J, false, false), now).is_none());
    }

    #[test]
    fn an_old_press_no_longer_counts() {
        let at = Instant::now();
        let mut w = Witness::default();
        w.press(pressed(J, false, at));
        assert!(w.confirm(key(J, false, false), at + KEY_WAIT).is_none());
    }

    #[test]
    fn a_page_cannot_add_modifiers_to_a_real_key() {
        let now = Instant::now();
        let mut w = Witness::default();
        w.press(pressed(J, false, now));
        assert_eq!(
            w.confirm(key(J, true, true), now),
            Some(key(J, false, false))
        );
    }

    #[test]
    fn mode_answers_only_count_in_that_mode() {
        let ok = |e: &UserEvent, m| allows(e, m, false, false);
        for (event, right) in [
            (UserEvent::ExitHint, ModeKind::Hint),
            (UserEvent::HintEdit, ModeKind::Hint),
            (UserEvent::HintCopy("x".into()), ModeKind::Hint),
            (UserEvent::HintOpen("https://a.b".into()), ModeKind::Hint),
            (UserEvent::GlanceOpen("https://a.b".into()), ModeKind::Hint),
            (UserEvent::CaretYank("x".into()), ModeKind::Caret),
            (UserEvent::CaretExit, ModeKind::ScrollCaret),
            (UserEvent::ExitToNormal, ModeKind::Insert),
            (UserEvent::ExitToNormal, ModeKind::Passthrough),
            (UserEvent::InsertBlur, ModeKind::Insert),
        ] {
            assert!(ok(&event, right));
            // Typing a command must not be cut short by the page behind it.
            assert!(!ok(&event, ModeKind::Command));
            assert!(!ok(&event, ModeKind::Normal));
        }
    }

    #[test]
    fn copying_and_opening_need_a_click_or_a_request() {
        let normal = ModeKind::Normal;
        for event in [
            UserEvent::ClipCopy("rm -rf".into()),
            UserEvent::GlanceOpen("https://a.b".into()),
            UserEvent::HintOpen("https://a.b".into()),
            UserEvent::DroppedLink("https://a.b".into()),
            UserEvent::Inspect,
            UserEvent::ViewSource,
            UserEvent::PaneDrag,
        ] {
            assert!(!allows(&event, normal, false, false));
            assert!(allows(&event, normal, true, false));
        }
        assert!(allows(
            &UserEvent::ClipCopy("x".into()),
            normal,
            false,
            true
        ));
        // A click in a page closes an open command line, so it has to be a real one.
        assert!(!allows(
            &UserEvent::PaneClick,
            ModeKind::Command,
            false,
            false
        ));
        assert!(allows(
            &UserEvent::PaneClick,
            ModeKind::Command,
            true,
            false
        ));
        assert!(allows(&UserEvent::PaneClick, normal, false, false));
    }

    #[test]
    fn pages_can_only_have_web_and_contact_links_opened() {
        for good in ["https://a.b/c", "HTTP://a.b", "mailto:a@b.c", "tel:123"] {
            assert_eq!(page_link(good).as_deref(), Some(good));
        }
        for bad in [
            "file:///C:/Windows",
            "file://server/share",
            "view-source:https://a.b",
            "javascript:alert(1)",
            "!g cats",
            "C:\\Windows",
            "https",
            "",
        ] {
            assert_eq!(page_link(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_click_counts_for_a_moment() {
        let at = Instant::now();
        let mut w = Witness::default();
        assert!(!w.clicked(at));
        w.clicked = Some(at);
        assert!(w.clicked(at));
        assert!(!w.clicked(at + CLICK_WAIT));
    }
}
