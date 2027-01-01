//! The folder an engine keeps sites' data in: one helper uses it at a time.
use std::{
    fs::File,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::Context;

/// How long to wait for the previous helper to let go of the profile.
const LIMIT: Duration = Duration::from_secs(8);

/// Where engine `id` keeps its profile. The environment variable `over` names another
/// place, for tests.
pub(crate) fn dir(id: &str, over: &str) -> anyhow::Result<PathBuf> {
    if let Some(dir) = std::env::var_os(over) {
        return Ok(dir.into());
    }
    let data = crate::session::local_data_dir().context("no data folder")?;
    Ok(data.join(id))
}

/// Take hold of profile `dir` for engine `name`, for as long as the file is open.
pub(crate) fn hold(dir: &Path, name: &str) -> anyhow::Result<File> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating the {name} profile"))?;
    let until = Instant::now() + LIMIT;
    loop {
        // The previous helper holds it until its engine has closed.
        let held = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(dir.join("browser.lock"));
        match held {
            Ok(file) => return Ok(file),
            Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => anyhow::bail!("another browser window is using the {name} profile"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_has_one_user_at_a_time() {
        let dir = std::env::temp_dir().join(format!("browser-profile-{}", std::process::id()));
        let held = hold(&dir, "test").unwrap();
        let waiting = {
            let dir = dir.clone();
            std::thread::spawn(move || hold(&dir, "test").is_ok())
        };
        std::thread::sleep(Duration::from_millis(150));
        assert!(!waiting.is_finished());
        drop(held);
        assert!(waiting.join().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
