//! The Servo provider, browser side: Servo runs in a helper process of its own
//! (`browser --servo-host`, see `engines::servo::host`), one for all Servo pages, and
//! the browser drives it like any engine helper ([`crate::engines::remote`]).
//!
//! The helper is a build of the browser with the `servo-engine` feature. Found, in
//! order: `BROWSER_SERVO_HOST` (a path), the package `:engine install servo` unpacked
//! (`engines::packages`), `browser-servo.exe` next to the browser, or the browser
//! itself when it was built with Servo.
use std::{path::PathBuf, rc::Rc};

use anyhow::Context;
use browser_engine::{EngineView, Source, ViewIdentity};
use tao::window::Window;

use super::{remote, WebView2Options};

static SPEC: remote::EngineSpec = remote::EngineSpec {
    id: "servo",
    stopped: "the Servo helper stopped",
    first_notice: None,
    // Diagnostics: BROWSER_SERVO_LOG names a file for everything the helper says.
    log_env: Some("BROWSER_SERVO_LOG"),
};

/// The argument that starts a Servo build as the helper (`engines::servo::host`).
const HOST_FLAG: &str = "--servo-host";

/// The Servo helper's executable, if there is one.
fn helper_exe() -> anyhow::Result<PathBuf> {
    if let Some(path) = std::env::var_os("BROWSER_SERVO_HOST") {
        return Ok(path.into());
    }
    if let Some(installed) = super::packages::installed_exe(&super::packages::SERVO) {
        return Ok(installed);
    }
    let own = std::env::current_exe().context("the browser's own path")?;
    let beside = own.with_file_name("browser-servo.exe");
    if beside.is_file() {
        return Ok(beside);
    }
    if cfg!(feature = "servo-engine") {
        return Ok(own);
    }
    anyhow::bail!("Servo isn't installed: :engine install servo downloads it")
}

fn spawn() -> anyhow::Result<remote::Process> {
    use std::os::windows::io::{IntoRawHandle, OwnedHandle};
    let exe = helper_exe()?;
    let mut child = std::process::Command::new(&exe)
        .arg(HOST_FLAG)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .with_context(|| format!("starting the Servo helper ({})", exe.display()))?;
    let stdin = OwnedHandle::from(child.stdin.take().context("the helper's stdin")?);
    let stdout = OwnedHandle::from(child.stdout.take().context("the helper's stdout")?);
    Ok(remote::Process {
        process: windows::Win32::Foundation::HANDLE(child.into_raw_handle()),
        stdin: stdin.into(),
        stdout: stdout.into(),
    })
}

/// The scripts every top-level document gets: Servo's own bridge transport (Servo has
/// no script-to-host callback, so the browser's bridge polls a queue), then the same
/// shell scripts the other engines run.
fn init_script(opts: &WebView2Options<'_>) -> String {
    let (m, c, v, sb, ab) = (
        opts.mute,
        opts.no_css,
        opts.no_video,
        opts.no_scrollbar,
        opts.adblock,
    );
    format!(
        "if(window === window.top) {{\n{}\nwindow.__mode='normal';\n{}\n{}\n{}\nwindow.__adblockDefault={ab};\n{}\n{}\n{}\nwindow.__featureDefaults={{mute:{m},css:{c},video:{v},scrollbar:{sb}}};\n{}\n{}\n}}",
        include_str!("servo/bridge.js"),
        crate::BRIDGE_JS,
        crate::FIND_JS,
        crate::CARET_JS,
        crate::ADBLOCK_JS,
        crate::scripts::pop_guard(None, ab),
        crate::NAVGUARD_JS,
        crate::FEATURES_JS,
        opts.extra_init
    )
}

/// The address a page opens at: an internal page becomes a `data:` URL.
fn address(source: &Source) -> String {
    match source {
        Source::Url(url) => url.clone(),
        Source::Html(html) => format!(
            "data:text/html;charset=utf-8,{}",
            url::form_urlencoded::byte_serialize(html.as_bytes())
                .collect::<String>()
                .replace('+', "%20")
        ),
    }
}

pub(super) fn build(
    parent: &Rc<Window>,
    opts: WebView2Options<'_>,
    identity: ViewIdentity,
) -> anyhow::Result<(Box<dyn EngineView>, crate::tabs::PageState)> {
    // One helper serves every Servo page; the first page starts it.
    let helper = match remote::running(SPEC.id) {
        Some(helper) => helper,
        None => {
            let helper = remote::start(&SPEC, spawn()?, opts.proxy.clone());
            if !opts.adblock_on.load(std::sync::atomic::Ordering::Relaxed) {
                remote::set_adblock(false);
            }
            helper
        }
    };
    let init = init_script(&opts);
    remote::open(
        &helper,
        parent,
        opts.proxy.clone(),
        identity,
        opts.bounds,
        address(&opts.source),
        init,
    )
}

/// The process IDs of the Servo helper and its content processes, for `:resources`.
pub(crate) fn helper_pids() -> Vec<u32> {
    remote::helper_pids(SPEC.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_pages_become_data_urls() {
        assert_eq!(
            address(&Source::Html("<p>a b+c</p>".into())),
            "data:text/html;charset=utf-8,%3Cp%3Ea%20b%2Bc%3C%2Fp%3E"
        );
        assert_eq!(
            address(&Source::Url("https://example.com/".into())),
            "https://example.com/"
        );
    }
}
