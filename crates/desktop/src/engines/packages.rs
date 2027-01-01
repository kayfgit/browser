//! Optional engine packages: engines that don't come with the installer.
//!
//! The installer's browser is WebView2-only. Servo is a separate download per release
//! (`browser-servo-<target>.zip` and its `.sha256`, built by
//! `.github/workflows/servo-package.yml`). `:engine install servo` fetches the one for
//! this browser's version, checks it and unpacks it into
//! `%LOCALAPPDATA%\browser\data\engines\servo\<version>\`, where `servo_client` finds
//! it. The browser and its helper must be the same version (they share the protocol),
//! so after an update the browser fetches the matching package by itself and keeps
//! using the old one until it has ([`App::sync_engines`]).
//!
//! `:engine install gecko` fetches the official Firefox from Mozilla instead, the release
//! this browser was tested with (`gecko::release`), and keeps it up to date the same way.
//!
//! `:engine install webkit` fetches the Windows build of WebKit that Microsoft's Playwright
//! publishes (`webkit::release`), the same way.
//!
//! Trident needs no download (it's Windows' own Internet Explorer engine): installing
//! or removing it flips the `engines.trident` setting.
use std::io::Read;
use std::path::{Path, PathBuf};

use super::{gecko::release as firefox, webkit::release as webkit};
use crate::{App, UserEvent};

/// The platform the packages are built for (cargo-dist's naming).
const TARGET: &str = "x86_64-pc-windows-msvc";
/// Where releases keep their files: `<base>/v<version>/<file>`.
const RELEASES: &str = "https://github.com/kayfgit/browser/releases/download";

/// An engine that's downloaded separately.
pub(crate) struct Package {
    pub(crate) id: &'static str,
    pub(crate) name: &'static str,
    /// The file inside the package that the engine starts from.
    pub(crate) exe: &'static str,
    /// About how big the download is, for the status line.
    pub(crate) download_mb: u32,
    /// The version this browser wants.
    version: &'static str,
    /// The setting that lets it be replaced when that changes.
    follows: &'static str,
    source: Source,
}

/// Where a package comes from.
enum Source {
    /// This browser's own release on GitHub: a zip with its checksum beside it.
    Release,
    /// Mozilla's Firefox installer.
    Firefox,
    /// Playwright's zip of WebKit.
    WebKit,
}

pub(crate) const SERVO: Package = Package {
    id: "servo",
    name: "Servo",
    exe: "browser-servo.exe",
    download_mb: 50,
    version: env!("CARGO_PKG_VERSION"),
    follows: "engines.servo_follows_updates",
    source: Source::Release,
};

pub(crate) const GECKO: Package = Package {
    id: "gecko",
    name: "Gecko",
    exe: "firefox.exe",
    download_mb: 95,
    version: firefox::VERSION,
    follows: "engines.gecko_follows_updates",
    source: Source::Firefox,
};

pub(crate) const WEBKIT: Package = Package {
    id: "webkit",
    name: "WebKit",
    exe: "WebKit2.dll",
    download_mb: 65,
    version: webkit::VERSION,
    follows: "engines.webkit_follows_updates",
    source: Source::WebKit,
};

/// The engines this build gets as packages.
fn packages() -> Vec<&'static Package> {
    let all: [&'static Package; 3] = [&SERVO, &GECKO, &WEBKIT];
    let built_in = |p: &&Package| cfg!(feature = "servo-engine") && p.id == SERVO.id;
    all.into_iter().filter(|p| !built_in(p)).collect()
}

fn package(id: &str) -> Option<&'static Package> {
    packages().into_iter().find(|p| p.id == id)
}

/// Where packages are unpacked. `BROWSER_ENGINES_DIR` overrides it, so tests never
/// touch the real folder.
fn engines_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("BROWSER_ENGINES_DIR") {
        return Some(dir.into());
    }
    Some(crate::session::local_data_dir()?.join("engines"))
}

fn package_dir(package: &Package) -> Option<PathBuf> {
    Some(engines_dir()?.join(package.id))
}

/// The versions of `package` unpacked in `dir` (folder names; half-unpacked ones,
/// which start with a dot, don't count).
fn versions_in(dir: &Path, exe: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.path().join(exe).is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect()
}

fn installed_versions(package: &Package) -> Vec<String> {
    package_dir(package).map_or_else(Vec::new, |dir| versions_in(&dir, package.exe))
}

/// Whether engine `id` is a package that's installed, in any version.
pub(crate) fn is_installed(id: &str) -> bool {
    package(id).is_some_and(|p| !installed_versions(p).is_empty())
}

/// Which installed version to run: the one this browser wants, else the newest (an older
/// one keeps working until the matching package arrives).
fn choose(versions: &[String], current: &str) -> Option<String> {
    if versions.iter().any(|v| v == current) {
        return Some(current.to_string());
    }
    versions
        .iter()
        .fold(None::<&String>, |best, v| match best {
            Some(b) if !crate::update::is_newer(v, b) => Some(b),
            _ => Some(v),
        })
        .cloned()
}

/// The installed helper executable to run for `package`, if any.
pub(crate) fn installed_exe(package: &Package) -> Option<PathBuf> {
    let dir = package_dir(package)?;
    let version = choose(&versions_in(&dir, package.exe), package.version)?;
    Some(dir.join(version).join(package.exe))
}

/// `BROWSER_ENGINE_FEED` (a base URL holding the files directly) replaces the servers
/// packages come from, to test installing against a local one.
fn feed() -> Option<String> {
    std::env::var("BROWSER_ENGINE_FEED").ok()
}

/// The package's file name and its download addresses for `version`.
fn urls(package: &Package, version: &str) -> (String, String, String) {
    let file = format!("browser-{}-{TARGET}.zip", package.id);
    let base = match feed() {
        Some(feed) => feed.trim_end_matches('/').to_string(),
        None => format!("{RELEASES}/v{version}"),
    };
    let zip = format!("{base}/{file}");
    let sha = format!("{zip}.sha256");
    (file, zip, sha)
}

/// Download `package`, check it and unpack it. Returns the folder.
/// Blocking: run it off the UI thread.
fn download_and_unpack(
    package: &Package,
    connections: usize,
    proxy: &tao::event_loop::EventLoopProxy<UserEvent>,
) -> Result<PathBuf, String> {
    let dir = package_dir(package).ok_or("no data folder to install engines into")?;
    let version = package.version;
    let c = crate::update::client(900)?;
    let get = |url: &str| -> Result<Vec<u8>, String> {
        crate::progress::fetch(&c, url, package.id, package.name, connections, proxy).map_err(|e| {
            match e {
                crate::progress::FetchError::NotFound => {
                    format!("there's no {} package at {url}", package.name)
                }
                other => other.to_string(),
            }
        })
    };
    let checked = |url: &str, sha256: &str| -> Result<Vec<u8>, String> {
        let bytes = get(url)?;
        if crate::update::sha256_hex(&bytes) != sha256 {
            return Err(
                "the downloaded package doesn't match its checksum — not installing it".into(),
            );
        }
        Ok(bytes)
    };
    match package.source {
        Source::Release => {
            let (_, zip_url, sha_url) = urls(package, version);
            let expected = crate::update::parse_checksum(&String::from_utf8_lossy(&get(&sha_url)?))
                .ok_or("the package's checksum file is malformed")?;
            let bytes = checked(&zip_url, &expected)?;
            put_in_place(&dir, version, package.exe, &|to| unzip(&bytes, to))
        }
        Source::Firefox => {
            let bytes = checked(&firefox::url(feed().as_deref()), firefox::SHA256)?;
            put_in_place(&dir, version, package.exe, &|to| {
                firefox::unpack(&bytes, to)
            })
        }
        Source::WebKit => {
            let bytes = checked(&webkit::url(feed().as_deref()), webkit::SHA256)?;
            put_in_place(&dir, version, package.exe, &|to| unzip(&bytes, to))
        }
    }
}

/// Make the folder `dir/<version>` with what `unpack` puts in it: first under a hidden
/// name, then renamed into place, so a half-unpacked package is never picked up. Then
/// delete the other versions.
fn put_in_place(
    dir: &Path,
    version: &str,
    exe: &str,
    unpack: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let fail = |what: &str, e: &dyn std::fmt::Display| format!("{what}: {e}");
    std::fs::create_dir_all(dir).map_err(|e| fail("creating the engines folder", &e))?;
    let staging = dir.join(format!(".{version}.partial"));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| fail("creating a folder", &e))?;
    let unpacked = unpack(&staging).and_then(|()| {
        let whole = staging.join(exe).is_file();
        whole
            .then_some(())
            .ok_or_else(|| format!("the package has no {exe}"))
    });
    if let Err(e) = unpacked {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    let final_dir = dir.join(version);
    let _ = std::fs::remove_dir_all(&final_dir);
    std::fs::rename(&staging, &final_dir).map_err(|e| fail("putting the package in place", &e))?;
    remove_others(dir, version);
    Ok(final_dir)
}

/// Delete what's in a package's folder besides `version`. A version that's running stays
/// until the next time.
fn remove_others(dir: &Path, version: &str) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_name() != version && entry.path().is_dir() {
            let _ = remove_whole(&entry.path());
        }
    }
}

/// Delete folder `dir`, or nothing of it if something in it is in use: a running engine
/// must not lose the files it has yet to read.
fn remove_whole(dir: &Path) -> std::io::Result<()> {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    // Windows won't rename a folder while a program has files in it open.
    let doomed = dir.with_file_name(format!(".{}.removed", name.trim_start_matches('.')));
    if doomed != dir {
        let _ = std::fs::remove_dir_all(&doomed);
        std::fs::rename(dir, &doomed)?;
    }
    std::fs::remove_dir_all(&doomed)
}

/// Unpack a zip archive into `dir`.
fn unzip(bytes: &[u8], dir: &Path) -> Result<(), String> {
    let fail = |what: &str, e: &dyn std::fmt::Display| format!("{what}: {e}");
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| fail("the package isn't a valid archive", &e))?;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| fail("reading the package", &e))?;
        // `enclosed_name` refuses absolute paths and `..`, so nothing lands outside.
        let Some(relative) = entry.enclosed_name() else {
            let name = entry.name().map(|n| n.to_string()).unwrap_or_default();
            return Err(format!("the package has an unsafe path: {name}"));
        };
        let target = dir.join(relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| fail("unpacking", &e))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| fail("unpacking", &e))?;
        }
        let mut data = Vec::with_capacity(entry.size() as usize);
        entry
            .read_to_end(&mut data)
            .map_err(|e| fail("unpacking", &e))?;
        std::fs::write(&target, data).map_err(|e| fail("unpacking", &e))?;
    }
    Ok(())
}

/// What a background package job reports.
pub(crate) struct Done {
    package: &'static Package,
    /// Installed by the user (`:engine install`), not kept in step after an update.
    asked: bool,
    result: Result<String, String>,
}

fn spawn_install(package: &'static Package, asked: bool, app: &App) {
    let proxy = app.proxy.clone();
    let connections = crate::progress::connections(&app.config);
    std::thread::spawn(move || {
        let result =
            download_and_unpack(package, connections, &proxy).map(|_| package.version.to_string());
        let _ = proxy.send_event(UserEvent::EnginePackage(Done {
            package,
            asked,
            result,
        }));
    });
}

impl App {
    /// `:engine install <name>`.
    pub(crate) fn install_engine(&mut self, name: &str) {
        match name {
            "trident" => {
                self.set_trident(true);
                self.set_status(
                    "Trident (Internet Explorer 11) is on: :engine trident opens a page in it",
                );
            }
            "servo" if cfg!(feature = "servo-engine") => {
                self.set_status("this build has Servo built in; nothing to install");
            }
            "webview2" => self.set_status("WebView2 comes with Windows; nothing to install"),
            other => match package(other) {
                Some(package) => self.install_package(package),
                None => self.set_error(format!(
                    "there's no engine called {other:?} to install (servo, gecko, webkit, trident)"
                )),
            },
        }
    }

    fn install_package(&mut self, package: &'static Package) {
        let Package { id, name, .. } = package;
        if installed_versions(package)
            .iter()
            .any(|v| v == package.version)
        {
            self.set_status(format!(
                "{name} is already installed: :engine {id} opens a page in it"
            ));
            return;
        }
        self.set_status(format!(
            "downloading {name} (about {} MB)…",
            package.download_mb
        ));
        spawn_install(package, true, self);
    }

    /// `:engine remove <name>`.
    pub(crate) fn remove_engine(&mut self, name: &str) {
        match name {
            "trident" => {
                self.set_trident(false);
                self.set_status("Trident is off: :engine install trident turns it back on");
            }
            "webview2" => self.set_error("WebView2 is the built-in engine; it can't be removed"),
            other => match package(other) {
                Some(package) => self.remove_package(package),
                None => self.set_error(format!("there's no engine called {other:?} to remove")),
            },
        }
    }

    fn remove_package(&mut self, package: &Package) {
        let Package { id, name, .. } = package;
        let uses = |t: &&crate::tabs::Tab| {
            t.webview()
                .is_some_and(|v| v.identity().provider.as_str() == *id)
        };
        let open = self.tabs.iter().filter(uses).count();
        if open > 0 {
            self.set_error(format!(
                "{open} tab(s) use {name}: close them or :engine webview2 them first"
            ));
            return;
        }
        let Some(dir) = package_dir(package).filter(|d| d.exists()) else {
            self.set_status(format!("{name} isn't installed"));
            return;
        };
        match remove_whole(&dir) {
            Ok(()) => self.set_status(format!(
                "{name} removed: :engine install {id} brings it back"
            )),
            // The helper exits a few seconds after its last page closes.
            Err(_) if crate::engines::remote::running(id).is_some() => self.set_error(format!(
                "{name} is still shutting down: try again in a few seconds"
            )),
            Err(e) => self.set_error(format!("couldn't remove {name}: {e}")),
        }
    }

    /// Whether an optional engine is ready, for `:engines`.
    pub(crate) fn engine_state(&self, id: &str) -> Option<String> {
        match id {
            "trident" if self.config.setting("engines.trident") => {
                Some("on (:engine remove trident switches it off)".into())
            }
            "trident" => Some("off: :engine install trident switches it on".into()),
            "servo" if cfg!(feature = "servo-engine") => Some("built into this build".into()),
            _ => package(id).map(|p| {
                let wanted = p.version;
                match choose(&installed_versions(p), wanted) {
                    Some(v) if v == wanted => format!("installed ({v})"),
                    Some(v) => format!("installed ({v}); this browser comes with {wanted}"),
                    None => format!(
                        "not installed: :engine install {id} downloads it (about {} MB)",
                        p.download_mb
                    ),
                }
            }),
        }
    }

    fn set_trident(&mut self, on: bool) {
        if let Err(e) = self.config.set_setting("engines.trident", Some(on)) {
            self.set_error(e);
            return;
        }
        crate::config::save(&self.config);
    }

    /// At startup: fetch the version this browser wants of every engine that's installed
    /// in another one, as after an update. The old one keeps working meanwhile.
    pub(crate) fn sync_engines(&mut self) {
        for package in packages() {
            let versions = installed_versions(package);
            if versions.iter().any(|v| v == package.version) {
                if let Some(dir) = package_dir(package).filter(|_| versions.len() > 1) {
                    // One that was still running when its successor came.
                    std::thread::spawn(move || remove_others(&dir, package.version));
                }
            } else if !versions.is_empty() && self.config.setting(package.follows) {
                crate::journal::log(
                    "engines",
                    format!(
                        "{} is installed in {versions:?}; fetching {}",
                        package.name, package.version
                    ),
                );
                spawn_install(package, false, self);
            }
        }
    }

    /// A package job ended: its outcome takes the progress's place in the status bar
    /// (see `progress`) and goes to the message log.
    pub(crate) fn on_engine_package(&mut self, done: Done) {
        use crate::pages::Level;
        let (id, name) = (done.package.id, done.package.name);
        crate::journal::log("engines", format!("{name}: {:?}", done.result));
        let (level, text, ok) = match (done.result, done.asked) {
            (Err(e), _) if e == crate::progress::CANCELLED => {
                (Level::Msg, format!("{name} download cancelled"), false)
            }
            (Ok(_), true) => (
                Level::Msg,
                format!("{name} installed: :engine {id} opens a page in it"),
                true,
            ),
            (Ok(version), false) => (Level::Msg, format!("{name} updated to {version}"), true),
            (Err(e), true) => (Level::Err, format!("couldn't install {name}: {e}"), false),
            (Err(e), false) => (
                Level::Warn,
                format!("couldn't update {name} (the installed one keeps working): {e}"),
                false,
            ),
        };
        self.record(level, &text);
        self.transfers.done(id, text, ok, std::time::Instant::now());
        self.window.request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut out);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            for (name, data) in files {
                zip.start_file(*name, opts).unwrap();
                zip.write_all(data).unwrap();
            }
            zip.finish().unwrap();
        }
        out.into_inner()
    }

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("browser-pkg-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn install(zip: &[u8], dir: &Path, version: &str) -> Result<PathBuf, String> {
        put_in_place(dir, version, "browser-servo.exe", &|to| unzip(zip, to))
    }

    #[test]
    fn a_version_in_use_is_left_whole_until_the_next_time() {
        let dir = temp("in-use");
        let files = [
            ("browser-servo.exe", &b"old"[..]),
            ("later.txt", b"yet to read"),
        ];
        let old = install(&archive(&files), &dir, "0.17.0").unwrap();
        let running = std::fs::File::open(old.join("browser-servo.exe")).unwrap();
        install(&archive(&files), &dir, "0.18.0").unwrap();
        assert!(
            old.join("later.txt").is_file(),
            "the running one lost a file"
        );
        drop(running);
        remove_others(&dir, "0.18.0");
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(left.len(), 1, "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_engine_has_its_own_version_and_setting() {
        assert_eq!(package("gecko").unwrap().version, firefox::VERSION);
        assert!(package("webview2").is_none() && package("trident").is_none());
        let config = crate::config::Config::default();
        assert!(packages().iter().all(|p| config.setting(p.follows)));
    }

    #[test]
    fn a_package_unpacks_into_its_version_and_replaces_older_ones() {
        let dir = temp("unpack");
        let old = archive(&[("browser-servo.exe", b"old")]);
        install(&old, &dir, "0.17.0").unwrap();
        let new = archive(&[("browser-servo.exe", b"new"), ("vcruntime140.dll", b"dll")]);
        let path = install(&new, &dir, "0.18.0").unwrap();
        assert_eq!(path, dir.join("0.18.0"));
        assert_eq!(
            std::fs::read(path.join("browser-servo.exe")).unwrap(),
            b"new"
        );
        assert!(path.join("vcruntime140.dll").is_file());
        assert_eq!(versions_in(&dir, "browser-servo.exe"), vec!["0.18.0"]);
        assert!(!dir.join(".0.18.0.partial").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_package_without_its_helper_or_with_unsafe_paths_is_refused() {
        let dir = temp("refuse");
        let empty = archive(&[("readme.txt", b"hi")]);
        assert!(install(&empty, &dir, "1.0.0").is_err());
        assert!(versions_in(&dir, "browser-servo.exe").is_empty());
        let evil = archive(&[("../evil.exe", b"x"), ("browser-servo.exe", b"y")]);
        assert!(install(&evil, &dir, "1.0.0").is_err());
        assert!(!dir.parent().unwrap().join("evil.exe").exists());
        assert!(install(b"not a zip", &dir, "1.0.0").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_browsers_own_version_wins_else_the_newest() {
        let v = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            choose(&v(&["0.17.0", "0.18.0"]), "0.17.0").as_deref(),
            Some("0.17.0")
        );
        assert_eq!(
            choose(&v(&["0.9.0", "0.10.0"]), "0.11.0").as_deref(),
            Some("0.10.0")
        );
        assert_eq!(choose(&v(&[]), "0.11.0"), None);
    }

    #[test]
    fn packages_come_from_the_release_of_the_same_version() {
        let (file, zip, sha) = urls(&SERVO, "0.18.0");
        assert_eq!(file, "browser-servo-x86_64-pc-windows-msvc.zip");
        if std::env::var_os("BROWSER_ENGINE_FEED").is_none() {
            assert_eq!(
                zip,
                "https://github.com/kayfgit/browser/releases/download/v0.18.0/browser-servo-x86_64-pc-windows-msvc.zip"
            );
        }
        assert_eq!(sha, format!("{zip}.sha256"));
    }
}
