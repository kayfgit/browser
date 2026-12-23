//! Holds back WebView2's own right-click menu where the shell draws its own.
//!
//! The menu's page side (`scripts/bridge.js`) runs in a private world and must leave the
//! event as it is, so the page's own handlers see it untouched. WebView2 asks here only
//! once the page let the menu happen.
use webview2_com::{
    take_pwstr, ContextMenuRequestedEventHandler, Microsoft::Web::WebView2::Win32::ICoreWebView2_11,
};
use windows_core061::{Interface, PWSTR};
use wry::{WebView, WebViewExtWindows};

pub(super) fn install(webview: &WebView) -> windows_core061::Result<()> {
    let core = unsafe { webview.controller().CoreWebView2() }?.cast::<ICoreWebView2_11>()?;
    let handler = ContextMenuRequestedEventHandler::create(Box::new(|_, args| {
        let Some(args) = args else { return Ok(()) };
        // Frames keep the native menu: the shell's scripts don't run in them. (The
        // target's own `IsRequestedForMainFrame` answered no for the main frame too.)
        let main_frame = unsafe {
            let target = args.ContextMenuTarget()?;
            let (mut page, mut frame) = (PWSTR::null(), PWSTR::null());
            target.PageUri(&mut page)?;
            target.FrameUri(&mut frame)?;
            take_pwstr(page) == take_pwstr(frame)
        };
        if main_frame && crate::config::live().setting("page.context_menu") {
            unsafe { args.SetHandled(true) }?;
        }
        Ok(())
    }));
    let mut registration = 0i64;
    unsafe { core.add_ContextMenuRequested(&handler, &mut registration) }
}
