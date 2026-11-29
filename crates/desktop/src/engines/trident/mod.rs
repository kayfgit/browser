//! The Trident provider: Internet Explorer 11's engine (MSHTML), for testing old
//! intranet, government and bank sites. Built into Windows, so nothing to download.
//!
//! Each view is a separate, sandboxed helper process (see `host` and `sandbox`) whose
//! window the browser places in the pane. MSHTML is old and heavily targeted, so it
//! never runs inside the browser itself: an exploit stays in an AppContainer with no
//! access to the user's files or the browser's profile, and a crash takes down only
//! its own pane. The browser drives it like any engine helper ([`crate::engines::remote`]).
mod host;
mod sandbox;

use std::rc::Rc;

use browser_engine::{EngineView, Source, ViewIdentity};
use tao::window::Window;

use super::{remote, WebView2Options};
pub(crate) use host::run_if_helper;

/// The argument that starts this executable as a Trident helper.
const HOST_FLAG: &str = "--trident-host";

static SPEC: remote::EngineSpec = remote::EngineSpec {
    id: "trident",
    stopped: "the Trident (Internet Explorer) helper stopped",
    first_notice: Some(
        "Trident is IE11: for testing old sites only. No ad blocking, outdated security",
    ),
    // Diagnostics: BROWSER_TRIDENT_LOG names a file for everything helpers say.
    log_env: Some("BROWSER_TRIDENT_LOG"),
};

/// The scripts every top-level document gets: the IE11 prelude (which also connects
/// `window.__post` to the shell), then the same shell bridge the other engines run.
fn init_script(opts: &WebView2Options<'_>) -> String {
    let (m, c, v, sb) = (opts.mute, opts.no_css, opts.no_video, opts.no_scrollbar);
    let mut init = format!(
        "{}\n{}\n{}\n{}\nwindow.__featureDefaults={{mute:{m},css:{c},video:{v},scrollbar:{sb}}};\n{}",
        include_str!("prelude.js"),
        crate::BRIDGE_JS,
        crate::FIND_JS,
        crate::CARET_JS,
        crate::FEATURES_JS,
    );
    if !opts.extra_init.is_empty() {
        init.push('\n');
        init.push_str(opts.extra_init);
    }
    // Diagnostics: BROWSER_TRIDENT_PROBE adds a script to every page (it can report
    // with `__post('dbg:…')`, which BROWSER_TRIDENT_LOG records).
    if let Ok(probe) = std::env::var("BROWSER_TRIDENT_PROBE") {
        init.push('\n');
        init.push_str(&probe);
    }
    init
}

pub(super) fn build(
    parent: &Rc<Window>,
    opts: WebView2Options<'_>,
    identity: ViewIdentity,
) -> anyhow::Result<(Box<dyn EngineView>, crate::tabs::PageState)> {
    let url = match &opts.source {
        Source::Url(url) => url.clone(),
        // Internal pages are the shell's own; Trident is for the web.
        Source::Html(_) => "about:blank".into(),
    };
    // One sandboxed helper per page.
    let started = sandbox::spawn()?;
    let helper = remote::start(
        &SPEC,
        remote::Process {
            process: started.process,
            stdin: started.stdin,
            stdout: started.stdout,
        },
        opts.proxy.clone(),
    );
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

/// The process IDs of the running helpers, so `:resources` can tell them apart from
/// the browser itself (they're copies of the same executable).
pub(crate) fn helper_pids() -> Vec<u32> {
    remote::helper_pids(SPEC.id)
}
