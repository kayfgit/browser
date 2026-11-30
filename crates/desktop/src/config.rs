//! Persistent **customization** config — the user/AI-tunable settings that live
//! apart from the per-run [`session`](crate::session) (open tabs, window geometry).
//! This is the store the AI mutates to "mess with the browser": today it holds
//! command aliases; chrome appearance and keybinds will join it as those become
//! runtime-configurable.
//!
//! It is loaded once at startup, applied at runtime, and re-saved on every change.
//! The safety net is [`App::restore_defaults`](crate::App::restore_defaults) (the
//! `:restore` command and the `Ctrl+Alt+Shift+R` keyboard-hook chord), which resets
//! this whole file to defaults even if a bad customization has made the UI
//! unusable — the hook chord is caught below the keybind layer, so it works no
//! matter how keys get rebound later.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

/// All persisted customization. Every field is `#[serde(default)]` so older config
/// files (and a brand-new one) load cleanly, and so a single missing/garbled field
/// never discards the rest.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Config {
    /// Concrete provider for new web tabs. None preserves the legacy WebView2 default.
    #[serde(default)]
    pub(crate) engine: Option<String>,
    /// Command aliases: the word typed after `:` → the command line it expands to
    /// (e.g. `gh` → `open github.com`). Resolved before the built-in verbs in
    /// [`run_command`](crate::App::run_command). Sorted (BTreeMap) for stable
    /// listing/serialization.
    #[serde(default)]
    pub(crate) aliases: BTreeMap<String, String>,
    /// The user's changes to Kagi's bang list: their own bangs (which win over
    /// Kagi's for the same key) and the Kagi ones they switched off.
    #[serde(default)]
    pub(crate) bangs: browser_core::BangOverrides,
    /// Chrome appearance overrides (bar height + colours). Resolved into the live
    /// [`Theme`](crate::draw::Theme) by [`rebuild_theme`](crate::App::rebuild_theme).
    #[serde(default)]
    pub(crate) theme: ThemeConfig,
    /// `:te` terminal appearance overrides (font + colours). Resolved into the live
    /// [`TermStyle`](crate::pty_term::TermStyle) / terminal painter by
    /// [`rebuild_term_style`](crate::App::rebuild_term_style).
    #[serde(default)]
    pub(crate) term: TermConfig,
    /// The active profile's display name (`:profile work`), or `None` for the unnamed
    /// default session. Decides which session file `:w` writes and the next launch
    /// restores. Session STATE rather than customization, so
    /// [`restore_defaults`](crate::App::restore_defaults) preserves it — resetting your
    /// theme must not silently drop you into a different set of tabs.
    #[serde(default)]
    pub(crate) profile: Option<String>,
    /// True while `:scratch` (the clean-slate scratch profile) is active.
    #[serde(default)]
    pub(crate) scratch: bool,
    /// While [`scratch`](Self::scratch): the profile to return to when it's toggled
    /// off (`None` = the default session).
    #[serde(default)]
    pub(crate) scratch_return: Option<String>,
    /// The browser version last launched, so the first launch after an update can
    /// point at `:news`. State, not customization: [`restore_defaults`](crate::App::restore_defaults) keeps it.
    #[serde(default)]
    pub(crate) seen_version: Option<String>,
    /// Whether the one-time notice about the detailed diagnostic log (early
    /// development, see `journal`) has been shown. State, like `seen_version`.
    #[serde(default)]
    pub(crate) logging_notice_seen: bool,
    /// Whether the engine picker has been shown on a launch (`engines::picker`).
    /// State, like `seen_version`.
    #[serde(default)]
    pub(crate) engine_picker_seen: bool,
    /// What the browser does about updates: `notify` or `off`; unset is `auto`
    /// (download in the background, install on quit). See `:update`.
    #[serde(default)]
    pub(crate) update_mode: Option<String>,
    /// Before `update_mode`, `:update off` saved `false` here; still honoured.
    #[serde(default)]
    pub(crate) check_updates: Option<bool>,
    /// When the last update check ran (Unix seconds). State, like
    /// `seen_version`.
    #[serde(default)]
    pub(crate) update_checked_at: Option<u64>,
    /// Where downloads are saved (`:downloads dir`); unset is the Windows Downloads folder.
    #[serde(default)]
    pub(crate) download_dir: Option<PathBuf>,
    /// Plain link clicks open in a glance instead of following the link
    /// (`:glance clicks on`), like Zen browser. Off: only `q` hints and the
    /// right-click menu open one.
    #[serde(default)]
    pub(crate) glance_clicks: bool,
    /// The clickable buttons on the tab strip / sidebar (`:button`), in order. Unset
    /// is [`default_buttons`]; an empty list hides them (`:buttons off`).
    #[serde(default)]
    pub(crate) buttons: Option<Vec<Button>>,
    /// How wide read mode's text column is, in characters (`:readwidth`). Unset is
    /// [`DEFAULT_READ_WIDTH`]; `0` uses the whole pane.
    #[serde(default)]
    pub(crate) read_width: Option<u32>,
    /// The tab strip's optional behaviours (the `[tabs]` table). Each is one of the
    /// [`SETTINGS`], flipped with `:set` or by `:ai`.
    #[serde(default)]
    pub(crate) tabs: TabsConfig,
    /// Which optional engines are switched on (the `[engines]` table).
    #[serde(default)]
    pub(crate) engines: EnginesConfig,
    /// How the browser's own downloads behave (the `[network]` table).
    #[serde(default)]
    pub(crate) network: NetworkConfig,
    /// How the command bar behaves (the `[cmdline]` table).
    #[serde(default)]
    pub(crate) cmdline: CmdlineConfig,
    /// Detached windows (the `[windows]` table).
    #[serde(default)]
    pub(crate) windows: WindowsConfig,
    /// What the diagnostic log records beyond the basics (the `[log]` table).
    #[serde(default)]
    pub(crate) log: LogConfig,
}

/// The `[log]` table: optional parts of the diagnostic log (`journal`).
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct LogConfig {
    /// Which app is in front and which window holds the keyboard (`focus_trace`).
    #[serde(default)]
    pub(crate) focus: Option<bool>,
}

/// The `[windows]` table: detached windows (`:detach`).
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct WindowsConfig {
    /// `:detach` can move a tab into a window of its own.
    #[serde(default)]
    pub(crate) detach: Option<bool>,
    /// A tab dragged out of the window and let go detaches into a window of its own.
    #[serde(default)]
    pub(crate) drag_detach: Option<bool>,
}

/// The `[cmdline]` table: the command bar.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct CmdlineConfig {
    /// Right arrow at the end of the line fills in the gray suggestion.
    #[serde(default)]
    pub(crate) right_fills_suggestion: Option<bool>,
}

/// The `[network]` table: the browser's own downloads (updates, engine packages).
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct NetworkConfig {
    /// Downloads are fetched in pieces over several connections at once.
    #[serde(default)]
    pub(crate) parallel_downloads: Option<bool>,
}

/// The `[engines]` table. Servo is installed by downloading it (`:engine install
/// servo`), not by a setting; Trident ships with Windows, so it's a switch.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct EnginesConfig {
    /// Trident (Internet Explorer 11) can open pages.
    #[serde(default)]
    pub(crate) trident: Option<bool>,
    /// The engine picker opens once, on the first launch that has it.
    #[serde(default)]
    pub(crate) picker_on_launch: Option<bool>,
}

/// The `[tabs]` table. Unset fields take their [`SETTINGS`] default (all on).
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct TabsConfig {
    /// Restored tabs load only when first shown; off loads them all at launch.
    #[serde(default)]
    pub(crate) lazy_load: Option<bool>,
    /// A speaker on tabs playing sound (crossed out while muted).
    #[serde(default)]
    pub(crate) speaker: Option<bool>,
    /// Hovering a tab widens it and shows its close and mute buttons.
    #[serde(default)]
    pub(crate) hover_buttons: Option<bool>,
    /// Tabs off screen for a while go to sleep (see [`crate::sleep`]).
    #[serde(default)]
    pub(crate) sleep: Option<bool>,
    /// Tabs off screen much longer are unloaded, and reload when shown.
    #[serde(default)]
    pub(crate) unload: Option<bool>,
    /// Minutes off screen before a tab sleeps; unset is
    /// [`DEFAULT_SLEEP_MINS`](crate::sleep::DEFAULT_SLEEP_MINS).
    #[serde(default)]
    pub(crate) sleep_after: Option<u32>,
    /// Minutes off screen before a tab is unloaded; unset is
    /// [`DEFAULT_UNLOAD_MINS`](crate::sleep::DEFAULT_UNLOAD_MINS).
    #[serde(default)]
    pub(crate) unload_after: Option<u32>,
    /// Pages are told they're hidden while the browser is minimized.
    #[serde(default)]
    pub(crate) hide_when_minimized: Option<bool>,
}

/// One on/off setting: its `key` (`table.field`, as written in `config.toml`), its
/// `default`, and what it does. The single list `:set`, the `:ai` assistant and the
/// help read from: a new feature's switch is a field in [`Config`], an entry here,
/// and an arm in [`Config::slot`] / [`Config::slot_mut`].
pub(crate) struct Setting {
    pub(crate) key: &'static str,
    pub(crate) default: bool,
    pub(crate) desc: &'static str,
}

pub(crate) const SETTINGS: &[Setting] = &[
    Setting {
        key: "tabs.lazy_load",
        default: true,
        desc: "restored tabs load only when first shown (off: every tab loads at launch)",
    },
    Setting {
        key: "tabs.speaker",
        default: true,
        desc: "show a speaker on tabs playing sound, crossed out while muted",
    },
    Setting {
        key: "tabs.hover_buttons",
        default: true,
        desc: "hovering a tab widens it and shows its close and mute buttons",
    },
    Setting {
        key: "tabs.sleep",
        default: true,
        desc: "tabs you haven't looked at for 5 minutes go to sleep (scripts stop, memory freed) and wake exactly as they were; tabs playing sound stay awake ([tabs] sleep_after = minutes)",
    },
    Setting {
        key: "tabs.unload",
        default: true,
        desc: "tabs you haven't looked at for 2 hours are unloaded and reload when you go back to them; never private tabs or tabs playing sound ([tabs] unload_after = minutes)",
    },
    Setting {
        key: "tabs.hide_when_minimized",
        default: false,
        desc: "while the browser is minimized, pages are told they're hidden (like Chrome), so they slow their timers and animations and stop drawing; some sites refresh when you come back",
    },
    Setting {
        key: "engines.trident",
        default: false,
        desc: "Trident (Internet Explorer 11's engine, for testing old sites) can open pages: :engine trident; also :engine install trident / remove trident",
    },
    Setting {
        key: "engines.picker_on_launch",
        default: true,
        desc: "the engine picker (choose Servo / Trident) opens once on the first launch that has it; :engine pick opens it any time",
    },
    Setting {
        key: "network.parallel_downloads",
        default: true,
        desc: "updates and engine downloads are fetched in pieces over 6 connections at once, several times faster where each single connection is slow (off: one connection)",
    },
    Setting {
        key: "log.focus",
        default: true,
        desc: "the diagnostic log records which app is in front and which window holds the keyboard (program names only, never window titles), to track down keys going missing after switching back to the browser",
    },
    Setting {
        key: "windows.detach",
        default: true,
        desc: ":detach (Ctrl+W d) moves the current tab or split into a window of its own; :attach (Ctrl+W a) sends it back where it came from; :focus N, Ctrl+W ] and [ move between windows",
    },
    Setting {
        key: "windows.drag_detach",
        default: true,
        desc: "drag a tab out of the window and it detaches at once into a window of its own that follows the pointer; let go over another window's tab strip to put it there; Ctrl+drag inside a pane pulls just that pane out (needs windows.detach)",
    },
    Setting {
        key: "cmdline.right_fills_suggestion",
        default: true,
        desc: "Right arrow at the end of the command line fills in the gray suggestion, like PowerShell and nushell (Tab and Ctrl+Right also do)",
    },
    Setting {
        key: "term.mouse_reporting",
        default: true,
        desc: "terminal programs that read the mouse (htop, lazygit, vim) get clicks, drags and the wheel; Shift+drag still selects",
    },
    Setting {
        key: "term.text_styles",
        default: true,
        desc: "terminals draw bold, italic, dim, underlined and struck-through text",
    },
    Setting {
        key: "term.cursor_shape",
        default: true,
        desc: "the terminal cursor takes the shape programs ask for (bar, underline) and turns hollow when the terminal doesn't have the keyboard",
    },
    Setting {
        key: "term.cursor_blink",
        default: true,
        desc: "the terminal cursor blinks, unless a program asks for a steady one",
    },
    Setting {
        key: "term.clipboard_write",
        default: true,
        desc: "terminal programs can copy to the clipboard (nvim, tmux, also over SSH)",
    },
    Setting {
        key: "term.visual_bell",
        default: true,
        desc: "the terminal flashes when a program rings the bell",
    },
    Setting {
        key: "term.links",
        default: true,
        desc: "links in a terminal open in a new tab: Ctrl+click one, or label them all with s in copy mode (Ctrl+Shift+O while typing)",
    },
    Setting {
        key: "term.search",
        default: true,
        desc: "/ in a terminal's copy mode searches its whole scrollback (n goes further back, N forward)",
    },
    Setting {
        key: "term.bundled_conpty",
        default: true,
        desc: "new terminals use the bundled Microsoft ConPTY (what Windows Terminal ships): colour queries, styled underlines, faster output; off uses Windows' own console host",
    },
    Setting {
        key: "term.shell_integration",
        default: true,
        desc: "terminals know where each prompt and command is: [ and ] jump between prompts in copy mode, Y copies a command's output, failed commands get a red mark (PowerShell and cmd are set up automatically)",
    },
    Setting {
        key: "term.notify_done",
        default: true,
        desc: "a command that ran 5s+ finishing (or the bell) in a terminal you're not looking at marks its tab with ✓/✗/•, and flashes the taskbar when the browser isn't in front",
    },
    Setting {
        key: "term.kitty_keyboard",
        default: true,
        desc: "terminal programs can use the kitty keyboard protocol (nvim, helix, fish): Ctrl+I apart from Tab, Ctrl+Shift chords, key releases",
    },
    Setting {
        key: "term.ime",
        default: true,
        desc: "input methods (Japanese, Chinese, Korean IME, the emoji panel Win+.) type into terminals, with their window at the cursor",
    },
];

/// Parse a setting's value as typed: `on`/`off` (and `true`/`false`, `yes`/`no`,
/// `1`/`0`), or `default` (→ `None`, back to the built-in default).
pub(crate) fn parse_switch(value: &str) -> Result<Option<bool>, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" | "1" => Ok(Some(true)),
        "off" | "false" | "no" | "0" => Ok(Some(false)),
        "default" | "reset" => Ok(None),
        other => Err(format!("{other:?} isn't on, off or default")),
    }
}

impl Config {
    /// The stored value of setting `key` (`Some(None)` when unset), or `None` for an
    /// unknown key.
    fn slot(&self, key: &str) -> Option<Option<bool>> {
        Some(match key {
            "tabs.lazy_load" => self.tabs.lazy_load,
            "tabs.speaker" => self.tabs.speaker,
            "tabs.hover_buttons" => self.tabs.hover_buttons,
            "tabs.sleep" => self.tabs.sleep,
            "tabs.unload" => self.tabs.unload,
            "tabs.hide_when_minimized" => self.tabs.hide_when_minimized,
            "engines.trident" => self.engines.trident,
            "engines.picker_on_launch" => self.engines.picker_on_launch,
            "network.parallel_downloads" => self.network.parallel_downloads,
            "log.focus" => self.log.focus,
            "windows.detach" => self.windows.detach,
            "windows.drag_detach" => self.windows.drag_detach,
            "cmdline.right_fills_suggestion" => self.cmdline.right_fills_suggestion,
            "term.mouse_reporting" => self.term.mouse_reporting,
            "term.text_styles" => self.term.text_styles,
            "term.cursor_shape" => self.term.cursor_shape,
            "term.cursor_blink" => self.term.cursor_blink,
            "term.clipboard_write" => self.term.clipboard_write,
            "term.visual_bell" => self.term.visual_bell,
            "term.links" => self.term.links,
            "term.search" => self.term.search,
            "term.bundled_conpty" => self.term.bundled_conpty,
            "term.shell_integration" => self.term.shell_integration,
            "term.notify_done" => self.term.notify_done,
            "term.kitty_keyboard" => self.term.kitty_keyboard,
            "term.ime" => self.term.ime,
            _ => return None,
        })
    }

    fn slot_mut(&mut self, key: &str) -> Option<&mut Option<bool>> {
        Some(match key {
            "tabs.lazy_load" => &mut self.tabs.lazy_load,
            "tabs.speaker" => &mut self.tabs.speaker,
            "tabs.hover_buttons" => &mut self.tabs.hover_buttons,
            "tabs.sleep" => &mut self.tabs.sleep,
            "tabs.unload" => &mut self.tabs.unload,
            "tabs.hide_when_minimized" => &mut self.tabs.hide_when_minimized,
            "engines.trident" => &mut self.engines.trident,
            "engines.picker_on_launch" => &mut self.engines.picker_on_launch,
            "network.parallel_downloads" => &mut self.network.parallel_downloads,
            "log.focus" => &mut self.log.focus,
            "windows.detach" => &mut self.windows.detach,
            "windows.drag_detach" => &mut self.windows.drag_detach,
            "cmdline.right_fills_suggestion" => &mut self.cmdline.right_fills_suggestion,
            "term.mouse_reporting" => &mut self.term.mouse_reporting,
            "term.text_styles" => &mut self.term.text_styles,
            "term.cursor_shape" => &mut self.term.cursor_shape,
            "term.cursor_blink" => &mut self.term.cursor_blink,
            "term.clipboard_write" => &mut self.term.clipboard_write,
            "term.visual_bell" => &mut self.term.visual_bell,
            "term.links" => &mut self.term.links,
            "term.search" => &mut self.term.search,
            "term.bundled_conpty" => &mut self.term.bundled_conpty,
            "term.shell_integration" => &mut self.term.shell_integration,
            "term.notify_done" => &mut self.term.notify_done,
            "term.kitty_keyboard" => &mut self.term.kitty_keyboard,
            "term.ime" => &mut self.term.ime,
            _ => return None,
        })
    }

    /// Setting `key`'s effective value: what's stored, else its default. Unknown keys
    /// read as on, so a typo in the code can't silently switch a feature off (the
    /// test below keeps every key known).
    pub(crate) fn setting(&self, key: &str) -> bool {
        let default = SETTINGS
            .iter()
            .find(|s| s.key == key)
            .is_none_or(|s| s.default);
        self.slot(key).flatten().unwrap_or(default)
    }

    /// Store setting `key` (`None` = back to its default).
    pub(crate) fn set_setting(&mut self, key: &str, value: Option<bool>) -> Result<(), String> {
        let known = SETTINGS.iter().any(|s| s.key == key);
        match self.slot_mut(key).filter(|_| known) {
            Some(slot) => {
                *slot = value;
                Ok(())
            }
            None => Err(format!(
                "no setting {key:?} — try {}",
                SETTINGS
                    .iter()
                    .map(|s| s.key)
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn every_setting_is_stored_and_defaults_apply() {
        let mut c = Config::default();
        for s in SETTINGS {
            assert!(c.slot(s.key).is_some(), "{} has no field", s.key);
            assert_eq!(c.setting(s.key), s.default, "{} default", s.key);
            c.set_setting(s.key, Some(!s.default)).unwrap();
            assert_eq!(c.setting(s.key), !s.default, "{} set", s.key);
            c.set_setting(s.key, None).unwrap();
            assert_eq!(c.setting(s.key), s.default, "{} reset", s.key);
        }
        assert!(c.set_setting("tabs.nope", Some(true)).is_err());
    }

    #[test]
    fn settings_round_trip_through_config_toml() {
        let mut c = Config::default();
        c.set_setting("tabs.speaker", Some(false)).unwrap();
        let text = toml::to_string(&c).unwrap();
        assert!(
            text.contains("[tabs]") && text.contains("speaker = false"),
            "{text}"
        );
        let back: Config = toml::from_str(&text).unwrap();
        assert!(!back.setting("tabs.speaker"));
        assert!(back.setting("tabs.lazy_load"));
        // An older config.toml with no [tabs] table keeps every feature on.
        let old: Config = toml::from_str("").unwrap();
        assert!(SETTINGS.iter().all(|s| old.setting(s.key) == s.default));
    }

    #[test]
    fn switches_parse_like_people_type_them() {
        assert_eq!(parse_switch("ON"), Ok(Some(true)));
        assert_eq!(parse_switch("off"), Ok(Some(false)));
        assert_eq!(parse_switch(" default "), Ok(None));
        assert!(parse_switch("maybe").is_err());
    }
}

/// Read mode's default text column: lines past ~90 characters get hard to follow.
pub(crate) const DEFAULT_READ_WIDTH: u32 = 90;

impl Config {
    /// The read view's column width in characters, or `None` for the whole pane.
    pub(crate) fn read_max_chars(&self) -> Option<u32> {
        match self.read_width.unwrap_or(DEFAULT_READ_WIDTH) {
            0 => None,
            n => Some(n),
        }
    }
}

/// Appearance overrides for the shell chrome — the command/status bar height and the
/// four themable colours. Every field is optional: an unset field keeps the built-in
/// default. Colours are stored exactly as given (a name like `green` or a hex like
/// `#0a2a0a`) and resolved (validated) at apply time, so a future colour name doesn't
/// invalidate an old file.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct ThemeConfig {
    /// Command/status bar height as a percent of the default (100 = default, 125 = 25%
    /// taller). Clamped to a sane range on apply.
    #[serde(default)]
    pub(crate) bar_height_pct: Option<u32>,
    /// Command/status (and tab) bar background.
    #[serde(default)]
    pub(crate) bar_bg: Option<String>,
    /// Command/status bar text.
    #[serde(default)]
    pub(crate) bar_fg: Option<String>,
    /// Accent/highlight (active tab, caret, focused-pane border, mode tags).
    #[serde(default)]
    pub(crate) accent: Option<String>,
    /// Page/welcome background.
    #[serde(default)]
    pub(crate) bg: Option<String>,
    /// Where the tabs go: `"side"` for a vertical sidebar on the left (`:sidebar`);
    /// unset (or `"top"`) keeps the strip along the top.
    #[serde(default)]
    pub(crate) tabs: Option<String>,
}

/// One clickable button on the tab strip or sidebar: its `label` and the command line
/// it runs (`run`, without the leading `:`) — anything the command bar takes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Button {
    pub(crate) label: String,
    pub(crate) run: String,
}

/// The buttons a fresh config shows: back, forward, reload and new tab.
pub(crate) fn default_buttons() -> Vec<Button> {
    [
        ("←", "back"),
        ("→", "forward"),
        ("↻", "reload"),
        ("+", "tabopen"),
    ]
    .into_iter()
    .map(|(label, run)| Button {
        label: label.into(),
        run: run.into(),
    })
    .collect()
}

/// Appearance overrides for `:te` terminal tabs. Like [`ThemeConfig`], every field is
/// optional (unset keeps the built-in default) and stored as given — the font name and
/// colours are resolved/validated at apply time, never at load time, so a font that was
/// uninstalled or a stale scheme name degrades gracefully instead of breaking startup.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct TermConfig {
    /// Terminal font: an installed font's name (matched against the system/user font
    /// directories) or an explicit .ttf/.otf path. Unset = the UI's monospace font.
    #[serde(default)]
    pub(crate) font: Option<String>,
    /// Terminal font size in px at zoom 1.0 (browser zoom multiplies it). Unset = the
    /// UI font size, so the terminal matches the chrome like before.
    #[serde(default)]
    pub(crate) font_px: Option<f32>,
    /// Named ANSI colour scheme (see [`pty_term::scheme`](crate::pty_term::scheme)):
    /// dracula, gruvbox, nord, … Unset = campbell (the Windows Terminal default).
    #[serde(default)]
    pub(crate) scheme: Option<String>,
    /// Terminal background (name or hex) — overrides the scheme's.
    #[serde(default)]
    pub(crate) bg: Option<String>,
    /// Terminal default text colour (name or hex) — overrides the scheme's.
    #[serde(default)]
    pub(crate) fg: Option<String>,
    /// Programs that read the mouse (htop, lazygit, vim `mouse=a`) get clicks, drags
    /// and the wheel. One of the [`SETTINGS`].
    #[serde(default)]
    pub(crate) mouse_reporting: Option<bool>,
    /// Bold, italic, dim, underlined and struck-through text is drawn as such.
    #[serde(default)]
    pub(crate) text_styles: Option<bool>,
    /// The cursor takes the shape programs ask for (a bar, an underline) and turns
    /// hollow while the terminal doesn't have the keyboard.
    #[serde(default)]
    pub(crate) cursor_shape: Option<bool>,
    /// The cursor blinks (unless a program asks for a steady one).
    #[serde(default)]
    pub(crate) cursor_blink: Option<bool>,
    /// Programs can copy to the clipboard (OSC 52: nvim, tmux, over SSH too).
    #[serde(default)]
    pub(crate) clipboard_write: Option<bool>,
    /// The terminal flashes when a program rings the bell.
    #[serde(default)]
    pub(crate) visual_bell: Option<bool>,
    /// Links in a terminal open in a new tab: Ctrl+click, or Ctrl+Shift+O to label
    /// them all.
    #[serde(default)]
    pub(crate) links: Option<bool>,
    /// `/` in a terminal's copy mode searches its scrollback.
    #[serde(default)]
    pub(crate) search: Option<bool>,
    /// New terminals run under the bundled Microsoft ConPTY instead of Windows' own
    /// console host. See [`bundled_conpty`](crate::bundled_conpty).
    #[serde(default)]
    pub(crate) bundled_conpty: Option<bool>,
    /// Shell integration: PowerShell and cmd mark their prompts (set up at launch),
    /// copy mode jumps between prompts and copies a command's output, failed commands
    /// are marked.
    #[serde(default)]
    pub(crate) shell_integration: Option<bool>,
    /// A long command finishing (or the bell) in a terminal off screen marks its tab,
    /// and flashes the taskbar when the browser isn't in front.
    #[serde(default)]
    pub(crate) notify_done: Option<bool>,
    /// Programs can turn on the kitty keyboard protocol (nvim, helix, fish, …).
    #[serde(default)]
    pub(crate) kitty_keyboard: Option<bool>,
    /// Input methods (Japanese, Chinese, Korean IME, the emoji panel) type into
    /// terminals, with their composition window at the cursor.
    #[serde(default)]
    pub(crate) ime: Option<bool>,
}

/// Location of the config file (plain TOML in the app data dir, beside the session).
/// `pub(crate)` so `:theme` can open it in an editor for direct editing.
pub(crate) fn config_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "browser").map(|d| d.data_dir().join("config.toml"))
}

/// Directory holding downloaded terminal colour schemes (one TOML per scheme),
/// beside the config. Created on first install.
fn schemes_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "browser").map(|d| d.data_dir().join("schemes"))
}

/// A downloaded terminal colour scheme as stored on disk: display name + default
/// fg/bg + the 16 ANSI colours, all as `#rrggbb` strings (human-editable TOML).
#[derive(Serialize, Deserialize)]
pub(crate) struct SchemeFile {
    pub(crate) name: String,
    pub(crate) fg: String,
    pub(crate) bg: String,
    pub(crate) ansi: Vec<String>,
}

/// The canonical on-disk key for a scheme name: lowercase alphanumerics only, so
/// "IBM 3270", "3270-Dark" and "3270 dark" all address the same file.
pub(crate) fn scheme_key(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Load an installed (downloaded) scheme by name, resolving colours to a live
/// [`TermStyle`](crate::pty_term::TermStyle). `None` if it isn't installed or the
/// file is garbled — the caller falls back to the default style.
pub(crate) fn load_custom_scheme(name: &str) -> Option<crate::pty_term::TermStyle> {
    let path = schemes_dir()?.join(format!("{}.toml", scheme_key(name)));
    let file: SchemeFile = toml::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let mut st = crate::pty_term::TermStyle {
        fg: crate::draw::parse_color(&file.fg)?,
        bg: crate::draw::parse_color(&file.bg)?,
        ..Default::default()
    };
    if file.ansi.len() != 16 {
        return None;
    }
    for (slot, s) in st.ansi.iter_mut().zip(&file.ansi) {
        *slot = crate::draw::parse_color(s)?;
    }
    Some(st)
}

/// Persist a downloaded scheme under its canonical key. Returns the display name.
pub(crate) fn save_custom_scheme(file: &SchemeFile) -> Result<String, String> {
    let dir = schemes_dir().ok_or("no data directory available")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    let path = dir.join(format!("{}.toml", scheme_key(&file.name)));
    let s = toml::to_string_pretty(file).map_err(|e| e.to_string())?;
    std::fs::write(&path, s).map_err(|e| format!("writing {}: {e}", path.display()))?;
    Ok(file.name.clone())
}

/// Display names of every installed (downloaded) scheme, sorted.
pub(crate) fn custom_scheme_names() -> Vec<String> {
    let Some(dir) = schemes_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let s = std::fs::read_to_string(e.path()).ok()?;
            toml::from_str::<SchemeFile>(&s).ok().map(|f| f.name)
        })
        .collect();
    names.sort();
    names
}

/// Load the saved config, or defaults if there's none / it can't be read or parsed.
/// Never fails: a broken file falls back to defaults rather than blocking startup.
pub(crate) fn load() -> Config {
    let Some(path) = config_path() else {
        return Config::default();
    };
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| toml::from_str(&s).ok())
        .unwrap_or_default()
}

/// Persist the config (best-effort; failures are ignored, like the session writer).
pub(crate) fn save(cfg: &Config) {
    let Some(path) = config_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(s) = toml::to_string_pretty(&for_disk(cfg)) {
        let _ = std::fs::write(path, s);
    }
}

/// Which profile the config file points at — `(profile, scratch, scratch_return)` —
/// as it was on disk when a `--scratch` run started. That run points the live config
/// at a throwaway scratch slate IN MEMORY ONLY, but every customization (`:theme`,
/// `:alias`, `:bang`, …) re-saves the whole config, which wrote `scratch = true`
/// to disk and sent the next ordinary launch into scratch instead of the user's
/// profile. [`save`] writes these values back in place of the run's own.
static PINNED_POINTER: OnceLock<(Option<String>, bool, Option<String>)> = OnceLock::new();

/// Keep the on-disk profile pointer as it is in `cfg` for the rest of this process
/// (see [`PINNED_POINTER`]). Call before changing it for a `--scratch` run.
pub(crate) fn pin_profile_pointer(cfg: &Config) {
    let _ = PINNED_POINTER.set((cfg.profile.clone(), cfg.scratch, cfg.scratch_return.clone()));
}

/// `cfg` as it should be written: unchanged, unless the profile pointer is pinned.
fn for_disk(cfg: &Config) -> std::borrow::Cow<'_, Config> {
    match PINNED_POINTER.get() {
        Some((profile, scratch, scratch_return)) => {
            let mut c = cfg.clone();
            c.profile = profile.clone();
            c.scratch = *scratch;
            c.scratch_return = scratch_return.clone();
            std::borrow::Cow::Owned(c)
        }
        None => std::borrow::Cow::Borrowed(cfg),
    }
}
