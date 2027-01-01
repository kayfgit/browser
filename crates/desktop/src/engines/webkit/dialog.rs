//! A page's alert, question or sign-in, shown over that page in its own pane.
//!
//! WebKit leaves these to the program it's in. Windows' own message boxes would freeze the
//! whole browser until they're answered, so this draws one inside the page's window.
use std::cell::{Cell, RefCell};

use windows::{
    core::{w, HSTRING, PCWSTR},
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            CreateFontW, CreateSolidBrush, DeleteObject, DrawFocusRect, DrawTextW, FillRect, GetDC,
            InvalidateRect, ReleaseDC, SelectObject, SetBkColor, SetBkMode, SetTextColor,
            CLEARTYPE_QUALITY, DT_CALCRECT, DT_CENTER, DT_EDITCONTROL, DT_NOPREFIX, DT_SINGLELINE,
            DT_VCENTER, DT_WORDBREAK, HBRUSH, HDC, HFONT, TRANSPARENT,
        },
        UI::{
            Controls::{DRAWITEMSTRUCT, EM_SETSEL, ODS_FOCUS},
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{GetFocus, SetFocus},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetDlgItem,
                GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, IsDialogMessageW,
                RegisterClassW, SendMessageW, SetWindowLongPtrW, SetWindowPos, BS_OWNERDRAW,
                DC_HASDEFID, DM_GETDEFID, ES_AUTOHSCROLL, ES_PASSWORD, GWLP_USERDATA, HMENU,
                HWND_TOP, IDCANCEL, IDOK, MSG, SWP_NOACTIVATE, WINDOW_EX_STYLE, WINDOW_STYLE,
                WM_COMMAND, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DRAWITEM, WM_ERASEBKGND,
                WM_NCDESTROY, WM_SETFONT, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
                WS_EX_CONTROLPARENT, WS_TABSTOP, WS_VISIBLE,
            },
        },
    },
};

const CLASS: PCWSTR = w!("BrowserWebKitDialog");
/// The first field's number; the next one's is one more.
const FIELD: i32 = 100;
/// The most of a page's text that's shown.
const MAX_TEXT: usize = 2000;

// Colours, as Windows has them (blue, green, red).
const BACK: COLORREF = COLORREF(0x2a2624);
const TEXT: COLORREF = COLORREF(0xe6e6e6);
const BOX: COLORREF = COLORREF(0x1b1817);
const BUTTON: COLORREF = COLORREF(0x46403c);

/// What a page asks.
pub(super) struct Question {
    /// Who asks.
    pub(super) from: String,
    pub(super) text: String,
    /// Each field's contents to begin with, and whether it's a password.
    pub(super) fields: Vec<(String, bool)>,
    /// Whether it can be refused.
    pub(super) cancel: bool,
}

/// What the user said: the fields' contents, or nothing if they refused.
pub(super) type Answer = Option<Vec<String>>;
/// What to do with the answer.
pub(super) type Done = Box<dyn FnOnce(Answer)>;

/// A dialog on show. Dropping it takes it away, and the question counts as refused.
pub(super) struct Dialog {
    hwnd: HWND,
}

/// A dialog that may be over by the time it's used.
#[derive(Clone, Copy)]
pub(super) struct Handle(HWND);

impl Handle {
    /// Handle Tab, Enter and Escape in the dialog. Returns whether `message` was for it.
    pub(super) fn takes(self, message: &MSG) -> bool {
        unsafe { IsDialogMessageW(self.0, message).as_bool() }
    }
}

/// The dialog's side of its window.
struct Panel {
    fields: usize,
    font: HFONT,
    back: HBRUSH,
    field_back: HBRUSH,
    button_back: HBRUSH,
    text: Vec<u16>,
    /// Where the text goes.
    text_area: Cell<RECT>,
    done: RefCell<Option<Done>>,
}

impl Dialog {
    /// Ask `question` over the page in `parent`. `done` gets the answer once, and is where
    /// the dialog should be dropped.
    pub(super) fn show(
        parent: HWND,
        question: &Question,
        done: Done,
    ) -> windows::core::Result<Dialog> {
        unsafe {
            register();
            let text: String = question.text.chars().take(MAX_TEXT).collect();
            let text = format!("{}\n\n{text}", question.from);
            let scale = f64::from(GetDpiForWindow(parent).max(96)) / 96.0;
            let panel = Box::new(Panel {
                fields: question.fields.len(),
                font: font(scale),
                back: CreateSolidBrush(BACK),
                field_back: CreateSolidBrush(BOX),
                button_back: CreateSolidBrush(BUTTON),
                text: text.encode_utf16().collect(),
                text_area: Cell::default(),
                done: RefCell::new(Some(done)),
            });
            let hwnd = CreateWindowExW(
                WS_EX_CONTROLPARENT,
                CLASS,
                w!(""),
                WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                0,
                0,
                Some(parent),
                None,
                None,
                None,
            )?;
            let font = panel.font;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(panel) as isize);
            let add = |class: PCWSTR, text: &str, style: u32, id: i32| {
                let style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(style);
                let text = HSTRING::from(text);
                let menu = Some(HMENU(id as isize as *mut _));
                let none = WINDOW_EX_STYLE::default();
                let control = CreateWindowExW(
                    none,
                    class,
                    &text,
                    style,
                    0,
                    0,
                    0,
                    0,
                    Some(hwnd),
                    menu,
                    None,
                    None,
                );
                if let Ok(control) = control {
                    let font = WPARAM(font.0 as usize);
                    SendMessageW(control, WM_SETFONT, Some(font), None);
                }
            };
            for (id, (text, password)) in (FIELD..).zip(&question.fields) {
                let hide = if *password { ES_PASSWORD } else { 0 };
                add(w!("EDIT"), text, (ES_AUTOHSCROLL | hide) as u32, id);
            }
            add(w!("BUTTON"), "OK", BS_OWNERDRAW as u32, IDOK.0);
            if question.cancel {
                add(w!("BUTTON"), "Cancel", BS_OWNERDRAW as u32, IDCANCEL.0);
            }
            let dialog = Dialog { hwnd };
            dialog.fit();
            let shown = windows::Win32::UI::WindowsAndMessaging::SW_SHOWNA;
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(hwnd, shown);
            Ok(dialog)
        }
    }

    /// Give the keyboard to the first field, or to OK.
    pub(super) fn focus(&self) {
        unsafe {
            let field = GetDlgItem(Some(self.hwnd), FIELD);
            if let Ok(field) = &field {
                // All of it selected, so typing replaces it.
                SendMessageW(*field, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            }
            if let Ok(first) = field.or_else(|_| GetDlgItem(Some(self.hwnd), IDOK.0)) {
                let _ = SetFocus(Some(first));
            }
        }
    }

    pub(super) fn handle(&self) -> Handle {
        Handle(self.hwnd)
    }

    /// Place everything for the page's present size: in the middle, a little from the top.
    pub(super) fn fit(&self) {
        unsafe {
            let Some(panel) = panel(self.hwnd) else {
                return;
            };
            let parent = windows::Win32::UI::WindowsAndMessaging::GetParent(self.hwnd);
            let (Ok(parent), mut pane) = (parent, RECT::default()) else {
                return;
            };
            let _ = GetClientRect(parent, &mut pane);
            let dpi = f64::from(GetDpiForWindow(self.hwnd).max(96));
            let px = |size: i32| (f64::from(size) * dpi / 96.0).round() as i32;
            let (gap, line) = (px(16), px(30));
            let width = px(420).min(pane.right - px(8)).max(px(120));
            let inner = width - 2 * gap;

            // How tall the text is, leaving room for what's under it.
            let mut area = RECT {
                right: inner,
                ..Default::default()
            };
            let dc = GetDC(Some(self.hwnd));
            let before = SelectObject(dc, panel.font.into());
            DrawTextW(dc, &mut panel.text.clone(), &mut area, FLAGS | DT_CALCRECT);
            SelectObject(dc, before);
            ReleaseDC(Some(self.hwnd), dc);
            let below = (panel.fields as i32 + 1) * (line + gap / 2) + gap;
            let text = area.bottom.min((pane.bottom - below - 2 * gap).max(line));
            panel.text_area.set(RECT {
                left: gap,
                top: gap,
                right: gap + inner,
                bottom: gap + text,
            });
            let height = gap + text + gap / 2 + below;
            let (x, y) = (
                ((pane.right - width) / 2).max(0),
                (pane.bottom - height) / 4,
            );
            let top = Some(HWND_TOP);
            let _ = SetWindowPos(self.hwnd, top, x, y.max(0), width, height, SWP_NOACTIVATE);

            let place = |id: i32, x: i32, y: i32, width: i32| {
                if let Ok(control) = GetDlgItem(Some(self.hwnd), id) {
                    let _ = SetWindowPos(control, None, x, y, width, line, SWP_NOACTIVATE);
                }
            };
            let mut y = gap + text + gap;
            for field in 0..panel.fields as i32 {
                place(FIELD + field, gap, y, inner);
                y += line + gap / 2;
            }
            let button = px(88);
            let both = GetDlgItem(Some(self.hwnd), IDCANCEL.0).is_ok();
            let right = width - gap - button;
            place(IDCANCEL.0, right, y, button);
            let ok = if both {
                right - button - gap / 2
            } else {
                right
            };
            place(IDOK.0, ok, y, button);
            let _ = InvalidateRect(Some(self.hwnd), None, true);
        }
    }
}

impl Drop for Dialog {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// How the text is drawn.
const FLAGS: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT =
    windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(
        DT_WORDBREAK.0 | DT_NOPREFIX.0 | DT_EDITCONTROL.0,
    );

unsafe fn font(scale: f64) -> HFONT {
    let mut name = [0u16; 32];
    for (to, from) in name.iter_mut().zip("Segoe UI".encode_utf16()) {
        *to = from;
    }
    CreateFontW(
        -(14.0 * scale).round() as i32,
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        Default::default(),
        Default::default(),
        Default::default(),
        CLEARTYPE_QUALITY,
        0,
        PCWSTR(name.as_ptr()),
    )
}

fn register() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            lpszClassName: CLASS,
            ..Default::default()
        });
    });
}

unsafe fn panel<'a>(hwnd: HWND) -> Option<&'a Panel> {
    (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Panel).as_ref()
}

unsafe fn text_of(hwnd: HWND, id: i32) -> String {
    let Ok(field) = GetDlgItem(Some(hwnd), id) else {
        return String::new();
    };
    let mut text = vec![0u16; GetWindowTextLengthW(field) as usize + 1];
    let length = GetWindowTextW(field, &mut text) as usize;
    String::from_utf16_lossy(&text[..length])
}

extern "system" fn window_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let Some(panel) = panel(hwnd) else {
            return DefWindowProcW(hwnd, message, w, l);
        };
        match message {
            WM_ERASEBKGND => {
                let dc = HDC(w.0 as *mut _);
                let mut all = RECT::default();
                let _ = GetClientRect(hwnd, &mut all);
                FillRect(dc, &all, panel.back);
                let before = SelectObject(dc, panel.font.into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, TEXT);
                DrawTextW(
                    dc,
                    &mut panel.text.clone(),
                    &mut panel.text_area.get(),
                    FLAGS,
                );
                SelectObject(dc, before);
                LRESULT(1)
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
                let dc = HDC(w.0 as *mut _);
                SetTextColor(dc, TEXT);
                SetBkColor(dc, BOX);
                LRESULT(panel.field_back.0 as isize)
            }
            WM_DRAWITEM => {
                let item = &*(l.0 as *const DRAWITEMSTRUCT);
                let mut area = item.rcItem;
                FillRect(item.hDC, &area, panel.button_back);
                SetBkMode(item.hDC, TRANSPARENT);
                SetTextColor(item.hDC, TEXT);
                let before = SelectObject(item.hDC, panel.font.into());
                let mut label: Vec<u16> = text_of(hwnd, item.CtlID as i32).encode_utf16().collect();
                let centred = DT_CENTER | DT_VCENTER | DT_SINGLELINE;
                DrawTextW(item.hDC, &mut label, &mut area, centred);
                SelectObject(item.hDC, before);
                if item.itemState.0 & ODS_FOCUS.0 != 0 {
                    let _ = DrawFocusRect(item.hDC, &item.rcItem);
                }
                LRESULT(1)
            }
            WM_COMMAND => {
                let id = (w.0 & 0xffff) as i32;
                if id != IDOK.0 && id != IDCANCEL.0 {
                    return LRESULT(0);
                }
                let answer = (id == IDOK.0).then(|| {
                    let fields = FIELD..FIELD + panel.fields as i32;
                    fields.map(|field| text_of(hwnd, field)).collect()
                });
                let done = panel.done.borrow_mut().take();
                // This ends the window, and with it the panel.
                if let Some(done) = done {
                    done(answer);
                }
                LRESULT(0)
            }
            DM_GETDEFID => {
                // What Enter presses: Cancel if that's in focus, otherwise OK.
                let cancel = GetDlgItem(Some(hwnd), IDCANCEL.0);
                let on_it = cancel.is_ok_and(|cancel| cancel == GetFocus());
                let id = if on_it { IDCANCEL.0 } else { IDOK.0 };
                LRESULT((DC_HASDEFID << 16 | id as u32) as isize)
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let panel = Box::from_raw(panel as *const Panel as *mut Panel);
                let _ = DeleteObject(panel.font.into());
                for brush in [panel.back, panel.field_back, panel.button_back] {
                    let _ = DeleteObject(brush.into());
                }
                let done = panel.done.borrow_mut().take();
                if let Some(done) = done {
                    done(None);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, w, l),
        }
    }
}
