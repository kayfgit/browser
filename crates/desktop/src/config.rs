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
use std::sync::{Arc, OnceLock, RwLock};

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
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) theme: ThemeConfig,
    /// `:te` terminal appearance overrides (font + colours). Resolved into the live
    /// [`TermStyle`](crate::pty_term::TermStyle) / terminal painter by
    /// [`rebuild_term_style`](crate::App::rebuild_term_style).
    #[serde(default, skip_serializing_if = "is_unset")]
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
    /// How wide read mode's text column is, in characters (`:readwidth`, the
    /// `read.width` setting); `0` uses the whole pane.
    #[serde(default)]
    pub(crate) read_width: Option<u32>,
    /// The tab strip's optional behaviours (the `[tabs]` table). Each is one of the
    /// [`SETTINGS`], flipped with `:set` or by `:ai`.
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) tabs: TabsConfig,
    /// Which optional engines are switched on (the `[engines]` table).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) engines: EnginesConfig,
    /// How the browser's own downloads behave (the `[network]` table).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) network: NetworkConfig,
    /// How the command bar behaves (the `[cmdline]` table).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) cmdline: CmdlineConfig,
    /// Detached windows (the `[windows]` table).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) windows: WindowsConfig,
    /// What the diagnostic log records beyond the basics (the `[log]` table).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) log: LogConfig,
    /// The window and its bars (the `[ui]` table).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) ui: UiConfig,
    /// Glance (the `[glance]` table; `glance_clicks` above predates it).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) glance: GlanceConfig,
    /// How the modes hand the keyboard between the browser and pages (`[modes]`).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) modes: ModesConfig,
    /// What the browser does on web pages for you (the `[page]` table).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) page: PageConfig,
    /// Page downloads (the `[downloads]` table).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) downloads: DownloadsConfig,
    /// Ad blocking's extra guards (the `[adblock]` table; on/off itself is `:ads`).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) adblock: AdblockConfig,
    /// Privacy (the `[privacy]` table).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) privacy: PrivacyConfig,
    /// The visited-pages list (the `[history]` table).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) history: HistoryConfig,
    /// Pop-up windows (the `[popups]` table).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) popups: PopupsConfig,
    /// Saving and restoring the open tabs (the `[session]` table).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) session: SessionConfig,
    /// The `:ai` assistant (the `[ai]` table).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) ai: AiConfig,
    /// Updates (the `[updates]` table).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) updates: UpdatesConfig,
    /// Two-key commands (the `[keys]` table).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) keys: KeysConfig,
    /// Undo (the `[undo]` table).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub(crate) undo: UndoConfig,
}

/// The `[downloads]` table.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct DownloadsConfig {
    /// Every download asks first; off, files save straight away (programs still ask).
    #[serde(default)]
    pub(crate) ask: Option<bool>,
}

/// The `[adblock]` table.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct AdblockConfig {
    /// The redirect and pop-up guard (while ad blocking is on).
    #[serde(default)]
    pub(crate) redirect_guard: Option<bool>,
}

/// The `[privacy]` table.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct PrivacyConfig {
    /// Links through Google's `translate.goog` proxy go to the real site.
    #[serde(default)]
    pub(crate) skip_translate_proxy: Option<bool>,
    /// Edge's "translate this page?" offer is switched off (next launch).
    #[serde(default)]
    pub(crate) hide_translate_offer: Option<bool>,
}

/// The `[history]` table.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct HistoryConfig {
    /// Visited addresses are remembered (autocomplete, `:history`).
    #[serde(default)]
    pub(crate) record: Option<bool>,
    /// How many addresses are remembered.
    #[serde(default)]
    pub(crate) size: Option<u32>,
}

/// The `[popups]` table.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct PopupsConfig {
    /// Pop-ups that must stay tied to their page (sign-in windows) open as a pane.
    #[serde(default)]
    pub(crate) as_panes: Option<bool>,
}

/// The `[ui]` table: the window and its bars.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct UiConfig {
    /// A page going fullscreen (a video's fullscreen button) fullscreens the window.
    #[serde(default)]
    pub(crate) page_fullscreen: Option<bool>,
    /// …and hides the tab strip and command bar while it lasts.
    #[serde(default)]
    pub(crate) page_fullscreen_hides_bars: Option<bool>,
    /// Percent each zoom step changes the page or the UI by.
    #[serde(default)]
    pub(crate) zoom_step: Option<u32>,
    /// Pixels an `h`/`j`/`k`/`l` press moves or resizes the window in `:move`/`:resize`.
    #[serde(default)]
    pub(crate) window_step: Option<u32>,
    /// Width of the tab sidebar (`:sidebar`), in pixels at zoom 1.
    #[serde(default)]
    pub(crate) sidebar_width: Option<u32>,
    /// The address of the link under the pointer shows at the right of the bar.
    #[serde(default)]
    pub(crate) link_preview: Option<bool>,
}

/// The `[keys]` table: how long a key that starts a two-key command waits.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct KeysConfig {
    /// `Ctrl+W` (splits and windows).
    #[serde(default)]
    pub(crate) window_prefix_ms: Option<u32>,
    /// `g` (`gg`).
    #[serde(default)]
    pub(crate) go_prefix_ms: Option<u32>,
    /// `y` (`yy`, `yf`).
    #[serde(default)]
    pub(crate) yank_prefix_ms: Option<u32>,
}

/// The `[undo]` table.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct UndoConfig {
    /// How many changes `u` can take back.
    #[serde(default)]
    pub(crate) steps: Option<u32>,
}

/// The `[glance]` table.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct GlanceConfig {
    /// Glance can open at all: `q` hints, the right-click entry, `:glance <url>`.
    #[serde(default)]
    pub(crate) enabled: Option<bool>,
}

/// The `[modes]` table: how keys move between the browser and the page.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct ModesConfig {
    /// Clicking or hinting a text field enters Insert.
    #[serde(default)]
    pub(crate) auto_insert: Option<bool>,
    /// Clicking a page's button or menu lets the page keep the arrows, Enter, Space
    /// and Tab, so its menu works.
    #[serde(default)]
    pub(crate) page_keeps_keys: Option<bool>,
    /// Clicking away from a field (or the page moving focus off it) leaves Insert.
    #[serde(default)]
    pub(crate) leave_insert_on_blur: Option<bool>,
    /// The Esc that leaves Insert reaches the page too (closing its popups).
    #[serde(default)]
    pub(crate) esc_reaches_page: Option<bool>,
}

/// The `[page]` table: things the browser does on web pages.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct PageConfig {
    /// The browser's own right-click menu replaces the engine's.
    #[serde(default)]
    pub(crate) context_menu: Option<bool>,
    /// A site's permission requests are asked in the bar instead of Edge's pop-up.
    #[serde(default)]
    pub(crate) permission_prompts: Option<bool>,
}

/// Whether a settings table holds nothing (every field unset), so `config.toml` can
/// leave it out instead of writing an empty `[table]` header.
fn is_unset<T: Default + PartialEq>(table: &T) -> bool {
    *table == T::default()
}

/// The `[log]` table: optional parts of the diagnostic log (`journal`).
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct LogConfig {
    /// Which app is in front and which window holds the keyboard (`focus_trace`).
    #[serde(default)]
    pub(crate) focus: Option<bool>,
    /// The diagnostic log is written at all (from the next launch).
    #[serde(default)]
    pub(crate) enabled: Option<bool>,
    /// Days a launch's log is kept.
    #[serde(default)]
    pub(crate) keep_days: Option<u32>,
    /// Megabytes the logs folder is kept under.
    #[serde(default)]
    pub(crate) keep_mb: Option<u32>,
}

/// The `[ai]` table: the `:ai` assistant.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct AiConfig {
    /// A rate-limited request waits the time Groq asks and carries on by itself.
    #[serde(default)]
    pub(crate) wait_on_rate_limit: Option<bool>,
    /// Answers are rendered as markdown.
    #[serde(default)]
    pub(crate) markdown: Option<bool>,
    /// Chats are saved for `:aihist`.
    #[serde(default)]
    pub(crate) save_chats: Option<bool>,
    /// How many chats are kept.
    #[serde(default)]
    pub(crate) chats_kept: Option<u32>,
}

/// The `[updates]` table (how updates install is `update_mode`, `:update`).
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct UpdatesConfig {
    /// The first launch after an update says so and points at `:news`.
    #[serde(default)]
    pub(crate) whats_new_notice: Option<bool>,
    /// Hours between update checks.
    #[serde(default)]
    pub(crate) check_hours: Option<u32>,
}

/// The `[windows]` table: detached windows (`:detach`).
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct WindowsConfig {
    /// `:detach` can move a tab into a window of its own.
    #[serde(default)]
    pub(crate) detach: Option<bool>,
    /// A tab dragged out of the window and let go detaches into a window of its own.
    #[serde(default)]
    pub(crate) drag_detach: Option<bool>,
}

/// The `[cmdline]` table: the command bar.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct CmdlineConfig {
    /// Right arrow at the end of the line fills in the gray suggestion.
    #[serde(default)]
    pub(crate) right_fills_suggestion: Option<bool>,
    /// A gray suggestion completes what you type.
    #[serde(default)]
    pub(crate) suggestions: Option<bool>,
    /// Addresses from your history are suggested after `:open` and friends.
    #[serde(default)]
    pub(crate) history_suggestions: Option<bool>,
    /// An arithmetic expression shows its result as you type.
    #[serde(default)]
    pub(crate) math: Option<bool>,
    /// `!key` in a search jumps to that site's search.
    #[serde(default)]
    pub(crate) bangs: Option<bool>,
    /// Vim's `:q`, `:q!`, `:wq` and `:x` don't quit the browser.
    #[serde(default)]
    pub(crate) vim_quit_guard: Option<bool>,
    /// Seconds a message stays in the bar.
    #[serde(default)]
    pub(crate) message_secs: Option<u32>,
}

/// The `[session]` table: saving and restoring the open tabs.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct SessionConfig {
    /// A launch reopens the tabs last saved with `:w`.
    #[serde(default)]
    pub(crate) restore_on_launch: Option<bool>,
    /// Each save keeps the version it replaces as `session.toml.bak`.
    #[serde(default)]
    pub(crate) backup: Option<bool>,
}

/// The `[network]` table: the browser's own downloads (updates, engine packages).
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct NetworkConfig {
    /// Downloads are fetched in pieces over several connections at once.
    #[serde(default)]
    pub(crate) parallel_downloads: Option<bool>,
    /// How many connections a parallel download uses.
    #[serde(default)]
    pub(crate) connections: Option<u32>,
}

/// The `[engines]` table. Servo is installed by downloading it (`:engine install
/// servo`), not by a setting; Trident ships with Windows, so it's a switch.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct EnginesConfig {
    /// Trident (Internet Explorer 11) can open pages.
    #[serde(default)]
    pub(crate) trident: Option<bool>,
    /// The engine picker opens once, on the first launch that has it.
    #[serde(default)]
    pub(crate) picker_on_launch: Option<bool>,
    /// After an update, an installed Servo is fetched again for the new version.
    #[serde(default)]
    pub(crate) servo_follows_updates: Option<bool>,
    /// The same for an installed Gecko, when the new version comes with a newer Firefox.
    pub(crate) gecko_follows_updates: Option<bool>,
    /// The same for an installed WebKit.
    pub(crate) webkit_follows_updates: Option<bool>,
    /// How much of the computer's memory one engine helper may use.
    #[serde(default)]
    pub(crate) memory_percent: Option<u32>,
}

/// The `[tabs]` table. Unset fields take their [`SETTINGS`] default (all on).
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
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
    /// Minutes off screen before a tab sleeps (`tabs.sleep_after`).
    #[serde(default)]
    pub(crate) sleep_after: Option<u32>,
    /// Minutes off screen before a tab is unloaded (`tabs.unload_after`).
    #[serde(default)]
    pub(crate) unload_after: Option<u32>,
    /// How many closed tabs `Ctrl+Shift+T` (and `u`) can bring back.
    #[serde(default)]
    pub(crate) closed_kept: Option<u32>,
    /// Pages are told they're hidden while the browser is minimized.
    #[serde(default)]
    pub(crate) hide_when_minimized: Option<bool>,
    /// Web tabs show their site's icon.
    #[serde(default)]
    pub(crate) favicons: Option<bool>,
    /// Tabs are coloured by type: terminals orange, read green, research cyan.
    #[serde(default)]
    pub(crate) type_tints: Option<bool>,
    /// A sweep runs along a tab while its page loads.
    #[serde(default)]
    pub(crate) load_animation: Option<bool>,
    /// A link dragged into the browser opens in a new tab.
    #[serde(default)]
    pub(crate) drop_links: Option<bool>,
}

/// One on/off setting: its `key` (`table.field`, as written in `config.toml`), its
/// `default`, and what it does.
pub(crate) struct Setting {
    pub(crate) key: &'static str,
    pub(crate) default: bool,
    pub(crate) desc: &'static str,
}

/// One number setting: its `key`, `default`, the range it's kept in (`min..=max`),
/// the `unit` it's counted in, and what it does.
pub(crate) struct Number {
    pub(crate) key: &'static str,
    pub(crate) default: u32,
    pub(crate) min: u32,
    pub(crate) max: u32,
    pub(crate) unit: &'static str,
    pub(crate) desc: &'static str,
}

/// The one list of settings, which `:set`, the `:settings` page, the `:ai` assistant
/// and the help all read. Each entry is its key, the [`Config`] field it's stored in,
/// its default (and for a number its range and unit) and what it does; a new
/// feature's setting is a field in its table plus one entry here.
macro_rules! settings {
    (
        switches { $( $skey:literal ($($sf:ident).+) $sdef:literal, $sdesc:literal; )* }
        numbers { $( $nkey:literal ($($nf:ident).+) $ndef:literal [$nmin:literal, $nmax:literal] $nunit:literal, $ndesc:literal; )* }
    ) => {
        /// Every on/off setting.
        pub(crate) const SETTINGS: &[Setting] = &[
            $( Setting { key: $skey, default: $sdef, desc: $sdesc }, )*
        ];

        /// Every number setting.
        pub(crate) const NUMBERS: &[Number] = &[
            $( Number { key: $nkey, default: $ndef, min: $nmin, max: $nmax, unit: $nunit, desc: $ndesc }, )*
        ];

        /// Every setting's key, switches then numbers (the `set` action offers these).
        pub(crate) const SETTING_KEYS: &[&str] = &[ $( $skey, )* $( $nkey, )* ];

        impl Config {
            /// The stored value of switch `key` (`Some(None)` when unset), or `None`
            /// for an unknown key.
            fn slot(&self, key: &str) -> Option<Option<bool>> {
                Some(match key {
                    $( $skey => self$(.$sf)+, )*
                    _ => return None,
                })
            }

            fn slot_mut(&mut self, key: &str) -> Option<&mut Option<bool>> {
                Some(match key {
                    $( $skey => &mut self$(.$sf)+, )*
                    _ => return None,
                })
            }

            /// The stored value of number `key` (`Some(None)` when unset), or `None`
            /// for an unknown key.
            fn num_slot(&self, key: &str) -> Option<Option<u32>> {
                Some(match key {
                    $( $nkey => self$(.$nf)+, )*
                    _ => return None,
                })
            }

            fn num_slot_mut(&mut self, key: &str) -> Option<&mut Option<u32>> {
                Some(match key {
                    $( $nkey => &mut self$(.$nf)+, )*
                    _ => return None,
                })
            }
        }
    };
}

settings! {
    switches {
        "tabs.lazy_load" (tabs.lazy_load) true,
            "restored tabs load only when first shown (off: every tab loads at launch)";
        "tabs.speaker" (tabs.speaker) true,
            "show a speaker on tabs playing sound, crossed out while muted";
        "tabs.hover_buttons" (tabs.hover_buttons) true,
            "hovering a tab widens it and shows its close and mute buttons";
        "tabs.sleep" (tabs.sleep) true,
            "tabs you haven't looked at for 5 minutes go to sleep (scripts stop, memory freed) and wake exactly as they were; tabs playing sound stay awake ([tabs] sleep_after = minutes)";
        "tabs.unload" (tabs.unload) true,
            "tabs you haven't looked at for 2 hours are unloaded and reload when you go back to them; never private tabs or tabs playing sound ([tabs] unload_after = minutes)";
        "tabs.hide_when_minimized" (tabs.hide_when_minimized) false,
            "while the browser is minimized, pages are told they're hidden (like Chrome), so they slow their timers and animations and stop drawing; some sites refresh when you come back";
        "tabs.favicons" (tabs.favicons) true,
            "web tabs show their site's icon (from the engine's own cache, never a favicon service)";
        "tabs.type_tints" (tabs.type_tints) true,
            "tabs are coloured by type: terminals orange, read tabs green, research tabs cyan, pagers red (private tabs keep their colour either way)";
        "tabs.load_animation" (tabs.load_animation) true,
            "a sweep runs along a tab while its page loads";
        "tabs.drop_links" (tabs.drop_links) true,
            "a link dragged into the browser (from another app or a page) opens in a new tab; pages that take dropped links themselves still get them";
        "ui.page_fullscreen" (ui.page_fullscreen) true,
            "a page going fullscreen (a video's fullscreen button) makes the window fullscreen; off: the page fills its pane and the window stays as it is";
        "ui.page_fullscreen_hides_bars" (ui.page_fullscreen_hides_bars) true,
            "while a page has made the window fullscreen, the tab strip and command bar hide";
        "ui.link_preview" (ui.link_preview) true,
            "the address of the link under the pointer shows at the right of the command bar";
        "glance.enabled" (glance.enabled) true,
            "glance can open links in a card over the page: q hints, the right-click entry and :glance <url> (see also :glance clicks)";
        "modes.auto_insert" (modes.auto_insert) true,
            "clicking or hinting a text field enters Insert so you can type; off: the browser keeps the keyboard until you press i";
        "modes.page_keeps_keys" (modes.page_keeps_keys) true,
            "clicking a page's button or menu lets the page keep the arrows, Enter, Space and Tab so its menu works; off: the browser takes the keyboard straight back";
        "modes.leave_insert_on_blur" (modes.leave_insert_on_blur) true,
            "clicking away from a field leaves Insert; off: only Esc (or navigating) leaves";
        "modes.esc_reaches_page" (modes.esc_reaches_page) true,
            "the Esc that leaves Insert reaches the page too, so a search popup tied to the field closes";
        "page.context_menu" (page.context_menu) true,
            "right-clicking a page opens the browser's own menu (copy, open in new tab or glance, copy link); off: the engine's own menu";
        "page.permission_prompts" (page.permission_prompts) true,
            "when a site asks for a permission (camera, microphone, location, notifications, …) the bar asks you (y/n); off: Edge's own pop-up asks";
        "downloads.ask" (downloads.ask) true,
            "every download asks first in the bar (y saves, n cancels); off: files save straight to the downloads folder, but programs and installers still ask";
        "adblock.redirect_guard" (adblock.redirect_guard) true,
            "while ad blocking is on, pop-unders and forced redirects (to known ad and scam sites, or to another site with no click asking for it) are stopped";
        "privacy.skip_translate_proxy" (privacy.skip_translate_proxy) true,
            "links routed through Google's translate.goog proxy go to the real site instead";
        "privacy.hide_translate_offer" (privacy.hide_translate_offer) true,
            "Edge's \"translate this page?\" offer is switched off (takes effect the next time the browser starts)";
        "history.record" (history.record) true,
            "visited addresses are remembered for autocomplete and :history (never for private tabs)";
        "popups.as_panes" (popups.as_panes) true,
            "a pop-up that has to stay tied to its page (a sign-in window) opens as a narrow pane beside it; off: as a window of its own";
        "engines.trident" (engines.trident) false,
            "Trident (Internet Explorer 11's engine, for testing old sites) can open pages: :engine trident; also :engine install trident / remove trident";
        "engines.picker_on_launch" (engines.picker_on_launch) true,
            "the engine picker (choose Servo / Gecko / WebKit / Trident) opens once on the first launch that has it; :engine pick opens it any time";
        "engines.servo_follows_updates" (engines.servo_follows_updates) true,
            "after the browser updates, an installed Servo is downloaded again for the new version (Servo only works with its own version; off: it stops working until :engine install servo)";
        "engines.gecko_follows_updates" (engines.gecko_follows_updates) true,
            "when the browser updates to a newer Firefox engine, an installed Gecko is downloaded again (off: it stays on the old one, without Firefox's security fixes)";
        "engines.webkit_follows_updates" (engines.webkit_follows_updates) true,
            "when the browser updates to a newer WebKit, an installed one is downloaded again (off: it stays on the old one, without WebKit's security fixes)";
        "updates.whats_new_notice" (updates.whats_new_notice) true,
            "the first launch after an update says so in the bar and points at :news";
        "ai.wait_on_rate_limit" (ai.wait_on_rate_limit) true,
            "when Groq's free tier says to slow down, :ai waits the time it asks (up to about a minute, three times) and carries on by itself; off: the request stops with the error";
        "ai.markdown" (ai.markdown) true,
            ":ai answers are rendered (headings, lists, tables, code); off: shown as the plain text Groq sent";
        "ai.save_chats" (ai.save_chats) true,
            ":ai chats are saved for :aihist and come back after a restart; off: nothing is written, chats last only until you quit";
        "log.enabled" (log.enabled) true,
            "the browser keeps a detailed diagnostic log of each launch (:logs); takes effect at the next launch";
        "network.parallel_downloads" (network.parallel_downloads) true,
            "updates and engine downloads are fetched in pieces over 6 connections at once, several times faster where each single connection is slow (off: one connection)";
        "log.focus" (log.focus) true,
            "the diagnostic log records which app is in front and which window holds the keyboard (program names only, never window titles), to track down keys going missing after switching back to the browser";
        "windows.detach" (windows.detach) true,
            ":detach (Ctrl+W d) moves the current tab or split into a window of its own; :attach (Ctrl+W a) sends it back where it came from; :focus N, Ctrl+W ] and [ move between windows";
        "windows.drag_detach" (windows.drag_detach) true,
            "drag a tab out of the window and it detaches at once into a window of its own that follows the pointer; let go over another window's tab strip to put it there; Ctrl+drag inside a pane pulls just that pane out (needs windows.detach)";
        "cmdline.right_fills_suggestion" (cmdline.right_fills_suggestion) true,
            "Right arrow at the end of the command line fills in the gray suggestion, like PowerShell and nushell (Tab and Ctrl+Right also do)";
        "cmdline.suggestions" (cmdline.suggestions) true,
            "a gray suggestion completes what you type in the command bar (a command, a choice, an address); Tab, Ctrl+Right or Right takes it (Tab still cycles fixed choices with this off)";
        "cmdline.history_suggestions" (cmdline.history_suggestions) true,
            "after :open, :tabopen, :read and friends, addresses from your history are suggested";
        "cmdline.math" (cmdline.math) true,
            "an arithmetic expression in the command bar shows its result as you type; Enter replaces the line with it";
        "cmdline.bangs" (cmdline.bangs) true,
            "a !key in a search jumps to that site's search (!yt lofi, dragon scimitar !osrs); off: it's searched for like any other word";
        "cmdline.vim_quit_guard" (cmdline.vim_quit_guard) true,
            "vim's :q, :q!, :wq and :x don't quit the browser (use :quit or :wl); off: :q and :q! quit, :wq and :x save and quit";
        "session.restore_on_launch" (session.restore_on_launch) true,
            "a launch reopens the tabs you last saved with :w; off: it starts with no tabs (window size, history and search engine still come back)";
        "session.backup" (session.backup) true,
            "each :w keeps the session it replaces as session.toml.bak (only when that one had tabs)";
        "term.mouse_reporting" (term.mouse_reporting) true,
            "terminal programs that read the mouse (htop, lazygit, vim) get clicks, drags and the wheel; Shift+drag still selects";
        "term.text_styles" (term.text_styles) true,
            "terminals draw bold, italic, dim, underlined and struck-through text";
        "term.cursor_shape" (term.cursor_shape) true,
            "the terminal cursor takes the shape programs ask for (bar, underline) and turns hollow when the terminal doesn't have the keyboard";
        "term.cursor_blink" (term.cursor_blink) true,
            "the terminal cursor blinks, unless a program asks for a steady one";
        "term.clipboard_write" (term.clipboard_write) true,
            "terminal programs can copy to the clipboard (nvim, tmux, also over SSH)";
        "term.visual_bell" (term.visual_bell) true,
            "the terminal flashes when a program rings the bell";
        "term.links" (term.links) true,
            "links in a terminal open in a new tab: Ctrl+click one, or label them all with s in copy mode (Ctrl+Shift+O while typing)";
        "term.search" (term.search) true,
            "/ in a terminal's copy mode searches its whole scrollback (n goes further back, N forward)";
        "term.bundled_conpty" (term.bundled_conpty) true,
            "new terminals use the bundled Microsoft ConPTY (what Windows Terminal ships): colour queries, styled underlines, faster output; off uses Windows' own console host";
        "term.shell_integration" (term.shell_integration) true,
            "terminals know where each prompt and command is: [ and ] jump between prompts in copy mode, Y copies a command's output, failed commands get a red mark (PowerShell and cmd are set up automatically)";
        "term.notify_done" (term.notify_done) true,
            "a command that ran 5s+ finishing (or the bell) in a terminal you're not looking at marks its tab with ✓/✗/•, and flashes the taskbar when the browser isn't in front";
        "term.kitty_keyboard" (term.kitty_keyboard) true,
            "terminal programs can use the kitty keyboard protocol (nvim, helix, fish): Ctrl+I apart from Tab, Ctrl+Shift chords, key releases";
        "term.alternate_scroll" (term.alternate_scroll) true,
            "in full-screen terminal programs without mouse support (less, man, git's pager) the wheel scrolls with arrow keys";
        "term.close_on_exit" (term.close_on_exit) true,
            "a terminal whose shell ends (typing exit) closes its tab; off: the tab stays with its output until you close it";
        "term.restore_cwd" (term.restore_cwd) true,
            ":w saves each terminal's working directory and the next launch reopens the shell there";
        "term.ime" (term.ime) true,
            "input methods (Japanese, Chinese, Korean IME, the emoji panel Win+.) type into terminals, with their window at the cursor";
    }
    numbers {
        "tabs.sleep_after" (tabs.sleep_after) 5 [1, 10080] "minutes",
            "how long a tab stays off screen before it goes to sleep (tabs.sleep)";
        "tabs.unload_after" (tabs.unload_after) 120 [1, 43200] "minutes",
            "how long a tab stays off screen before it's unloaded (tabs.unload)";
        "read.width" (read_width) 90 [0, 1000] "characters",
            "how wide read mode's text column is; 0 uses the whole pane (also :readwidth)";
        "ai.chats_kept" (ai.chats_kept) 100 [1, 10000] "chats",
            "how many :ai chats are kept (the oldest go first)";
        "log.keep_days" (log.keep_days) 14 [1, 3650] "days",
            "logs older than this are deleted at launch";
        "log.keep_mb" (log.keep_mb) 200 [10, 100000] "MB",
            "the logs folder is kept under this size (the oldest go first)";
        "tabs.closed_kept" (tabs.closed_kept) 20 [1, 1000] "tabs",
            "how many closed tabs Ctrl+Shift+T can reopen";
        "undo.steps" (undo.steps) 50 [1, 10000] "changes",
            "how many changes to tabs and splits u can take back";
        "cmdline.message_secs" (cmdline.message_secs) 3 [1, 600] "seconds",
            "how long a message stays in the command bar";
        "keys.window_prefix_ms" (keys.window_prefix_ms) 500 [100, 10000] "ms",
            "how long Ctrl+W waits for the key that says what to do with splits and windows";
        "keys.go_prefix_ms" (keys.go_prefix_ms) 1000 [100, 10000] "ms",
            "how long g waits for the second g (gg)";
        "keys.yank_prefix_ms" (keys.yank_prefix_ms) 2000 [100, 10000] "ms",
            "how long y waits for what to copy (yy, yf)";
        "ui.zoom_step" (ui.zoom_step) 10 [1, 100] "percent",
            "how much each zoom step changes the page (+ / -) or the browser UI (Ctrl+ / Ctrl-) by";
        "ui.window_step" (ui.window_step) 40 [1, 2000] "pixels",
            "how far h/j/k/l move or resize the window in :move and :resize (Shift: a fifth of it, Ctrl: five times)";
        "ui.sidebar_width" (ui.sidebar_width) 190 [80, 1000] "pixels",
            "how wide the tab sidebar is (:sidebar), at zoom 100%; never more than half the window";
        "term.scrollback" (term.scrollback) 5000 [0, 100000] "lines",
            "how many lines of output each new terminal keeps for scrolling back";
        "term.notify_after" (term.notify_after) 5 [0, 86400] "seconds",
            "how long a command must run before it finishing off screen marks its tab (term.notify_done)";
        "term.blink_stop_after" (term.blink_stop_after) 5 [0, 3600] "seconds",
            "the terminal cursor stops blinking after this long without typing or output; 0: it never stops";
        "engines.memory_percent" (engines.memory_percent) 50 [0, 1000] "percent",
            "how much of the computer's memory Servo, Gecko, WebKit or a Trident page may each take; one that wants more is stopped, so a runaway page can't freeze Windows; 0: no limit (applies when the engine next starts)";
        "network.connections" (network.connections) 6 [1, 32] "connections",
            "how many connections an update or engine download uses at once (network.parallel_downloads)";
        "updates.check_hours" (updates.check_hours) 6 [1, 720] "hours",
            "how often the browser checks for an update while it runs (and at launch, if it has been this long)";
        "history.size" (history.size) 300 [1, 100000] "addresses",
            "how many visited addresses are remembered (the oldest go first)";
    }
}

/// The settings as code outside [`App`](crate::App) sees them: the keyboard hook,
/// engine callbacks, the drop target. [`publish`]ed at launch and after every change.
static LIVE: RwLock<Option<Arc<Config>>> = RwLock::new(None);

/// Hand `cfg` to the code that reads [`live`] (at launch and whenever it changes).
pub(crate) fn publish(cfg: &Config) {
    if let Ok(mut live) = LIVE.write() {
        *live = Some(Arc::new(cfg.clone()));
    }
}

/// The settings last [`publish`]ed, or the defaults before the first.
pub(crate) fn live() -> Arc<Config> {
    LIVE.read()
        .ok()
        .and_then(|live| live.clone())
        .unwrap_or_default()
}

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

/// Parse a number setting's value as typed (`20000`, `20_000`, `20,000`), or
/// `default` (→ `None`). Checked against the setting's range.
pub(crate) fn parse_number(spec: &Number, value: &str) -> Result<Option<u32>, String> {
    let v = value.trim().to_ascii_lowercase();
    if matches!(v.as_str(), "default" | "reset") {
        return Ok(None);
    }
    let digits: String = v.chars().filter(|c| !matches!(c, '_' | ',')).collect();
    let n: u32 = digits
        .parse()
        .map_err(|_| format!("{value:?} isn't a number or default"))?;
    check_range(spec, n)?;
    Ok(Some(n))
}

/// Whether `n` is in number setting `spec`'s range, with the range in the error.
fn check_range(spec: &Number, n: u32) -> Result<(), String> {
    if n < spec.min || n > spec.max {
        return Err(format!(
            "{} is between {} and {} {}",
            spec.key, spec.min, spec.max, spec.unit
        ));
    }
    Ok(())
}

/// The number setting `key`, if there is one.
pub(crate) fn number_spec(key: &str) -> Option<&'static Number> {
    NUMBERS.iter().find(|n| n.key == key)
}

/// The switch `key`, if there is one.
pub(crate) fn switch_spec(key: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|s| s.key == key)
}

/// What setting `key` does, switch or number.
pub(crate) fn describe(key: &str) -> Option<&'static str> {
    switch_spec(key)
        .map(|s| s.desc)
        .or_else(|| number_spec(key).map(|n| n.desc))
}

impl Config {
    /// Setting `key`'s effective value: what's stored, else its default. Unknown keys
    /// read as on, so a typo in the code can't silently switch a feature off (a test
    /// keeps every key the code asks for known).
    pub(crate) fn setting(&self, key: &str) -> bool {
        let default = switch_spec(key).is_none_or(|s| s.default);
        self.slot(key).flatten().unwrap_or(default)
    }

    /// Number setting `key`'s effective value: what's stored (kept in its range, in
    /// case the file was edited by hand), else its default. A test keeps every key the
    /// code asks for known; an unknown one reads as 0.
    pub(crate) fn number(&self, key: &str) -> u32 {
        let Some(spec) = number_spec(key) else {
            debug_assert!(false, "unknown number setting {key}");
            return 0;
        };
        self.num_slot(key)
            .flatten()
            .map_or(spec.default, |n| n.clamp(spec.min, spec.max))
    }

    /// Store switch `key` (`None` = back to its default).
    pub(crate) fn set_setting(&mut self, key: &str, value: Option<bool>) -> Result<(), String> {
        let known = switch_spec(key).is_some();
        match self.slot_mut(key).filter(|_| known) {
            Some(slot) => {
                *slot = value;
                Ok(())
            }
            None => Err(unknown_key(key)),
        }
    }

    /// Store number `key` (`None` = back to its default). Out of range is an error.
    pub(crate) fn set_number(&mut self, key: &str, value: Option<u32>) -> Result<(), String> {
        let spec = number_spec(key).ok_or_else(|| unknown_key(key))?;
        if let Some(n) = value {
            check_range(spec, n)?;
        }
        *self.num_slot_mut(key).ok_or_else(|| unknown_key(key))? = value;
        Ok(())
    }

    /// Setting `key`'s value as `:set` shows it: `on`/`off`, or the number.
    pub(crate) fn value_text(&self, key: &str) -> Option<String> {
        if switch_spec(key).is_some() {
            Some(if self.setting(key) { "on" } else { "off" }.to_string())
        } else {
            number_spec(key).map(|_| self.number(key).to_string())
        }
    }

    /// Whether setting `key` is at its default (nothing stored).
    pub(crate) fn is_default(&self, key: &str) -> bool {
        match (self.slot(key), self.num_slot(key)) {
            (Some(v), _) => v.is_none(),
            (_, Some(v)) => v.is_none(),
            _ => true,
        }
    }
}

/// The error for a key that isn't a setting, with the ones in the same table to try.
pub(crate) fn unknown_key(key: &str) -> String {
    let table = format!("{}.", key.split('.').next().unwrap_or(key));
    let near: Vec<&str> = SETTING_KEYS
        .iter()
        .copied()
        .filter(|k| k.starts_with(&table))
        .collect();
    if near.is_empty() {
        format!("no setting {key:?} — :settings lists them all")
    } else {
        format!("no setting {key:?} — try {}", near.join(", "))
    }
}

impl Config {
    /// The read view's column width in characters (`read.width`, at least 20), or
    /// `None` for the whole pane.
    pub(crate) fn read_max_chars(&self) -> Option<u32> {
        match self.number("read.width") {
            0 => None,
            n => Some(n.max(20)),
        }
    }
}

/// Appearance overrides for the shell chrome — the command/status bar height and the
/// four themable colours. Every field is optional: an unset field keeps the built-in
/// default. Colours are stored exactly as given (a name like `green` or a hex like
/// `#0a2a0a`) and resolved (validated) at apply time, so a future colour name doesn't
/// invalidate an old file.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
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
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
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
    /// In full-screen programs without mouse support (less, man) the wheel sends arrows.
    #[serde(default)]
    pub(crate) alternate_scroll: Option<bool>,
    /// A terminal whose shell exits (`exit`) closes its tab.
    #[serde(default)]
    pub(crate) close_on_exit: Option<bool>,
    /// `:w` saves each terminal's directory and the next launch reopens it there.
    #[serde(default)]
    pub(crate) restore_cwd: Option<bool>,
    /// Lines of scrollback each new terminal keeps.
    #[serde(default)]
    pub(crate) scrollback: Option<u32>,
    /// Seconds a command must run before finishing off screen marks its tab.
    #[serde(default)]
    pub(crate) notify_after: Option<u32>,
    /// Seconds of quiet before the cursor stops blinking (0: never).
    #[serde(default)]
    pub(crate) blink_stop_after: Option<u32>,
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
    let path = dir.join(format!("{}.toml", scheme_key(&file.name)));
    let s = toml::to_string_pretty(file).map_err(|e| e.to_string())?;
    crate::savefile::write(&path, &s).map_err(|e| format!("writing {}: {e}", path.display()))?;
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
        .filter(|e| e.path().extension().is_some_and(|x| x == "toml"))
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

/// Persist the config (best-effort; a failure is only logged).
pub(crate) fn save(cfg: &Config) {
    let Some(path) = config_path() else { return };
    if let Ok(s) = toml::to_string_pretty(&for_disk(cfg)) {
        crate::savefile::write_or_log(&path, &s);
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
    fn empty_tables_stay_out_of_config_toml() {
        let mut c = Config::default();
        let empty = toml::to_string(&c).unwrap();
        for table in ["[ui]", "[tabs]", "[term]", "[modes]", "[keys]", "[undo]"] {
            assert!(!empty.contains(table), "{empty}");
        }
        c.set_number("term.scrollback", Some(9000)).unwrap();
        let text = toml::to_string(&c).unwrap();
        assert!(
            text.contains("[term]") && text.contains("scrollback = 9000"),
            "{text}"
        );
        assert!(!text.contains("[ui]") && !text.contains("[tabs]"), "{text}");
    }

    #[test]
    fn switches_parse_like_people_type_them() {
        assert_eq!(parse_switch("ON"), Ok(Some(true)));
        assert_eq!(parse_switch("off"), Ok(Some(false)));
        assert_eq!(parse_switch(" default "), Ok(None));
        assert!(parse_switch("maybe").is_err());
    }

    #[test]
    fn every_number_is_stored_ranged_and_defaults_apply() {
        let mut c = Config::default();
        for n in NUMBERS {
            assert!(c.num_slot(n.key).is_some(), "{} has no field", n.key);
            assert!(n.min <= n.default && n.default <= n.max, "{} range", n.key);
            assert_eq!(c.number(n.key), n.default, "{} default", n.key);
            c.set_number(n.key, Some(n.max)).unwrap();
            assert_eq!(c.number(n.key), n.max, "{} set", n.key);
            assert!(!c.is_default(n.key));
            if n.max < u32::MAX {
                assert!(c.set_number(n.key, Some(n.max + 1)).is_err(), "{}", n.key);
            }
            c.set_number(n.key, None).unwrap();
            assert_eq!(c.number(n.key), n.default, "{} reset", n.key);
            assert!(c.is_default(n.key));
        }
        assert!(c.set_number("tabs.nope", Some(1)).is_err());
        // A hand-edited out-of-range value is kept in range when read.
        c.tabs.sleep_after = Some(0);
        assert_eq!(c.number("tabs.sleep_after"), 1);
    }

    #[test]
    fn numbers_parse_like_people_type_them() {
        let spec = number_spec("tabs.unload_after").unwrap();
        assert_eq!(parse_number(spec, "240"), Ok(Some(240)));
        assert_eq!(parse_number(spec, "1_000"), Ok(Some(1000)));
        assert_eq!(parse_number(spec, "1,000"), Ok(Some(1000)));
        assert_eq!(parse_number(spec, "default"), Ok(None));
        assert!(parse_number(spec, "0").is_err());
        assert!(parse_number(spec, "lots").is_err());
    }

    #[test]
    fn keys_are_unique_and_lowercase_table_dot_field() {
        let mut seen = std::collections::HashSet::new();
        for k in SETTING_KEYS {
            assert!(seen.insert(*k), "{k} twice");
            let (table, field) = k.split_once('.').expect(k);
            assert!(!table.is_empty() && !field.is_empty(), "{k}");
            assert!(
                k.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._".contains(c)),
                "{k}"
            );
        }
        assert_eq!(SETTING_KEYS.len(), SETTINGS.len() + NUMBERS.len());
    }

    /// The user guide's settings tables list every setting, and nothing else.
    #[test]
    fn the_user_guide_lists_every_setting() {
        let guide = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/user-guide.md"),
        )
        .unwrap();
        for k in SETTING_KEYS {
            assert!(
                guide.contains(&format!("| `{k}` |")),
                "docs/user-guide.md has no row for {k}"
            );
        }
        let rows = guide
            .lines()
            .filter(|l| l.starts_with("| `") && l.contains('.'))
            .filter(|l| {
                let key = l[3..].split('`').next().unwrap_or("");
                key.contains('.') && !key.contains(' ')
            })
            .count();
        assert_eq!(
            rows,
            SETTING_KEYS.len(),
            "a row for a setting that doesn't exist"
        );
    }

    /// Every `setting("…")` / `number("…")` the code asks for is a known key, so a
    /// typo can't quietly read a default forever.
    #[test]
    fn the_code_only_asks_for_known_keys() {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push(p);
                }
            }
        }
        let mut files = Vec::new();
        walk(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        let mut asked = 0;
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            for (call, known) in [
                (
                    ".setting(\"",
                    &SETTINGS.iter().map(|s| s.key).collect::<Vec<_>>(),
                ),
                (
                    ".number(\"",
                    &NUMBERS.iter().map(|n| n.key).collect::<Vec<_>>(),
                ),
            ] {
                for (i, _) in text.match_indices(call) {
                    let rest = &text[i + call.len()..];
                    let key = &rest[..rest.find('"').unwrap()];
                    asked += 1;
                    assert!(known.contains(&key), "{}: unknown key {key:?}", f.display());
                }
            }
        }
        assert!(asked > 20, "found only {asked} lookups");
    }
}
