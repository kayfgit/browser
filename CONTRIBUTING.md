# Contributing

## Building

You need Windows 10/11 x64, a stable Rust toolchain (`rustup` with the MSVC target) and
the WebView2 runtime (preinstalled on Windows 11).

```powershell
cargo build --release -p browser
.\target\release\browser.exe
```

That builds both executables of the `browser` package (in `crates/desktop`): `browser.exe` and
`browser-pty-host.exe`, the companion process terminals run in. They must stay in
the same folder.

Release builds keep their data in `%LOCALAPPDATA%\browser\data` (WebView2 profile,
unpacked uBlock Origin Lite) and `%APPDATA%\browser\data` (session, profiles,
config). Debug builds keep the WebView2 profile next to the executable and unpack the
extension to `target/debug/bundled/extensions`. The bundled uBlock Origin Lite updates
itself: every Monday the `update uBOL` workflow runs `./update-ubol.ps1` (it checks the
release's SHA-256) and opens a PR when there's a new version. Run the script yourself,
or the workflow from the Actions tab, to bump sooner. The bundled Microsoft ConPTY
(`crates/desktop/conpty/`, what terminal tabs run under) works the same way: the
`update ConPTY` workflow runs `./update-conpty.ps1` every Monday, which takes the latest
stable `Microsoft.Windows.Console.ConPTY` from nuget.org and refuses files without a
valid Microsoft signature. Debug builds unpack it to `target/debug/bundled/conpty`.

Launch development builds with `--scratch` so they can't touch your real session or
profiles:

```powershell
cargo run -p browser -- --scratch
cargo run -p browser -- --scratch https://example.com
```

`--scratch` sends every session write to a throwaway file. Typing `:scratch` after
launch is *not* the same thing: that parks the current tabs into your real session first.

Useful environment variables:

| Variable | Effect |
|---|---|
| `BROWSER_WEBVIEW2_DATA_DIR` | use an isolated WebView2 profile directory (recommended when testing release builds) |
| `BROWSER_TEST_QUIT_MS` | quit after N ms without saving (for headless start/stop checks) |
| `BROWSER_YT_DEBUG=1` | log YouTube page-lifecycle probes to the console |
| `BROWSER_KEY_DEBUG=1` | log accelerator-key decisions and key replays to `%TEMP%\browser-keys.log` |

## Checks

CI runs these on every push and pull request; run them before pushing:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
node --test crates/desktop/tests/bridge-hints.cjs crates/desktop/tests/scroll-hints.cjs crates/desktop/tests/navguard.cjs crates/desktop/tests/servo-bridge-queue.cjs crates/desktop/tests/servo-compat.cjs crates/desktop/tests/world.cjs crates/desktop/scripts/selection.test.mjs
```

The last line tests the scripts injected into pages; it needs Node, and Chrome or Edge
installed for the selection-mode test.

If you add or update a library, also run `cargo deny --locked check advisories bans sources`
(`cargo install cargo-deny`): it fails when one has a known security problem. Prefer updating
it; if there's no fix, accept it in [deny.toml](deny.toml) with a reason and an end date. CI
checks this when the libraries change, and once a week.

## Commit messages

Releases are automated with [release-please](https://github.com/googleapis/release-please),
which reads commit messages on `main` to decide the next version and write the changelog.
Use [Conventional Commits](https://www.conventionalcommits.org/):

| Prefix | Meaning | Version bump (while < 1.0) |
|---|---|---|
| `feat:` | new feature | minor (0.2.0 → 0.3.0) |
| `fix:` | bug fix | patch (0.2.0 → 0.2.1) |
| `perf:` | performance improvement | patch |
| `docs:`, `refactor:`, `style:`, `test:`, `chore:`, `ci:`, `build:` | no user-visible change | none |
| `feat!:` or a `BREAKING CHANGE:` footer | breaking change | minor |

Commits without a recognised prefix still land, but they don't appear in the changelog
or trigger a release. Squash-merging a pull request uses the PR title as the commit
message, so give PRs conventional titles.

## Releasing

1. Merge work into `main` with conventional commit messages. To ship Kagi's latest
   bang list, run `pwsh crates/core/data/update-bangs.ps1` and commit the result first.
2. release-please keeps a **release pull request** open that bumps the version in
   `Cargo.toml` (and `Cargo.lock`) and updates `CHANGELOG.md`.
3. Merging that pull request tags the version and creates the GitHub Release. The
   `release-please` workflow then starts `release.yml`, where
   [cargo-dist](https://opensource.axo.dev/cargo-dist/) builds the MSI installer and a
   zip, and uploads them to the release.

Nobody edits the version by hand. Release pull requests are opened by GitHub Actions,
so CI doesn't run on them; they only change the version and changelog.

The pieces:

| File | What it is |
|---|---|
| `release-please-config.json`, `.release-please-manifest.json` | release-please config and the last released version |
| `.github/workflows/release-please.yml` | release PR, `Cargo.lock` sync, starts the build |
| `dist-workspace.toml` | cargo-dist config |
| `.github/workflows/release.yml` | generated by `dist generate`; don't edit by hand |
| `crates/desktop/wix/main.wxs` | the MSI definition, generated once and then edited (Start Menu shortcut, license files) |

After changing `dist-workspace.toml`, run `dist generate` (install it with
`cargo install cargo-dist --locked`) and commit the result.

## Finding your way around

[ARCHITECTURE.md](ARCHITECTURE.md) is the map: what the pieces are, which files to
read first, the rules that aren't obvious from the code, and where to start for
common changes (a new `:command`, a key binding, a message from a page).

## The Servo engine

Servo is an optional engine: the installer's browser is built without it, and each
release also carries `browser-servo-x86_64-pc-windows-msvc.zip`, built by
`.github/workflows/servo-package.yml` (started by release-please after each release),
which `:engine install servo` downloads (`engines/packages.rs`;
`BROWSER_ENGINE_FEED` and `BROWSER_ENGINES_DIR` point it at a local folder for
testing). The package is this crate built with the `servo-engine` feature. A plain `cargo build` leaves it out: compiling Servo takes a long time and
many GB of disk and memory. It also needs libclang, and on a machine with only Visual
Studio 2019 a newer linker: `setup-servo-linker.ps1` downloads and verifies Microsoft's
v143 linker into `target/servo-tools` (then pass `-UseLocalLinker`). CI's `servo` job runs clippy and rustdoc with the feature on.

Servo runs in a helper process of its own (`browser --servo-host`, see
`engines/servo/host.rs`), which the browser drives over the engine helper protocol
([docs/engine-protocol.md](docs/engine-protocol.md)). A browser built without the
feature uses a Servo build as its helper when `BROWSER_SERVO_HOST` names one (or a
`browser-servo.exe` sits next to it), so day-to-day work on the shell never needs to
compile Servo:

```powershell
./run-servo.ps1 -Action Build -UseLocalLinker            # build the Servo helper (target/servo-lab)
$env:BROWSER_SERVO_HOST = "$PWD\target\servo-lab\debug\browser.exe"
cargo run -p browser -- --scratch                        # a normal build, with :engine servo working
./run-servo.ps1 -UseLocalLinker                          # or run the Servo build itself as the browser
./run-servo.ps1 -Action Smoke -UseLocalLinker            # the helper's integration check
./run-servo.ps1 -Action Smoke -UseLocalLinker -Scenario Crash   # a page crash stays in its pane
./run-servo.ps1 -Action Smoke -UseLocalLinker -Scenario Menu    # an open menu doesn't keep the helper alive
./run-servo.ps1 -Action Smoke -UseLocalLinker -Release   # the same check on the optimized release build
```

The smoke check (`engines/servo_smoke.rs`) starts the helper with a fresh Servo profile
and drives it over the protocol: pages, script queries, a trusted click, page messages,
two pages in one helper, and (`-Scenario Crash`) a killed content process. To see how
a real site behaves in Servo, `-Scenario Visit -Url <url>` loads it and saves the
page's console (`console.log`) and a probe result beside the run's logs. `-NoScripts`
loads it without the shell's injected scripts, `-Probe <file.js>` evaluates your own
script instead of reading the title, and `BROWSER_SERVO_PREFS="name=value,..."`
overrides Servo preferences (see `web_preferences` in `engines/servo/mod.rs`), all
without rebuilding.

See [docs/engine-integration.md](docs/engine-integration.md) for the engine design.

## The Gecko engine

Gecko is our own small app (`engines/gecko/app/`, JavaScript) on the official Firefox, so
there's no engine to build. Install it once with `:engine install gecko`. After changing
`engines/gecko/`, run its integration check, which drives a real one with a throwaway
profile and shows nothing on the screen, then click and type in two Gecko panes side by
side:

```powershell
cargo build -p browser
cargo test -p browser gecko_helper -- --ignored
```

CI runs the same check. `update-firefox.ps1` moves to a newer Firefox release; a workflow
runs it every week and opens a pull request.

## The WebKit engine

WebKit is a library the helper loads (`engines/webkit/host.rs`), so there's no engine to
build either. Install it once with `:engine install webkit`. `engines/webkit/bundle.rs`
runs inside WebKit's page processes: `build.rs` compiles it on its own into a DLL, so it
can only use the standard library. After changing `engines/webkit/`, run its integration
check, then click and type in two WebKit panes side by side:

```powershell
cargo build -p browser
cargo test -p browser webkit_helper -- --ignored
```

CI runs the same check. `update-webkit.ps1` moves to the build of the latest Playwright
release; a workflow runs it every week and opens a pull request.

## Installing your own build

`pwsh -File install.ps1` builds an optimized release from your checkout and installs it
to `%LOCALAPPDATA%\Programs\browser` with a Start Menu shortcut and a PATH entry;
`-Servo` installs the Servo development build instead. `uninstall.ps1` removes it.
End users should use the installers from GitHub Releases.
