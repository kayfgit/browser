//! The Gecko provider: Firefox's engine, for checking how a page behaves there.
//!
//! Mozilla has no embedding API for desktops, but Firefox's engine can run another program
//! than Firefox: `firefox.exe -app`. Ours ([`app`]) is a few scripts that show pages in
//! bare windows, without any of Firefox's interface. `:engine install gecko` downloads the
//! official Firefox into the browser's own data folder for it ([`super::packages`]); one
//! the user has installed is never touched.
//!
//! One helper process (`browser --gecko-host`, see [`host`]) runs it for all Gecko pages,
//! and the browser places each page's window in its pane like any engine helper's
//! ([`crate::engines::remote`]).
mod app;
mod host;
mod job;
pub(crate) mod release;

use std::{path::PathBuf, rc::Rc};

use anyhow::Context;
use browser_engine::{EngineView, Source, ViewIdentity};
use tao::window::Window;

use super::{packages, remote, WebView2Options};
pub(crate) use host::run_if_helper;

/// The argument that starts this executable as the Gecko helper.
const HOST_FLAG: &str = "--gecko-host";

static SPEC: remote::EngineSpec = remote::EngineSpec {
    id: "gecko",
    stopped: "the Gecko engine process stopped",
    first_notice: Some("Gecko is for checking pages in Firefox's engine: no ad blocking"),
    // Diagnostics: BROWSER_GECKO_LOG names a file for everything the helper says.
    log_env: Some("BROWSER_GECKO_LOG"),
};

/// What to do when it isn't there.
const NOT_INSTALLED: &str = "Gecko isn't installed: :engine install gecko downloads it";

/// The Firefox to run: `BROWSER_GECKO_FIREFOX` (a path, for tests; the app is written into
/// its folder), or the one `:engine install gecko` downloaded.
fn firefox() -> Option<PathBuf> {
    match std::env::var_os("BROWSER_GECKO_FIREFOX") {
        Some(path) => Some(path.into()),
        None => packages::installed_exe(&packages::GECKO),
    }
}

fn spawn() -> anyhow::Result<remote::Process> {
    use std::os::windows::io::{IntoRawHandle, OwnedHandle};
    anyhow::ensure!(firefox().is_some(), NOT_INSTALLED);
    let exe = std::env::current_exe().context("the browser's own path")?;
    let mut child = std::process::Command::new(exe)
        .arg(HOST_FLAG)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("starting the Gecko helper")?;
    let stdin = OwnedHandle::from(child.stdin.take().context("the helper's stdin")?);
    let stdout = OwnedHandle::from(child.stdout.take().context("the helper's stdout")?);
    Ok(remote::Process {
        process: windows::Win32::Foundation::HANDLE(child.into_raw_handle()),
        stdin: stdin.into(),
        stdout: stdout.into(),
    })
}

/// The shell scripts every top-level document gets. The helper provides `window.__post`.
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
        // Internal pages are the shell's own; Gecko is for the web.
        Source::Html(_) => "about:blank".into(),
    };
    // One helper, and one Firefox, serves every Gecko page; the first page starts it.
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

/// The process IDs of the Gecko helper and its Firefox, for `:resources`.
pub(crate) fn helper_pids() -> Vec<u32> {
    remote::helper_pids(SPEC.id)
}
