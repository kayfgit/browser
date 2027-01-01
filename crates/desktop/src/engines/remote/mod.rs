//! Engines that run as separate programs ("helpers"), driven over a small JSON-lines
//! protocol on their stdin/stdout ([`protocol`], described for helper authors in
//! `docs/engine-protocol.md`). A page's picture reaches its pane as a [`protocol::Surface`]:
//! today a native window the browser makes a child of its own.
//!
//! Every engine but WebView2 uses it: Trident with one sandboxed helper per page; Servo,
//! Gecko and WebKit with one helper each for all their pages.
mod client;
pub(crate) mod job;
mod memory;
pub(crate) mod profile;
pub(crate) mod protocol;

pub(crate) use client::{
    helper_pids, on_event, open, running, set_adblock, start, EngineSpec, Event, Process,
};
