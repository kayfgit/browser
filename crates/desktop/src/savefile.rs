//! Saving the browser's own files (session, settings, saved pages, `:ai` chats) so that a
//! crash or power cut in the middle never leaves a cut-off or empty one: the new version
//! is written beside the old one, then takes its name in a single step.

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

/// Replace the file at `path` with `text`, creating its folder if needed.
pub(crate) fn write(path: &Path, text: &str) -> std::io::Result<()> {
    static SAVES: AtomicU32 = AtomicU32::new(0);
    // Of a linked file, replace what it links to, not the link.
    let path = &std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    // Named after this process too: two browsers may save the same file at once.
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    let save = SAVES.fetch_add(1, Ordering::Relaxed);
    name.push(format!(".{}-{save}.tmp", std::process::id()));
    let new = path.with_file_name(name);
    let result = write_through(&new, text).and_then(|()| {
        // A program holding the old file (a backup, an antivirus) can forbid replacing it
        // but allow writing to it. That beats losing the save. Only here, with the new
        // version safely on disk: a full disk must leave the old file alone.
        std::fs::rename(&new, path).or_else(|_| write_through(path, text))
    });
    let _ = std::fs::remove_file(&new);
    result
}

/// Write a file and wait until it's on the disk. Without that, a power cut soon after can
/// leave the new name on an empty file.
fn write_through(path: &Path, text: &str) -> std::io::Result<()> {
    let mut file = std::fs::File::create(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

/// [`write()`], for files where there's nobody to tell about a failure: it goes to the log.
pub(crate) fn write_or_log(path: &Path, text: &str) {
    if let Err(e) = write(path, text) {
        crate::journal::log("save", format!("FAILED to write {}: {e}", path.display()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("browser-save-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn saves_into_a_new_folder_and_leaves_nothing_else_behind() {
        let dir = folder("new");
        let path = dir.join("deeper").join("a.toml");
        write(&path, "one").unwrap();
        write(&path, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two");
        assert_eq!(names(path.parent().unwrap()), ["a.toml"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Stopping at any moment must leave a whole file, so nobody may ever see part of one.
    #[test]
    fn the_file_is_whole_at_every_moment() {
        let dir = folder("whole");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.toml");
        let (a, b) = ("a".repeat(300_000), "b".repeat(200_000));
        std::fs::write(&path, &a).unwrap();
        let done = AtomicBool::new(false);
        std::thread::scope(|s| {
            let reader = s.spawn(|| {
                let mut seen = 0;
                while !done.load(Ordering::Relaxed) {
                    let Ok(text) = std::fs::read_to_string(&path) else {
                        continue;
                    };
                    if text != a && text != b {
                        return Err(text.len());
                    }
                    seen += 1;
                }
                Ok(seen)
            });
            for _ in 0..60 {
                write(&path, &b).unwrap();
                write(&path, &a).unwrap();
            }
            done.store(true, Ordering::Relaxed);
            let seen = reader.join().unwrap();
            assert!(matches!(seen, Ok(1..)), "saw part of a file: {seen:?}");
        });
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_save_keeps_the_old_file() {
        let dir = folder("failed");
        // A folder in the file's place can't be replaced.
        let path = dir.join("a.toml");
        std::fs::create_dir_all(path.join("inside")).unwrap();
        assert!(write(&path, "text").is_err());
        assert_eq!(names(&dir), ["a.toml"]);
        assert!(path.join("inside").is_dir());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Settings kept in a dotfiles folder and linked into place stay linked.
    #[test]
    fn a_linked_file_stays_a_link() {
        let dir = folder("link");
        std::fs::create_dir_all(&dir).unwrap();
        let (real, link) = (dir.join("real.toml"), dir.join("config.toml"));
        std::fs::write(&real, "old").unwrap();
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&real, &link);
        #[cfg(not(windows))]
        let made = std::os::unix::fs::symlink(&real, &link);
        // Windows only lets administrators and developer mode make links.
        if made.is_ok() {
            write(&link, "new").unwrap();
            assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
            assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A backup or antivirus tool can hold a file so that it can't be replaced, only
    /// written to. The save must still land.
    #[cfg(windows)]
    #[test]
    fn a_file_another_program_holds_open_is_still_saved() {
        use std::os::windows::fs::OpenOptionsExt;
        const SHARE_READ_WRITE: u32 = 1 | 2;
        let dir = folder("held");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.toml");
        std::fs::write(&path, "a longer old text").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ_WRITE)
            .open(&path)
            .unwrap();
        write(&path, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(names(&dir), ["a.toml"]);
        drop(held);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "prints how long a save takes on this computer"]
    fn time_a_save() {
        let dir = folder("time");
        let text = "x".repeat(20_000);
        let start = std::time::Instant::now();
        for _ in 0..200 {
            write(&dir.join("a.toml"), &text).unwrap();
        }
        println!("{:?} per save", start.elapsed() / 200);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
