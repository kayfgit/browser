//! The `:` command dispatcher: verb parsing + execution, target resolution
//! (bangs / queries / URLs), and the `:search` template resolver.

use crate::pages::Level;
use crate::panes::SplitDir;
use crate::{parse_open_flags, parse_tab_flag, program_exists, App, ModeKind};

/// Every verb [`App::run_command`] handles itself, short forms included. Aliases can't
/// take these names: an alias named `open` would silently change what `:open` does.
/// A test checks this list against the dispatcher's `match`, so it can't drift.
pub(crate) const BUILTIN_VERBS: &[&str] = &[
    "engine",
    "engines",
    "open",
    "o",
    "tabopen",
    "t",
    "edit",
    "e",
    "y",
    "yank",
    "read",
    "readwidth",
    "error",
    "err",
    "errors",
    "errs",
    "warn",
    "warns",
    "warnings",
    "msg",
    "msgs",
    "messages",
    "research",
    "rs",
    "te",
    "term",
    "ai",
    "model",
    "shell",
    "search",
    "js",
    "nojs",
    "save",
    "sv",
    "favorite",
    "fav",
    "bookmark",
    "bm",
    "saved",
    "favorites",
    "favs",
    "bookmarks",
    "unsave",
    "unfav",
    "delsave",
    "unbookmark",
    "reopen",
    "undo",
    "redo",
    "ads",
    "adblock",
    "extensions",
    "ext",
    "exts",
    "downloads",
    "dl",
    "default",
    "mute",
    "audio",
    "mutetab",
    "mt",
    "set",
    "settings",
    "options",
    "css",
    "scrollbar",
    "scrollbars",
    "sb",
    "video",
    "vid",
    "close",
    "tabclose",
    "bd",
    "vsplit",
    "vs",
    "vsp",
    "split",
    "hsplit",
    "sp",
    "write",
    "w",
    "wl",
    "wq",
    "x",
    "quit",
    "leave",
    "l",
    "update",
    "upgrade",
    "cancel",
    "stop",
    "detach",
    "detach!",
    "attach",
    "focus",
    "windows",
    "newwindow",
    "nw",
    "inspect",
    "devtools",
    "source",
    "viewsource",
    "src",
    "q",
    "q!",
    "saveprofile",
    "savep",
    "saveprof",
    "sprofile",
    "delprofile",
    "delprof",
    "rmprofile",
    "dp",
    "profile",
    "prof",
    "p",
    "profiles",
    "profs",
    "scratch",
    "scr",
    "sc",
    "freeze",
    "unfreeze",
    "sidebar",
    "vtabs",
    "hud",
    "glance",
    "unzap",
    "button",
    "unbutton",
    "buttons",
    "thaw",
    "reload",
    "r",
    "next",
    "tabnext",
    "tn",
    "prev",
    "tabprev",
    "tp",
    "back",
    "forward",
    "f",
    "fullscreen",
    "resize",
    "move",
    "history",
    "hist",
    "logs",
    "aihist",
    "aihistory",
    "clear",
    "alias",
    "unalias",
    "bang",
    "unbang",
    "resetbangs",
    "bangs",
    "theme",
    "restore",
    "commands",
    "help",
    "version",
    "news",
    "changelog",
    "whatsnew",
    "res",
    "resources",
];

/// Command verbs offered by command-bar autocomplete (`:ver`→`:version`). Longest-
/// useful canonical spellings; ordered so the first prefix match is the best one.
pub(crate) const COMMANDS: &[&str] = &[
    "open",
    "tabopen",
    "edit",
    "yank",
    "read",
    "readwidth",
    "research",
    "reload",
    "resize",
    "res",
    "resources",
    "reopen",
    "undo",
    "redo",
    "ai",
    "error",
    "errors",
    "warn",
    "warnings",
    "messages",
    "msg",
    "te",
    "term",
    "shell",
    "search",
    "js",
    "nojs",
    "ads",
    "adblock",
    "extensions",
    "default",
    "downloads",
    "mute",
    "audio",
    "mutetab",
    "set",
    "settings",
    "css",
    "video",
    "scrollbar",
    "model",
    "history",
    "logs",
    "aihist",
    "aihistory",
    "clear",
    "alias",
    "unalias",
    "bangs",
    "bang",
    "unbang",
    "resetbangs",
    "theme",
    "restore",
    // After "search"/"scratch"-style verbs above so `:s`/`:sc` keep their old
    // completions; "save" precedes "saved" so `:sav` completes to the common one.
    "save",
    "saved",
    "unsave",
    "next",
    "tabnext",
    "tabprev",
    "prev",
    "back",
    "forward",
    "freeze",
    "unfreeze",
    "sidebar",
    "vtabs",
    "hud",
    "glance",
    "unzap",
    "button",
    "unbutton",
    "buttons",
    "fullscreen",
    "move",
    "commands",
    "help",
    "version",
    "news",
    "changelog",
    "close",
    "vsplit",
    "split",
    // After "prev"/"reload" above, so `:p`/`:r` still complete to those first.
    "profile",
    "profiles",
    "saveprofile",
    "delprofile",
    "scratch",
    "write",
    "quit",
    "leave",
    "inspect",
    "source",
    "update",
    "cancel",
    "detach",
    "attach",
    "windows",
    "newwindow",
    // Last, so it can't shadow `:f`/`:fo`… (fullscreen/forward/freeze) — `:fa` is
    // unambiguous and reaches it.
    "favorites",
    "engine",
    "engines",
];

impl App {
    pub(crate) fn run_command(&mut self, line: &str) {
        let line = line.trim();
        crate::journal::log("cmd", format!(":{line}"));
        // Attribute any failure raised below to this command in the error log (keep the
        // line the user actually typed, before alias expansion).
        self.current_command = if line.is_empty() {
            None
        } else {
            Some(format!(":{line}"))
        };
        // Expand a leading command alias (`gh` → `open github.com`), appending any
        // typed args. Resolved here so aliases work everywhere `:` commands run.
        let expanded = self.expand_alias(line);
        let line = expanded.as_deref().unwrap_or(line);
        let (verb, rest) = match line.split_once(char::is_whitespace) {
            Some((v, r)) => (v, r.trim()),
            None => (line, ""),
        };
        match verb {
            "engine" => self.engine_command(rest),
            "engines" => self.list_engines(),
            // `:open`/`:o` open in THIS tab (replacing it); a leading `-t` opens a new
            // tab instead and `-n` a private (InPrivate, no-trace) one — combinable as
            // `-tn`. `:tabopen`/`:t` always open a new tab (that's their meaning); bare,
            // they ask for the address like `O` (what the `+` button runs).
            "open" | "o" => {
                let (new_tab, private, rest) = parse_open_flags(rest);
                self.open_tab_private(rest, self.nojs, new_tab, private);
            }
            "tabopen" | "t" => {
                let (_, private, rest) = parse_open_flags(rest);
                if rest.is_empty() {
                    self.enter_command(if private { "open -tn " } else { "open -t " });
                } else {
                    self.open_tab_private(rest, self.nojs, true, private);
                }
            }
            // Edit the current URL: drop into the command bar pre-filled with
            // `<verb> <current url>` so you can tweak and re-open it — `<verb>` is the
            // mode the tab was opened in (open/research/read/nojs) so e.g. editing a
            // `:research` tab re-opens with `:research`, not `:open`. Reads the LIVE
            // document URL (so in-page/SPA navigation gives the real address).
            "edit" | "e" => match self.current_url() {
                Some(url) => {
                    let verb = self.active_reopen_verb();
                    self.enter_command(&format!("{verb} {url}"));
                }
                None => self.set_status("no page to edit"),
            },
            // Yank (copy) the current URL to the system clipboard (also `yy`).
            "y" | "yank" => self.yank_url(),
            "read" => {
                let (new_tab, rest) = parse_tab_flag(rest);
                if rest.is_empty() {
                    self.read_toggle();
                } else {
                    // `replace` (open in this tab) is the default; `-t` opens a new tab.
                    self.start_read(rest, !new_tab, true);
                }
            }
            "readwidth" => self.read_width_command(rest),
            // This session's log in an engine-free, scrollable tab. `:err` / `:warn`
            // show the most recent error / warning, `:errors` / `:warns` all of them,
            // and `:msg` everything the bar has said: messages, warnings and errors.
            "error" | "err" => self.open_log_page(Some(Level::Err), false),
            "errors" | "errs" => self.open_log_page(Some(Level::Err), true),
            "warn" => self.open_log_page(Some(Level::Warn), false),
            "warns" | "warnings" => self.open_log_page(Some(Level::Warn), true),
            "msg" | "msgs" | "messages" => self.open_log_page(None, true),
            // Like :open (URL or → search engine) but lighter: JS on, images kept,
            // heavy media/embeds stripped. For "how do I…" / "best way to…" lookups.
            "research" | "rs" => {
                let (new_tab, private, rest) = parse_open_flags(rest);
                self.open_research(rest, new_tab, private);
            }
            "te" | "term" => {
                if rest.is_empty() {
                    self.open_terminal();
                } else {
                    self.run_term(rest);
                }
            }
            // `:ai` opens a native, engine-free AI tab (Groq). `:ai <q>` opens it
            // with the question (and answer) ready; bare `:ai` drops into the field
            // for a quick paste-key-then-ask flow.
            "ai" => self.open_ai_tab(rest),
            // Show or set the Groq model the `:ai` tab uses (persisted).
            "model" => {
                if rest.is_empty() {
                    self.set_status(format!(
                        "model = {}  (try: {} — or any Groq id via :model <id>)",
                        self.ai_model,
                        crate::ai::MODELS.join(", ")
                    ));
                } else {
                    self.set_ai_model(rest);
                }
            }
            "shell" => {
                if rest.is_empty() {
                    self.set_status(format!("shell = {}", self.term_command.join(" ")));
                } else {
                    let parts: Vec<String> = rest.split_whitespace().map(String::from).collect();
                    // Verify the program exists before applying, so a typo doesn't
                    // silently break `:te` (which would fail to spawn the shell).
                    if program_exists(&parts[0]) {
                        self.term_command = parts;
                        self.set_status(format!("shell set to: {}", self.term_command.join(" ")));
                    } else {
                        self.set_error(format!("shell not found on PATH: {}", parts[0]));
                    }
                }
            }
            // Customize the search engine used when `:open <query>` isn't a URL.
            // Accepts a short engine NAME (`:search ddg`, `:search google`, `:search
            // wiki` — looked up in the bang table) OR a full `%s` URL template.
            "search" => {
                if rest.is_empty() {
                    self.set_status(format!("search = {}", self.search_template));
                } else if let Some(t) = search_template_for(rest) {
                    self.search_template = t;
                    self.set_status(format!("search engine set to: {}", self.search_template));
                } else {
                    self.set_error(format!(
                        "unknown engine '{rest}' — use a name (ddg/google/wiki/…) or a %s URL template"
                    ));
                }
            }
            // Toggle JavaScript live (reloads the current tab; applies to new tabs).
            "js" => self.toggle_js(),
            // `:nojs <url>` still opens a one-off JavaScript-disabled tab.
            "nojs" => {
                if rest.is_empty() {
                    self.toggle_js();
                } else {
                    let (new_tab, private, rest) = parse_open_flags(rest);
                    self.open_tab_private(rest, true, new_tab, private);
                }
            }
            // Saved pages ("read it later"). `:save` keeps the page you're on —
            // optionally under a name — and `:saved` opens the picker. Stored in their
            // own file, so profiles and `:restore` never touch them (see `bookmarks`).
            "save" | "sv" | "favorite" | "fav" | "bookmark" | "bm" => self.run_action(
                "bookmark",
                serde_json::json!({ "do": "save", "name": rest.trim() }),
            ),
            "saved" | "favorites" | "favs" | "bookmarks" => self.open_saved_page(),
            "unsave" | "unfav" | "delsave" | "unbookmark" => self.run_action(
                "bookmark",
                serde_json::json!({ "do": "delete", "name": rest.trim() }),
            ),
            // Reopen the most recently closed tab (also `u` / Ctrl+Shift+T).
            "reopen" => self.reopen_closed(),
            "undo" => self.undo_layout(),
            "redo" => self.redo_layout(),
            // Ad blocking on/off (see `adblock`). Bare `:ads`/`:adblock` toggles. The
            // visible pages reload so the extension's change takes hold; persisted.
            "ads" | "adblock" => match rest.trim().to_ascii_lowercase().as_str() {
                "" => self.toggle_adblock(),
                "on" | "enable" | "ubo" | "ublock" => self.set_adblock(true),
                "off" | "none" | "disable" => self.set_adblock(false),
                other => self.set_error(format!(
                    "unknown adblock argument '{other}' — use: on or off"
                )),
            },
            // `:extensions` — the installed-extension picker (a vim tab); Enter toggles the
            // extension under the cursor on/off. See `open_extensions_page`.
            "extensions" | "ext" | "exts" => self.open_extensions_page(),
            // This session's downloads; `dir [path]` shows/changes where they're saved.
            // Register with Windows as a browser and open Default apps to pick it.
            "default" => {
                let result = match rest.trim() {
                    "" => crate::external::register(),
                    "remove" | "off" | "undo" => crate::external::unregister(),
                    other => Err(format!("unknown default argument '{other}' — use: remove")),
                };
                match result {
                    Ok(msg) => self.set_status(msg),
                    Err(e) => self.set_error(e),
                }
            }
            "downloads" | "dl" => match rest.trim().split_once(' ').unwrap_or((rest.trim(), "")) {
                ("", _) => self.open_downloads_page(),
                ("dir", path) => self.set_download_dir(path),
                (other, _) => {
                    self.set_error(format!("unknown downloads argument '{other}' — use: dir"))
                }
            },
            // Live page-feature toggles (apply instantly to every open web tab).
            "mute" | "audio" => {
                self.mute = !self.mute;
                self.broadcast_toggle("mute", self.mute);
                self.set_status(if self.mute { "audio muted" } else { "audio on" });
                self.window.request_redraw();
            }
            // `:set` lists the settings; `:set <key> [on|off|<number>|default]` changes
            // one (no value flips a switch); `:set <key>?` says what it does. They live
            // in config.toml.
            "settings" | "options" => self.open_settings_page(rest),
            "set" => {
                let mut words = rest.split_whitespace();
                match (words.next(), words.next()) {
                    (None, _) => self.open_settings_page(""),
                    (Some(key), value) => match self.apply_setting(key, value.unwrap_or("")) {
                        Ok(msg) => self.set_status(msg),
                        Err(e) => self.set_error(e),
                    },
                }
            }
            // `:mutetab [N]`: mute (or unmute) one tab, the current one by default.
            "mutetab" | "mt" => match rest.trim() {
                "" => self.toggle_tab_mute(None),
                n => match n.parse::<usize>() {
                    Ok(n) if n > 0 => self.toggle_tab_mute(Some(n - 1)),
                    _ => self.set_error(format!(":mutetab takes a tab number, not {n:?}")),
                },
            },
            "css" => {
                self.no_css = !self.no_css;
                self.broadcast_toggle("css", self.no_css);
                self.set_status(if self.no_css { "CSS off" } else { "CSS on" });
                self.window.request_redraw();
            }
            // Hide/show the pages' (WebView2) scrollbars, live on every web tab.
            "scrollbar" | "scrollbars" | "sb" => {
                self.no_scrollbar = !self.no_scrollbar;
                self.broadcast_toggle("scrollbar", self.no_scrollbar);
                self.set_status(if self.no_scrollbar {
                    "scrollbars hidden"
                } else {
                    "scrollbars shown"
                });
                self.window.request_redraw();
            }
            // `:video` (no args) toggles video stripping live on every web tab (like
            // `:research`, but reversible — turning it back on takes a reload to
            // restore already-stripped players). `:video <url>` hands the URL to an
            // external player (mpv) instead — handy for watching without the engine.
            "video" | "vid" => {
                if rest.is_empty() {
                    self.no_video = !self.no_video;
                    self.broadcast_toggle("video", self.no_video);
                    self.set_status(if self.no_video {
                        "video disabled (stripped from pages)"
                    } else {
                        "video enabled (reload pages to restore)"
                    });
                    self.window.request_redraw();
                } else {
                    self.play_video(rest);
                }
            }
            "close" | "tabclose" | "bd" => self.close_active(),
            // tmux-style panes: split the focused pane (side-by-side / stacked) into a
            // new blank pane. Navigate between them with Ctrl+W h/j/k/l.
            "vsplit" | "vs" | "vsp" => self.split_pane(SplitDir::Row),
            "split" | "hsplit" => self.split_pane(SplitDir::Col),
            // `:sp` is overloaded, and unambiguously so: splitting takes no arguments,
            // so a bare `:sp` is vim's split (muscle memory kept) and `:sp work` is
            // `:saveprofile work`.
            "sp" => {
                if rest.trim().is_empty() {
                    self.split_pane(SplitDir::Col);
                } else {
                    self.run_action(
                        "profile",
                        serde_json::json!({ "do": "save", "name": rest.trim() }),
                    );
                }
            }
            // Session is saved explicitly (vim-style): `:w` writes the current tabs +
            // UI state and `:quit` quits without saving. Writes the SESSION, never a
            // profile — `:saveprofile` is the only thing that touches a profile snapshot.
            "write" | "w" => {
                self.save_session();
                self.set_status("session written");
            }
            "quit" | "leave" | "l" => self.quit = true,
            // Write, then leave: the `:wq` of the browser's own quit verb.
            "wl" => {
                self.save_session();
                self.quit = true;
            }
            // Vim's quit commands don't quit the browser: reaching for them in a
            // terminal that turned out to be in Normal mode closed everything.
            // `cmdline.vim_quit_guard` off: they quit, as in vim.
            "q" | "q!" if !self.config.setting("cmdline.vim_quit_guard") => self.quit = true,
            "wq" | "x" if !self.config.setting("cmdline.vim_quit_guard") => {
                self.save_session();
                self.quit = true;
            }
            "q" | "q!" | "wq" | "x" => self.set_status(
                ":q doesn't quit the browser — use :quit or :leave (:l), or :wl to save first",
            ),
            // Profiles: named snapshots of the workspace (tabs + splits + window + UI
            // state). `:saveprofile` is the ONLY writer — `:w` records the live session
            // instead, so a snapshot never changes behind your back. See `profiles.rs`.
            "saveprofile" | "savep" | "saveprof" | "sprofile" => self.run_action(
                "profile",
                serde_json::json!({ "do": "save", "name": rest.trim() }),
            ),
            "delprofile" | "delprof" | "rmprofile" | "dp" => self.run_action(
                "profile",
                serde_json::json!({ "do": "delete", "name": rest.trim() }),
            ),
            // `:profile <name>` loads that snapshot; bare, it opens the picker (same
            // page as `:profiles`), which is also how you see where you are.
            "profile" | "prof" | "p" => {
                if rest.trim().is_empty() {
                    self.open_profiles_page();
                } else {
                    self.run_action(
                        "profile",
                        serde_json::json!({ "do": "load", "name": rest.trim() }),
                    );
                }
            }
            "profiles" | "profs" => self.open_profiles_page(),
            // The emacs-*scratch* escape hatch: park everything for a clean slate,
            // `:scratch` again to bring it all back.
            "scratch" | "scr" | "sc" => {
                self.run_action("profile", serde_json::json!({ "do": "scratch" }))
            }
            // Suspend every web tab to hold the least RAM possible while staying open
            // (WebView2 keeps a renderer process per tab); `:unfreeze` resumes them.
            "freeze" => self.freeze(),
            "unfreeze" | "thaw" => self.unfreeze(),
            "reload" | "r" => self.reload_active(),
            // Developer tools and page source for the active page (F12, Ctrl+Shift+U).
            // Check for a newer release, install it now, or choose how updates happen.
            "update" | "upgrade" => self.update_command(rest),
            // Stop what's in progress: downloads (the browser's own and pages'), and
            // `:ai` answers still coming in.
            "cancel" | "stop" => self.cancel_in_progress(),
            // Detached windows (see `detach.rs`): move the current tab into a window of
            // its own and back, and move the keyboard between windows.
            "detach" => self.detach(false),
            // The whole tab, split and all (`:detach` takes just the focused pane).
            "detach!" => self.detach(true),
            "newwindow" | "nw" => self.new_window(),
            "attach" => match rest.trim() {
                "" => self.attach(None),
                n => match n.parse() {
                    Ok(n) => self.attach(Some(n)),
                    Err(_) => self.set_error(format!("{n:?} isn't a window number")),
                },
            },
            "focus" => match rest.trim().parse() {
                Ok(n) => self.focus_window_number(n),
                Err(_) => self.set_error("usage: :focus <window number> (:windows lists them)"),
            },
            "windows" => {
                let summary = self.windows_summary();
                self.set_status(summary);
            }
            "inspect" | "devtools" => self.inspect_active(),
            "source" | "viewsource" | "src" => self.view_source_active(),
            "next" | "tabnext" | "tn" => self.switch_tab(1),
            "prev" | "tabprev" | "tp" => self.switch_tab(-1),
            "back" => self.history(false),
            "forward" => self.history(true),
            "f" | "fullscreen" => self.toggle_fullscreen(),
            // Bare: the hjkl modes. With values: straight to that size or place.
            "resize" if !rest.trim().is_empty() => self.resize_window_to(rest),
            "move" if !rest.trim().is_empty() => self.move_window_to(rest),
            "resize" => {
                self.mode = ModeKind::Resize;
                self.clear_status();
            }
            "move" => {
                self.mode = ModeKind::Move;
                self.clear_status();
            }
            // `:history` opens the visited list as a vim buffer; `:history clear
            // [period] [site]` wipes it (a shortcut for `:clear history …`).
            "history" | "hist" => {
                let r = rest.trim();
                if r == "clear" || r.starts_with("clear ") {
                    let period = r["clear".len()..].trim();
                    let line = if period.is_empty() {
                        "history".to_string()
                    } else {
                        format!("history {period}")
                    };
                    self.run_action("clear", crate::actions::clear_line_args(&line));
                } else {
                    self.open_history_page();
                }
            }
            // `:logs` — this launch's diagnostic log in a vim tab; `:logs folder` shows
            // the logs folder (older launches, crash dumps) in Explorer.
            "logs" => self.open_logs(rest.trim()),
            // `:aihist` — the saved `:ai` conversation picker (Enter on a row opens it).
            "aihist" | "aihistory" => self.open_ai_history_page(),
            // `:clear <what> [period] [site]` — the privacy/data actions (e.g. `:clear
            // cache 15m`, `:clear cookies reddit.com`, `:clear all`). A single verb (not
            // one per kind) keeps the command surface small; the same actions are what
            // the AI assistant drives. See `actions.rs`.
            "clear" => self.run_action("clear", crate::actions::clear_line_args(rest)),
            // Customization: `:alias` (list / set), `:unalias`, and the brick-proof
            // `:restore`. These run through the same action layer the AI drives.
            "alias" => {
                let r = rest.trim();
                if r.is_empty() {
                    self.open_alias_page();
                } else {
                    let (name, exp) = match r.split_once(char::is_whitespace) {
                        Some((n, e)) => (n, e.trim()),
                        None => (r, ""),
                    };
                    self.run_action(
                        "alias",
                        serde_json::json!({ "name": name, "expansion": exp }),
                    );
                }
            }
            "unalias" => self.run_action("unalias", serde_json::json!({ "name": rest.trim() })),
            // Bangs: `:bang <key> <url>` adds one of yours, `:bang <key>` says what a
            // bang does, `:unbang <key>` removes one (switching off a Kagi bang),
            // `:resetbangs [key]` undoes that, `:bangs [word]` lists/searches.
            "bang" => match rest.trim().split_once(char::is_whitespace) {
                Some((key, url)) => {
                    self.run_action("bang", serde_json::json!({ "key": key, "url": url.trim() }))
                }
                None if rest.trim().is_empty() => self.open_bangs_page(""),
                None => self.describe_bang(rest.trim()),
            },
            "unbang" => self.run_action("unbang", serde_json::json!({ "key": rest.trim() })),
            "resetbangs" => {
                self.run_action("resetbangs", serde_json::json!({ "key": rest.trim() }))
            }
            "bangs" => self.open_bangs_page(rest),
            // Appearance. Bare `:theme` opens config.toml in an editor terminal
            // (closing it applies the changes); `:theme <key> <value…>` sets one
            // field of the same action the AI drives — e.g. `:theme accent orange`,
            // `:theme term_font Cascadia Code`, `:theme term_font default`. Also:
            // `:theme install <scheme>` downloads a terminal scheme, `:theme reload`
            // re-applies a hand-edited config, `:theme show` lists the overrides.
            "theme" => {
                let r = rest.trim();
                if r.is_empty() {
                    self.edit_theme_config();
                } else if r == "reload" {
                    self.reload_config();
                } else if r == "show" {
                    self.set_status(self.theme_summary());
                } else if let Some(name) = r.strip_prefix("install") {
                    let name = name.trim();
                    if name.is_empty() {
                        self.set_error(
                            "usage: :theme install <scheme name>  (e.g. :theme install 3270-Dark)",
                        );
                    } else {
                        self.run_action("install_scheme", serde_json::json!({ "name": name }));
                    }
                } else {
                    let (key, val) = match r.split_once(char::is_whitespace) {
                        Some((k, v)) => (k, v.trim()),
                        None => (r, ""),
                    };
                    if val.is_empty() {
                        self.set_error(
                            "usage: :theme (edit config) · :theme <key> <value> · :theme \
                             install <scheme> · :theme reload · :theme show — keys: \
                             bar_height_pct, bar_bg, bar_fg, accent, bg, tabs, term_font, \
                             term_font_px, term_scheme, term_bg, term_fg ('default' resets)",
                        );
                    } else {
                        self.run_action("theme", serde_json::json!({ key: val }));
                    }
                }
            }
            "restore" => self.run_action("restore", serde_json::json!({})),
            // Tabs in a vertical sidebar: `:sidebar` toggles, `:sidebar on|off` sets.
            // Saved with the theme (it's the `tabs` theme key).
            "sidebar" | "vtabs" => {
                let side = match rest.trim() {
                    "on" => true,
                    "off" => false,
                    _ => !self.theme.sidebar,
                };
                let tabs = if side { "side" } else { "top" };
                self.run_action("theme", serde_json::json!({ "tabs": tabs }));
            }
            // A link in a floating card over this page (see `glance`); `:glance clicks
            // on|off` makes plain link clicks open one.
            "glance" => self.glance_command(rest),
            // Bring back everything `z` hid on this page.
            "unzap" => self.zap_undo(true),
            // Same as `;`: hide/show the tab strip/sidebar and the command bar.
            "hud" => self.toggle_hud(),
            // Clickable buttons: `:button <label> <command…>` adds or replaces one,
            // `:unbutton <label>` removes it, `:buttons` opens the page that lists,
            // runs, reorders and adds them, `:buttons off` hides them all and
            // `:buttons reset` brings back the defaults.
            "button" => {
                let (label, command) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                self.run_action(
                    "button",
                    serde_json::json!({ "do": "add", "label": label, "command": command.trim() }),
                );
            }
            "unbutton" => self.run_action(
                "button",
                serde_json::json!({ "do": "remove", "label": rest }),
            ),
            "buttons" => match rest {
                "off" | "reset" => self.run_action("button", serde_json::json!({ "do": rest })),
                _ => self.open_buttons_page(),
            },
            // `:help` opens the full page; `:help <topic>` jumps straight to that
            // command/action/section (e.g. :help theme, :help caret, :help bangs).
            "commands" | "help" => {
                let topic = rest.trim();
                let anchor = crate::pages::help_anchor(topic);
                self.open_commands_page(anchor.as_deref());
                if !topic.is_empty() && anchor.is_none() {
                    self.set_status(format!("no help topic '{topic}' — showing the full page"));
                }
            }
            "version" => self.open_version_page(),
            // What changed in each release, in a new tab (`-t` is still accepted).
            "news" | "changelog" | "whatsnew" => self.open_news(),
            // Total the browser's real footprint across its whole process tree
            // (browser.exe + WebView2 engine procs + pty-hosts), which Task Manager
            // scatters under a separate "WebView2 Manager" group.
            "res" | "resources" => self.open_resource_page(),
            "" => {}
            // A bare bang (`:!yt cats`) opens the whole line as a bang target (in
            // this tab, like `:open`).
            other if other.starts_with('!') => self.open_tab(line, self.nojs, false),
            other => self.set_error(format!("unknown command: {other}")),
        }
        self.current_command = None;
    }

    /// `:readwidth [n|full|reset]`: how many characters wide read mode's text column
    /// is (centred in the pane). Saved; open read tabs re-wrap at once.
    pub(crate) fn read_width_command(&mut self, rest: &str) {
        let width = match rest.trim() {
            "" => {
                self.set_status(match self.config.read_max_chars() {
                    Some(n) => {
                        format!("read text is {n} characters wide (:readwidth <n> | full | reset)")
                    }
                    None => "read text uses the whole pane (:readwidth <n> | reset)".to_string(),
                });
                return;
            }
            "full" | "off" | "0" => Some(0),
            "reset" | "default" => None,
            n => match n.parse::<u32>() {
                Ok(n) if n >= 20 => Some(n),
                _ => {
                    self.set_error("usage: :readwidth <characters, 20 or more> | full | reset");
                    return;
                }
            },
        };
        self.config.read_width = width;
        crate::config::save(&self.config);
        for tab in &mut self.tabs {
            if let Some(nr) = tab.native_mut() {
                nr.dirty = true;
            }
        }
        self.set_status(match self.config.read_max_chars() {
            Some(n) => format!("read text is now {n} characters wide"),
            None => "read text now uses the whole pane".to_string(),
        });
        self.window.request_redraw();
    }

    /// `:video <url>`: hand the URL to an external media player so it plays without
    /// the browser engine (lighter, and seekable). Prefers `mpv` (which streams
    /// YouTube & friends via yt-dlp), then `vlc`; reports if neither is installed.
    /// The player runs detached — we don't wait on it.
    pub(crate) fn play_video(&mut self, target: &str) {
        let url = browser_core::normalize_url(target).unwrap_or_else(|| target.trim().to_string());
        const PLAYERS: &[&str] = &["mpv", "vlc"];
        let Some(player) = PLAYERS.iter().copied().find(|p| program_exists(p)) else {
            self.set_error(
                "no external player found — install mpv (or vlc) to use :video <url>".to_string(),
            );
            return;
        };
        match std::process::Command::new(player).arg(&url).spawn() {
            Ok(_child) => self.set_status(format!("opening in {player}: {url}")),
            Err(e) => self.set_error(format!("failed to launch {player}: {e}")),
        }
    }

    /// Turn a command-bar target into a URL the way `:open` does: a bare query
    /// (spaces, or no scheme/dot like `rustlang`) — or anything that won't parse as
    /// a URL — goes to the configured search engine; a real address opens directly.
    pub(crate) fn resolve_target(&self, target: &str) -> String {
        if target.starts_with("view-source:") {
            return target.to_string();
        }
        // DuckDuckGo-style bangs (`!yt cats`, `!osrs dragon`) take priority: they
        // redirect to a specific site's search regardless of the default engine.
        if let Some(url) = self.expand_bang(target) {
            return url;
        }
        if browser_core::looks_like_query(target) {
            browser_core::search_url(&self.search_template, target)
        } else {
            browser_core::normalize_url(target)
                .unwrap_or_else(|| browser_core::search_url(&self.search_template, target))
        }
    }
}

/// The bang keys `:search <Tab>` offers: the common search engines.
const SEARCH_ENGINES: &[&str] = &["g", "ddg", "bing", "brave", "startpage", "ecosia", "qwant"];

/// The fixed argument choices Tab cycles through in the command bar (see
/// `App::accept_suggestion`): the candidates for the argument at position
/// `prior.len()` of `verb`, given the arguments already typed before it —
/// `("clear", [])` offers what to clear, `("clear", ["cache"])` offers periods.
/// `None` for free-text positions (URLs, queries, colour values, shell lines…);
/// toggles never appear here at all — they take no arguments.
pub(crate) fn arg_candidates(app: &App, verb: &str, prior: &[&str]) -> Option<Vec<String>> {
    fn own(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }
    const PERIODS: &[&str] = &["15m", "1h", "24h", "7d", "all"];
    let cands = match (verb, prior) {
        ("model", []) => own(crate::ai::MODELS),
        ("ads" | "adblock", []) => own(&["on", "off"]),
        ("clear", []) => own(&["history", "cookies", "cache", "all"]),
        ("update" | "upgrade", []) => own(&["check", "install", "auto", "notify", "off"]),
        ("clear", [_]) => own(PERIODS),
        ("history" | "hist", []) => own(&["clear"]),
        ("history" | "hist", ["clear"]) => own(PERIODS),
        ("theme", []) => own(&[
            "accent",
            "bar_bg",
            "bar_fg",
            "bar_height_pct",
            "bg",
            "term_bg",
            "term_fg",
            "term_font",
            "term_font_px",
            "term_scheme",
            "install",
            "reload",
            "show",
        ]),
        // `:search` takes any bang key; offer the common search engines.
        ("search", []) => own(SEARCH_ENGINES),
        ("readwidth", []) => own(&["full", "reset"]),
        // `:set <Tab>` cycles the setting keys, then a switch's values.
        ("set", []) => own(crate::config::SETTING_KEYS),
        ("set", [key]) if crate::config::switch_spec(key).is_some() => {
            own(&["on", "off", "default"])
        }
        ("set", [key]) if crate::config::number_spec(key).is_some() => own(&["default"]),
        ("help" | "commands", []) => crate::pages::help_topics(),
        // Saved profile names (plus the two always-there targets), so `:profile <Tab>`
        // cycles what you can actually switch to.
        ("profile" | "prof" | "p", []) => {
            let mut v = crate::session::list_profiles();
            v.push("default".to_string());
            v.push("scratch".to_string());
            v
        }
        ("delprofile" | "delprof" | "rmprofile" | "dp", []) => crate::session::list_profiles(),
        // Saving over an existing profile is common enough to cycle the names too.
        ("saveprofile" | "savep" | "saveprof" | "sprofile" | "sp", []) => {
            crate::session::list_profiles()
        }
        // The saved pages' own names, so `:unsave <Tab>` cycles what can be removed
        // (in list order — newest first, matching the `:saved` picker).
        ("unsave" | "unfav" | "delsave" | "unbookmark", []) => app
            .saved
            .iter()
            .map(|b| b.name.clone())
            .filter(|n| !n.trim().is_empty())
            .collect(),
        // Alias names are the user's own — sorted so the cycle order is stable.
        ("alias" | "unalias", []) => {
            let mut v: Vec<String> = app.config.aliases.keys().cloned().collect();
            v.sort();
            v
        }
        _ => return None,
    };
    (!cands.is_empty()).then_some(cands)
}

/// Resolve a `:search` argument into a search-URL template: a bare engine name
/// (looked up in the bang table — `ddg`, `google`, `wiki`, `yt`, …) maps to its
/// template; anything containing `%s` or `://` is taken as a literal template.
/// `None` for an unrecognized name with no `%s`.
pub(crate) fn search_template_for(arg: &str) -> Option<String> {
    let a = arg.trim();
    if a.contains("%s") || a.contains("://") {
        return Some(a.to_string());
    }
    browser_core::bang_search_template(a).map(|t| t.to_string())
}

#[cfg(test)]
mod tests {
    use super::BUILTIN_VERBS;
    use std::collections::BTreeSet;

    /// The verbs `run_command` matches on, read from its source: the string literals
    /// before `=>` on each top-level arm of `match verb`.
    fn dispatched_verbs() -> BTreeSet<String> {
        let src = include_str!("commands.rs");
        let start = src
            .find("        match verb {")
            .expect("run_command's match");
        let end = start
            + src[start..]
                .find("other if other.starts_with('!')")
                .expect("the bang arm ends the verb arms");
        let mut verbs = BTreeSet::new();
        for line in src[start..end].lines() {
            // Top-level arms sit at exactly 12 spaces; nested matches are deeper.
            let Some(arm) = line.strip_prefix("            ") else {
                continue;
            };
            if !arm.starts_with('"') {
                continue;
            }
            let pattern = arm
                .split("=>")
                .next()
                .filter(|_| arm.contains("=>"))
                .unwrap_or_else(|| panic!("keep each verb pattern on one line: {line}"));
            // A guard (`"q" if <a setting is off>`) isn't part of the pattern.
            let pattern = pattern.split(" if ").next().unwrap_or(pattern);
            for literal in pattern.split('"').skip(1).step_by(2) {
                if !literal.is_empty() {
                    verbs.insert(literal.to_string());
                }
            }
        }
        verbs
    }

    #[test]
    fn every_offered_search_engine_is_a_bang() {
        for key in super::SEARCH_ENGINES {
            assert!(
                browser_core::bang_search_template(key).is_some(),
                "!{key} isn't in the bang list"
            );
        }
    }

    #[test]
    fn builtin_verbs_match_the_dispatcher() {
        let listed: BTreeSet<String> = BUILTIN_VERBS.iter().map(|v| v.to_string()).collect();
        let dispatched = dispatched_verbs();
        assert!(
            dispatched.len() > 100,
            "parsed too few verbs: {dispatched:?}"
        );
        let missing: Vec<_> = dispatched.difference(&listed).collect();
        let extra: Vec<_> = listed.difference(&dispatched).collect();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "BUILTIN_VERBS is out of sync with run_command: add {missing:?}, remove {extra:?}"
        );
    }
}
