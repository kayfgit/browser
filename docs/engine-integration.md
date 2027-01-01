# Engine integration progress

The first two stages are implemented: the WebView2 boundary, followed by provider
selection, view identity, storage requirements, callback routing and persistence.
Default builds install WebView2; Windows builds with `servo-engine` also install
the experimental Servo provider. The research and remaining roadmap
are in [engine-switching-research.md](engine-switching-research.md).

Commands available now:

- `:engines` lists installed providers and their supported view options without starting
  a browser runtime.
- `:engine` shows the current and default providers.
- `:engine webview2` selects WebView2 for the active web pane; selecting its current
  provider is a no-op. It also recovers an unavailable-engine placeholder.
- `:engine blink` resolves the family alias to the installed concrete provider.
- `:engine default webview2` persists the provider for new web tabs. Existing tabs keep
  their provider when reopened or reloaded.
- `:engine servo` reopens the active HTTP(S) pane in Servo in the opt-in build.
  `:engine default servo` applies it to new web tabs.
- Uninstalled names (including `servo` in a default build) return an error without replacing a view.

The desktop owns `Box<dyn browser_engine::EngineView>` for web tabs and the temporary
profile-switch keepalive. All Wry/WebView2 objects stay under `engines/webview2/`.
Navigation, scripts, focus, bounds, visibility and zoom cross the contract; history,
extensions and data clearing are optional services. The contract has no
platform dependency, native-handle escape hatch or downcast.

Each view receives a process-unique, monotonically allocated ID for that incarnation.
IDs are not tab indices and are never reused. Page callbacks carry the originating ID;
a closed/replaced view cannot address its successor. Background URL/load events update
their own tab, while focus, modal-state, clipboard and fullscreen events require the
active view. Real pane clicks select the emitting visible pane instead of consulting a
possibly moved OS cursor. Navigation-intent stamps are also per-view. Hint and popup
new-tab requests retain the source provider and private setting.

Saved tabs, closed tabs and shell navigation entries record their concrete provider.
Older session files default to WebView2. An unavailable provider restores a native
placeholder that keeps the URL, page mode, provider and position in the split layout.
It remains restorable when the session is saved again. `:reload` retries its provider;
`:engine webview2` explicitly reopens it using the available provider. Private tabs
remain excluded from saved sessions and the closed-tab list.

View requirements explicitly distinguish persistent and private storage, disabling
page JavaScript and the document-script/message support needed by the shell bridge.
Unsupported requirements fail before factory dispatch. The WebView2 adapter additionally
verifies the actual runtime's storage mode on a hidden blank view before loading user
content: Wry 0.55 can otherwise fall back to a regular controller on older runtimes.
Private extension installation is also deferred until after verification. Existing
persistent WebView2 data stays in its legacy location; there is no cookie migration.

Profile operations select the active view's context. From a native page they select a
persistent view of the configured default provider, never an arbitrary private view or
another provider. Extension pickers retain their exact source view and cached items;
request tokens reject outdated list results. Closing/replacing the source prevents a
picker from changing another context. Browsing-data completion reports stay associated
with the original request and initiating AI chat, even if the page is subsequently closed.

Creation failure retains the outgoing view and shell history. Candidate surfaces stay
hidden until placement succeeds. A successful engine change reopens an HTTP(S) URL and
preserves pane position and compatible tab settings; it does not transfer live DOM,
forms, sockets, sign-ins or engine-native history. Before registering a second production
provider, add and verify unload/POST-navigation handling and runtime lifecycle behavior.
Currently the only live-to-live selection is WebView2-to-WebView2, which is a no-op.

Validation:

- `cargo test -p browser -p browser-engine --locked --offline`: 115 desktop tests
  and four contract tests passed; the opt-in native-runtime test is excluded by default.
- `cargo test -p browser --locked --offline runtime_storage_mode_is_verified_before_user_content -- --ignored --test-threads=1`:
  the native-runtime test passed separately. It creates hidden ordinary/private views
  in an isolated directory under `target/engine-tests`, verifies each mode, and rejects
  both mismatches. These temporary profiles are retained for diagnostics.
- `node --test crates/desktop/tests/bridge-hints.cjs`: all three regressions passed.
- `cargo build -p browser --locked --offline`: passed.
- The existing Windows manifest `maxversiontested` linker warning remains.

The user verified live browser behavior after both stages and reported that everything
works so far. Future adapter changes should repeat interactive checks: normal/no-JS/research/private pages, hints and copying,
split focus, background loads, history, zoom/resize, extensions, freeze/unfreeze,
profile switching and closing the last web tab. Test data clearing only with an
isolated WebView2 data directory: the shell's `:profile` stores workspace layouts and
does not isolate browser storage.

The pinned Servo experiment below is the first part of stage 3. The registry
currently contains compiled-in metadata; it
is not a downloadable-provider installer or stable plugin ABI. After proving a second
engine, extract provider runtime/storage lifecycles, add the executable transport and
negotiate protocol versions. Gecko remains a separate feasibility experiment.

## Stage 3: Servo qualification lab

The isolated Servo/WebView2 lab (`experiments/servo`, removed on 2026-10-05; see the
end of this document) now contains a
Servo 0.5.0 child surface beside WebView2 in one Tao window and event loop. It has
its own workspace/lockfile, fresh engine-specific profiles, a local interactive
fixture and a smoke mode with an external startup/shutdown deadline. Normal desktop
builds remain independent of Servo. The complete lab passes `cargo check`, and its
native build and smoke test passed on 2026-09-09 using the local v143 linker.

The smoke test loaded both engines, verified document-start injection and Servo
script evaluation, painted and captured a Servo frame, and returned from teardown
within the external deadline. The captured PNG was visually inspected and showed
the fixture correctly. The user subsequently verified both panes, clicks, anchor
navigation, resizing and repeated startup/shutdown. Their input report led to native
child focus, wheel scaling, cursor handling and context-menu work in the lab, with
an expanded native-input smoke test. Integration into the daily browser remains a
separate qualification step; see the lab README for remaining manual checks and
Servo 0.5's upstream interactive text-selection limitation.

The expanded smoke passed on 2026-09-10: native focus transfer, exactly one character
per key, Backspace, committed accented text, the configured wheel distance, native
menu open/dismiss and focus recovery were verified against the real engines.
The mixed-focus cursor case and selecting individual menu actions still require
manual retesting. Full IME preedit remains a separate integration task.

Two build issues have concrete workarounds: pin content-security-policy to 0.8.1
(the version in Servo's release lockfile), and supply libclang locally. This machine
has VS 2019 and SDK 10.0.18362; Servo documents a newer baseline. The lab includes
an optional, checksum-verified Microsoft v143 linker/library setup for testing with
the existing compiler, without modifying the installed toolchain.

The first native run also exposed a Servo 0.5 initialization bug: WGL restores the
previous context after creation, but Servo loaded GL functions and queried
`GL_VERSION` before activating the new context. The lab carries a documented local
patch to `servo-paint-api` that fixes this order and cleans up on activation failure.
A focused native context probe and the full two-engine smoke test passed afterward.
The shared Cargo registry and the daily browser's dependencies were not modified.

The lab is not yet a registered `EngineView` provider. Full IME composition and the
remaining qualification items in the lab README still precede enabling
`:engine servo` in the daily browser.

## Stage 3: shared shell bridge

The user verified the corrected native input and approved proceeding to the bridge.
Servo 0.5 has no native host-message callback, so the lab implements an experimental
transport through its public asynchronous evaluation API. Document-start code queues
untrusted messages; the host reads bounded batches and acknowledges accepted sequence
numbers. Native navigation epochs reject retired replies, and document tokens keep
old acknowledgements from clearing a new document. Overflow and malformed responses
stop the current bridge instead of silently dropping shell actions. This transport
uses no network endpoint, console interception or new Servo patch.

The production bridge and hint scripts now live in `crates/desktop/scripts` and are
included by both WebView2 and the lab. An explicit provider option lets Servo retain
its native context menu; WebView2 keeps its existing default behavior. The lab host
demonstrates Normal/Insert/Passthrough transitions and hint activation, and preserves
WebView2 focus when delayed Servo messages arrive.
Shell commands in the standalone lab apply only to Servo; its WebView2 pane remains
an ordinary-input comparison surface.

This is a top-level-document transport with polling overhead (16 ms while focused,
100 ms otherwise), not a new native IPC capability. Subframes and the remaining host
actions are not yet wired. In particular, polling cannot reproduce the synchronous
`nav-intent` stamping used by WebView2's navigation guard. Provider runtime ownership,
view-scoped routing and the remaining capabilities must be integrated separately.

Validation on 2026-09-10: the native smoke passed shared Escape and hint handling,
native Insert/Escape transitions, SPA URL messages, full navigation and strict-CSP
reinjection, plus background focus isolation. Four protocol tests, nine Node tests,
115 desktop tests and four engine-contract tests passed. Lab formatting and diff
whitespace checks passed; repository-wide default formatting reports pre-existing
differences in untouched crates.

The subsequent input-hint fix keeps shell keys owned through physical release and
suppresses Tao's synthetic focus events, preventing the hint label from being typed
into the newly focused input. Two key-ownership tests and an expanded native smoke
passed: focus-event replay and held-key repeat leave the input empty, while a fresh
press of the same key types once.

## Stage 3: Servo page contract

The lab now depends on `browser-engine` and implements its existing `EngineView`
and `History` contracts in `experiments/servo/src/page.rs`. The adapter retains its
runtime, GL context and native surfaces through view teardown. Lab shell operations
use this interface for script dispatch, focus, URL navigation, reload, bounds, zoom
and history. Normal-mode `+`/`-`/`0`, `r`, and `H`/`L` expose the new operations.

Native qualification on 2026-09-10 passed through a trait object, including DOM
layout changes at 150% zoom and reset, native/rendering dimensions, hide/show focus
isolation, back/forward destinations, and reload discarding a JavaScript marker.
The existing input and hint regressions and complete teardown passed. Eight lab
library tests cover transport, key ownership and conservative capability/zoom policy.
The CSP fixture encoding was corrected, and the test now verifies that its inline
page script is blocked while injected host messaging continues to work.

No production provider was registered. The lab's metadata explicitly rejects
private/no-JavaScript requests and the full production bridge requirement. The next
step is multi-view runtime ownership and scoped callbacks, including retiring and
recreating views with pending replies. Subframes, dialogs, unload policy and the
other lab qualification gates still precede enabling `:engine servo`.

## Experimental main-browser integration

The user chose to start daily testing before every qualification item is complete.
The Windows-only `servo-engine` feature now registers Servo in the real browser.
`run-servo.ps1 -UseLocalLinker` builds and launches that application, with its usual
commands and saved layouts. `-Scratch` starts a throwaway shell layout. The feature
is not part of a default Cargo build. Plain `install.ps1` installs the same tested
dual-engine build and PTY companion through the normal Start Menu shortcut.
`-Servo` remains accepted for compatibility; `-WebView2Only` explicitly installs
a WebView2-only release build. The Servo install automatically uses the local
native linker when present and reuses the lab cache instead of doing a separate
optimized release build.

Installation validation on 2026-09-17: `install.ps1 -Servo` updated the existing
per-user executable, PTY companion and `browser.lnk` in the Start Menu Programs
folder. Installed binary hashes matched the tested build. The installed executable
passed the visible split smoke from the shortcut's working directory, with isolated
profiles, including native command-bar engine switches and pane geometry checks.

The main adapter owns each view, rendering context and child window. Servo 0.5
initializes process-global options only once: destroying and recreating its runtime
panics. Therefore the first Servo view initializes a shared runtime retained until
application shutdown. Closed pages and surfaces are released, and the runtime can
serve new views afterward. A fresh shell still starts without Servo, but after first
use its runtime memory stays allocated until exit. Window construction uses a scoped event-loop target on the UI
thread. Child events/redraws are separated from parent chrome events. Input, native
menus, hint-key ownership and the bounded queue parser are shared with the lab.
Callbacks carry view identities, and transport replies additionally carry navigation
epochs; stale views cannot mutate their replacements. Servo initialization failures
reported by the factory leave the outgoing pane intact.

The normal shell bridge, hints, find, caret and feature scripts run in top-level
Servo documents. Navigation, native history, zoom, focus and layout use `EngineView`.
WebView2's accelerator-key handling (`shellkeys.rs`) doesn't apply to Servo views;
the shell's focus reclaim provides mode recovery there. Servo storage lives
under the browser data directory in `engines/servo`, separate from WebView2 cookies
and sign-ins. Private/no-JavaScript creation is rejected before building a view.

Known limits for this experimental build: no extensions/uBlock (sub-resource loads go
through the native list engine instead, `engines/servo/netblock.rs`), downloads, full IME preedit, interactive page-text selection, subframe bridge,
or complete dialogs/permission controls. Cosmetic blocking is only the existing
JavaScript layer. Engine switches reopen the URL without transferring forms or live
page state; full unload/POST policy remains unfinished. Servo runs in-process, so
a runtime crash can terminate the application. Use `:engine webview2` for sites that
need capabilities Servo does not yet provide.

`run-servo.ps1 -Action Smoke -UseLocalLinker` runs a loopback-only fixture in the main
browser, using fresh Servo and WebView2 directories. It exercises switching, native
input hints, shared-runtime splits, retired callbacks and last-view close/reopen.
Logs and temporary profiles are retained under `target/servo-lab/desktop-smoke`.
The test does not write the user's config or saved session. The two profile overrides
are `BROWSER_SERVO_DATA_DIR` and `BROWSER_WEBVIEW2_DATA_DIR`.

The smoke explicitly shows its temporary window and requires a presented Servo
frame, not just a loaded document. `-Scenario Split` starts with two WebView2 panes
on the loopback fixture and switches the right pane using native command-bar Enter;
`-Scenario Example` repeats that sequence on `https://example.com/` and therefore
requires network access. Both scenarios switch back through the command bar and
check that the split survives. The default scenario retains the broader input,
runtime-lifetime and stale-callback checks. Each run records its process ID beside
the logs for targeted debugging.

Validation on 2026-09-15: the final main-browser build passed the native smoke,
including hint activation without leaking the label into the input, subsequent
typing, two Servo panes sharing one runtime, mixed WebView2/Servo splits, rejected
private/no-JavaScript requests, retired callbacks, and closing/reopening the last
Servo pane. The test process exited successfully. Standard tests passed (115
desktop and four engine tests, with one existing native test ignored), as did all
eight lab library tests and nine Node bridge tests. Formatting checks passed for
the new modules using their respective desktop/lab editions. Whitespace checks
passed for this work; the user's separate TODO additions were preserved.

The initial smoke above did not require visible frame presentation and missed a
redraw starvation bug. Servo 0.5 repeats `notify_new_frame_ready` on each runtime
pump until a view paints. Pumping after every shell event and posting every repeated
notification kept the Windows posted-message queue busy, starving `WM_PAINT` and
leaving a visible Servo pane black. The adapter now coalesces requests per view,
keeping the pending flag set until a successful paint. Hidden panes also retain
that flag until shown and painted, so they cannot flood the event loop.

The visible `Example` scenario reproduced the missing first frame before the fix.
After coalescing, `Example`, the network-independent `Split` scenario, and the full
default native smoke all passed on 2026-09-15, including presentation and successful
process exit. The split scenarios also verified a subsequent command-bar switch
back to WebView2. Formatting and scoped whitespace checks passed.

Visual integration: Servo children disable Tao's undecorated-window shadows and
native resizing. The shadow insets otherwise shift the client area eight pixels
right and one down on the tested desktop, leaving a black strip at the split.
Repeated bounds/visibility assignments are no-ops. Split chrome now presents only
the regions outside live web children, preserving their pixels during command-bar
typing, cursor blinks and loading animation; borders and native panes still repaint.
This avoids the full-surface GDI copy overwriting Servo's OpenGL output.

`:resources` identifies the loaded Servo runtime and open-view count. Servo's CPU,
memory and I/O are already included in the browser process row and overall totals;
the monitor explains that the shell and Servo share those counters. It does not
invent a separate per-engine memory figure. A loaded runtime remains listed after
its last view closes, until application exit.

Visual validation on 2026-09-15: native geometry checks reproduced the `(8, 1)`
client-area offset before disabling child shadows and passed afterward. The split
smoke passed exact client bounds, 20 command-bar redraws, resource-accounting text,
and switching back; the broader visible smoke passed input/hints, multiple Servo
views, stale callbacks and close/reopen. A pixel-coverage regression verifies that
presentation rectangles exclude all web pixels while covering every remaining
pixel exactly once, including borders, overlapping/clipped children and frozen mode.

## Servo 0.6.0 and shipping

On 2026-10-03 Servo was upgraded to 0.6.0, the base of its next LTS line, and became
a regular engine: release builds (cargo-dist, `[package.metadata.dist] features`)
include it, and the `:engines` listing no longer calls it experimental. A plain
`cargo build` still leaves it out, because compiling Servo is slow and memory-hungry.

The upgrade's only embedding-API change that affected the adapter was the mouse-button
rename (`Left`/`Middle`/`Right` became `Primary`/`Auxiliary`/`Secondary`). The vendored
`servo-paint-api` patch is still needed: 0.6.0 still loads OpenGL before making the new
WGL context current. `content-security-policy` follows 0.6.0's release lockfile (0.8.2).

**Crash isolation.** Servo runs in multi-process mode: page scripts and layout run in
content processes, which Servo starts as `browser --content-process <token>` (the
first thing `main` checks). `BROWSER_SERVO_SINGLE_PROCESS=1` turns this off for
debugging. Servo reports a panicking page through `notify_crashed`, but a hard crash or
a killed process leaves its pages silently dead, so `engines/servo/watchdog.rs` puts
the browser in an observe-only job object and receives a notification when a content
process exits abnormally. Every Servo page then gets a liveness check; pages that fail
it or don't answer within three seconds become a crash placeholder
(`UserEvent::EngineCrashed`) that keeps the URL, and `:reload` builds a fresh view.
Reloading or scripting the dead page itself doesn't work in 0.6.0 (it trips an
assertion in the replacement content process). Servo 0.6 also waits without limit at
shutdown for a dead page to confirm it closed, so `servo::shutdown` exits the process
after five seconds; the session, terminals and updates are handled before that point.
Release builds now unwind on panic instead of aborting, so a panic in one of Servo's
threads in the browser process can't take the whole browser down.

Crashes in the browser-process parts of Servo (networking, the compositor, OpenGL)
are not isolated. Moving all of Servo into its own host process is the next step, and
the one that separately packaged engines and Gecko need anyway.

**Shared page messages.** WebView2 and Servo previously decoded the page bridge's
messages separately, and Servo's copy had fallen behind: it dropped `hint-click`
(hints on buttons did nothing), `shell-key` and `reclaim`. Both now use
`engines::events::decode_page_message`. Servo implements trusted clicks with embedder
mouse input, which pages treat as a user gesture.

Validation on 2026-10-03, all with the native smoke against the real engines:
`Default` (now including follow on inputs, buttons and links, new-tab, copy and scroll
hints, and a trusted-click check), `Split`, and `Crash` (kills the content process,
requires the placeholder, reloads, then requires a clean quit). Workspace fmt, clippy
and tests passed on the default build.

## Servo site compatibility

Testing real sites on 2026-10-03 (the `Visit` smoke scenario) showed that the problems
were Servo's, not the shell's scripts: pages behaved the same with them removed.

- **Web features.** We built Servo without its standard web features and preferences.
  The `webcrypto` and `brotli-compression-stream` Cargo features are now on (without
  `webcrypto`, 0.6.0 has no `window.crypto` at all), and `web_preferences` enables the
  preferences Servo's own browser turns on as "experimental web platform features",
  plus `adoptedStyleSheets`. Permission-gated APIs stay off. WebGL stays out: creating
  a context panics the content process in multi-process mode. With these, GitHub's
  issues page renders correctly instead of showing its error screens.
- **Compat shims** (`engines/servo/compat.js`, every document and frame):
  `requestIdleCallback`, which Servo 0.6 lacks, and Page Visibility. Servo reports a
  document "hidden" until its load event (servo#32687), so sites that defer rendering
  in background tabs wait; the shim reports the pane's real state, and the shell sends
  `visibilitychange` when a pane is hidden or shown.
- **Objects in the console** (2027-01-01, also `compat.js`). Servo 0.6 writes a logged
  object out as text together with everything inside it, many levels deep, whether or not
  anyone reads the console. Vue's development build logs its component tree with each
  warning, and browserscore.dev made Servo take 22 GB within a minute that way, which froze
  Windows. The shim hands Servo `[Object]` instead. Web workers don't get user scripts, so
  there only the memory ceiling (`engines/remote/memory.rs`) helps.
- **Orphaned content processes.** After an abrupt exit (including the shutdown time
  limit), content processes kept running. Each one now also joins a kill-on-close job
  that only the browser holds, and the smoke runner fails if any outlives the browser.

Still open: YouTube never reaches `readyState == "complete"` in Servo, and only reveals
its results after its load event, so its result list stays hidden although the items
are there and lay out correctly once revealed. It isn't the passive sign-in iframe
(removing it didn't help). GitHub also stalls intermittently after loading, without
CPU use, which may be the same never-finishing load. Both need investigation in Servo's
loader.

## Servo lab retired

On 2026-10-05 the standalone qualification lab (`experiments/servo`) was removed: the
browser's own Servo smoke tests (`run-servo.ps1 -Action Smoke`, with the Split, Crash and
Visit scenarios) cover everything it qualified. The production pieces it held moved:
the patched `servo-paint-api` to `vendor/servo-paint-api`, the linker setup to
`setup-servo-linker.ps1`, and its bridge-queue Node test to
`crates/desktop/tests/servo-bridge-queue.cjs`. The message-queue and key-routing unit
tests now also run in builds without Servo. The lab's code remains in git history.

## Servo in its own process (2026-11-29)

Servo no longer runs inside the browser (plan: [servo-out-of-process.md](servo-out-of-process.md)).
A build with the `servo-engine` feature, started as `browser --servo-host`
(`engines/servo/host.rs`), serves every Servo page of a browser over the engine helper
protocol ([engine-protocol.md](engine-protocol.md)). The browser side
(`engines/servo_client.rs`) is in every build and finds the helper through
`BROWSER_SERVO_HOST`, a `browser-servo.exe` next to the browser, or the browser itself
when it was built with Servo (today's releases).

What this replaces, from the sections above:

- **Keyboard routing.** The in-process `key_ownership` routing and `servo::intercept`
  are gone. Keys reach the page's window in the helper directly, and the shell's keys
  come back through the page bridge (`shell-key:` / `reclaim` messages), as for WebView2
  and Trident.
- **Process model.** The runtime, compositor, OpenGL, networking and the ad-block list
  engine now run in the helper. A crash there gives every Servo page the crash page
  ("the Servo helper stopped") and leaves the browser and other engines running.
  Content-process crashes are still detected by `watchdog.rs`, now in the helper, and
  reported per page (`crashed`). The helper exits when its last page closes, or five
  seconds after `quit` at the latest (`servo::shutdown`).
- **Smoke harness.** The in-browser smoke (`servo/smoke.rs`, scenarios Split and Example)
  is replaced by `engines/servo_smoke.rs`, which drives the helper over the protocol
  (`run-servo.ps1 -Action Smoke`, scenarios Default, Crash and Visit). Visit no longer
  saves a screenshot.
- **`:res`.** The helper reports its content processes (`processes`), and both are
  labelled `(servo)`. The browser process no longer reads `(+servo)`.

Checked live on 2026-11-29 (normal dev build plus the `servo-lab` helper):
- Two Servo tabs shared one helper, and tab switching hid and showed pages (each page
  heard `visibilitychange`).
- Hints drew, a hinted field took typing, Esc left Insert mode, and a hinted link
  navigated with the URL and history reported.
- Killing one content process crashed only its page, and `:reload` reopened it in the
  same helper.
- Killing the helper crashed both pages, left no processes behind, and `:reload`
  started a new helper.
- Closing every Servo tab ended the helper.

Not yet handled: per-monitor DPI changes while the window is a child of another
process's window (`WM_DPICHANGED` reaches only top-level windows), and keys pressed
while focus is somewhere the page bridge doesn't run.

## Trident (Internet Explorer 11)

`engines/trident/` adds Internet Explorer 11's MSHTML, built into Windows, for testing old
intranet sites. MSHTML is old and heavily attacked, and once it's hosted outside IE it has
no sandbox of its own. So it never runs in the browser process.

- **Process per view.** Each view is a copy of `browser.exe` started with `--trident-host`
  (`host.rs`). It hosts the WebBrowser control through its own OLE container: a client
  site, an in-place site and frame, and `IDocHostUIHandler` (declared by hand, because
  `windows` doesn't carry the MSHTML interfaces). The browser places the helper's window
  in the pane with `SetParent`. Commands and events are JSON lines over the helper's stdin
  and stdout (`engines/remote/protocol.rs`, see [engine-protocol.md](engine-protocol.md)), and page messages arrive through `window.external.post`.
- **Sandbox** (`sandbox.rs`). Helpers run in an AppContainer (`kayf.browser.trident`) with
  only the `internetClient` and `privateNetworkClientServer` capabilities. They inherit
  only their two pipe ends, can't create child processes, and belong to a job that kills
  them with the browser. A security manager (`IInternetSecurityManager` through
  `IServiceProvider`) also refuses unsafe ActiveX, installing controls, Java and IE
  downloads. AppContainer processes also get their own WinINet cookie store.
- **Measured on 2026-10-11:** the helper's token is AppContainer at Low integrity, and
  `new ActiveXObject` creates `Microsoft.XMLHTTP` but not `Scripting.FileSystemObject` or
  `WScript.Shell`. Killing the helper shows the crash page, `:reload` starts a new one,
  and quitting the browser leaves none behind. The executable needs no permissions for
  the container: it starts from `%LOCALAPPDATA%` too, because Windows opens the image
  with the parent's rights.

Gotchas, for the next engine:

- The `implement` macro expands to `::windows_core`, so that name must be the same
  `windows-core` as the `windows` crate (0.62). webview2-com's 0.61 is renamed to
  `windows_core061`.
- The hosted control renders in IE7 mode and leaves pointer events off ("legacy input")
  unless `FEATURE_BROWSER_EMULATION` (11001) and `FEATURE_NINPUT_LEGACYMODE` (0) are set
  for the executable. Without pointer events the bridge never sees `pointerdown`, so
  pane clicks and control focus break.
- IE11 has no `Event.isTrusted`, and the bridge ignores untrusted input. `prelude.js`
  marks events created with `createEvent` and calls every other event trusted. It also
  fills in `closest`, `matches`, `remove`, `isConnected`, `NodeList.forEach`,
  `scrollBy`/`scrollTo` with options, `new MouseEvent`, and the standard key names (IE
  says `Esc`, `Left`, `Spacebar`).
- `OLECMDID_OPTICAL_ZOOM` fails (`0x80040100`) until a document has loaded, so the helper
  stores the zoom level and applies it on every `DocumentComplete`.
- Scripts run through `execScript` on the document's window, on `NavigateComplete2` and
  again on `DocumentComplete`. The bridge's document-keyed guards make the second run a
  no-op.

Diagnostics: `BROWSER_TRIDENT_LOG=<file>` records every line the helpers send, and
`BROWSER_TRIDENT_PROBE=<js>` adds a script to every page (report with
`__post('dbg:...')`).

## Gecko (Firefox)

Mozilla has no desktop embedding API, but Firefox's engine can run another program than
Firefox: `firefox.exe -app <application.ini>`. Ours (`engines/gecko/app/`) is a few scripts
that show each page in a bare window. Nothing of Firefox's own interface is loaded.

- **Where Firefox comes from.** `:engine install gecko` downloads the official release named
  in `release.rs` from Mozilla, checks its SHA-256 and unpacks it into
  `%LOCALAPPDATA%\browser\data\engines\gecko\<version>`. The installer is never run: it's a
  7z archive behind a small program. Firefox's updaters are left out. `update-firefox.ps1`
  moves `release.rs` to a newer release, and the update-firefox workflow runs it weekly.
  A Firefox the user has installed is never touched.
- **The app** is written into a folder inside Firefox's own (`app.rs`), named after its
  contents. Firefox's own default settings are read out of `browser/omni.ja` and put before
  ours, because an app replaces them otherwise, the sandbox level among them.
- **The helper** (`browser.exe --gecko-host`, `host.rs`) holds the profile, starts Firefox
  and passes protocol lines on. The app speaks the protocol itself (`link.sys.mjs`,
  `host.sys.mjs`, `view.sys.mjs`), over a connection to the helper on 127.0.0.1, since
  Firefox on Windows has no standard input. It proves itself with a secret that it gets in
  an environment variable and clears before any page's process starts.
- **One Firefox for every page**, one window each. A new window goes into a hidden one
  before it's ever shown (`windows.sys.mjs`), so nothing appears on the desktop or taskbar,
  and from there into the pane. If Firefox stops, every Gecko page gets the crash page, and
  `:reload` starts it again; a crashed content process takes down only its own pages.
- **Its own profile**, `%LOCALAPPDATA%\browser\data\gecko`. Two browsers can't share it, so
  the second one's helper gives up with a message.
- **Page scripts** run in a private world (`frame.js`): a sandbox that shares the page's
  document but not its `window`, like WebView2's
  (`engines/webview2/world.rs`).
  The page can't see them or send their messages, and its content policy doesn't apply.
- **What Firefox's interface usually does** for a page is ours to do: alerts and sign-ins
  (`dialogs.sys.mjs`), fullscreen and links opened with Ctrl, Shift or the middle button
  (`PageChild`, `PageParent`), downloads, tooltips, the language list. Location, camera,
  microphone and notifications are refused, as there's nothing to ask with yet.
- **Security.** Firefox's sandbox, site isolation and Safe Browsing are on. Pages can't
  open Firefox's own addresses (`about:config`, `chrome:`).
- **Lifetime.** The helper and its Firefox are in a job that ends them with the browser
  (`job.rs`).

Gotchas:

- `-app` must be the first argument.
- An actor (`JSWindowActor`) without `safeForUntrustedWebProcess` never reaches an ordinary
  page's process, and nothing says so. The processes can only read Firefox's own folder,
  hence the app's place in it.
- What's sent to a page's process before `frame.js` runs there is lost, and a page that
  moves to another site changes process. `view.sys.mjs` keeps messages until the script
  says it's there (`host:here`).
- Windows tells only top-level windows that they're active, so a page in a pane got keys
  but no caret, no drop-down lists and `document.hasFocus()` false.
  `focusmanager.testmode` makes Firefox take `window.focus()` as the answer.
- Listening for `DOMWindowClose` on the window instead of on the `<browser>` keeps Firefox
  from quitting.
- Frames of other sites are in processes of their own. A made-up click reaches them only
  when sent the way the mouse's are (`isAsyncEnabled`).

Not yet handled: ad blocking, listing downloads, private and no-JavaScript tabs, and pop-ups
that stay tied to the page that opened them (some "sign in with" windows).

Diagnostics: `BROWSER_GECKO_LOG=<file>` records every line the helper sends (errors in the
app are `{"log": …}` lines), `BROWSER_GECKO_FIREFOX=<firefox.exe>` picks another Firefox,
whose folder must be writable, and `BROWSER_GECKO_DATA_DIR=<folder>` another profile.

## WebKit (Safari)

Apple stopped making Safari for Windows, but WebKit still builds there, and its C API
(`WebKit2.dll`, `WKView`) puts a page into any program's window. So the helper loads the
library and makes the windows itself; nothing is controlled remotely.

- **Where WebKit comes from.** The project's own Windows builds are kept only for a few days.
  Microsoft's Playwright publishes one with every release and keeps it. `:engine install
  webkit` downloads the one named in `release.rs`, checks its SHA-256 and unpacks it into
  `%LOCALAPPDATA%\browser\data\engines\webkit\<version>`. There's no published checksum, so
  ours pins the file that was tested. `update-webkit.ps1` moves `release.rs` to a newer
  build, and the update-webkit workflow runs it weekly.
- **The helper** (`browser.exe --webkit-host`, `host.rs`) has one window per page, which the
  browser takes into the pane, with WebKit's own inside it. WebKit starts its page, network
  and graphics processes itself. All of them are in a job that ends them with the helper.
- **Page scripts** run in a private world, like WebView2's. The C API only adds scripts to
  the page's own, so WebKit loads a library of ours into every page process (its "injected
  bundle", `bundle.rs`). It makes the world, provides `window.__post`, and runs `eval` and
  `query`. `build.rs` compiles it, the browser carries it (`webkit_bundle.dll`), and the
  helper writes it beside the engine under a name made from its contents.
- **A page that goes to another site** gets a new process, and the library there asks for
  the page's scripts, waiting for the answer (`init_for`): they have to be there before the
  first document is. Messages to the library reach only the process a page is in now.
- **What Safari's interface usually does** is ours to do: alerts, questions and sign-ins are
  drawn in the pane (`dialog.rs`), since Windows' message boxes would freeze the whole
  browser; files are chosen in Windows' own window (`files.rs`); a failed load gets an error
  page. Downloads, location, camera, microphone and notifications are refused.
- **Its own profile**, `%LOCALAPPDATA%\browser\data\webkit`, used by one browser at a time.
- **Memory.** The smallest of WebKit's cache models, no processes kept ready: three pages
  took 1.9 GB that way and up to 2.9 GB without.

Gotchas:

- **No sandbox.** WebKit has none on Windows: a page's process has all of the user's rights.
  An AppContainer like Trident's is out, because WebKit's processes talk over named pipes
  that it forbids. Running everything at low integrity works, except that its libcurl
  then can't open Windows' certificate list (`CertOpenSystemStore` asks for more than
  reading), so every HTTPS page is refused.
- Callback tables (`WKPageUIClientV13` and the like) are C structs: a callback's place in
  `host.rs` is its position in the header. Only new versions get new callbacks, at the end.
- WebKit asks whether its window is active only when its top-level window tells it, and
  that one belongs to the browser. `View::wake` makes it look again on `focus`.
- `MediaSource` isn't compiled into the build; switching its preference on changes nothing.

Not yet handled: a sandbox, ad blocking (WebKit has content blockers,
`WKUserContentExtensionStoreCompile`), fullscreen, downloads, private and no-JavaScript
tabs, and pop-ups that stay tied to the page that opened them.

Diagnostics: `BROWSER_WEBKIT_LOG=<file>` records every line the helper sends,
`BROWSER_WEBKIT_ENGINE=<folder>` picks another unpacked build, which must be writable, and
`BROWSER_WEBKIT_DATA_DIR=<folder>` another profile.
