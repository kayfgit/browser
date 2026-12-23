//! Operations on the Servo child HWND, confined to the Tao event-loop thread.
use servo::{ContextMenu, ContextMenuAction, ContextMenuItem, Cursor};
use std::sync::atomic::{AtomicBool, Ordering};
use tao::{platform::windows::WindowExtWindows, window::Window};
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{HWND, POINT},
        Graphics::Gdi::ClientToScreen,
        UI::{
            Input::KeyboardAndMouse::{GetFocus, SetFocus},
            WindowsAndMessaging::*,
        },
    },
};

pub fn hwnd(window: &Window) -> HWND {
    HWND(window.hwnd() as *mut std::ffi::c_void)
}

pub fn focused(window: &Window) -> bool {
    unsafe { GetFocus() == hwnd(window) }
}

pub fn focus(window: &Window) -> bool {
    // Tao's set_focus activates a top-level window; it does not assign keyboard
    // focus to a WS_CHILD. Keep activation with the parent and focus this child.
    unsafe {
        let _ = SetFocus(Some(hwnd(window)));
        GetFocus() == hwnd(window)
    }
}

fn scroll_lines(horizontal: bool) -> u32 {
    let mut lines = 3u32;
    unsafe {
        let _ = SystemParametersInfoW(
            if horizontal {
                SPI_GETWHEELSCROLLCHARS
            } else {
                SPI_GETWHEELSCROLLLINES
            },
            0,
            Some((&mut lines as *mut u32).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    lines
}

pub fn wheel_line_pixels(window: &Window, horizontal: bool) -> f64 {
    if !horizontal && scroll_lines(false) == u32::MAX {
        // Tao 0.35 maps Windows page scrolling to three lines per notch.
        f64::from(window.inner_size().height) / 3.0
    } else {
        // Tao already multiplies notches by the OS-configured line count.
        // Servo's compositor consumes physical pixels regardless of deltaMode (verified on 0.5).
        24.0 * window.scale_factor()
    }
}

pub fn refresh_cursor(window: &Window, cursor: Cursor) {
    unsafe {
        let mut point = POINT::default();
        if GetCursorPos(&mut point).is_err() || WindowFromPoint(point) != hwnd(window) {
            return;
        }
        // Cursor is thread-global. A background Servo callback must never change
        // WebView2's cursor. Restore ours after native dispatch too: WebView2 can
        // hide the pointer on typing while the pointer is over this child.
        let resource = match cursor {
            Cursor::None => {
                SetCursor(None);
                return;
            }
            Cursor::Pointer => IDC_HAND,
            Cursor::Text | Cursor::VerticalText => IDC_IBEAM,
            Cursor::Wait => IDC_WAIT,
            Cursor::Progress => IDC_APPSTARTING,
            Cursor::Help => IDC_HELP,
            Cursor::Crosshair | Cursor::Cell => IDC_CROSS,
            Cursor::NotAllowed | Cursor::NoDrop => IDC_NO,
            Cursor::Move | Cursor::AllScroll | Cursor::Grab | Cursor::Grabbing => IDC_SIZEALL,
            Cursor::EResize | Cursor::WResize | Cursor::EwResize | Cursor::ColResize => IDC_SIZEWE,
            Cursor::NResize | Cursor::SResize | Cursor::NsResize | Cursor::RowResize => IDC_SIZENS,
            Cursor::NeResize | Cursor::SwResize | Cursor::NeswResize => IDC_SIZENESW,
            Cursor::NwResize | Cursor::SeResize | Cursor::NwseResize => IDC_SIZENWSE,
            _ => IDC_ARROW,
        };
        if let Ok(handle) = LoadCursorW(None, resource) {
            SetCursor(Some(handle));
        }
    }
}

struct Popup(HMENU);
impl Drop for Popup {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.0);
        }
    }
}

// An open menu runs a message loop of its own, inside the event being handled, so
// nothing else (a quit included) is acted on until it closes. While one is open this
// timer closes it once the helper is to quit. It belongs to the thread, not the page's
// window: that window goes with the browser, and its timers with it.
static QUITTING: AtomicBool = AtomicBool::new(false);

/// Close the open menu, and any opened from now on: the helper is quitting.
pub fn close_menus() {
    QUITTING.store(true, Ordering::Release);
}

unsafe extern "system" fn close_menu_if_quitting(_: HWND, _: u32, _: usize, _: u32) {
    if QUITTING.load(Ordering::Acquire) {
        unsafe {
            let _ = EndMenu();
        }
    }
}
struct MenuTimer(usize);
impl MenuTimer {
    fn start() -> Self {
        Self(unsafe { SetTimer(None, 0, 100, Some(close_menu_if_quitting)) })
    }
}
impl Drop for MenuTimer {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(None, self.0);
        }
    }
}

pub fn show_context_menu(window: &Window, request: ContextMenu) -> windows::core::Result<()> {
    unsafe {
        let popup = Popup(CreatePopupMenu()?);
        let mut actions = Vec::new();
        for item in request.items() {
            match item {
                ContextMenuItem::Separator => AppendMenuW(popup.0, MF_SEPARATOR, 0, None)?,
                ContextMenuItem::Item {
                    label,
                    action,
                    enabled,
                } => {
                    // The browser doesn't host views Servo opens itself yet; don't
                    // offer actions that would silently discard the requested view.
                    let enabled = *enabled
                        && !matches!(
                            action,
                            ContextMenuAction::OpenLinkInNewWebView
                                | ContextMenuAction::OpenImageInNewView
                        );
                    actions.push(enabled.then_some(*action));
                    let label: Vec<u16> = label
                        .replace('&', "&&")
                        .replace('\0', "")
                        .encode_utf16()
                        .chain([0])
                        .collect();
                    AppendMenuW(
                        popup.0,
                        MF_STRING | if enabled { MF_ENABLED } else { MF_GRAYED },
                        actions.len(),
                        PCWSTR(label.as_ptr()),
                    )?;
                }
            }
        }
        let rect = request.position();
        let mut point = POINT {
            x: rect.min.x,
            y: rect.max.y,
        };
        let _ = ClientToScreen(hwnd(window), &mut point);
        // Prefer the pointer for mouse invocation, retaining an element-relative
        // anchor for keyboard invocation or a pointer over another surface.
        let mut pointer = POINT::default();
        if GetCursorPos(&mut pointer).is_ok() && WindowFromPoint(pointer) == hwnd(window) {
            point = pointer;
        }
        let timer = MenuTimer::start();
        let selected = TrackPopupMenu(
            popup.0,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            None,
            hwnd(window),
            None,
        )
        .0 as usize;
        drop(timer);
        if let Some(Some(action)) = selected.checked_sub(1).and_then(|index| actions.get(index)) {
            request.select(*action);
        } else {
            request.dismiss();
        }
    }
    Ok(())
}
