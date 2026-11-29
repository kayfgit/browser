# Plan: Servo in its own process, WebView2-only by default

**TL;DR**
- Today Servo is compiled into `browser.exe`: about 110 MB of its 138 MB. Everyone downloads it, even people who never use it.
- The plan moves Servo into a separate helper program, the way Trident already runs. The normal download becomes WebView2 only (about 29 MB). Servo becomes an add-on you install from inside the browser.
- The work is a throwaway experiment first, to prove it can work, then four pull requests, each usable on its own.
- The same helper plumbing is what future WebKit and Gecko engines need.

Decided with the user (2026-11-29): Servo moves into its own process (not a swap of two
browser builds), and engines are picked inside the browser (first launch and `:engine`),
not with checkboxes in the installer, which stays small and silent.

## Status

- Step 0, the experiment: passed on 2026-11-29 (GL in a cross-process child window,
  resizing, hints, typing, Esc, link hints, clicks, shell keys).
- PR A, the shared remote-engine client: merged (kayfgit/browser#98).
- PR B, Servo in its own process: done. The section *Servo in its own process* in
  [engine-integration.md](engine-integration.md) has what changed and what was checked.
- PR C, packaging and `:engine install/remove`: done. The installer is WebView2-only,
  `servo-package.yml` attaches the Servo package to each release,
  `engines/packages.rs` installs it and keeps it matched to the browser's version, and
  Trident is the `engines.trident` setting (off by default).
- PR D, the first-launch picker: done (`engines/picker.rs`, `:engine pick`).

## Today

- `browser.exe` is built with `--features servo-engine` for releases (`dist` metadata in
  `crates/desktop/Cargo.toml`). Servo views are tao child windows of the shell window, in
  the same event loop. `engines::servo::intercept` routes their keyboard input with
  `key_ownership`: a key goes to the shell or the page depending on the mode.
- Servo's page content already runs in content processes (`browser --content-process`),
  watched by `servo/watchdog.rs`. The runtime itself (constellation, compositor, GL) runs
  in the browser.
- Trident is the existing model for an engine in another process
  (`engines/trident/`). There's one sandboxed helper per view, JSON lines over
  stdin/stdout (`protocol.rs`), and a helper `WS_POPUP` window the browser `SetParent`s
  into the pane and positions itself. Its keys reach the shell through the page bridge
  (`shell-key:` → `ReplayToShell`), the same path WebView2 uses.

## Target

- `browser.exe`: built **without** Servo, about 29 MB. It knows a `servo` provider that's a
  remote engine.
- `browser-servo.exe`: the same crate built with `servo-engine`, run only as
  `--servo-host` (and as Servo's own `--content-process` children). It's shipped as a
  separate release asset and installed into `%LOCALAPPDATA%\browser\engines\servo\`.
- **One host process for all Servo views.** Servo has process-global initialization, and
  pages are already isolated in content processes. So the protocol carries a view id,
  unlike Trident's one-process-per-view.
- Each Servo view is a host-owned popup window, reparented into its pane by the browser,
  like Trident.
- Keyboard input goes through the page bridge, like WebView2 and Trident. Servo's
  in-process `key_ownership` routing goes away.

## Steps

0. **Experiment (local branch, not merged).** Add `--servo-host` to the Servo dev build:
   Servo renders one page into a popup window that the lean browser reparents into a pane.
   Check the GL surface after cross-process reparenting, DPI, mouse, focus, typing into a
   field, and hint mode plus a shell key (`:`) through the bridge. If GL or focus can't be
   made to work, stop and report before any refactor.
1. **PR A: a shared remote-engine client.** Move Trident's browser-side client (the
   process, reader thread, window placement, focus, quit-on-drop) into `engines/remote/`.
   Add a view id to the protocol so one helper can serve many views. Trident keeps one
   view per helper. No behaviour change, and Trident's tests keep passing.
2. **PR B: Servo runs in its own process.**
   - The `--servo-host` entry owns the runtime, watchdog, content processes, network
     blocker (it loads the block lists itself), context menu and cursor.
   - The protocol grows: zoom/DPI, mode, mute, adblock on/off, suspend/wake, crashed.
   - The browser side becomes a remote client that starts `browser-servo.exe` (in dev
     builds, from beside the exe).
   - The in-process Servo code leaves `browser.exe`.
   - The smoke harness (`servo/smoke.rs`, `run-servo.ps1 -Action Smoke`, scenarios
     Default/Split/Crash) is ported to drive the host.
3. **PR C: packaging and `:engine`.**
   - The MSI ships the lean `browser.exe` only.
   - CI also builds `browser-servo-x86_64-pc-windows-msvc.zip` plus `.sha256` for each
     release.
   - `:engine` lists the engines and their state. `:engine install servo` downloads the
     zip matching the browser's version, checks the hash and unpacks it.
     `:engine remove servo` deletes it.
   - The updater updates installed engines together with the browser (install on quit).
   - Trident is built in (it uses Windows' own MSHTML, so there's nothing to download), but
     stays switched off until `:engine install trident`.
   - Maybe: the lean exe goes back to the static C runtime, so the MSI drops the three
     runtime DLLs (only the Servo zip needs them).
4. **PR D: first-launch engine picker.** A page with an unchecked box per extra engine
   (Servo with its size, Trident, and later WebKit and Gecko), shown once. `:engine` can
   open it again.

## Risks

- **Keyboard.** The bridge path can't see keys while focus is somewhere its script
  doesn't run (a cross-origin frame Servo doesn't inject into, or before the document
  exists). WebView2 has the same limits today, and they're handled by `shellkeys`
  accelerators. Servo has no accelerator hook, so the host may have to filter keys natively
  in its window procedure and forward shell keys over the pipe.
- **GL after reparenting** across processes, and DPI changes while the window is a child.
  The experiment checks this first.
- **Focus.** A cross-process child window attaches the two input queues; Trident's
  gotchas (`trident-engine` notes) apply.
- **Build time and RAM** (8 GB). Servo builds stay in `target/servo-lab` and
  `target/servo-release`. Never run two Servo builds at once.
