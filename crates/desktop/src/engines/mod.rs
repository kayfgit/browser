//! Adapter entry points. The shell only stores browser_engine trait objects.
mod events;
#[cfg(windows)]
pub(crate) mod gecko;
#[cfg(all(test, windows))]
mod gecko_smoke;
#[cfg(windows)]
pub(crate) mod packages;
#[cfg(windows)]
pub(crate) mod picker;
#[cfg(windows)]
pub(crate) mod remote;
#[cfg(all(windows, feature = "servo-engine"))]
pub(crate) mod servo;
#[cfg(windows)]
pub(crate) mod servo_client;
#[cfg(all(test, windows))]
mod servo_smoke;
mod shell;
#[cfg(all(test, windows))]
mod smoke;
#[cfg(windows)]
pub(crate) mod trident;
#[cfg(windows)]
pub(crate) mod webkit;
#[cfg(all(test, windows))]
mod webkit_smoke;
pub(crate) use shell::unavailable_content;
mod webview2;

#[cfg(test)]
mod tests;

// The Servo helper's message queue is plain Rust; build its tests without the Servo
// feature too, so every CI run covers them.
#[cfg(all(test, not(all(windows, feature = "servo-engine"))))]
#[allow(dead_code)]
#[path = "servo/bridge_protocol.rs"]
mod servo_bridge_protocol;

pub(crate) use events::PageEventProxy;
pub(crate) use webview2::downloads::{answer as answer_download, cancel as cancel_download};
pub(crate) use webview2::permissions::answer as answer_permission;
pub(crate) use webview2::popups::take as take_popups;
pub(crate) use webview2::{keep_alive as keep_webview2_alive, BuildOptions as WebView2Options};

use browser_engine::{Capabilities, ProviderDescriptor, ViewRequirements};

pub(crate) const PROVIDERS: &[ProviderDescriptor] = &[
    ProviderDescriptor {
        id: "webview2",
        family: "blink",
        display_name: "Microsoft Edge WebView2",
        capabilities: Capabilities {
            private: true,
            disable_javascript: true,
            document_scripts: true,
            page_messages: true,
        },
    },
    // Servo runs in a helper process (see `servo_client`); a browser without the helper
    // installed says so when a Servo page is opened.
    #[cfg(windows)]
    ProviderDescriptor {
        id: "servo",
        family: "servo",
        display_name: "Servo 0.6",
        capabilities: Capabilities {
            private: false,
            disable_javascript: false,
            document_scripts: true,
            page_messages: true,
        },
    },
    #[cfg(windows)]
    ProviderDescriptor {
        id: "trident",
        family: "trident",
        display_name: "Trident (Internet Explorer 11)",
        capabilities: Capabilities {
            private: false,
            disable_javascript: false,
            document_scripts: true,
            page_messages: true,
        },
    },
    // Needs its package; without it, opening a Gecko page says how to get it.
    #[cfg(windows)]
    ProviderDescriptor {
        id: "gecko",
        family: "gecko",
        display_name: "Gecko (Firefox)",
        capabilities: Capabilities {
            private: false,
            disable_javascript: false,
            document_scripts: true,
            page_messages: true,
        },
    },
    // The same: without its package, a WebKit page says how to get it.
    #[cfg(windows)]
    ProviderDescriptor {
        id: "webkit",
        family: "webkit",
        display_name: "WebKit (Safari)",
        capabilities: Capabilities {
            private: false,
            disable_javascript: false,
            document_scripts: true,
            page_messages: true,
        },
    },
];

pub(crate) fn resolve(
    name: &str,
    preferred: &str,
) -> browser_engine::EngineResult<&'static ProviderDescriptor> {
    browser_engine::resolve_provider(PROVIDERS, name, preferred)
}

pub(crate) fn build(
    provider: &str,
    parent: &std::rc::Rc<tao::window::Window>,
    opts: WebView2Options<'_>,
) -> anyhow::Result<(Box<dyn browser_engine::EngineView>, crate::tabs::PageState)> {
    let provider = resolve(provider, "webview2").map_err(anyhow::Error::msg)?;
    let needs = ViewRequirements {
        storage: opts.storage,
        disable_javascript: opts.disable_js,
        shell_bridge: true,
    };
    browser_engine::build_checked(provider, needs, |identity| match provider.id {
        "webview2" => webview2::build(parent, opts, identity).map_err(|e| format!("{e:#}")),
        #[cfg(windows)]
        "servo" => servo_client::build(parent, opts, identity).map_err(|e| format!("{e:#}")),
        #[cfg(windows)]
        "trident" => trident::build(parent, opts, identity).map_err(|e| format!("{e:#}")),
        #[cfg(windows)]
        "gecko" => gecko::build(parent, opts, identity).map_err(|e| format!("{e:#}")),
        #[cfg(windows)]
        "webkit" => webkit::build(parent, opts, identity).map_err(|e| format!("{e:#}")),
        _ => Err(format!("no factory for {}", provider.id)),
    })
    .map_err(anyhow::Error::msg)
}
