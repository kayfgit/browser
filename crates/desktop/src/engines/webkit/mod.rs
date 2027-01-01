//! The WebKit provider: Safari's engine, for checking how a page behaves there.
//!
//! Apple makes no Safari for Windows, but WebKit itself still builds there, with a C API
//! for putting pages into a program's own windows. `:engine install webkit` downloads such
//! a build ([`release`]) into the browser's own data folder ([`super::packages`]).
//!
//! One helper process (`browser --webkit-host`, see [`host`]) loads it for all WebKit
//! pages, and the browser places each page's window in its pane like any engine helper's
//! ([`crate::engines::remote`]). The shell's scripts run in a world of their own in the
//! page processes, through a small library of ours that WebKit loads there (`bundle.rs`).
mod api;
// `build.rs` compiles this one; as a module it's only checked and formatted with the rest.
#[cfg(test)]
#[allow(dead_code)]
mod bundle;
mod dialog;
mod files;
mod host;
pub(crate) mod release;

use std::{path::PathBuf, rc::Rc};

use anyhow::Context;
use browser_engine::{EngineView, Source, ViewIdentity};
use tao::window::Window;

use super::{packages, remote, WebView2Options};
pub(crate) use host::run_if_helper;

/// The argument that starts this executable as the WebKit helper.
const HOST_FLAG: &str = "--webkit-host";

static SPEC: remote::EngineSpec = remote::EngineSpec {
    id: "webkit",
    stopped: "the WebKit engine process stopped",
    first_notice: Some("WebKit has no sandbox: open only sites you trust in it"),
    // Diagnostics: BROWSER_WEBKIT_LOG names a file for everything the helper says.
    log_env: Some("BROWSER_WEBKIT_LOG"),
};

/// What to do when it isn't there.
const NOT_INSTALLED: &str = "WebKit isn't installed: :engine install webkit downloads it";

/// The engine's library: in the folder `BROWSER_WEBKIT_ENGINE` names (for tests; our own
/// library is written there), or the one `:engine install webkit` downloaded.
fn engine() -> Option<PathBuf> {
    match std::env::var_os("BROWSER_WEBKIT_ENGINE") {
        Some(dir) => Some(PathBuf::from(dir).join(packages::WEBKIT.exe)),
        None => packages::installed_exe(&packages::WEBKIT),
    }
}

fn spawn() -> anyhow::Result<remote::Process> {
    use std::os::windows::io::{IntoRawHandle, OwnedHandle};
    anyhow::ensure!(engine().is_some(), NOT_INSTALLED);
    let exe = std::env::current_exe().context("the browser's own path")?;
    let mut child = std::process::Command::new(exe)
        .arg(HOST_FLAG)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("starting the WebKit helper")?;
    let stdin = OwnedHandle::from(child.stdin.take().context("the helper's stdin")?);
    let stdout = OwnedHandle::from(child.stdout.take().context("the helper's stdout")?);
    Ok(remote::Process {
        process: windows::Win32::Foundation::HANDLE(child.into_raw_handle()),
        stdin: stdin.into(),
        stdout: stdout.into(),
    })
}

/// The shell scripts every top-level document gets. The library in the page's process
/// provides `window.__post`.
fn init_script(opts: &WebView2Options<'_>) -> String {
    let (m, c, v, sb) = (opts.mute, opts.no_css, opts.no_video, opts.no_scrollbar);
    format!(
        "{}\n{}\n{}\nwindow.__featureDefaults={{mute:{m},css:{c},video:{v},scrollbar:{sb}}};\n{}\n{}",
        crate::BRIDGE_JS,
        crate::FIND_JS,
        crate::CARET_JS,
        crate::FEATURES_JS,
        opts.extra_init,
    )
}

pub(super) fn build(
    parent: &Rc<Window>,
    opts: WebView2Options<'_>,
    identity: ViewIdentity,
) -> anyhow::Result<(Box<dyn EngineView>, crate::tabs::PageState)> {
    let url = match &opts.source {
        Source::Url(url) => url.clone(),
        // Internal pages are the shell's own; WebKit is for the web.
        Source::Html(_) => "about:blank".into(),
    };
    // One helper, and one WebKit, serves every WebKit page; the first page starts it.
    let helper = match remote::running(SPEC.id) {
        Some(helper) => helper,
        None => remote::start(&SPEC, spawn()?, opts.proxy.clone()),
    };
    let init = init_script(&opts);
    remote::open(
        &helper,
        parent,
        opts.proxy.clone(),
        identity,
        opts.bounds,
        url,
        init,
    )
}

/// The process IDs of the WebKit helper and its processes, for `:resources`.
pub(crate) fn helper_pids() -> Vec<u32> {
    remote::helper_pids(SPEC.id)
}
