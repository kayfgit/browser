//! The Gecko provider: Firefox's engine, for checking how a page behaves there.
//!
//! Mozilla has no desktop embedding API, so this drives the Firefox installed on the PC.
//! One helper process (`browser --gecko-host`, see [`host`]) starts it with a profile of
//! its own and gives each page a Firefox window without toolbars, which the browser
//! places in the pane like any engine helper's ([`crate::engines::remote`]).
mod bidi;
mod host;
mod window;

use std::{path::PathBuf, rc::Rc};

use anyhow::Context;
use browser_engine::{EngineView, Source, ViewIdentity};
use tao::window::Window;
use windows::{
    core::{w, HSTRING, PCWSTR},
    Win32::System::Registry::{
        RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
    },
};

use super::{remote, WebView2Options};
pub(crate) use host::run_if_helper;

/// The argument that starts this executable as the Gecko helper.
const HOST_FLAG: &str = "--gecko-host";

static SPEC: remote::EngineSpec = remote::EngineSpec {
    id: "gecko",
    stopped: "Firefox or its helper stopped",
    first_notice: Some("Gecko is for checking pages in Firefox's engine: no ad blocking"),
    // Diagnostics: BROWSER_GECKO_LOG names a file for everything the helper says.
    log_env: Some("BROWSER_GECKO_LOG"),
};

/// What to do when there's no Firefox.
pub(crate) const NOT_INSTALLED: &str =
    "Firefox isn't installed: get it from https://www.mozilla.org/firefox, then :engine gecko";

/// The Firefox to run: `BROWSER_GECKO_FIREFOX` (a path), or the installed one.
pub(crate) fn firefox() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("BROWSER_GECKO_FIREFOX") {
        return Some(path.into());
    }
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .filter_map(app_path)
        .find(|exe| exe.is_file())
}

/// Where Firefox's installer registered `firefox.exe`.
fn app_path(root: HKEY) -> Option<PathBuf> {
    let key = w!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\firefox.exe");
    let mut text = [0u16; 1024];
    let mut bytes = std::mem::size_of_val(&text) as u32;
    let found = unsafe {
        RegGetValueW(
            root,
            key,
            PCWSTR::null(),
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    found.ok().ok()?;
    let len = text.iter().position(|c| *c == 0)?;
    let path = HSTRING::from_wide(&text[..len]).to_string_lossy();
    Some(path.trim_matches('"').into())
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
