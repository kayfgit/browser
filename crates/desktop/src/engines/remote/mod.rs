//! Engines that run as separate programs ("helpers"), driven over a small JSON-lines
//! protocol on their stdin/stdout ([`protocol`], described for helper authors in
//! `docs/engine-protocol.md`). A page's picture reaches its pane as a [`protocol::Surface`]:
//! today a native window the browser makes a child of its own.
//!
//! Trident uses this now; Servo and future engines (WebKit, Gecko) are meant to join it
//! (`docs/servo-out-of-process.md`).
mod client;
pub(crate) mod protocol;

pub(crate) use client::{helper_pids, on_event, open, start, EngineSpec, Event, Process};
