//! Input handling: per-mode key dispatch, the command bar's keys and autocomplete
//! (the line editing itself is in `cmdline.rs`), the read/web caret modes, and the
//! Insert/Passthrough mode transitions.

use tao::event::KeyEvent;
use tao::keyboard::{Key, KeyCode};

use crate::app::KeyPrefix;
use crate::chrome::history_display;
use crate::hints::HintAct;
use crate::panes::SplitDir;
use crate::{clipboard_get, clipboard_set, vim, App, ModeKind, COMMANDS};

/// `:resize` / `:move` step per `h`/`j`/`k`/`l`, in physical pixels; Shift makes it
/// [`WINDOW_STEP_SMALL`], Ctrl [`WINDOW_STEP_LARGE`].
const WINDOW_STEP: i32 = 40;
const WINDOW_STEP_SMALL: i32 = 8;
const WINDOW_STEP_LARGE: i32 = 200;

impl App {
    pub(crate) fn handle_key(&mut self, key: &KeyEvent) {
        // Alt+Tab straggler: switching INTO the browser can (re)deliver the Tab that
        // completed the switch — sometimes with Alt still reported held. Nothing in
        // the shell wants a Tab that soon after an app switch (or one with Alt down),
        // so swallow it in EVERY mode. A page that holds focus never sends its keys
        // here; the page script has the same guard (`strayTab` in bridge.js).
        if matches!(key.logical_key, Key::Tab)
            && (self.modifiers.alt_key()
                || self.frames[self.focused].last_focus_gain.elapsed()
                    < std::time::Duration::from_millis(300))
        {
            return;
        }
        // Ctrl+S straggler: the `s` of the Ctrl+S that just left passthrough has been
        // seen arriving a beat later, with Ctrl already forgotten (keyboard focus was
        // moving from the page back to the shell), and opening scroll hints.
        if self.mode == ModeKind::Normal
            && leave_chord_straggler(
                key.physical_key,
                self.left_passthrough_at.map(|t| t.elapsed()),
            )
        {
            crate::journal::log("key", "dropped the S of the Ctrl+S that left passthrough");
            return;
        }
        // The panic button: Ctrl+Alt+Shift+R resets all customization, in any mode and
        // ahead of every binding. A focused page gets the same through WebView2's
        // accelerator event (see `shellkeys`).
        let m = self.modifiers;
        if key.physical_key == KeyCode::KeyR && m.control_key() && m.alt_key() && m.shift_key() {
            self.run_action("restore", serde_json::json!({}));
            return;
        }
        // The diagnostic log gets the browser's own keys, never text typed into a page,
        // a terminal, a prompt, or the command line (whose finished line is logged as
        // the command it runs).
        if key_is_loggable(
            self.mode,
            matches!(key.logical_key, Key::Character(_) | Key::Space),
        ) {
            let m = self.modifiers;
            crate::journal::log(
                "key",
                format!(
                    "{:?}{}{}{} in {:?}",
                    key.logical_key,
                    if m.control_key() { " +ctrl" } else { "" },
                    if m.alt_key() { " +alt" } else { "" },
                    if m.shift_key() { " +shift" } else { "" },
                    self.mode
                ),
            );
        }
        // Receiving a key here means the shell holds the keyboard, so any prior
        // page-focus yield is over.
        self.page_focus_yielded = false;
        match self.mode {
            ModeKind::Command | ModeKind::Find => self.key_command(key),
            ModeKind::Resize => self.key_resize(key),
            ModeKind::Move => self.key_move(key),
            ModeKind::PaneResize => self.key_pane_resize(key),
            ModeKind::PaneMove => self.key_pane_move(key),
            ModeKind::Hint => self.key_hint(key),
            ModeKind::Scroll => self.key_scroll(key),
            ModeKind::Caret | ModeKind::ScrollCaret => self.key_caret(key),
            ModeKind::Ask => self.key_ask(key),
            // Light field typing (web only): the page has focus and the bridge + hook own
            // the leave key; this is the shell-side fallback for the beat right after
            // entering, before focus lands on the page. Esc leaves. Ctrl+V is left to the
            // page as a normal paste — to enter passthrough, leave Insert first, then Ctrl+V.
            ModeKind::Insert => {
                if matches!(key.logical_key, Key::Escape) && !self.modifiers.shift_key() {
                    self.exit_to_normal();
                }
            }
            // Sticky typing mode. The content normally has focus (web page) or the shell
            // forwards to it (terminal / AI), and the page script + WebView2 accelerator
            // handler (see `shellkeys`) own
            // the leave chords; these arms are the shell-side fallbacks.
            ModeKind::Passthrough => {
                if self.active_is_ai() {
                    // AI tabs type straight into their native field (no webview); key_ai
                    // owns Esc (leave), Enter (send), Ctrl+U (clear).
                    self.key_ai(key);
                } else if self.active_is_term() {
                    // Native terminal: Ctrl+S leaves; Esc and everything else go to the
                    // PTY (vim needs Esc). A few chords stay shell-owned: Ctrl+V pastes
                    // the clipboard into the PTY, Ctrl +/-/0 zoom.
                    if self.modifiers.control_key() && key.physical_key == KeyCode::KeyS {
                        return self.exit_to_normal();
                    }
                    // Ctrl+Shift+O labels the links on screen (Alacritty's chord).
                    if self.modifiers.control_key()
                        && self.modifiers.shift_key()
                        && key.physical_key == KeyCode::KeyO
                    {
                        return self.enter_term_hints();
                    }
                    if self.modifiers.control_key() {
                        match key.physical_key {
                            KeyCode::KeyV => return self.term_paste(),
                            KeyCode::Equal => return self.zoom_by(1),
                            KeyCode::Minus => return self.zoom_by(-1),
                            KeyCode::Digit0 => return self.zoom_reset(),
                            _ => {}
                        }
                    }
                    self.key_term(key);
                } else {
                    // Web page: sticky — leaves only on Ctrl+S or Shift+Esc. Plain Esc is
                    // left for the page (a web SSH/vim needs it), so passthrough is never
                    // exited by a bare Esc, a click, or navigation.
                    let leave = (self.modifiers.control_key() && key.physical_key == KeyCode::KeyS)
                        || (matches!(key.logical_key, Key::Escape) && self.modifiers.shift_key());
                    if leave {
                        self.exit_to_normal();
                    }
                }
            }
            ModeKind::Normal => self.key_normal(key),
        }
        // A question that arrived while you were busy shows once you're back.
        if self.mode == ModeKind::Normal {
            self.ask_next();
        }
        self.window.request_redraw();
    }

    pub(crate) fn key_normal(&mut self, key: &KeyEvent) {
        // Ctrl+W window prefix: the next key picks a pane action (vim-window style).
        // h/j/k/l move focus, Shift+H/J/K/L enter repeatable resize, s/v split (stacked
        // / side-by-side), c/q close the pane. Matched on the physical key so it works
        // whether or not Ctrl is still held. A prefix left dangling past the timeout is
        // dropped so a forgotten Ctrl+W can't hijack a later key (that key falls through
        // to its normal binding).
        let prefix = self
            .pending_prefix
            .take()
            .filter(|(p, at)| at.elapsed() <= p.timeout())
            .map(|(p, _)| p);
        if prefix == Some(KeyPrefix::Window) {
            let resize = self.modifiers.shift_key();
            match key.physical_key {
                KeyCode::KeyH if resize => self.enter_pane_resize('h'),
                KeyCode::KeyJ if resize => self.enter_pane_resize('j'),
                KeyCode::KeyK if resize => self.enter_pane_resize('k'),
                KeyCode::KeyL if resize => self.enter_pane_resize('l'),
                KeyCode::KeyH => self.move_pane_focus('h'),
                KeyCode::KeyJ => self.move_pane_focus('j'),
                KeyCode::KeyK => self.move_pane_focus('k'),
                KeyCode::KeyL => self.move_pane_focus('l'),
                KeyCode::KeyS => self.split_pane(SplitDir::Col),
                KeyCode::KeyV => self.split_pane(SplitDir::Row),
                KeyCode::KeyC | KeyCode::KeyQ => self.close_active(),
                // Grab a pane to move it: `m` grabs the focused pane, a digit pulls
                // that tab-bar entry into the split. `b` (or vim's `T`) breaks the
                // focused pane out into a tab of its own.
                KeyCode::KeyM => self.grab_focused_pane_move(),
                KeyCode::KeyB | KeyCode::KeyT => self.break_pane(),
                // Flip the focused pane's split between side-by-side and stacked.
                KeyCode::KeyR => self.toggle_pane_orientation(),
                // Detached windows: `d` detaches this entry into a window of its own, `n`
                // opens an empty one,
                // `a` sends a detached window's tabs back, `]` / `[` move the keyboard
                // to the next / previous window.
                KeyCode::KeyD => self.detach(false),
                KeyCode::KeyN => self.new_window(),
                KeyCode::KeyA => self.attach(None),
                KeyCode::BracketRight => self.cycle_window(1),
                KeyCode::BracketLeft => self.cycle_window(-1),
                _ => {
                    if let Some(n) = digit_index(key.physical_key) {
                        self.grab_pane_move(n);
                    }
                }
            }
            return;
        }
        // `y` yank prefix (vimium/qutebrowser style): `yf` hints the links and copies
        // the picked address instead of going there, `yy` copies this page's URL
        // (same as `:y`). Like Ctrl+W it's dropped once stale, so a stray `y` can't
        // eat a later key. Note `y` only ever arms here — the pagers, the caret modes
        // and terminal vi-mode all claim `y` as their own yank before we get this far.
        if prefix == Some(KeyPrefix::Yank) {
            match key.physical_key {
                KeyCode::KeyF if !self.active_is_term() => self.enter_hint(HintAct::Copy),
                KeyCode::KeyF => self.set_status("no links to yank in a terminal"),
                KeyCode::KeyY => self.yank_url(),
                // Esc backs out of the prefix without complaining.
                KeyCode::Escape => self.set_status(""),
                _ => self.set_status("y: f copies a link · y copies the page URL"),
            }
            return;
        }
        // `gg` jumps to the top. Anything else after a lone `g` just drops the prefix
        // and runs its own binding below (so `gG` still jumps to the bottom).
        if prefix == Some(KeyPrefix::Go)
            && !self.modifiers.control_key()
            && matches!(&key.logical_key, Key::Character(s) if *s == "g")
        {
            self.scroll_edge(false);
            return;
        }
        // Once a `/` search is live, `n`/`N` step through matches and Esc clears it
        // (qutebrowser-style) — in every tab type, so this takes precedence over both
        // the vim pager and the normal tab/scroll bindings.
        if self.find.active && !self.modifiers.control_key() {
            match &key.logical_key {
                Key::Character(s) if *s == "n" => {
                    self.find_step(true);
                    return;
                }
                Key::Character(s) if *s == "N" => {
                    self.find_step(false);
                    return;
                }
                Key::Escape => {
                    self.find_clear();
                    return;
                }
                _ => {}
            }
        }
        // In a glance, Esc closes it (back to the page behind).
        if self.active_is_glance() && matches!(key.logical_key, Key::Escape) {
            self.close_glance();
            return;
        }
        // Terminal copy/vi mode (Shift+Esc): vi motions move a cursor over the live
        // grid, v/V select, y yanks, i/Enter resumes. Unhandled keys (`:`/x/n/p) fall
        // through to the normal browser bindings.
        if self.active_is_term() {
            self.ensure_term_vi(); // a tab/pane switch can leave vi mode off (stuck cursor)
        }
        // Ctrl+Shift+O labels the terminal's links, in copy mode as while typing.
        if self.active_is_term()
            && self.modifiers.control_key()
            && self.modifiers.shift_key()
            && key.physical_key == KeyCode::KeyO
        {
            self.enter_term_hints();
            return;
        }
        if self.active_term_vi() && self.key_term_vi(key) {
            return;
        }
        // On the `:history` and `:aihist` pickers, `d` deletes the entry/chat under
        // the cursor (or the whole visual selection); `u` is inert. Half-page scrolling
        // stays on the Ctrl chords. Intercept before the generic pager, where plain
        // `d`/`u` would otherwise half-page scroll (the reported "d acts like Ctrl+D" bug).
        if self.active_is_vim() && !self.modifiers.control_key() {
            let is_hist = self.active_url() == Some("browser://history");
            let is_aihist = self.active_url() == Some("browser://aihist");
            let is_profiles = self.active_url() == Some("browser://profiles");
            let is_saved = self.active_url() == Some("browser://saved");
            if self.active_url() == Some("browser://buttons") {
                if let Key::Character(s) = &key.logical_key {
                    match *s {
                        "d" => return self.buttons_page_delete(),
                        "K" => return self.buttons_page_move(-1),
                        "J" => return self.buttons_page_move(1),
                        "u" => return,
                        _ => {}
                    }
                }
            }
            if is_hist || is_aihist || is_profiles || is_saved {
                if let Key::Character(s) = &key.logical_key {
                    match *s {
                        "d" => {
                            if is_aihist {
                                self.delete_ai_chat_lines();
                            } else if is_profiles {
                                self.delete_profile_entry();
                            } else if is_saved {
                                self.delete_saved_lines();
                            } else {
                                self.delete_history_lines();
                            }
                            return;
                        }
                        "u" => return,
                        _ => {}
                    }
                }
            }
        }
        // `:downloads`: Enter opens, `e` shows in folder, `d` cancels/forgets.
        if self.active_is_vim() && !self.modifiers.control_key() && self.key_downloads_page(key) {
            return;
        }
        // A `:error`/`:errors` tab is a read-only vim pager: let it claim the motion/
        // visual/yank keys first; anything it doesn't want (`:`, n/p, x, …) falls
        // through to the normal browser bindings below.
        if self.active_is_vim() && self.key_vim(key) {
            return;
        }
        // Read-mode caret/visual selection (engine-free read tab): once active it
        // claims motion/visual/yank keys; `v`/`V` below enter it.
        if self.read_caret_active() && self.key_read_caret(key) {
            return;
        }
        // AI tab: it's a read-only vim buffer in Normal mode (motions/visual/yank,
        // Ctrl+D/U), exactly like the `:error`/`:res` pager. Keys it doesn't claim
        // (`i`/`:`/x/n/p/digits…) fall through to the normal browser bindings.
        if self.active_is_ai() && self.key_ai_nav(key) {
            return;
        }
        // F12 opens the page's developer tools, as in other browsers.
        if key.logical_key == Key::F12 {
            self.inspect_active();
            return;
        }
        // Chords (with Ctrl) take precedence over plain keys.
        if self.modifiers.control_key() {
            match key.physical_key {
                KeyCode::KeyV => self.enter_passthrough(),
                // Copy what's selected in the content: a page's mouse selection, a
                // terminal's or pager's. Clipboard tools that grab "the selection" from
                // any app send these (e.g. a translator's hotkey sends Ctrl+Insert).
                KeyCode::KeyC | KeyCode::Insert => self.copy_selection(),
                // Ctrl+W: arm the window/pane prefix (next key picks the action), with a
                // timestamp so a dangling prefix expires instead of eating a later key.
                KeyCode::KeyW => {
                    self.pending_prefix = Some((KeyPrefix::Window, std::time::Instant::now()));
                }
                // Reopen the last closed tab (the familiar browser shortcut).
                KeyCode::KeyT if self.modifiers.shift_key() => self.reopen_closed(),
                // Redo what `u` undid (vim's Ctrl+R).
                KeyCode::KeyR if !self.modifiers.shift_key() => self.redo_layout(),
                // Page source and developer tools (Ctrl+U itself scrolls, below).
                KeyCode::KeyU if self.modifiers.shift_key() => self.view_source_active(),
                KeyCode::KeyI if self.modifiers.shift_key() => self.inspect_active(),
                // Half-page scroll (vim Ctrl+D / Ctrl+U).
                KeyCode::KeyD => self.scroll(self.half_page()),
                KeyCode::KeyU => self.scroll(-self.half_page()),
                // Browser (chrome) zoom: the bars + terminal font. Web page content is
                // the separate plain `+/-` binding below.
                KeyCode::Equal => self.zoom_by(1),
                KeyCode::Minus => self.zoom_by(-1),
                KeyCode::Digit0 => self.zoom_reset(),
                _ => {}
            }
            return;
        }
        // Shift+digit: the tab strip past 9 — Shift+1 → the 11th entry … Shift+9 →
        // the 19th (plain 1-9 jump to 1-9 below; Shift+0 stays `)` = zoom reset).
        // Matched on the PHYSICAL key because the logical character is layout-
        // dependent punctuation (!@#…) — but only when the logical key is NOT itself
        // a digit, so layouts where digits already need Shift (AZERTY) keep their
        // plain 1-9 jumps instead of landing in the second bank.
        if self.modifiers.shift_key()
            && !matches!(&key.logical_key,
                Key::Character(s) if s.len() == 1 && s.as_bytes()[0].is_ascii_digit())
        {
            if let Some(n) = digit_index(key.physical_key) {
                self.jump_to(10 + n);
                return;
            }
        }
        match &key.logical_key {
            Key::Character(s) => match *s {
                ":" => self.enter_command(""),
                // `o` opens in THIS tab; `O` opens in a new tab (prefills `:open -t`).
                "o" => self.enter_command("open "),
                "O" => self.enter_command("open -t "),
                "j" => self.scroll(80),
                "k" => self.scroll(-80),
                // Horizontal page scroll (H/L are history back/forward).
                "h" => self.scroll_x(-80),
                "l" => self.scroll_x(80),
                // Undo the last change to the tabs and layout, whatever it was: an opened
                // or closed tab, a split, a pane move, a tab move… (vim's `u`; `Ctrl+R` redoes).
                "u" => self.undo_layout(),
                // `g` arms the `gg` prefix (handled at the top of `key_normal`).
                "g" => self.pending_prefix = Some((KeyPrefix::Go, std::time::Instant::now())),
                "G" => self.scroll_edge(true),
                "/" => self.enter_find(),
                "i" => {
                    // `i` types into the content. A web page enters the light Insert mode
                    // (auto-leaves on click-away / navigation); a terminal or the AI field
                    // have no lighter mode, so they go straight to the sticky passthrough.
                    if self.active_is_ai() {
                        self.enter_ai_passthrough();
                    } else if self.active_is_term() {
                        self.enter_passthrough();
                    } else {
                        self.enter_insert();
                    }
                }
                // Hint mode labels clickable things — but a terminal has none, and
                // its copy/vi mode (handled above) uses f/F/t/T for vim find-char.
                // So suppress hints on terminal tabs (the source of the f/F conflict).
                "f" if !self.active_is_term() => self.enter_hint(HintAct::Follow),
                "s" => self.enter_hint(HintAct::Scroll),
                // `q` hints open the picked link in a glance over this page.
                "q" if !self.active_is_term() && !self.config.setting("glance.enabled") => {
                    self.set_status("glance is switched off — :set glance.enabled on")
                }
                "q" if !self.active_is_term() => self.enter_hint(HintAct::Glance),
                // `z` hints hide the picked part of the page; `Z` brings back the last.
                "z" if !self.active_is_term() => self.enter_hint(HintAct::Zap),
                "Z" if !self.active_is_term() => self.zap_undo(false),
                // In a glance, `t` keeps it as a tab of its own.
                "t" if self.active_is_glance() => self.keep_glance(),
                // Shift+F: hints open the picked link in a NEW tab (like `:open -t`).
                "F" if !self.active_is_term() => self.enter_hint(HintAct::NewTab),
                // `y` is a prefix, not an action — the next key says what to yank
                // (see the handler at the top of `key_normal`).
                "y" => {
                    self.pending_prefix = Some((KeyPrefix::Yank, std::time::Instant::now()));
                    self.set_status("y — f: copy a link · y: copy the page URL");
                }
                // Caret mode — a vim cursor on the page; a second v/V starts the
                // charwise/linewise selection to yank. Read tabs use the native
                // caret; web tabs (open/research) use the injected page caret.
                // Terminal tabs are excluded.
                "v" | "V" => {
                    if self.active_is_read_native() {
                        self.enter_read_caret();
                    } else if self.active_webview().is_some() && !self.active_is_term() {
                        self.enter_web_caret();
                    }
                }
                "x" => self.close_active(),
                "r" => self.reload_active(),
                // Hide / show the HUD (tab strip or sidebar + command bar).
                ";" => self.toggle_hud(),
                // On an AI tab, H/L step through saved chats; elsewhere they're
                // page history (back/forward).
                "H" => {
                    if self.active_is_ai() {
                        self.ai_history(false);
                    } else {
                        self.history(false);
                    }
                }
                "L" => {
                    if self.active_is_ai() {
                        self.ai_history(true);
                    } else {
                        self.history(true);
                    }
                }
                "n" => self.switch_tab(1),
                "p" => self.switch_tab(-1),
                "<" => self.move_tab(-1),
                ">" => self.move_tab(1),
                // Web-content zoom (page scale), separate from the chrome `Ctrl +/-`.
                // Both the unshifted (`=`/`-`) and shifted (`+`/`_`) keys work, so
                // "+/-" and "Shift +/-" both hit it; `)` (Shift+0) resets to 100%.
                "+" | "=" => self.content_zoom_by(1),
                "-" | "_" => self.content_zoom_by(-1),
                ")" => self.content_zoom_reset(),
                d if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() => {
                    let n = (d.as_bytes()[0] - b'0') as usize;
                    if n >= 1 {
                        self.jump_to(n - 1);
                    }
                }
                _ => {}
            },
            Key::ArrowDown => self.scroll(80),
            Key::ArrowUp => self.scroll(-80),
            Key::ArrowLeft => self.scroll_x(-80),
            Key::ArrowRight => self.scroll_x(80),
            // Enter on a `:history` or `:saved` line opens that entry (Shift+Enter →
            // new tab); on a `:aihist` line it opens that saved chat; a no-op elsewhere.
            Key::Enter => match self.active_url() {
                Some("browser://aihist") => self.open_ai_history_entry(),
                Some("browser://extensions") => self.toggle_extension_entry(),
                #[cfg(windows)]
                Some(crate::engines::picker::URL) => self.engine_picker_enter(),
                Some("browser://profiles") => self.switch_to_profile_entry(),
                Some("browser://saved") => self.open_saved_entry(self.modifiers.shift_key()),
                Some("browser://buttons") => self.buttons_page_enter(),
                _ => self.open_history_entry(self.modifiers.shift_key()),
            },
            _ => {}
        }
    }

    /// Enter on a line of the `:history` pager: open the URL on the cursor line —
    /// in this tab, or a new one when `new_tab` (Shift+Enter). A no-op on any other
    /// tab or on a non-URL line (the header/blank), so plain Enter is otherwise inert.
    pub(crate) fn open_history_entry(&mut self, new_tab: bool) {
        if self.active_url() != Some("browser://history") {
            return;
        }
        let Some(line) = self.active_vim().map(|b| b.line_text(b.cy)) else {
            return;
        };
        let url = line.trim();
        if url.starts_with("http") {
            self.open_tab(url, self.nojs, new_tab);
        }
    }

    /// Enter on a `:profiles` row: switch to that profile (`default` = the unnamed
    /// session, `scratch` = the clean slate). A no-op on the header/blank rows. The
    /// picker itself goes away with the rest of the tabs — you land in the profile.
    pub(crate) fn switch_to_profile_entry(&mut self) {
        let Some(name) = self.profile_row_under_cursor() else {
            return;
        };
        self.run_action("profile", serde_json::json!({ "do": "load", "name": name }));
    }

    /// `d` on a `:profiles` row: delete that saved profile and refresh the picker.
    /// The `default` and `scratch` rows aren't files, so they're refused.
    pub(crate) fn delete_profile_entry(&mut self) {
        let Some(name) = self.profile_row_under_cursor() else {
            return;
        };
        if matches!(name.as_str(), "default" | "scratch") {
            self.set_error(format!(
                "'{name}' isn't a saved profile — nothing to delete"
            ));
            return;
        }
        self.run_action(
            "profile",
            serde_json::json!({ "do": "delete", "name": name }),
        );
        // Only refresh if the picker survived (deleting doesn't switch, so it did).
        if self.active_url() == Some("browser://profiles") {
            self.open_profiles_page();
        }
    }

    /// The profile name on the `:profiles` cursor line, or `None` on a header/blank row.
    fn profile_row_under_cursor(&self) -> Option<String> {
        if self.active_url() != Some("browser://profiles") {
            return None;
        }
        let buf = self.active_vim()?;
        let lines: Vec<String> = buf
            .lines
            .iter()
            .map(|chars| chars.iter().collect::<String>())
            .collect();
        crate::profiles::profile_at_row(&lines, buf.cy)
    }

    /// Enter on an `:extensions` row: flip that extension on/off (WebView2 enable/disable),
    /// update the cached list, and refresh the picker in place. A no-op on any other tab or a
    /// header/blank line (the id parse simply finds no matching extension).
    pub(crate) fn toggle_extension_entry(&mut self) {
        if self.active_url() != Some("browser://extensions") {
            return;
        }
        let Some(line) = self.active_vim().map(|b| b.line_text(b.cy)) else {
            return;
        };
        // Row form: "[on ]  Name    <id>" — the id is the last whitespace-delimited token.
        let Some(id) = line.split_whitespace().last().map(str::to_string) else {
            return;
        };
        let Some(crate::tabs::TabContent::Extensions { view, items, .. }) = self
            .active
            .and_then(|i| self.tabs.get(i))
            .map(|t| &t.content)
        else {
            return;
        };
        let target = *view;
        let Some(pos) = items.iter().position(|e| e.id == id) else {
            return;
        };
        let want = !items[pos].enabled;
        let mut items = items.clone();
        let Some(view) = self.view_by_id(target) else {
            self.set_error(
                "the source page was closed or replaced — reopen :extensions from a web page",
            );
            return;
        };
        if let Err(error) = crate::extensions::set_enabled(view, id, want) {
            self.set_error(error);
            return;
        }
        items[pos].enabled = want;
        let name = items[pos].name.trim().to_string();
        self.show_extensions_page(target, items);
        let name = if name.is_empty() {
            "extension".to_string()
        } else {
            name
        };
        self.set_status(format!(
            "{} {name}",
            if want { "enabled" } else { "disabled" }
        ));
    }

    /// `d` on the `:history` pager: delete the visited entry under the cursor — or,
    /// with a visual selection, every selected entry — from the history list, then
    /// rebuild the page. A no-op on any other tab. The change is in memory (like
    /// `:clear history`); it's persisted on the next session write.
    pub(crate) fn delete_history_lines(&mut self) {
        if self.active_url() != Some("browser://history") {
            return;
        }
        // The row span to delete: the visual selection if any, else the cursor line.
        let Some((lo, hi)) = self.active_vim().map(|b| b.selected_rows()) else {
            return;
        };
        // The page is a 2-line header (title + blank) followed by the URLs in the
        // same order as `history`, so row r maps to history index r - HEADER.
        const HEADER: usize = 2;
        if hi < HEADER {
            return;
        }
        let removed = self
            .visited
            .remove_range(lo.max(HEADER) - HEADER, hi - HEADER);
        if removed == 0 {
            return;
        }
        // Rebuild and park the cursor on whatever slid up into the deleted row.
        let lines = crate::pages::history_lines(&self.visited);
        self.relist_active_pager(lines, Some(lo));
        let plural = if removed == 1 { "entry" } else { "entries" };
        self.set_status(format!("deleted {removed} history {plural}"));
    }

    /// `d` on the `:aihist` picker: delete the saved chat under the cursor — or every
    /// chat in the visual selection — from `ai_chats`, persist, and rebuild the page.
    /// The rows are NEWEST-FIRST (header + one per chat), so a buffer row span maps to
    /// a contiguous chat-index range `[n-1-(hi-HEADER), n-1-(lo-HEADER)]`. Every open
    /// `:ai` tab's `chat_idx` is realigned (a deleted chat → draft; a higher index
    /// shifts down) so it keeps pointing at the right conversation, exactly like the
    /// cap-trim in [`commit_ai`](App::commit_ai). A no-op on any other tab.
    pub(crate) fn delete_ai_chat_lines(&mut self) {
        if self.active_url() != Some("browser://aihist") {
            return;
        }
        let n = self.ai_chats.len();
        // The buffer row span to delete: the visual selection if any, else the cursor.
        let Some((lo, hi)) = self.active_vim().map(|b| b.selected_rows()) else {
            return;
        };
        // Invert the newest-first rows to the contiguous chat-index range they cover.
        let Some((start, end)) = crate::pages::aihist_rows_to_chat_range(n, lo, hi) else {
            return;
        };
        let removed = end - start + 1;
        self.ai_chats.drain(start..=end);
        for tab in &mut self.tabs {
            if let Some(a) = tab.ai_mut() {
                a.chat_idx = match a.chat_idx {
                    Some(c) if c >= start && c <= end => None,
                    Some(c) if c > end => Some(c - removed),
                    other => other,
                };
            }
        }
        if self.config.setting("ai.save_chats") {
            crate::ai::save_chats(&self.ai_chats);
        }
        // Rebuild and park the cursor on whatever slid up into the deleted span.
        let lines = crate::pages::ai_history_lines(&self.ai_chats);
        self.relist_active_pager(lines, Some(lo));
        let plural = if removed == 1 { "chat" } else { "chats" };
        self.set_status(format!("deleted {removed} {plural}"));
    }

    /// Translate a raw key event into a vim-pager [`vim::Key`], or `None` if it
    /// doesn't map (so the shell can handle it). Ctrl+D/Ctrl+U are half-page; any
    /// other Ctrl chord (zoom, …) is left for the shell. Shared by the `:error`/
    /// `:res` pagers and the read-mode caret.
    pub(crate) fn map_vim_key(&self, key: &KeyEvent) -> Option<vim::Key> {
        if self.modifiers.control_key() {
            return match key.physical_key {
                KeyCode::KeyD => Some(vim::Key::HalfDown),
                KeyCode::KeyU => Some(vim::Key::HalfUp),
                _ => None,
            };
        }
        match &key.logical_key {
            Key::ArrowLeft => Some(vim::Key::Left),
            Key::ArrowRight => Some(vim::Key::Right),
            Key::ArrowUp => Some(vim::Key::Up),
            Key::ArrowDown => Some(vim::Key::Down),
            Key::Home => Some(vim::Key::Home),
            Key::End => Some(vim::Key::End),
            Key::Escape => Some(vim::Key::Esc),
            Key::Character(s) => {
                let mut chars = s.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => Some(vim::Key::Char(c)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Feed a key to the active `:error`/`:errors`/`:res` vim pager. Returns `true`
    /// if the pager consumed it (the shell should then do nothing else with the key).
    pub(crate) fn key_vim(&mut self, key: &KeyEvent) -> bool {
        let Some(vk) = self.map_vim_key(key) else {
            return false;
        };
        // Viewport in cells (monospace), matching the draw geometry.
        let (cols, rows) = self.focused_text_grid();
        let Some(buf) = self.active_vim_mut() else {
            return false;
        };
        let res = buf.key(vk, rows, cols);
        if let Some(text) = res.yanked {
            let n = text.chars().count();
            clipboard_set(&text);
            self.set_status(format!("yanked {n} chars"));
        }
        if res.consumed {
            self.window.request_redraw();
        }
        res.consumed
    }

    /// Whether the active tab is an engine-free read tab (native render).
    pub(crate) fn active_is_read_native(&self) -> bool {
        self.active
            .and_then(|i| self.tabs.get(i))
            .is_some_and(|t| t.native().is_some())
    }

    /// Whether read-mode caret/visual selection is currently active.
    pub(crate) fn read_caret_active(&self) -> bool {
        self.active
            .and_then(|i| self.tabs.get(i))
            .and_then(|t| t.native())
            .is_some_and(|n| n.caret.is_some())
    }

    /// Enter read-mode caret browsing (`v`/`V`): build a caret over the read view's
    /// visual lines and place it near the middle of the viewport — WITHOUT selecting.
    /// A second `v`/`V` (handled by the vim buffer) starts the charwise/linewise
    /// visual selection.
    pub(crate) fn enter_read_caret(&mut self) {
        // Geometry first (immutable borrows of painter), before borrowing the tab.
        let (cols, rows) = self.focused_text_grid();
        let Some(nr) = self.active_native_mut() else {
            return;
        };
        let lines = nr.layout.text_lines();
        if lines.iter().all(|l| l.is_empty()) {
            return;
        }
        let n = lines.len();
        let lh = nr.layout.line_h.max(1);
        // Keep the view put: the caret starts at the line already at the middle of
        // the CURRENT viewport, so entering visual doesn't scroll (it's redundant to
        // re-center on a cursor we just placed mid-screen). Seed the buffer's own
        // scroll to match, and snap the read scroll to that line boundary.
        let top_line = (nr.scroll / lh).max(0) as usize;
        let mid_line = (top_line + rows / 2).min(n.saturating_sub(1));
        let mut tb = vim::TextBuffer::new(lines.to_vec());
        tb.top = top_line;
        tb.place_cursor(mid_line, 0, rows, cols);
        nr.scroll = tb.top as i32 * lh;
        nr.caret = Some(tb);
        self.cursor_on = true; // start the blink on the solid phase
        self.set_status("[SELECTION]  hjkl/w/b/0/$/gg/G move · v/V select · y yank · Esc exit");
        self.window.request_redraw();
    }

    /// Place a selection-less read-mode caret at `(line, col)` so the cursor sits on
    /// a specific word (e.g. a find match) and `hjkl` move relative to it instead of
    /// scrolling the page. Keeps the current scroll context.
    pub(crate) fn place_read_caret_at(&mut self, line: usize, col: usize) {
        let (cols, rows) = self.focused_text_grid();
        let Some(nr) = self.active_native_mut() else {
            return;
        };
        let lines = nr.layout.text_lines();
        if lines.is_empty() {
            return;
        }
        let lh = nr.layout.line_h.max(1);
        let mut tb = vim::TextBuffer::new(lines.to_vec());
        tb.top = (nr.scroll / lh).max(0) as usize;
        tb.place_cursor(line, col, rows, cols);
        nr.scroll = tb.top as i32 * lh;
        nr.caret = Some(tb);
        self.cursor_on = true;
    }

    /// Feed a key to the read-mode caret. Returns `true` if it was consumed. `Esc`
    /// with no selection leaves caret mode; the read view's pixel scroll is kept in
    /// sync with the caret's line so the cursor stays on-screen.
    pub(crate) fn key_read_caret(&mut self, key: &KeyEvent) -> bool {
        let Some(vk) = self.map_vim_key(key) else {
            return false;
        };
        let (cols, rows) = self.focused_text_grid();

        let mut yanked: Option<String> = None;
        let mut consumed = true;
        let exit;
        {
            let Some(nr) = self.active_native_mut() else {
                return false;
            };
            let Some(buf) = nr.caret.as_mut() else {
                return false;
            };
            if vk == vim::Key::Esc && !buf.has_selection() {
                exit = true;
            } else {
                let res = buf.key(vk, rows, cols);
                yanked = res.yanked;
                exit = yanked.is_some();
                consumed = res.consumed;
                nr.scroll = buf.top as i32 * nr.layout.line_h.max(1);
            }
            if exit {
                nr.caret = None;
            }
        }
        if let Some(text) = yanked {
            let n = text.chars().count();
            clipboard_set(&text);
            self.set_status(format!("yanked {n} chars"));
        } else if exit {
            self.clear_status();
        }
        if consumed || exit {
            self.cursor_on = true; // a motion resets the blink to solid
            self.window.request_redraw();
        }
        consumed || exit
    }

    /// Enter caret browsing on a WEB tab: tell the injected page caret to place
    /// itself at the viewport (or selected scroll box) center — without selecting; a second `v`/`V` starts
    /// the visual selection. The shell keeps keyboard focus (like hint mode) and
    /// forwards motions via `key_caret`.
    pub(crate) fn enter_web_caret(&mut self) {
        let Some(wv) = self.active_webview() else {
            return;
        };
        if self.mode == ModeKind::Scroll {
            let _ = wv.evaluate_script(
                "window.__caretEnter&&window.__caretEnter(window.__scrollTarget());",
            );
            self.mode = ModeKind::ScrollCaret;
        } else {
            let _ = wv.evaluate_script("window.__caretEnter&&window.__caretEnter()");
            self.mode = ModeKind::Caret;
        }
        self.set_status("[SELECTION]  hjkl/w/b/0/$/gg/G move · v/V select · y yank · Esc exit");
        self.window.request_redraw();
    }

    /// Forward a key to the web tab's injected caret. Motions/visual go to
    /// `__caretKey`; `y` yanks; `Esc` collapses-then-exits (the page posts
    /// `caret-exit` when it actually leaves, returning to Normal or the selected box).
    pub(crate) fn key_caret(&mut self, key: &KeyEvent) {
        let Some(wv) = self.active_webview() else {
            self.mode = ModeKind::Normal;
            return;
        };
        // Ctrl+C / Ctrl+Insert copy the visual selection and stay in caret mode.
        if self.modifiers.control_key()
            && matches!(key.physical_key, KeyCode::KeyC | KeyCode::Insert)
        {
            let _ = wv.evaluate_script("window.__copySelection&&window.__copySelection()");
            return;
        }
        match &key.logical_key {
            Key::Escape => {
                let _ = wv.evaluate_script("window.__caretEsc&&window.__caretEsc()");
            }
            Key::Character(s) => {
                if *s == "y" {
                    let _ = wv.evaluate_script("window.__caretYank&&window.__caretYank()");
                } else if matches!(
                    *s,
                    "h" | "j" | "k" | "l" | "w" | "b" | "e" | "0" | "$" | "g" | "G" | "v" | "V"
                ) {
                    let _ =
                        wv.evaluate_script(&format!("window.__caretKey&&window.__caretKey('{s}')"));
                }
            }
            _ => {}
        }
        self.window.request_redraw();
    }

    pub(crate) fn key_command(&mut self, key: &KeyEvent) {
        let shift = self.modifiers.shift_key();
        // Ctrl chords: clipboard, word movement/deletion, line editing. They take
        // precedence over text input. (Alt+Backspace is handled just below.)
        if self.modifiers.control_key() {
            match key.physical_key {
                // Clipboard. Ctrl+C copies the selection (or, with nothing selected,
                // cancels — the old behavior); Ctrl+X cuts; Ctrl+V pastes.
                KeyCode::KeyC => {
                    if let Some(text) = self.cmdline.selected() {
                        clipboard_set(text);
                    } else {
                        self.cancel_command();
                        return;
                    }
                }
                KeyCode::KeyX => {
                    if let Some(text) = self.cmdline.selected() {
                        clipboard_set(text);
                        self.cmdline.delete_selection();
                    }
                }
                KeyCode::KeyV => {
                    if let Some(text) = clipboard_get() {
                        self.cmdline.insert(&text);
                    }
                }
                KeyCode::KeyA => self.cmdline.select_all(),
                // Word-wise caret movement (Ctrl+Shift extends the selection).
                KeyCode::ArrowLeft => self.cmdline.word_left(shift),
                // Ctrl+Right accepts the autocomplete suggestion (if any) — else moves
                // a word, as before.
                KeyCode::ArrowRight => {
                    if !self.accept_suggestion(true) {
                        self.cmdline.word_right(shift);
                    }
                }
                // Ctrl+W / Ctrl+Backspace: delete the word before the caret.
                KeyCode::KeyW | KeyCode::Backspace => self.cmdline.delete_word_back(),
                // Ctrl+Delete: delete the word after the caret.
                KeyCode::Delete => self.cmdline.delete_word_forward(),
                // Ctrl+U: delete from the caret back to the start of the line.
                KeyCode::KeyU => self.cmdline.delete_to_start(),
                KeyCode::KeyH => self.cmdline.backspace(),
                _ => {}
            }
            self.cursor_on = true;
            if self.mode == ModeKind::Find {
                self.find_update();
            }
            return;
        }
        // Alt+Backspace: delete the word before the caret (a common alias).
        if self.modifiers.alt_key() && key.physical_key == KeyCode::Backspace {
            self.cmdline.delete_word_back();
            self.cursor_on = true;
            if self.mode == ModeKind::Find {
                self.find_update();
            }
            return;
        }
        match &key.logical_key {
            Key::Enter if self.mode == ModeKind::Find => {
                self.find_confirm();
                return;
            }
            // Tab accepts the autocomplete suggestion, or cycles a fixed-choice
            // argument (`:model`, `:adblock`, `:clear`, … — see
            // `commands::arg_candidates`); Shift+Tab steps the cycle backward.
            Key::Tab => {
                self.accept_suggestion(!shift);
            }
            Key::Enter => {
                // Quick maths: if the line is an arithmetic expression, evaluate it
                // in place — replace the bar contents with the result so you can copy
                // it or keep calculating (`20*8` → `160` → `160+10`) instead of
                // running it as a command.
                if let Some(result) = self.math_preview() {
                    self.cmdline.set(result);
                    self.cursor_on = true;
                    self.clear_status();
                    return;
                }
                let line = self.cmdline.take();
                self.mode = ModeKind::Normal;
                self.run_command(&line);
                // Back to Normal re-hides the bar over a fullscreen page; refit it.
                self.relayout_active();
            }
            Key::Escape => self.cancel_command(),
            Key::Backspace => self.cmdline.backspace(),
            Key::Delete => self.cmdline.delete_forward(),
            // Plain arrow with a selection collapses to that edge; otherwise moves a
            // character. Shift extends (or starts) the selection.
            Key::ArrowLeft => self.cmdline.left(shift),
            // At the end of the line, Right fills in the gray suggestion (PowerShell /
            // nushell style); otherwise it moves the caret.
            Key::ArrowRight => {
                let suggestion = self.command_suggestion();
                let enabled = self.config.setting("cmdline.right_fills_suggestion");
                if right_fills_suggestion(shift, suggestion.as_deref(), enabled) {
                    if let Some(line) = suggestion {
                        self.cmdline.set(line);
                        self.cursor_on = true;
                    }
                } else {
                    self.cmdline.right(shift);
                }
            }
            Key::Home => self.cmdline.home(shift),
            Key::End => self.cmdline.end(shift),
            Key::Space => self.cmdline.insert(" "),
            Key::Character(s) => self.cmdline.insert(s),
            _ => {}
        }
        // Any edit should show the cursor immediately (don't wait for the blink).
        self.cursor_on = true;
        // In Find mode, search live as the query changes.
        if self.mode == ModeKind::Find {
            self.find_update();
        }
    }

    /// Leave the command bar, discarding the line (Esc / Ctrl+C with no selection).
    /// In Find mode this also drops the search and its highlights.
    pub(crate) fn cancel_command(&mut self) {
        self.cmdline.clear();
        if self.mode == ModeKind::Find {
            self.find_clear();
        }
        self.mode = ModeKind::Normal;
        // Leaving the bar re-hides it over a fullscreen page; grow the page back.
        self.relayout_active();
    }

    /// A left-press landed somewhere in the window (`on_bar` = inside the command/
    /// status bar). Pressing anywhere else while the command line is open closes it,
    /// exactly like Esc — the line is discarded. The press then carries on to whatever
    /// it hit (a tab, a button, a page), so one click both closes the bar and acts.
    pub(crate) fn click_away_from_bar(&mut self, on_bar: bool) {
        if click_closes_command_bar(self.mode, on_bar) {
            self.cancel_command();
            self.window.request_redraw();
        }
    }

    /// Map a physical x pixel in the command bar to the nearest caret byte offset
    /// in the command line, replicating the draw layout: the line is `<pre><command>`
    /// drawn at `MARGIN - bar_cmd_scroll`, so boundary `k` sits at that origin plus
    /// the measured width of the prefix up to `k`. Picks the boundary whose midpoint
    /// the click falls before (so clicking a glyph's left/right half lands sensibly).
    pub(crate) fn bar_caret_at_x(&self, x: f64) -> usize {
        const MARGIN: i32 = 8;
        let pre = if self.mode == ModeKind::Find {
            '/'
        } else {
            ':'
        };
        let text = self.cmdline.text();
        let x_of = |k: usize| -> f64 {
            (MARGIN - self.bar_cmd_scroll) as f64
                + self.painter.measure(&format!("{pre}{}", &text[..k])) as f64
        };
        let mut best = 0;
        let mut prev = x_of(0);
        for (i, ch) in text.char_indices() {
            let k = i + ch.len_utf8();
            let cur = x_of(k);
            if x < (prev + cur) / 2.0 {
                return i;
            }
            best = k;
            prev = cur;
        }
        best
    }

    /// A left-press inside the command/status bar. In Command/Find mode it parks the
    /// caret at the click (and arms a drag-select); in Normal mode it opens the URL
    /// for editing — a mouse `:edit`, so the address can be selected, copied, or
    /// changed — falling back to a bare `:` prompt when there's no web URL.
    pub(crate) fn bar_click(&mut self, x: f64) {
        match self.mode {
            ModeKind::Command | ModeKind::Find => {
                let pos = self.bar_caret_at_x(x);
                self.cmdline.move_to(pos, false);
                self.bar_dragging = true;
                self.cursor_on = true;
            }
            ModeKind::Normal => match self.active_url() {
                Some(u) if u.starts_with("http") => {
                    let line = format!("{} {u}", self.active_reopen_verb());
                    self.enter_command(&line);
                }
                _ => self.enter_command(""),
            },
            _ => return,
        }
        // The click left keyboard focus on the web child (the click-focus trap); pull
        // it back to the shell so Escape and typing reach the command line.
        self.reclaim_shell_focus();
        self.window.request_redraw();
    }

    /// A right-press anywhere the SHELL draws: copy whatever is selected there. Web
    /// panes never reach this — the press lands in their own child HWND, where the
    /// injected context menu offers Copy instead (see `BRIDGE_JS`) — so this covers
    /// the natively-drawn surfaces: a terminal's mouse/copy-mode selection, a vim
    /// pager or `:read` caret's visual selection, and the command line's own.
    ///
    /// Copying leaves the selection highlighted (like the terminal's drag-release
    /// copy), so a right-click can't lose what you were pointing at. With nothing
    /// selected it does nothing at all — deliberately NOT a paste, which is what
    /// right-click means in some terminals but would be a surprise here (Ctrl+V).
    pub(crate) fn right_click_copy(&mut self, x: f64, y: f64) {
        // The command/status bar owns the strip along the bottom.
        let (_, h) = self.inner();
        if self.bar_h() > 0 && y >= h as f64 - self.bar_h() as f64 {
            if let Some(text) = self.cmdline.selected().map(str::to_string) {
                self.copy_text(&text);
                self.window.request_redraw();
            }
            return;
        }
        let Some((tab, _)) = self.pane_at_pixel(x, y) else {
            return;
        };
        if let Some(text) = self.native_selection(tab) {
            self.copy_text(&text);
            self.window.request_redraw();
        }
    }

    /// Ctrl+C / Ctrl+Insert in Normal mode: copy the active content's selection. A
    /// web page answers over IPC (`clip:`); natively drawn tabs are read directly.
    /// With nothing selected the clipboard is left alone.
    pub(crate) fn copy_selection(&mut self) {
        if let Some(wv) = self.active_webview() {
            let _ = wv.evaluate_script("window.__copySelection&&window.__copySelection()");
            return;
        }
        if let Some(text) = self.active.and_then(|tab| self.native_selection(tab)) {
            self.copy_text(&text);
            self.window.request_redraw();
        }
    }

    /// The selection in a natively drawn tab: a terminal's mouse/copy-mode
    /// selection, or a vim pager's or `:read` caret's visual selection.
    fn native_selection(&self, tab: usize) -> Option<String> {
        let t = self.tabs.get(tab)?;
        t.term()
            .and_then(|s| s.pty.selection_text())
            .or_else(|| {
                t.vim()
                    .filter(|b| b.has_selection())
                    .map(|b| b.selection_text())
            })
            .or_else(|| {
                t.native()
                    .and_then(|n| n.caret.as_ref())
                    .filter(|b| b.has_selection())
                    .map(|b| b.selection_text())
            })
    }

    /// Copy the current page's address to the clipboard — `yy`, and the `:y`/`:yank`
    /// command. Uses the live document URL, so an SPA that navigated in place yields
    /// the address you're actually looking at.
    pub(crate) fn yank_url(&mut self) {
        match self.current_url() {
            Some(url) => self.copy_text(&url),
            None => self.set_status("no url to yank"),
        }
    }

    /// Put `text` on the clipboard and say so. A short single-line copy (an address,
    /// a word) is echoed verbatim — that's the useful confirmation for "copy link
    /// address" — while anything longer reports its size, like the other yanks.
    pub(crate) fn copy_text(&mut self, text: &str) {
        clipboard_set(text);
        let n = text.chars().count();
        if n <= 80 && !text.contains('\n') {
            self.set_status(format!("copied {text}"));
        } else {
            self.set_status(format!("copied {n} chars"));
        }
    }

    /// Extend the command-line selection to the click x while left-dragging in the
    /// bar (mouse highlight). No-op unless a bar drag is in progress.
    pub(crate) fn bar_drag(&mut self, x: f64) {
        if !self.bar_dragging || !matches!(self.mode, ModeKind::Command | ModeKind::Find) {
            return;
        }
        let off = self.bar_caret_at_x(x);
        self.cmdline.move_to(off, true);
        self.cursor_on = true;
        self.window.request_redraw();
    }

    pub(crate) fn enter_command(&mut self, prefill: &str) {
        self.mode = ModeKind::Command;
        self.cmdline.set(prefill);
        self.cursor_on = true;
        self.clear_status();
        // In fullscreen the bars were hidden; showing the command bar shrinks the page.
        self.relayout_active();
    }

    /// Command-bar autocomplete: the FULL completed line for the current input, or
    /// `None`. Completes a verb (`ver`→`version`) before the first space, otherwise
    /// an `:open`-style argument from visited history (`open yout`→`open youtube.com`).
    /// Only when in Command mode with the caret at the end and no selection.
    pub(crate) fn command_suggestion(&self) -> Option<String> {
        if self.mode != ModeKind::Command
            || !self.cmdline.at_end()
            || !self.config.setting("cmdline.suggestions")
        {
            return None;
        }
        let cmd = self.cmdline.text();
        if cmd.is_empty() {
            return None;
        }
        match cmd.split_once(char::is_whitespace) {
            // Verb completion.
            None => COMMANDS
                .iter()
                .find(|c| c.len() > cmd.len() && c.starts_with(cmd))
                .map(|c| (*c).to_string()),
            // Argument completion.
            Some((verb, rest)) => {
                // Fixed-choice arguments (`:model`, `:adblock`, `:clear`, `:theme`, … —
                // see `commands::arg_candidates`): ghost the first choice matching the
                // token being typed; Tab then cycles the whole set (`accept_suggestion`).
                if let Some((v, prior, prefix)) = completion_parts(cmd) {
                    if let Some(cands) = crate::commands::arg_candidates(self, v, &prior) {
                        return cands
                            .iter()
                            .find(|c| c.starts_with(prefix))
                            .map(|c| format!("{cmd}{}", &c[prefix.len()..]));
                    }
                }
                // Otherwise, history completion for open-like verbs only.
                if !matches!(
                    verb,
                    "open" | "o" | "read" | "research" | "rs" | "nojs" | "tabopen" | "t"
                ) || !self.config.setting("cmdline.history_suggestions")
                {
                    return None;
                }
                complete_from_history(cmd, rest, self.visited.urls())
            }
        }
    }

    /// Accept the current autocomplete suggestion into the command line (caret to
    /// end). Returns whether there was one to accept. For commands whose argument
    /// is one of a fixed set (`:model`, `:adblock`, `:clear`, `:theme`, … — see
    /// `commands::arg_candidates`), Tab instead cycles the token being typed
    /// through the choices, shell-completion style: each press steps to the
    /// next/previous one (wrapping, `forward` = Tab vs Shift+Tab), so you can
    /// flick through the options in either direction and Enter the one you want.
    pub(crate) fn accept_suggestion(&mut self, forward: bool) -> bool {
        if let Some((verb, prior, prefix)) = completion_parts(self.cmdline.text()) {
            if let Some(cands) = crate::commands::arg_candidates(self, verb, &prior) {
                let len = cands.len();
                let next = if let Some(i) = cands.iter().position(|c| c == prefix) {
                    if forward {
                        (i + 1) % len
                    } else {
                        (i + len - 1) % len
                    }
                } else if forward {
                    cands
                        .iter()
                        .position(|c| c.starts_with(prefix))
                        .unwrap_or(0)
                } else {
                    // Step back from the first matching choice (or the end of the list).
                    cands
                        .iter()
                        .position(|c| c.starts_with(prefix))
                        .map_or(len - 1, |i| (i + len - 1) % len)
                };
                // Swap just the token being completed, keeping the line as typed
                // before it (inserting the separating space after a bare verb).
                let text = self.cmdline.text();
                let mut base = text[..text.len() - prefix.len()].to_string();
                if !base.ends_with(char::is_whitespace) {
                    base.push(' ');
                }
                self.cmdline.set(base + &cands[next]);
                self.cursor_on = true;
                return true;
            }
        }
        let Some(sug) = self.command_suggestion() else {
            return false;
        };
        self.cmdline.set(sug);
        self.cursor_on = true;
        true
    }

    /// Enter the light Insert mode on a web page: the page takes focus and types, but
    /// Esc / clicking away / navigating returns to Normal. Ctrl+V pastes into the field
    /// as usual (it does NOT promote to passthrough — leave Insert first for that).
    /// Web tabs only.
    pub(crate) fn enter_insert(&mut self) {
        if self.active_webview().is_none() {
            self.set_status("no page — open one first");
            return;
        }
        self.mode = ModeKind::Insert;
        self.set_page_mode("insert");
        if let Some(wv) = self.active_webview() {
            let _ = wv.focus();
        }
        // Insert un-hides the chrome while fullscreen (shows [INSERT]); relayout so the
        // page refits to the reserved bar band. No-op when not fullscreen.
        self.relayout_active();
    }

    /// Enter passthrough for the active content: a web page (keys → page, sticky) or a
    /// native terminal (keys → PTY, Ctrl+S leaves). The `:ai` field has its own entry,
    /// [`enter_ai_passthrough`](App::enter_ai_passthrough).
    pub(crate) fn enter_passthrough(&mut self) {
        // Native terminal: the SHELL keeps keyboard focus (there's no webview) and
        // forwards keys to the PTY.
        if self.active_is_term() {
            // Abandon any half-typed vi find-char (f/F/t/T awaiting its target), and
            // forget the last one: the next copy-mode session starts fresh, so its `;`
            // toggles the HUD until it makes a find of its own.
            self.term_find_pending = None;
            self.term_last_find = None;
            // Leave copy/vi mode (if active) so the live grid takes input again.
            if let Some(s) = self
                .active
                .and_then(|i| self.tabs.get_mut(i))
                .and_then(|t| t.term_mut())
            {
                if s.pty.is_vi() {
                    s.pty.toggle_vi();
                }
                // Resuming the live shell brings the camera back to the prompt:
                // copy-mode (or wheel) scrolling left the display parked in
                // scrollback, and only fresh PTY output would ever snap it back.
                s.pty.scroll_to_bottom();
            }
            self.mode = ModeKind::Passthrough;
            self.window.set_focus();
            // Reaching a terminal from a focused PAGE (a pane click carrying passthrough
            // across) leaves keyboard focus on the webview child, and `set_focus` no-ops
            // while we're already foreground — take the keyboard back explicitly, or the
            // page keeps swallowing the keys meant for the PTY.
            self.reclaim_shell_focus();
            self.set_status("terminal — Ctrl+S returns to the shell");
            self.window.request_redraw();
            return;
        }
        if self.active_webview().is_none() {
            self.set_status("no page — open one first");
            return;
        }
        self.mode = ModeKind::Passthrough;
        self.set_page_mode("passthrough");
        if let Some(wv) = self.active_webview() {
            let _ = wv.focus();
        }
        // While fullscreen, passthrough un-hides the chrome (so the [PASS] tag shows);
        // relayout so the page refits to the reserved bar band instead of the webview
        // HWND covering — and hiding — the bar. A no-op re-fit when not fullscreen.
        self.relayout_active();
    }

    /// Push the current mode name into the page so the injected bridge knows which
    /// keys to intercept. Called whenever the mode changes.
    pub(crate) fn set_page_mode(&self, mode: &str) {
        if let Some(wv) = self.active_webview() {
            if mode != "scroll" && mode != "scroll-hint" {
                let _ = wv.evaluate_script(
                    "window.__scrollClear&&window.__scrollClear();\
                     if(window.__hintMode==='scroll'&&window.__hintClear)window.__hintClear();",
                );
            }
            let _ = wv.evaluate_script(&format!("window.__mode={mode:?}"));
        }
    }

    pub(crate) fn exit_to_normal(&mut self) {
        if self.mode == ModeKind::Passthrough {
            self.left_passthrough_at = Some(std::time::Instant::now());
        }
        // Leaving a terminal's input (Shift+Esc) enters COPY MODE: flip the engine
        // into Alacritty's own vi mode — a vi cursor over the LIVE colored grid, with
        // grid selection + `selection_to_string` to yank. `i`/`Enter` resumes.
        if self.active_is_term() {
            if let Some(s) = self
                .active
                .and_then(|i| self.tabs.get_mut(i))
                .and_then(|t| t.term_mut())
            {
                if !s.pty.is_vi() {
                    s.pty.toggle_vi();
                }
            }
            self.mode = ModeKind::Normal;
            self.window.set_focus();
            self.clear_status();
            self.window.request_redraw();
            return;
        }
        self.page_focus_yielded = false;
        self.set_page_mode("normal");
        if let Some(wv) = self.active_webview() {
            let _ = wv.focus_parent();
        }
        self.mode = ModeKind::Normal;
        // Leaving passthrough re-hides the chrome while fullscreen; relayout so the page
        // grows back over the freed bar band (immersive again). No-op when not fullscreen.
        self.relayout_active();
        self.window.set_focus();
        // Directly SetFocus the parent HWND too: `set_focus` no-ops when we're already
        // the foreground app, which is exactly the "leave passthrough" case — keyboard
        // focus is on the webview child (or an iframe), not the shell window.
        self.reclaim_shell_focus();
        self.window.request_redraw();
    }

    // --- window control (resize / move / fullscreen) --------------------------

    pub(crate) fn key_resize(&mut self, key: &KeyEvent) {
        match self.window_step(key) {
            Some((dx, dy)) => self.resize_window(dx, dy),
            None if matches!(key.logical_key, Key::Escape | Key::Enter) => {
                self.mode = ModeKind::Normal
            }
            None => {}
        }
    }

    pub(crate) fn key_move(&mut self, key: &KeyEvent) {
        match self.window_step(key) {
            Some((dx, dy)) => self.move_window(dx, dy),
            None if matches!(key.logical_key, Key::Escape | Key::Enter) => {
                self.mode = ModeKind::Normal
            }
            None => {}
        }
    }

    /// The `(dx, dy)` an `h`/`j`/`k`/`l` press moves or resizes the window by in
    /// `:resize` / `:move`: 40px, Shift for fine 8px nudges, Ctrl for 200px jumps.
    /// Matched on the physical key, so Shift (`H`) and Ctrl don't change which key it is.
    fn window_step(&self, key: &KeyEvent) -> Option<(i32, i32)> {
        let step = if self.modifiers.control_key() {
            WINDOW_STEP_LARGE
        } else if self.modifiers.shift_key() {
            WINDOW_STEP_SMALL
        } else {
            WINDOW_STEP
        };
        match key.physical_key {
            KeyCode::KeyH => Some((-step, 0)),
            KeyCode::KeyL => Some((step, 0)),
            KeyCode::KeyJ => Some((0, step)),
            KeyCode::KeyK => Some((0, -step)),
            _ => None,
        }
    }

    /// Repeatable pane resize (see [`ModeKind::PaneResize`]): h/j/k/l keep sliding the
    /// focused pane's dividers — Shift optional, no need to re-arm Ctrl+W — refreshing
    /// the idle timer each time. Esc/Enter leave; ANY other key leaves too and is then
    /// handled as a normal binding, so nothing is swallowed. Matched on the physical key
    /// so a held Shift (from entering the mode) doesn't change which key is which.
    pub(crate) fn key_pane_resize(&mut self, key: &KeyEvent) {
        let dir = match key.physical_key {
            KeyCode::KeyH => Some('h'),
            KeyCode::KeyJ => Some('j'),
            KeyCode::KeyK => Some('k'),
            KeyCode::KeyL => Some('l'),
            _ => None,
        };
        match dir {
            Some(d) => {
                self.resize_pane(d);
                self.pane_resize_at = std::time::Instant::now();
            }
            None if key.physical_key == KeyCode::Escape || key.physical_key == KeyCode::Enter => {
                self.mode = ModeKind::Normal;
                self.clear_status();
            }
            None => {
                // Any other key ends resize mode and is re-dispatched, so it still acts.
                self.mode = ModeKind::Normal;
                self.clear_status();
                self.key_normal(key);
            }
        }
    }

    /// Move-pane mode (see [`ModeKind::PaneMove`]): h/j/k/l swap the grabbed pane with its
    /// neighbour that way, Enter commits the new arrangement, Esc reverts to the layout
    /// from when it was grabbed. Any other key is ignored so a stray press can't drop the
    /// pane in the wrong place — you leave deliberately with Enter or Esc.
    pub(crate) fn key_pane_move(&mut self, key: &KeyEvent) {
        match key.physical_key {
            KeyCode::KeyH => self.pane_move_swap('h'),
            KeyCode::KeyJ => self.pane_move_swap('j'),
            KeyCode::KeyK => self.pane_move_swap('k'),
            KeyCode::KeyL => self.pane_move_swap('l'),
            KeyCode::Enter => self.commit_pane_move(),
            KeyCode::Escape => self.revert_pane_move(),
            _ => {}
        }
    }
}

/// Split a command line for argument completion: `(verb, args fully typed before
/// the caret's token, the token being completed)`. A trailing space means the
/// caret starts a NEW argument (`"clear cache "` → `("clear", ["cache"], "")`);
/// a bare verb completes its first argument (`"model"` → `("model", [], "")`) —
/// whether that verb HAS fixed choices is `commands::arg_candidates`'s call.
/// `None` for an empty line.
fn completion_parts(line: &str) -> Option<(&str, Vec<&str>, &str)> {
    if line.trim().is_empty() {
        return None;
    }
    match line.split_once(char::is_whitespace) {
        None => Some((line, Vec::new(), "")),
        Some((verb, rest)) => {
            let mut args: Vec<&str> = rest.split_whitespace().collect();
            let prefix = if line.ends_with(char::is_whitespace) {
                ""
            } else {
                args.pop().unwrap_or("")
            };
            Some((verb, args, prefix))
        }
    }
}

/// Map a top-row digit key `1`–`9` to a zero-based index (`Digit1` → 0). Used by the
/// `Ctrl+W <n>` move-pane grab, where the digit is a tab-bar entry number.
fn digit_index(code: KeyCode) -> Option<usize> {
    Some(match code {
        KeyCode::Digit1 => 0,
        KeyCode::Digit2 => 1,
        KeyCode::Digit3 => 2,
        KeyCode::Digit4 => 3,
        KeyCode::Digit5 => 4,
        KeyCode::Digit6 => 5,
        KeyCode::Digit7 => 6,
        KeyCode::Digit8 => 7,
        KeyCode::Digit9 => 8,
        _ => return None,
    })
}

/// Complete an open-like command line (`cmd`, whose argument part is `rest`) from the
/// visited `urls`: the address after any `-t`/`-n` flags (`:open -t exam`) is matched
/// against each URL's display form, and the flags stay in the line as typed.
fn complete_from_history<'a>(
    cmd: &str,
    rest: &str,
    urls: impl Iterator<Item = &'a str>,
) -> Option<String> {
    let (_, _, query) = crate::tabs::parse_open_flags(rest);
    let query = query.trim_end();
    if query.is_empty() || !cmd.ends_with(query) {
        return None;
    }
    let typed = &cmd[..cmd.len() - query.len()];
    let needle = query.to_ascii_lowercase();
    let disp = urls.map(history_display).find(|d| {
        let dl = d.to_ascii_lowercase();
        dl.starts_with(&needle) || dl.contains(&format!("/{needle}"))
    })?;
    Some(format!("{typed}{disp}"))
}

/// Whether a left-press should close the command line: only while typing a command
/// (not the `/` find prompt, whose highlights you may want to keep clicking around),
/// and only when the press missed the bar itself, where it places the caret instead.
fn click_closes_command_bar(mode: ModeKind, on_bar: bool) -> bool {
    mode == ModeKind::Command && !on_bar
}

/// Whether a key pressed in `mode` may go in the diagnostic log. Insert and
/// Passthrough are typing into a page or terminal (passwords included) and are never
/// logged; in the command line and prompts only the editing keys are (Enter, Esc,
/// arrows), not the characters typed.
fn key_is_loggable(mode: ModeKind, is_char: bool) -> bool {
    match mode {
        ModeKind::Insert | ModeKind::Passthrough => false,
        ModeKind::Command | ModeKind::Find | ModeKind::Ask => !is_char,
        _ => true,
    }
}

/// How long after leaving passthrough an `S` is taken as the tail of the Ctrl+S that
/// left it. Nobody means a fresh `s` that fast, and the stray one lands within a few ms.
const LEAVE_STRAGGLER: std::time::Duration = std::time::Duration::from_millis(300);

/// Whether a key arriving in Normal mode is the `S` of the Ctrl+S that left
/// passthrough `since_leave` ago (`None`: it hasn't been left), rather than a real `s`.
pub(crate) fn leave_chord_straggler(
    code: KeyCode,
    since_leave: Option<std::time::Duration>,
) -> bool {
    code == KeyCode::KeyS && since_leave.is_some_and(|d| d < LEAVE_STRAGGLER)
}

/// Whether a Right arrow in the command bar fills in the gray autocomplete
/// `suggestion` (which only shows with the caret at the end of the line), the way
/// PowerShell and nushell do, rather than moving the caret. Shift+Right still selects;
/// `enabled` is the `cmdline.right_fills_suggestion` setting.
fn right_fills_suggestion(shift: bool, suggestion: Option<&str>, enabled: bool) -> bool {
    enabled && !shift && suggestion.is_some()
}

#[cfg(test)]
mod tests {
    use super::{
        click_closes_command_bar, complete_from_history, completion_parts, key_is_loggable,
        leave_chord_straggler, right_fills_suggestion,
    };
    use crate::ModeKind;

    #[test]
    fn right_arrow_fills_in_the_gray_suggestion() {
        let ghost = Some("version");
        // Caret at the end with a suggestion showing: Right fills it in.
        assert!(right_fills_suggestion(false, ghost, true));
        // Shift+Right selects, no suggestion means just moving, and the setting can
        // switch it off.
        assert!(!right_fills_suggestion(true, ghost, true));
        assert!(!right_fills_suggestion(false, None, true));
        assert!(!right_fills_suggestion(false, ghost, false));
    }

    #[test]
    fn the_s_of_the_ctrl_s_that_left_passthrough_is_dropped() {
        use std::time::Duration;
        use tao::keyboard::KeyCode;
        let ms = |n| Some(Duration::from_millis(n));
        // Right after leaving: the S is a straggler, not scroll hints.
        assert!(leave_chord_straggler(KeyCode::KeyS, ms(0)));
        assert!(leave_chord_straggler(KeyCode::KeyS, ms(200)));
        // Other keys, a later S, or never having left passthrough: real keys.
        assert!(!leave_chord_straggler(KeyCode::KeyJ, ms(0)));
        assert!(!leave_chord_straggler(KeyCode::KeyS, ms(400)));
        assert!(!leave_chord_straggler(KeyCode::KeyS, None));
    }

    #[test]
    fn clicking_outside_the_open_command_bar_closes_it() {
        assert!(click_closes_command_bar(ModeKind::Command, false));
        // A press on the bar itself moves the caret; it must not close the line.
        assert!(!click_closes_command_bar(ModeKind::Command, true));
        // Nothing to close in other modes, and find keeps its highlights.
        assert!(!click_closes_command_bar(ModeKind::Normal, false));
        assert!(!click_closes_command_bar(ModeKind::Find, false));
    }

    #[test]
    fn typing_into_pages_terminals_and_prompts_is_never_logged() {
        assert!(!key_is_loggable(ModeKind::Insert, true));
        assert!(!key_is_loggable(ModeKind::Passthrough, false));
        assert!(!key_is_loggable(ModeKind::Command, true));
        assert!(!key_is_loggable(ModeKind::Ask, true));
        // Editing keys in the command line, and every browser binding, are.
        assert!(key_is_loggable(ModeKind::Command, false));
        assert!(key_is_loggable(ModeKind::Normal, true));
        assert!(key_is_loggable(ModeKind::Hint, true));
    }

    #[test]
    fn history_completion_skips_open_flags() {
        let urls = ["https://example.com/", "https://github.com/kayfgit"];
        let complete = |cmd: &str| {
            let rest = cmd.split_once(' ').unwrap().1;
            complete_from_history(cmd, rest, urls.iter().copied())
        };
        assert_eq!(complete("open exam").as_deref(), Some("open example.com"));
        // `:open -t` (and `-n`, combined) used to search history for "-t exam".
        assert_eq!(
            complete("open -t exam").as_deref(),
            Some("open -t example.com")
        );
        assert_eq!(
            complete("open -tn git").as_deref(),
            Some("open -tn github.com/kayfgit")
        );
        // Only flags so far: nothing to complete yet.
        assert_eq!(complete("open -t "), None);
    }

    #[test]
    fn completion_parts_splits_verb_args_and_completed_token() {
        // A bare verb offers its first argument (empty prefix, space inserted later).
        assert_eq!(completion_parts("model"), Some(("model", vec![], "")));
        // Mid-token: the last token is what's being completed.
        assert_eq!(completion_parts("clear hi"), Some(("clear", vec![], "hi")));
        // A trailing space moves completion to the NEXT argument position.
        assert_eq!(
            completion_parts("clear cache "),
            Some(("clear", vec!["cache"], ""))
        );
        assert_eq!(
            completion_parts("history clear 1"),
            Some(("history", vec!["clear"], "1"))
        );
        // Empty / whitespace-only lines complete nothing.
        assert_eq!(completion_parts(""), None);
        assert_eq!(completion_parts("   "), None);
    }
}
