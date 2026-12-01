//! Session persistence: save the open tabs + UI state on exit and restore them
//! on the next launch, so reopening the browser comes back exactly as it was.
//!
//! Stored as TOML next to the config dir. Only restorable tabs are saved — web
//! pages (open/nojs/research), engine-free read tabs (re-fetched), and terminals
//! (reopened fresh). Internal `browser://` pages and the `:error(s)` log are
//! session-specific and skipped.
//!
//! The same [`Session`] shape is also what a **profile** is (`:saveprofile work`):
//! the unnamed session lives in `session.toml`, each named profile in
//! `profiles/<key>.toml`, and the `:scratch` stash in `scratch.toml`. See
//! [`crate::profiles`] for the switching logic.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// A persisted browsing session.
#[derive(Serialize, Deserialize)]
pub struct Session {
    /// Display name of the profile this file holds, as the user typed it
    /// (`:saveprofile Work Stuff`). Empty for the unnamed default session and for
    /// files written before profiles existed; the file NAME is the canonical key
    /// (see [`profile_key`]), this is only what's shown in `:profiles`.
    #[serde(default)]
    pub name: String,
    pub zoom: f64,
    /// Web-content zoom (page scale inside web tabs), separate from the chrome
    /// [`zoom`](Self::zoom). `default` (1.0) for sessions written before it existed.
    #[serde(default = "default_content_zoom")]
    pub content_zoom: f64,
    pub nojs: bool,
    /// Whether the pages' scrollbars are hidden (`:scrollbar`). Unlike the other
    /// page-feature toggles (mute/css/video — deliberately session-only), hiding
    /// scrollbars is a lasting preference, so it survives `:w`. `default` (shown)
    /// for sessions written before it existed.
    #[serde(default)]
    pub no_scrollbar: bool,
    /// Whether ad blocking is on: `"ubo"` (on, the default) or `"off"`. Older sessions may
    /// hold the retired `"native"` mode, which reads as on. (They may also carry
    /// `adblock` and `adblock_prev` keys; both are ignored.)
    #[serde(default = "default_adblock_mode")]
    pub adblock_mode: String,
    pub search_template: String,
    pub term_command: Vec<String>,
    /// Index of the focused tab within `tabs`.
    pub active: usize,
    /// Visited URLs (most-recent first) for command-bar autocomplete. Must stay
    /// before the `window`/`tabs` tables (TOML: values precede tables).
    #[serde(default)]
    pub history: Vec<String>,
    /// Visit times (Unix-epoch seconds) parallel to `history`. `default` (empty) for
    /// sessions written before time-stamping; realigned to `history` on load, with
    /// missing entries treated as time-unknown. Keep adjacent to `history` and before
    /// the `window`/`tabs` tables (TOML: scalar arrays precede tables).
    #[serde(default)]
    pub history_at: Vec<u64>,
    /// The pane/split layout: one encoded string per tab-strip window (see
    /// `panes::encode_entry`), with leaf numbers indexing into `tabs`. Empty for sessions
    /// without splits or written by older builds — then each tab restores standalone. Must
    /// stay before the `window`/`tabs` tables (TOML: values precede tables).
    #[serde(default)]
    pub windows: Vec<String>,
    /// Last window geometry (outer position + inner size). `None` for sessions
    /// written before this was tracked.
    #[serde(default)]
    pub window: Option<WindowGeom>,
    /// The browser's other windows (`:detach`, `:newwindow`), each owning some of the
    /// `windows` entries. Empty for one window and for older sessions; an older build
    /// reading a newer file ignores it and reopens every entry in the first window.
    #[serde(default)]
    pub frames: Vec<FrameSave>,
    // NOTE: keep this last — TOML requires array-of-tables fields after scalars/tables.
    pub tabs: Vec<SavedTab>,
}

impl Session {
    /// This session without its tabs, splits and extra windows: what a launch restores
    /// with `session.restore_on_launch` off (window size, history, search engine and
    /// the rest of the state still come back).
    pub fn without_tabs(mut self) -> Self {
        self.tabs.clear();
        self.windows.clear();
        self.frames.clear();
        self.active = 0;
        self
    }
}

/// Saved window placement: outer position `(x, y)` and inner size `(w, h)`, in
/// physical pixels.
#[derive(Serialize, Deserialize)]
pub struct WindowGeom {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

/// A browser window other than the first, as `:w` saves it: its placement, which of
/// `Session::windows` it holds, and (detached) where its tabs came from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FrameSave {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    /// Its tab-strip entries, as positions in `Session::windows`.
    #[serde(default)]
    pub entries: Vec<usize>,
    /// A detached window's origin: the window its tabs came from (0 = the first,
    /// `n` = `frames[n - 1]`) and their place in its strip.
    #[serde(default)]
    pub origin_window: Option<usize>,
    #[serde(default)]
    pub origin_index: usize,
}

/// One saved tab: how it was opened (`open` | `nojs` | `research` | `read` |
/// `term`) and the address to reopen it at (unused for `term`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedTab {
    /// Concrete provider; old sessions used WebView2. Native tabs ignore this field.
    #[serde(default = "default_provider")]
    pub provider: String,
    pub kind: String,
    #[serde(default)]
    pub url: String,
    /// `term` only: the shell's last known working directory (via shell-integration
    /// OSC 9;9 / OSC 7 — a WSL path re-enters WSL on restore). Empty = unknown,
    /// the shell reopens in its default directory.
    #[serde(default)]
    pub cwd: String,
}

pub fn default_provider() -> String {
    "webview2".into()
}

/// Serde default for [`Session::content_zoom`]: 100% (no page scaling) for
/// sessions written before content zoom was split from the chrome zoom.
fn default_content_zoom() -> f64 {
    1.0
}

/// Serde default for [`Session::adblock_mode`]: the uBlock Origin extension.
fn default_adblock_mode() -> String {
    "ubo".to_string()
}

/// The app data directory: `%APPDATA%\browser\data` on Windows, the XDG data dir
/// elsewhere. Everything below lives in it.
fn data_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "browser").map(|d| d.data_dir().to_path_buf())
}

/// The machine-local data directory: `%LOCALAPPDATA%\browser\data` on Windows. For
/// bulky, rebuildable state that shouldn't roam with the user profile (the WebView2
/// profile and caches, the unpacked bundled extensions).
pub fn local_data_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "browser").map(|d| d.data_local_dir().to_path_buf())
}

/// `<data>/session.toml` — the unnamed default session (the one you get when no
/// profile is active).
pub fn session_path() -> Option<PathBuf> {
    data_dir().map(|d| d.join("session.toml"))
}

/// `<data>/profiles` — one `<key>.toml` per named profile.
fn profiles_dir() -> Option<PathBuf> {
    data_dir().map(|d| d.join("profiles"))
}

/// `<data>/scratch.toml` — where `:scratch` parks the layout it wiped, and where
/// the scratch layout itself is written when you leave it (so an accidental toggle
/// is recoverable). Deliberately NOT in `profiles/`, so it can't collide with a
/// user profile or show up in `:profiles`.
pub fn scratch_path() -> Option<PathBuf> {
    data_dir().map(|d| d.join("scratch.toml"))
}

/// `<data>/scratch-cli.toml` — the throwaway slate a `--scratch` LAUNCH uses. A
/// deliberately separate file from [`scratch_path`]: `--scratch` exists so a dev
/// build can be poked at without risking real data, and sharing the file would let a
/// test run's `:w` wipe the layout you parked with the `:scratch` command.
pub fn cli_scratch_path() -> Option<PathBuf> {
    data_dir().map(|d| d.join("scratch-cli.toml"))
}

/// The canonical on-disk key for a profile name: lowercase, spaces folded to `-`,
/// and anything that isn't alphanumeric/`-`/`_` dropped — so "Work Stuff", "work
/// stuff" and "Work-Stuff" all address the same profile. Empty if the name has no
/// usable characters (the caller rejects that).
pub fn profile_key(name: &str) -> String {
    let mut key = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            key.push(c.to_ascii_lowercase());
        } else if (c == '-' || c == '_' || c.is_whitespace()) && !key.ends_with('-') {
            key.push('-');
        }
    }
    key.trim_matches('-').to_string()
}

/// Path of the named profile's file, or `None` if the name is unusable / there's
/// no data dir.
pub fn profile_path(name: &str) -> Option<PathBuf> {
    let key = profile_key(name);
    if key.is_empty() {
        return None;
    }
    profiles_dir().map(|d| d.join(format!("{key}.toml")))
}

/// Whether a profile with this name exists on disk.
pub fn profile_exists(name: &str) -> bool {
    profile_path(name).is_some_and(|p| p.is_file())
}

/// Every saved profile's display name, sorted. A file whose `name` is empty (an
/// older or hand-made file) falls back to its filename key, so nothing is hidden.
pub fn list_profiles() -> Vec<String> {
    let Some(dir) = profiles_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "toml"))
        .filter_map(|e| {
            let stem = e.path().file_stem()?.to_string_lossy().into_owned();
            let name = std::fs::read_to_string(e.path())
                .ok()
                .and_then(|s| toml::from_str::<Session>(&s).ok())
                .map(|s| s.name)
                .filter(|n| !n.trim().is_empty());
            Some(name.unwrap_or(stem))
        })
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

/// Delete a profile's file. `true` if one was there.
pub fn delete_profile(name: &str) -> bool {
    profile_path(name).is_some_and(|p| std::fs::remove_file(p).is_ok())
}

/// `<file>.bak` beside a session file: the last version of it that had tabs.
pub fn backup_path(path: &std::path::Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".bak");
    path.with_file_name(name)
}

/// Write a session to an explicit path, creating the directory (best-effort;
/// failures are ignored, like the config writer).
pub fn save_to(path: &std::path::Path, session: &Session) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Keep the version being replaced as `<file>.bak` — but only when it HAD tabs, so
    // a run of empty saves can't push the last real layout out of the backup — unless
    // `session.backup` is off.
    let old_tabs = load_from(path).map(|old| old.tabs.len());
    let backed_up = old_tabs.is_some_and(|n| n > 0)
        && crate::config::live().setting("session.backup")
        && std::fs::copy(path, backup_path(path)).is_ok();
    let result = toml::to_string(session)
        .map_err(|e| e.to_string())
        .and_then(|text| std::fs::write(path, text).map_err(|e| e.to_string()));
    crate::journal::log(
        "session",
        match result {
            Ok(()) => format!(
                "wrote {} tabs ({} windows) to {} (replaced {} tabs{})",
                session.tabs.len(),
                session.windows.len(),
                path.display(),
                old_tabs.map_or("no file".into(), |n| n.to_string()),
                if backed_up {
                    ", previous kept as .bak"
                } else {
                    ""
                }
            ),
            Err(e) => format!("FAILED to write {}: {e}", path.display()),
        },
    );
}

/// Read a session from an explicit path, or `None` if it isn't there / won't parse.
/// A file that exists but won't parse is logged: that's a lost session otherwise.
pub fn load_from(path: &std::path::Path) -> Option<Session> {
    let text = std::fs::read_to_string(path).ok()?;
    match toml::from_str::<Session>(&text) {
        Ok(s) => Some(s),
        Err(e) => {
            crate::journal::log(
                "session",
                format!("could not parse {}: {e}", path.display()),
            );
            None
        }
    }
}

/// Log that a session was loaded from `path` to be applied (`why`: launch, profile
/// switch, …), with its size.
pub fn log_load(why: &str, path: Option<&std::path::Path>, s: Option<&Session>) {
    let path = path.map(|p| p.display().to_string()).unwrap_or_default();
    crate::journal::log(
        "session",
        match s {
            Some(s) => format!(
                "{why}: loaded {} tabs ({} windows, active {}) from {path}",
                s.tabs.len(),
                s.windows.len(),
                s.active
            ),
            None => format!("{why}: nothing loaded from {path} (missing or unreadable)"),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_roundtrip() {
        // The `tabs` array-of-tables must serialize after the scalar fields, or
        // TOML rejects it — this guards that ordering.
        let s = Session {
            name: "Work".into(),
            zoom: 1.2,
            content_zoom: 1.1,
            nojs: true,
            no_scrollbar: true,
            adblock_mode: "off".into(),
            search_template: "https://example.com/?q=%s".into(),
            term_command: vec!["nu".into()],
            active: 1,
            history: vec!["https://example.com/".into()],
            history_at: vec![1_700_000_000],
            windows: vec!["R0.5000(0|1)".into()],
            window: Some(WindowGeom {
                x: 40,
                y: 60,
                w: 1280,
                h: 800,
            }),
            frames: vec![FrameSave {
                x: 900,
                y: 100,
                w: 640,
                h: 480,
                entries: vec![1],
                origin_window: Some(0),
                origin_index: 1,
            }],
            tabs: vec![
                SavedTab {
                    provider: default_provider(),
                    kind: "open".into(),
                    url: "https://a.test/".into(),
                    cwd: String::new(),
                },
                SavedTab {
                    provider: default_provider(),
                    kind: "term".into(),
                    url: String::new(),
                    cwd: "C:\\projects\\browser".into(),
                },
            ],
        };
        let text = toml::to_string(&s).expect("serialize");
        let back: Session = toml::from_str(&text).expect("deserialize");
        assert_eq!(back.name, "Work");
        assert!(back.no_scrollbar);
        assert_eq!(back.adblock_mode, "off");
        assert_eq!(back.tabs.len(), 2);
        assert_eq!(back.active, 1);
        let g = back.window.expect("window geom");
        assert_eq!((g.x, g.y, g.w, g.h), (40, 60, 1280, 800));
        assert_eq!(back.tabs[0].url, "https://a.test/");
        assert_eq!(back.tabs[1].kind, "term");
        assert_eq!(back.tabs[1].cwd, "C:\\projects\\browser");
        assert_eq!(back.windows, vec!["R0.5000(0|1)".to_string()]);
        // An extra window survives the trip, and an older file without one reads as none.
        assert_eq!(back.frames.len(), 1);
        assert_eq!(back.frames[0].entries, vec![1]);
        assert_eq!(back.frames[0].origin_window, Some(0));
        assert_eq!((back.frames[0].x, back.frames[0].w), (900, 640));
        let old = text.replace("[[frames]]", "[[unused]]");
        assert!(toml::from_str::<Session>(&old)
            .expect("old file")
            .frames
            .is_empty());
    }

    fn session_with(urls: &[&str]) -> Session {
        Session {
            name: String::new(),
            zoom: 1.0,
            content_zoom: 1.0,
            nojs: false,
            no_scrollbar: false,
            adblock_mode: "ubo".into(),
            search_template: "https://example.com/?q=%s".into(),
            term_command: vec!["nu".into()],
            active: 0,
            history: Vec::new(),
            history_at: Vec::new(),
            windows: Vec::new(),
            window: None,
            frames: Vec::new(),
            tabs: urls
                .iter()
                .map(|u| SavedTab {
                    provider: default_provider(),
                    kind: "open".into(),
                    url: (*u).into(),
                    cwd: String::new(),
                })
                .collect(),
        }
    }

    fn urls(path: &std::path::Path) -> Vec<String> {
        load_from(path)
            .expect("readable session")
            .tabs
            .into_iter()
            .map(|t| t.url)
            .collect()
    }

    #[test]
    fn a_launch_without_restoring_keeps_everything_but_the_tabs() {
        let mut s = session_with(&["https://a.test/", "https://b.test/"]);
        s.active = 1;
        s.windows = vec!["0".into()];
        s.history = vec!["https://a.test/".into()];
        s.window = Some(WindowGeom {
            x: 1,
            y: 2,
            w: 800,
            h: 600,
        });
        let s = s.without_tabs();
        assert!(s.tabs.is_empty() && s.windows.is_empty() && s.frames.is_empty());
        assert_eq!(s.active, 0);
        assert_eq!(s.history, ["https://a.test/"]);
        assert_eq!(s.search_template, "https://example.com/?q=%s");
        assert!(s.window.is_some());
    }

    #[test]
    fn overwriting_a_session_keeps_a_backup_of_the_last_one_with_tabs() {
        let dir = std::env::temp_dir().join(format!("browser-session-bak-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("session.toml");
        save_to(
            &path,
            &session_with(&["https://a.test/", "https://b.test/"]),
        );
        // Nothing to back up on the first write.
        assert!(!backup_path(&path).exists());
        // An empty layout written over it (what an update finishing mid-quit did)
        // leaves the tabs recoverable from the backup.
        save_to(&path, &session_with(&[]));
        assert!(urls(&path).is_empty());
        assert_eq!(
            urls(&backup_path(&path)),
            ["https://a.test/", "https://b.test/"]
        );
        // A SECOND empty write (`:scratch` from the empty browser) must not
        // replace that backup with the empty file.
        save_to(&path, &session_with(&[]));
        assert_eq!(urls(&backup_path(&path)).len(), 2);
        // A real save afterwards moves the backup forward as usual.
        save_to(&path, &session_with(&["https://c.test/"]));
        save_to(&path, &session_with(&["https://d.test/"]));
        assert_eq!(urls(&backup_path(&path)), ["https://c.test/"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_tab_cwd_defaults_for_old_sessions() {
        // Sessions written before terminal-cwd tracking have no `cwd` key.
        let tab: SavedTab = toml::from_str("kind = \"term\"").expect("deserialize");
        assert_eq!(tab.cwd, "");
        assert_eq!(tab.provider, "webview2");
    }

    #[test]
    fn saved_tab_preserves_an_unavailable_provider() {
        let tab: SavedTab =
            toml::from_str("kind = 'research'\nurl = 'https://example.org'\nprovider = 'servo'")
                .unwrap();
        let restored: SavedTab = toml::from_str(&toml::to_string(&tab).unwrap()).unwrap();
        assert_eq!(restored.provider, "servo");
        assert_eq!(restored.kind, "research");
        assert_eq!(restored.url, "https://example.org");
    }

    #[test]
    fn profile_key_folds_case_spaces_and_punctuation() {
        // Everything a user might type for the same profile lands on one file.
        assert_eq!(profile_key("Work"), "work");
        assert_eq!(profile_key("Work Stuff"), "work-stuff");
        assert_eq!(profile_key("  work   stuff  "), "work-stuff");
        assert_eq!(profile_key("Work-Stuff"), "work-stuff");
        assert_eq!(profile_key("work_stuff"), "work-stuff");
        // Path separators and other punctuation can't escape the profiles dir.
        assert_eq!(profile_key("../../etc/passwd"), "etcpasswd");
        assert_eq!(profile_key("a/b"), "ab");
        // A name with nothing usable in it has no key (rejected by the caller).
        assert_eq!(profile_key("!!!"), "");
        assert_eq!(profile_key(""), "");
    }
}
