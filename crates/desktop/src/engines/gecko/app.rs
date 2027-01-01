//! Our own small app on Firefox's engine: the files in `app/`, and putting them where
//! `firefox.exe -app` finds them.
//!
//! They go into a folder inside Firefox's own, because the processes pages run in may read
//! nothing else on the disk. The folder is named after its contents, so browsers of two
//! versions sharing a Firefox never change files under each other.
use std::{
    hash::{Hash, Hasher},
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::{bail, Context};

macro_rules! files {
    ($($path:literal),+ $(,)?) => {
        &[$(($path, include_str!(concat!("app/", $path)))),+]
    };
}

/// Every file of the app, by its path inside the folder.
const FILES: &[(&str, &str)] = files![
    "application.ini",
    "chrome.manifest",
    "content/PageChild.sys.mjs",
    "content/PageParent.sys.mjs",
    "content/boot.js",
    "content/boot.xhtml",
    "content/dialogs.sys.mjs",
    "content/frame.js",
    "content/host.sys.mjs",
    "content/link.sys.mjs",
    "content/page.css",
    "content/page.js",
    "content/page.xhtml",
    "content/view.sys.mjs",
    "content/windows.sys.mjs",
];
/// This app's settings, which follow Firefox's own in one file.
const SETTINGS: &str = include_str!("app/defaults/preferences/host.js");
/// Where Firefox keeps its own, inside `browser/omni.ja`.
const FIREFOX_SETTINGS: &str = "defaults/preferences/firefox.js";

/// Put the app into the folder of `firefox` (the executable) unless it's there already.
/// Returns its `application.ini`.
pub(super) fn prepare(firefox: &Path) -> anyhow::Result<PathBuf> {
    let firefox = firefox.parent().context("Firefox's folder")?;
    let version = std::fs::read_to_string(firefox.join("application.ini"))
        .ok()
        .and_then(|ini| version_in(&ini).map(str::to_string))
        .with_context(|| format!("{} isn't a Firefox", firefox.display()))?;
    let build = build_id(&version);
    let folder = firefox.join(format!("browser-app-{build}"));
    let ini = folder.join("application.ini");
    if ini.is_file() {
        return Ok(ini);
    }
    let omni = std::fs::read(firefox.join("browser").join("omni.ja"))
        .context("reading Firefox's own settings")?;
    let defaults = entry(&omni, FIREFOX_SETTINGS).context("finding Firefox's own settings")?;
    let defaults = String::from_utf8(defaults).context("Firefox's own settings")?;

    // Under another name first, so a half-written app is never run.
    let partial = firefox.join(format!(".browser-app-{build}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&partial);
    let write = |path: &str, text: &str| -> std::io::Result<()> {
        let path = partial.join(path);
        std::fs::create_dir_all(path.parent().unwrap_or(&partial))?;
        std::fs::write(path, text)
    };
    let all = || -> std::io::Result<()> {
        for (path, text) in FILES {
            let text = text
                .replace("@VERSION@", &version)
                .replace("@BUILD@", &build);
            write(path, &text)?;
        }
        write(
            "defaults/preferences/prefs.js",
            &format!("{defaults}\n{SETTINGS}"),
        )
    };
    all().with_context(|| format!("writing to {}", firefox.display()))?;
    if std::fs::rename(&partial, &folder).is_err() {
        // Another browser may have been first with the very same files.
        let _ = std::fs::remove_dir_all(&partial);
        anyhow::ensure!(ini.is_file(), "couldn't write to {}", firefox.display());
    }
    Ok(ini)
}

/// The app's build number: 14 digits that change with the files. Firefox keeps compiled
/// scripts between runs for as long as the number stays the same.
fn build_id(version: &str) -> String {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    (version, FILES, SETTINGS).hash(&mut hash);
    format!("{:014}", hash.finish() % 100_000_000_000_000)
}

/// `Version` in a Firefox `application.ini`.
fn version_in(ini: &str) -> Option<&str> {
    let version = ini.lines().find_map(|l| l.strip_prefix("Version="))?.trim();
    let plain = version
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.');
    (plain && !version.is_empty()).then_some(version)
}

/// The file `name` in a Firefox archive (`omni.ja`). It's a zip with its directory moved to
/// the front, which ordinary zip readers refuse.
fn entry(zip: &[u8], name: &str) -> anyhow::Result<Vec<u8>> {
    let part = |at: usize, len: usize| {
        let end = at.checked_add(len).context("a broken archive")?;
        zip.get(at..end).context("a broken archive")
    };
    let u16_at = |at| anyhow::Ok(u16::from_le_bytes(part(at, 2)?.try_into()?) as usize);
    let u32_at = |at| anyhow::Ok(u32::from_le_bytes(part(at, 4)?.try_into()?) as usize);
    let end = zip
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .context("not an archive")?;
    let mut at = u32_at(end + 16)?;
    for _ in 0..u16_at(end + 10)? {
        anyhow::ensure!(part(at, 4)? == b"PK\x01\x02", "a broken archive");
        let (method, packed, size) = (u16_at(at + 10)?, u32_at(at + 20)?, u32_at(at + 24)?);
        let (name_len, extra, comment) = (u16_at(at + 28)?, u16_at(at + 30)?, u16_at(at + 32)?);
        if part(at + 46, name_len)? != name.as_bytes() {
            at += 46 + name_len + extra + comment;
            continue;
        }
        let local = u32_at(at + 42)?;
        let start = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
        let data = part(start, packed)?;
        return match method {
            0 => Ok(data.to_vec()),
            8 => {
                let mut out = Vec::with_capacity(size.min(64 << 20));
                flate2::read::DeflateDecoder::new(data).read_to_end(&mut out)?;
                Ok(out)
            }
            other => bail!("{name} is packed in an unknown way ({other})"),
        };
    }
    bail!("no {name}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// An archive laid out as Firefox's are: the directory first, then the files.
    fn omni(files: &[(&str, &str, bool)]) -> Vec<u8> {
        let packed: Vec<Vec<u8>> = files
            .iter()
            .map(|(_, text, deflate)| {
                if !deflate {
                    return text.as_bytes().to_vec();
                }
                let mut out = flate2::write::DeflateEncoder::new(Vec::new(), Default::default());
                out.write_all(text.as_bytes()).unwrap();
                out.finish().unwrap()
            })
            .collect();
        let directory: usize = files.iter().map(|(name, ..)| 46 + name.len()).sum();
        let (mut central, mut local) = (Vec::new(), Vec::new());
        for ((name, text, deflate), data) in files.iter().zip(&packed) {
            let method = if *deflate { 8u16 } else { 0 };
            let at = (4 + directory + local.len()) as u32;
            let mut head = [0u8; 46];
            head[..4].copy_from_slice(b"PK\x01\x02");
            head[10..12].copy_from_slice(&method.to_le_bytes());
            head[20..24].copy_from_slice(&(data.len() as u32).to_le_bytes());
            head[24..28].copy_from_slice(&(text.len() as u32).to_le_bytes());
            head[28..30].copy_from_slice(&(name.len() as u16).to_le_bytes());
            head[42..46].copy_from_slice(&at.to_le_bytes());
            central.extend_from_slice(&head);
            central.extend_from_slice(name.as_bytes());
            let mut head = [0u8; 30];
            head[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
            local.extend_from_slice(&head);
            local.extend_from_slice(name.as_bytes());
            local.extend_from_slice(data);
        }
        let mut out = vec![0u8; 4];
        out.extend(central);
        out.extend(local);
        let mut end = [0u8; 22];
        end[..4].copy_from_slice(b"PK\x05\x06");
        end[10..12].copy_from_slice(&(files.len() as u16).to_le_bytes());
        end[16..20].copy_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&end);
        out
    }

    #[test]
    fn files_are_read_out_of_firefoxs_archives() {
        let zip = omni(&[("a.txt", "plain", false), ("b/c.js", "packed packed", true)]);
        assert_eq!(entry(&zip, "a.txt").unwrap(), b"plain");
        assert_eq!(entry(&zip, "b/c.js").unwrap(), b"packed packed");
        assert!(entry(&zip, "c.js").is_err());
        assert!(entry(b"no archive at all", "a.txt").is_err());
        // Cut short: an error, never a panic.
        for len in 0..zip.len() {
            let _ = entry(&zip[zip.len() - len..], "b/c.js");
        }
    }

    #[test]
    fn the_app_is_written_once_with_firefoxs_settings_before_ours() {
        let firefox = std::env::temp_dir().join(format!("browser-app-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&firefox);
        std::fs::create_dir_all(firefox.join("browser")).unwrap();
        let exe = firefox.join("firefox.exe");
        assert!(prepare(&exe).is_err(), "no Firefox there yet");
        std::fs::write(
            firefox.join("application.ini"),
            "[App]\r\nName=Firefox\r\nVersion=162.0.2\r\n",
        )
        .unwrap();
        let defaults = omni(&[(FIREFOX_SETTINGS, "pref(\"theirs\", 1);", true)]);
        std::fs::write(firefox.join("browser").join("omni.ja"), defaults).unwrap();

        let ini = prepare(&exe).unwrap();
        let text = std::fs::read_to_string(&ini).unwrap();
        assert!(
            text.contains("Version=162.0.2") && !text.contains("=@"),
            "{text}"
        );
        let folder = ini.parent().unwrap();
        let settings =
            std::fs::read_to_string(folder.join("defaults/preferences/prefs.js")).unwrap();
        let (theirs, ours) = (
            settings.find("\"theirs\""),
            settings.find("app.update.auto"),
        );
        assert!(theirs.is_some() && theirs < ours);
        assert!(folder.join("content").join("view.sys.mjs").is_file());
        // The second time there's nothing to write, nor to read.
        std::fs::remove_file(firefox.join("browser").join("omni.ja")).unwrap();
        assert_eq!(prepare(&exe).unwrap(), ini);
        let _ = std::fs::remove_dir_all(&firefox);
    }

    /// A new file in `app/` that isn't listed would be missing from the app.
    #[test]
    fn every_file_of_the_app_is_listed() {
        fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                if entry.path().is_dir() {
                    walk(&entry.path(), found);
                } else {
                    found.push(entry.path());
                }
            }
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/engines/gecko/app");
        let mut found = Vec::new();
        walk(&root, &mut found);
        for path in found {
            let name = path.strip_prefix(&root).unwrap();
            let name = name.to_string_lossy().replace('\\', "/");
            assert!(
                name == "defaults/preferences/host.js" || FILES.iter().any(|(f, _)| *f == name),
                "{name} isn't in FILES"
            );
        }
    }

    #[test]
    fn the_build_number_follows_the_version() {
        assert_eq!(build_id("162.0").len(), 14);
        assert_eq!(build_id("162.0"), build_id("162.0"));
        assert_ne!(build_id("162.0"), build_id("163.0"));
        assert_eq!(
            version_in("Name=x\nVersion=140.1.0esr\n"),
            Some("140.1.0esr")
        );
        assert_eq!(version_in("Version=../x\n"), None);
    }
}
