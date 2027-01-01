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
//! Trident needs no download (it's Windows' own Internet Explorer engine): installing
//! or removing it flips the `engines.trident` setting.
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::{App, UserEvent};

/// The platform the packages are built for (cargo-dist's naming).
const TARGET: &str = "x86_64-pc-windows-msvc";
/// Where releases keep their files: `<base>/v<version>/<file>`.
const RELEASES: &str = "https://github.com/kayfgit/browser/releases/download";

/// An engine that's downloaded separately.
pub(crate) struct Package {
    pub(crate) id: &'static str,
    pub(crate) name: &'static str,
    /// The helper executable inside the package.
    pub(crate) exe: &'static str,
    /// About how big the download is, for the status line.
    pub(crate) download_mb: u32,
}

pub(crate) const SERVO: Package = Package {
    id: "servo",
    name: "Servo",
    exe: "browser-servo.exe",
    download_mb: 50,
};

/// This browser's version, which its packages must match.
fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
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

pub(crate) fn installed_versions(package: &Package) -> Vec<String> {
    package_dir(package).map_or_else(Vec::new, |dir| versions_in(&dir, package.exe))
}

/// Which installed version to run: this browser's own, else the newest (an older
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
    let version = choose(&versions_in(&dir, package.exe), current_version())?;
    Some(dir.join(version).join(package.exe))
}

/// The package's file name and its download addresses for `version`.
/// `BROWSER_ENGINE_FEED` (a base URL holding the files directly) replaces GitHub,
/// to test installing against a local server.
fn urls(package: &Package, version: &str) -> (String, String, String) {
    let file = format!("browser-{}-{TARGET}.zip", package.id);
    let base = match std::env::var("BROWSER_ENGINE_FEED") {
        Ok(feed) => feed.trim_end_matches('/').to_string(),
        Err(_) => format!("{RELEASES}/v{version}"),
    };
    let zip = format!("{base}/{file}");
    let sha = format!("{zip}.sha256");
    (file, zip, sha)
}

/// Download `package` for `version`, check it and unpack it. Returns the folder.
/// Blocking: run it off the UI thread.
fn download_and_unpack(
    package: &Package,
    version: &str,
    connections: usize,
    proxy: &tao::event_loop::EventLoopProxy<UserEvent>,
) -> Result<PathBuf, String> {
    let dir = package_dir(package).ok_or("no data folder to install engines into")?;
    let (file, zip_url, sha_url) = urls(package, version);
    let c = crate::update::client(900)?;
    let get = |url: &str| -> Result<Vec<u8>, String> {
        crate::progress::fetch(&c, url, package.id, package.name, connections, proxy).map_err(|e| {
            match e {
                crate::progress::FetchError::NotFound => format!(
                    "there's no {} package for version {version} (file {file})",
                    package.name
                ),
                other => other.to_string(),
            }
        })
    };
    let expected = crate::update::parse_checksum(&String::from_utf8_lossy(&get(&sha_url)?))
        .ok_or("the package's checksum file is malformed")?;
    let bytes = get(&zip_url)?;
    if crate::update::sha256_hex(&bytes) != expected {
        return Err("the downloaded package doesn't match its checksum — not installing it".into());
    }
    unpack(&bytes, &dir, version, package.exe)
}

/// Unpack a package archive into `dir/<version>`: first into a hidden folder, then
/// renamed into place, so a half-unpacked package is never picked up. Then delete
/// the other versions (best effort: a running helper's folder stays until next time).
fn unpack(bytes: &[u8], dir: &Path, version: &str, exe: &str) -> Result<PathBuf, String> {
    let fail = |what: &str, e: &dyn std::fmt::Display| format!("{what}: {e}");
    std::fs::create_dir_all(dir).map_err(|e| fail("creating the engines folder", &e))?;
    let staging = dir.join(format!(".{version}.partial"));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| fail("creating a folder", &e))?;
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
        let target = staging.join(relative);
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
    if !staging.join(exe).is_file() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("the package has no {exe}"));
    }
    let final_dir = dir.join(version);
    let _ = std::fs::remove_dir_all(&final_dir);
    std::fs::rename(&staging, &final_dir).map_err(|e| fail("putting the package in place", &e))?;
    for old in versions_in(dir, exe).into_iter().filter(|v| v != version) {
        let _ = std::fs::remove_dir_all(dir.join(old));
    }
    Ok(final_dir)
}

/// What a background package job reports.
pub(crate) struct Done {
    package: &'static Package,
    /// Installed by the user (`:engine install`), not kept in step after an update.
    asked: bool,
    result: Result<String, String>,
}

fn spawn_install(package: &'static Package, version: String, asked: bool, app: &App) {
    let proxy = app.proxy.clone();
    let connections = crate::progress::connections(&app.config);
    std::thread::spawn(move || {
        let result = download_and_unpack(package, &version, connections, &proxy).map(|_| version);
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
            "servo" => {
                if installed_versions(&SERVO)
                    .iter()
                    .any(|v| v == current_version())
                {
                    self.set_status("Servo is already installed: :engine servo opens a page in it");
                    return;
                }
                self.set_status(format!(
                    "downloading Servo (about {} MB)…",
                    SERVO.download_mb
                ));
                spawn_install(&SERVO, current_version().to_string(), true, self);
            }
            "gecko" if super::gecko::firefox().is_some() => {
                self.set_status("Gecko uses the Firefox on this PC: :engine gecko opens a page");
            }
            "gecko" => self.set_error(super::gecko::NOT_INSTALLED),
            "webview2" => self.set_status("WebView2 comes with Windows; nothing to install"),
            other => self.set_error(format!(
                "there's no engine called {other:?} to install (servo, trident, gecko)"
            )),
        }
    }

    /// `:engine remove <name>`.
    pub(crate) fn remove_engine(&mut self, name: &str) {
        match name {
            "trident" => {
                self.set_trident(false);
                self.set_status("Trident is off: :engine install trident turns it back on");
            }
            "servo" => {
                let open = self
                    .tabs
                    .iter()
                    .filter(|t| {
                        t.webview()
                            .is_some_and(|v| v.identity().provider == "servo")
                    })
                    .count();
                if open > 0 {
                    self.set_error(format!(
                        "{open} tab(s) use Servo: close them or :engine webview2 them first"
                    ));
                    return;
                }
                let Some(dir) = package_dir(&SERVO).filter(|d| d.exists()) else {
                    self.set_status("Servo isn't installed");
                    return;
                };
                match std::fs::remove_dir_all(&dir) {
                    Ok(()) => {
                        self.set_status("Servo removed: :engine install servo brings it back")
                    }
                    // The helper exits a few seconds after its last page closes.
                    Err(_) if crate::engines::remote::running(SERVO.id).is_some() => {
                        self.set_error("Servo is still shutting down: try again in a few seconds")
                    }
                    Err(e) => self.set_error(format!("couldn't remove Servo: {e}")),
                }
            }
            "gecko" => self.set_status("Gecko is your Firefox; there's nothing to remove here"),
            "webview2" => self.set_error("WebView2 is the built-in engine; it can't be removed"),
            other => self.set_error(format!("there's no engine called {other:?} to remove")),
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
            "servo" => Some(
                match choose(&installed_versions(&SERVO), current_version()) {
                    Some(v) if v == current_version() => format!("installed ({v})"),
                    Some(v) => format!("installed ({v}), updating to {}", current_version()),
                    None => format!(
                        "not installed: :engine install servo downloads it (about {} MB)",
                        SERVO.download_mb
                    ),
                },
            ),
            "gecko" => Some(match super::gecko::firefox() {
                Some(exe) => format!("uses the Firefox at {}", exe.display()),
                None => super::gecko::NOT_INSTALLED.into(),
            }),
            _ => None,
        }
    }

    fn set_trident(&mut self, on: bool) {
        if let Err(e) = self.config.set_setting("engines.trident", Some(on)) {
            self.set_error(e);
            return;
        }
        crate::config::save(&self.config);
    }

    /// After an update: fetch the package matching this version for every engine
    /// that's installed for another one. The old one keeps working meanwhile.
    pub(crate) fn sync_engines(&mut self) {
        if cfg!(feature = "servo-engine") {
            return;
        }
        if !self.config.setting("engines.servo_follows_updates") {
            return;
        }
        let versions = installed_versions(&SERVO);
        if !versions.is_empty() && !versions.iter().any(|v| v == current_version()) {
            crate::journal::log(
                "engines",
                format!(
                    "Servo is installed for {versions:?}; fetching {}",
                    current_version()
                ),
            );
            spawn_install(&SERVO, current_version().to_string(), false, self);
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

    #[test]
    fn a_package_unpacks_into_its_version_and_replaces_older_ones() {
        let dir = temp("unpack");
        let old = archive(&[("browser-servo.exe", b"old")]);
        unpack(&old, &dir, "0.17.0", "browser-servo.exe").unwrap();
        let new = archive(&[("browser-servo.exe", b"new"), ("vcruntime140.dll", b"dll")]);
        let path = unpack(&new, &dir, "0.18.0", "browser-servo.exe").unwrap();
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
        assert!(unpack(&empty, &dir, "1.0.0", "browser-servo.exe").is_err());
        assert!(versions_in(&dir, "browser-servo.exe").is_empty());
        let evil = archive(&[("../evil.exe", b"x"), ("browser-servo.exe", b"y")]);
        assert!(unpack(&evil, &dir, "1.0.0", "browser-servo.exe").is_err());
        assert!(!dir.parent().unwrap().join("evil.exe").exists());
        assert!(unpack(b"not a zip", &dir, "1.0.0", "browser-servo.exe").is_err());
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
