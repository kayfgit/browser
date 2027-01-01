//! Engines that run as separate programs ("helpers"), driven over a small JSON-lines
//! protocol on their stdin/stdout ([`protocol`], described for helper authors in
//! `docs/engine-protocol.md`). A page's picture reaches its pane as a [`protocol::Surface`]:
//! today a native window the browser makes a child of its own.
//!
//! Trident (one sandboxed helper per page) and Servo (one helper for all its pages) use
//! it; future engines (WebKit, Gecko) are meant to join them (`docs/servo-out-of-process.md`).
mod client;
mod memory;
pub(crate) mod protocol;

pub(crate) use client::{
    helper_pids, on_event, open, running, set_adblock, start, EngineSpec, Event, Process,
};
