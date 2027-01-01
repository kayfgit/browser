//! The Firefox release Gecko runs on: which one, where it comes from and unpacking it.
//!
//! `update-firefox.ps1` writes the two constants below; the update-firefox workflow runs it
//! and opens a pull request when Mozilla has a new release.
use std::{
    io::Cursor,
    path::{Path, PathBuf},
};

use sevenz_rust2::{ArchiveReader, Password};

/// The release. The app in `app/` is tested against exactly this one.
pub(crate) const VERSION: &str = "162.0.2";
/// The installer's checksum, from Mozilla's `SHA256SUMS` for the release.
pub(crate) const SHA256: &str = "5c5920bc40f1bc130adfefa1a97ccf39153f9fac7ebcacbb40788f605a7d7b93";

const RELEASES: &str = "https://archive.mozilla.org/pub/firefox/releases";

/// The installer's address. `feed` (a folder holding the file directly) replaces Mozilla's
/// server, for tests.
pub(crate) fn url(feed: Option<&str>) -> String {
    let file = format!("Firefox%20Setup%20{VERSION}.exe");
    match feed {
        Some(feed) => format!("{}/{file}", feed.trim_end_matches('/')),
        None => format!("{RELEASES}/{VERSION}/win64/en-US/{file}"),
    }
}

/// Firefox itself inside the installer; the rest of it is for installing.
const INSIDE: &str = "core/";
/// What's left out: Firefox's updaters, which would act on their own, and the programs that
/// report to Mozilla or set Firefox as the default browser.
const UNWANTED: &[&str] = &[
    "crashreporter.exe",
    "default-browser-agent.exe",
    "maintenanceservice.exe",
    "maintenanceservice_installer.exe",
    "pingsender.exe",
    "updater.exe",
];

/// Unpack the installer's Firefox into `dir`. The installer is never run: it's a 7z archive
/// behind a small program.
pub(crate) fn unpack(installer: &[u8], dir: &Path) -> Result<(), String> {
    let archive = archive_in(installer).ok_or("the download holds no archive")?;
    let fail = |e: sevenz_rust2::Error| format!("unpacking Firefox: {e}");
    let mut reader = ArchiveReader::new(Cursor::new(archive), Password::empty()).map_err(fail)?;
    reader
        .for_each_entries(|entry, data| {
            let wanted = !entry.is_directory;
            if let Some(path) = target(&entry.name).filter(|_| wanted) {
                let path = dir.join(path);
                std::fs::create_dir_all(path.parent().unwrap_or(dir))?;
                std::io::copy(data, &mut std::fs::File::create(path)?)?;
            }
            // Keep going: the reader skips what wasn't read.
            Ok(true)
        })
        .map_err(fail)
}

/// The 7z archive in the installer: from its signature on.
fn archive_in(installer: &[u8]) -> Option<&[u8]> {
    // The signature and the format's major version.
    const START: &[u8] = b"7z\xbc\xaf\x27\x1c\x00";
    let at = installer.windows(START.len()).position(|w| w == START)?;
    Some(&installer[at..])
}

/// Where the archive's file `name` goes, if it's wanted. Only plain relative paths: nothing
/// may land outside the folder.
fn target(name: &str) -> Option<PathBuf> {
    use std::path::Component;
    let path = PathBuf::from(name.replace('\\', "/").strip_prefix(INSIDE)?);
    let plain = path.components().all(|c| matches!(c, Component::Normal(_)));
    let named = !path.as_os_str().is_empty();
    let unwanted = UNWANTED.iter().any(|u| path == Path::new(u));
    (plain && named && !unwanted).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firefox_comes_from_mozilla() {
        assert_eq!(
            url(None),
            format!("https://archive.mozilla.org/pub/firefox/releases/{VERSION}/win64/en-US/Firefox%20Setup%20{VERSION}.exe")
        );
        assert_eq!(
            url(Some("http://127.0.0.1:8000/")),
            format!("http://127.0.0.1:8000/Firefox%20Setup%20{VERSION}.exe")
        );
        // What `update-firefox.ps1` writes here must be usable.
        assert!(VERSION.split('.').all(|n| n.parse::<u32>().is_ok()));
        assert!(SHA256.len() == 64 && SHA256.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(SHA256, SHA256.to_lowercase());
    }

    #[test]
    fn only_firefox_itself_is_unpacked() {
        assert_eq!(target("core/firefox.exe"), Some("firefox.exe".into()));
        assert_eq!(
            target("core\\browser\\omni.ja"),
            Some(Path::new("browser").join("omni.ja"))
        );
        for left_out in [
            "setup.exe",
            "core/",
            "core/updater.exe",
            "core/../evil.exe",
            "core/C:/evil.exe",
            "core//evil.exe",
        ] {
            assert_eq!(target(left_out), None, "{left_out}");
        }
    }

    #[test]
    fn the_archive_is_found_behind_the_program() {
        assert_eq!(
            archive_in(b"MZ 7z\xbc\xaf\x27\x1c! 7z\xbc\xaf\x27\x1c\x00rest"),
            Some(&b"7z\xbc\xaf\x27\x1c\x00rest"[..])
        );
        assert_eq!(archive_in(b"MZ nothing"), None);
        let dir = std::env::temp_dir().join("browser-gecko-never-made");
        assert!(unpack(b"MZ nothing", &dir).is_err());
        assert!(unpack(b"MZ 7z\xbc\xaf\x27\x1c\x00\x04 cut short", &dir).is_err());
        assert!(!dir.exists());
    }

    /// The whole installer: `BROWSER_GECKO_INSTALLER` names the downloaded file. What it
    /// unpacks stays if `BROWSER_GECKO_UNPACK_TO` names a folder for it (CI runs it next).
    #[test]
    #[ignore = "needs the Firefox installer"]
    fn gecko_installer() {
        let file = std::env::var_os("BROWSER_GECKO_INSTALLER").expect("BROWSER_GECKO_INSTALLER");
        let bytes = std::fs::read(file).unwrap();
        assert_eq!(crate::update::sha256_hex(&bytes), SHA256);
        let keep = std::env::var_os("BROWSER_GECKO_UNPACK_TO").map(PathBuf::from);
        let dir = keep.clone().unwrap_or_else(|| {
            std::env::temp_dir().join(format!("browser-gecko-{}", std::process::id()))
        });
        unpack(&bytes, &dir).unwrap();
        for file in ["firefox.exe", "xul.dll", "omni.ja", "browser/omni.ja"] {
            assert!(dir.join(file).is_file(), "no {file}");
        }
        assert!(!dir.join("updater.exe").exists());
        if keep.is_none() {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
