# Local patch to surfman 0.13.0

Source: published `surfman` crate version 0.13.0 (MIT OR Apache-2.0 OR MPL-2.0).
Only what's needed to build it is kept here (no examples, docs or Android sample);
the license files are unchanged.

The only source change is in `src/wgl/context.rs`, `extension_loader_thread`: the
temporary window surfman creates to load the WGL extension functions
(`SurfmanFalseWindow`) is created without `WS_VISIBLE`. Loading the extensions works
the same on a hidden window, and the visible one flashed a 640×480 window in the
screen's top-left corner every time Servo started OpenGL (here: every time the Servo
helper started). Upstream still creates it visible (checked on `main` and v0.14.0,
2026-11-29).

The browser's Servo helper uses this patch through the workspace's `[patch.crates-io]`.
Remove it when updating to an upstream release that creates the window hidden. No
shared Cargo registry files were modified.
