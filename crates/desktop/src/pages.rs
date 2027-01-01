//! Engine-free internal pages: the `:msg` / `:warn` / `:err` log pagers, the `:res` resource
//! monitor, and the `:commands` / `:version` pages, plus their line renderers.

use std::time::Instant;

use crate::tabs::TabContent;
use crate::{procmon, vim, App, Tab};

/// How serious a logged message is, and so which page lists it: every one shows in
/// `:msg`, warnings also in `:warn`, errors also in `:err`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Level {
    /// Ordinary feedback ("opened …", "no closed tab to reopen").
    Msg,
    /// Something went wrong around you but nothing failed outright: a blocked
    /// pop-up or redirect, an engine helper process that restarted.
    Warn,
    /// A failure: a page that couldn't load, a crashed engine, an extension error.
    Err,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::Msg => "message",
            Level::Warn => "warning",
            Level::Err => "error",
        }
    }
}

/// One logged status message: when, the command that raised it (if known), how
/// serious it was, and the text. Rendered by `:msg` / `:warn` / `:err`.
pub(crate) struct LogEntry {
    /// Local wall-clock time, `HH:MM:SS`.
    pub(crate) time: String,
    /// The command line that raised it (e.g. `:open foo`), if any.
    pub(crate) command: Option<String>,
    pub(crate) level: Level,
    pub(crate) message: String,
}

impl App {
    /// Open a log page: the session's messages in an engine-free, read-only
    /// **vim-style** tab, so the full text (which may be long, like the WebView2
    /// HRESULT messages) is readable, navigable, and selectable/yankable without
    /// retyping. `only` keeps one level (`:warn`, `:err`) or, with `None`, shows
    /// everything (`:msg`); `all = false` shows just the most recent entry.
    pub(crate) fn open_log_page(&mut self, only: Option<Level>, all: bool) {
        let kept = self
            .log
            .iter()
            .filter(|e| only.is_none_or(|l| e.level == l))
            .count();
        if kept == 0 {
            self.set_status(match only {
                Some(Level::Err) => "no errors this session",
                Some(Level::Warn) => "no warnings this session",
                _ => "no messages this session",
            });
            return;
        }
        let lines = log_lines(&self.log, only, all);
        let page = match only {
            Some(Level::Err) => "browser://error",
            Some(Level::Warn) => "browser://warn",
            _ => "browser://msg",
        };
        let tints = log_tints(&lines);
        let mut buffer = vim::TextBuffer::new(lines);
        buffer.tints = tints;
        self.open_pager(page, buffer);
    }

    /// Open `buffer` as a native vim pager page at `url` (a `browser://` address), in
    /// a new tab.
    pub(crate) fn open_pager(&mut self, url: &str, buffer: vim::TextBuffer) {
        let mut tab = Tab::blank();
        tab.url = url.into();
        tab.content = TabContent::Pager(buffer);
        self.place_tab(tab, true);
        self.window.set_focus();
        self.clear_status();
    }

    /// Swap the active pager's text in place. The cursor stays on its row, or moves to
    /// `row` when given (clamped either way), and any visual selection is dropped: the
    /// rows it covered may no longer exist.
    pub(crate) fn relist_active_pager(&mut self, lines: Vec<String>, row: Option<usize>) {
        if let Some(buf) = self.active_vim_mut() {
            let row = row.unwrap_or(buf.cy);
            buf.relist(lines, row);
        }
        self.window.request_redraw();
    }

    /// `:res` — the browser's whole-tree resource usage (browser.exe + WebView2
    /// engine procs + pty-hosts): memory, CPU%, and disk I/O per process plus a
    /// grand total, in an engine-free vim-style tab. Task Manager won't give this in
    /// one place (it scatters WebView2 under its own group). Auto-refreshes ~1×/sec
    /// and freezes automatically while you're selecting text (so you can copy figures
    /// with vim motions without it shifting).
    pub(crate) fn open_resource_page(&mut self) {
        // No previous sample yet, so the first frame shows memory immediately and
        // CPU/disk fill in on the next refresh.
        self.res_prev.clear();
        self.res_at = Instant::now();
        let lines = self.sample_res_lines();
        if lines.is_empty() {
            self.set_status("resource info unavailable");
            return;
        }
        self.open_pager("browser://res", vim::TextBuffer::new(lines));
    }

    /// Whether the active tab is the `:res` resource monitor.
    pub(crate) fn active_is_res(&self) -> bool {
        self.active
            .and_then(|i| self.tabs.get(i))
            .is_some_and(|t| t.url == "browser://res")
    }

    /// If the active tab is the resource monitor, re-sample and update its buffer
    /// **in place** — keeping the cursor, selection, and scroll — so a live refresh
    /// never disturbs navigation/copy. Freezes (skips the update) while a visual
    /// selection is active, so the highlighted text can't shift mid-copy; the
    /// refresh resumes once the selection is cleared (after yank/Esc). Called on the
    /// ~1s tick and on pause/resume.
    pub(crate) fn refresh_res(&mut self) {
        if !self.active_is_res() {
            return;
        }
        if self.active_vim().is_some_and(|b| b.has_selection()) {
            return;
        }
        let lines = self.sample_res_lines();
        if let Some(buf) = self.active_vim_mut() {
            buf.set_lines(lines);
        }
    }

    /// Take a fresh process-tree sample, fold in CPU%/disk-rate deltas against the
    /// previous sample, format the breakdown, and update `res_prev`/`res_at`.
    pub(crate) fn sample_res_lines(&mut self) -> Vec<String> {
        let sample = procmon::tree_sample();
        if sample.is_empty() {
            return Vec::new();
        }
        let elapsed = self.res_at.elapsed().as_secs_f64();
        let ncores = procmon::cpu_count() as f64;
        let have_prev = !self.res_prev.is_empty() && elapsed > 0.05;

        // Per-process CPU% and disk B/s from the cumulative-counter deltas.
        let rate = |s: &procmon::ProcSample| -> (Option<f64>, Option<f64>) {
            if !have_prev {
                return (None, None);
            }
            match self.res_prev.get(&s.pid) {
                Some(&(pc, pio)) => {
                    let cpu =
                        (s.cpu_100ns.saturating_sub(pc)) as f64 / (elapsed * 1e7 * ncores) * 100.0;
                    let disk = (s.io_bytes.saturating_sub(pio)) as f64 / elapsed;
                    (Some(cpu), Some(disk))
                }
                None => (None, None),
            }
        };

        // Engine processes that are copies of this executable get their engine's name,
        // or they'd all read "browser.exe", each from its engine's own list of IDs:
        // Trident's sandboxed helpers, and Servo's content processes (its pages). Servo's
        // core runs inside the browser process itself, so that row says so too.
        let own = std::process::id();
        #[cfg(windows)]
        let trident = crate::engines::trident::helper_pids();
        #[cfg(not(windows))]
        let trident: Vec<u32> = Vec::new();
        #[cfg(windows)]
        let servo = crate::engines::servo_client::helper_pids();
        #[cfg(not(windows))]
        let servo: Vec<u32> = Vec::new();
        #[cfg(windows)]
        let gecko = crate::engines::gecko::helper_pids();
        #[cfg(not(windows))]
        let gecko: Vec<u32> = Vec::new();
        #[cfg(windows)]
        let webkit = crate::engines::webkit::helper_pids();
        #[cfg(not(windows))]
        let webkit: Vec<u32> = Vec::new();
        let engines = [
            ("trident", trident),
            ("servo", servo),
            ("gecko", gecko),
            ("webkit", webkit),
        ];
        let name_of =
            |p: &procmon::ProcSample| -> String { engine_label(&p.name, p.pid, own, &engines) };
        let total_mem: u64 = sample.iter().map(|p| p.working_set).sum();
        let (mut total_cpu, mut total_disk) = (0.0f64, 0.0f64);
        let mut rows = Vec::with_capacity(sample.len());
        for p in &sample {
            let (cpu, disk) = rate(p);
            total_cpu += cpu.unwrap_or(0.0);
            total_disk += disk.unwrap_or(0.0);
            let cpu_s = cpu
                .map(|c| format!("{c:.1}%"))
                .unwrap_or_else(|| "—".into());
            let disk_s = disk.map(procmon::fmt_rate).unwrap_or_else(|| "—".into());
            rows.push(format!(
                "{:>9}  {:>6}  {:>9}  {:<22} {}",
                procmon::fmt_bytes(p.working_set),
                cpu_s,
                disk_s,
                name_of(p),
                p.pid
            ));
        }

        let cpu_total = if have_prev {
            format!("CPU {total_cpu:.1}%")
        } else {
            "CPU —".into()
        };
        let disk_total = if have_prev {
            format!("disk {}", procmon::fmt_rate(total_disk))
        } else {
            "disk —".into()
        };
        let mut lines = Vec::with_capacity(rows.len() + 5);
        lines.push(format!(
            "browser — {} processes    (live; select to freeze)",
            sample.len()
        ));
        lines.push(format!(
            "{} · {} · {}",
            procmon::fmt_bytes(total_mem),
            cpu_total,
            disk_total
        ));
        lines.push(String::new());
        lines.push(format!(
            "{:>9}  {:>6}  {:>9}  {:<22} {}",
            "MEM", "CPU", "DISK", "PROCESS", "PID"
        ));
        lines.extend(rows);

        // Roll the sample forward for the next delta.
        self.res_prev = sample
            .iter()
            .map(|p| (p.pid, (p.cpu_100ns, p.io_bytes)))
            .collect();
        self.res_at = Instant::now();
        lines
    }

    /// `:version` — build/runtime details in an engine-free vim pager (no WebView2),
    /// so the text is navigable and yankable with the same motions as `:error`/`:res`.
    /// `:logs` — this launch's diagnostic log (see `journal`) in a vim tab, cursor on
    /// the newest line. `:logs folder` opens the logs folder in Explorer instead, with
    /// this launch's file selected.
    pub(crate) fn open_logs(&mut self, arg: &str) {
        let Some(path) = crate::journal::current_path() else {
            self.set_error("no diagnostic log is open for this launch");
            return;
        };
        if matches!(arg, "folder" | "dir" | "open") {
            let mut select = std::ffi::OsString::from("/select,");
            select.push(path.as_os_str());
            let _ = std::process::Command::new("explorer.exe")
                .arg(select)
                .spawn();
            return;
        }
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        let last = lines.len().saturating_sub(1);
        self.open_pager("browser://logs", vim::TextBuffer::new(lines.clone()));
        self.relist_active_pager(lines, Some(last));
        self.set_status(format!(
            "{} — :logs folder shows every launch's log",
            path.display()
        ));
    }

    /// `:settings` (and a bare `:set`): every setting, its value and what it does, in
    /// an engine-free vim tab; `:settings <word>` lists only the matching ones.
    pub(crate) fn open_settings_page(&mut self, filter: &str) {
        let lines = settings_lines(&self.config, filter);
        self.open_pager("browser://settings", vim::TextBuffer::new(lines));
    }

    /// The settings as plain text, for the `settings` AI action.
    pub(crate) fn settings_text(&self, filter: &str) -> String {
        settings_lines(&self.config, filter).join(
            "
",
        )
    }

    pub(crate) fn open_version_page(&mut self) {
        self.open_pager("browser://version", vim::TextBuffer::new(version_lines()));
    }

    /// `:history` — the shell's own visited list (most-recent first) in an
    /// engine-free, read-only vim tab, so it's navigable and yankable like
    /// `:error`/`:res`. The full URLs are shown (not the autocomplete short form) so
    /// they can be selected and re-opened. `:history clear` wipes it (see
    /// [`App::perform`]).
    pub(crate) fn open_history_page(&mut self) {
        if self.visited.is_empty() {
            self.set_status("no history yet");
            return;
        }
        let lines = history_lines(&self.visited);
        self.open_pager("browser://history", vim::TextBuffer::new(lines));
    }

    /// `:extensions` — kick off the async query of the installed browser extensions. The
    /// picker opens once the result lands ([`UserEvent::ExtensionsListed`](crate::app::UserEvent::ExtensionsListed) →
    /// [`show_extensions_page`](Self::show_extensions_page)). Extensions hang off the webview
    /// profile, so this needs a live web engine — it asks you to open a page first if none.
    pub(crate) fn open_extensions_page(&mut self) {
        self.extension_request = self
            .extension_request
            .checked_add(1)
            .expect("extension request space exhausted");
        match self.any_webview() {
            Some(view) => {
                crate::extensions::list(view, self.extension_request, self.proxy.clone());
                self.set_status("loading extensions…");
            }
            None => {
                self.set_status("open a web page first — extensions need a live storage context")
            }
        }
    }

    /// A picker owns its source view and cached items, even after another picker
    /// queries a different provider or storage context.
    pub(crate) fn show_extensions_page(
        &mut self,
        view: browser_engine::ViewId,
        items: Vec<crate::ExtInfo>,
    ) {
        let lines = ext_lines(&items);
        let current = self.active.and_then(|i| self.tabs.get_mut(i));
        if let Some(Tab {
            content:
                TabContent::Extensions {
                    view: target,
                    items: cached,
                    buffer,
                },
            ..
        }) = current
        {
            *target = view;
            *cached = items;
            buffer.relist(lines, buffer.cy);
        } else {
            let mut tab = Tab::blank();
            tab.url = "browser://extensions".into();
            tab.content = TabContent::Extensions {
                view,
                items,
                buffer: vim::TextBuffer::new(lines),
            };
            // Keep the source pane alive even when this command comes from a split.
            self.place_tab_escaping_split(tab, true);
            self.window.set_focus();
        }
        self.window.request_redraw();
        self.clear_status();
    }

    /// `:commands` / `:help [topic]` — every keybind and command, in a native read tab
    /// (wrapped, coloured, searchable). A topic scrolls to its line.
    pub(crate) fn open_commands_page(&mut self, anchor: Option<&str>) {
        let mut doc = crate::markdown::to_document(&commands_markdown(), "browser://commands");
        doc.title = "Commands & keybindings".into();
        self.show_read_document(doc, false, true);
        let jump = anchor.and_then(help_jump_text);
        if let Some(nr) = self
            .active
            .and_then(|i| self.tabs.get_mut(i))
            .and_then(|t| t.native_mut())
        {
            nr.jump = jump;
        }
    }

    /// `:alias` (no args) — list the defined command aliases in a read-only vim tab,
    /// `:name → expansion` per line (selectable/yankable like the other pagers).
    pub(crate) fn open_alias_page(&mut self) {
        if self.config.aliases.is_empty() {
            self.set_status("no aliases — :alias <name> <command> to add one");
            return;
        }
        let lines = alias_lines(&self.config.aliases);
        self.open_pager("browser://aliases", vim::TextBuffer::new(lines));
    }

    /// `:profiles` (and bare `:profile`) — the saved-profile picker in a vim tab:
    /// `default` and `scratch` first, then every saved profile, with the active one
    /// marked. Enter switches to the row, `d` deletes it. Refreshed in place when it's
    /// already the active tab, so switching from the picker updates the marker.
    pub(crate) fn open_profiles_page(&mut self) {
        let lines = crate::profiles::profile_lines(
            &crate::session::list_profiles(),
            self.profile_label(),
            self.config.scratch_return.as_deref(),
        );
        if self.active_url() == Some("browser://profiles") {
            self.relist_active_pager(lines, None);
            return;
        }
        self.open_pager("browser://profiles", vim::TextBuffer::new(lines));
    }
}

/// The `:res` name for a process: its exe name, plus which engine it serves when
/// one of an engine's own — `(trident)` for a Trident helper, `(servo)` for a Servo
/// content process, `(gecko)` for the Gecko helper and its `firefox.exe`, `(webkit)` for WebKit's — and `(+servo)` on
/// the browser process itself while Servo's core is loaded in it.
fn engine_label(name: &str, pid: u32, own: u32, engines: &[(&str, Vec<u32>)]) -> String {
    if pid == own {
        return name.to_string();
    }
    match engines.iter().find(|(_, pids)| pids.contains(&pid)) {
        Some((engine, _)) => format!("{name} ({engine})"),
        None => name.to_string(),
    }
}

/// Maximum number of messages kept in the session log (oldest dropped first).
pub(crate) const LOG_CAP: usize = 500;

/// Build the plain-text lines shown by the log pages in the vim pager. Each entry
/// becomes a header line (`[HH:MM:SS] :command — error N`, numbered within the page)
/// followed by its message (split on newlines), with a blank line between entries.
/// `only` keeps one level; `all = false` renders only the most recent entry, `all =
/// true` every one in chronological order (oldest first, newest last). The text is
/// intentionally flat so vim motions/text-objects work cleanly over it (e.g. `yi(`
/// to grab a `HRESULT(0x…)` token).
pub(crate) fn log_lines(log: &[LogEntry], only: Option<Level>, all: bool) -> Vec<String> {
    let kept: Vec<&LogEntry> = log
        .iter()
        .filter(|e| only.is_none_or(|l| e.level == l))
        .collect();
    let mut out = Vec::new();
    let mut emit = |n: usize, e: &LogEntry| {
        let cmd = e.command.as_deref().unwrap_or("(no command)");
        out.push(format!(
            "[{}] {} — {} {}",
            e.time,
            cmd,
            e.level.name(),
            n + 1
        ));
        for line in e.message.lines() {
            out.push(line.to_string());
        }
        out.push(String::new());
    };
    if all {
        for (n, e) in kept.iter().enumerate() {
            emit(n, e);
        }
    } else if let Some(e) = kept.last() {
        emit(kept.len() - 1, e);
    }
    // Drop the trailing blank so the buffer doesn't end on an empty line.
    if out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out
}

/// Colours for a log page's lines (see [`log_lines`]): each message line takes its
/// entry's level — red for an error, amber for a warning — from the header above it.
/// Headers and plain messages are left to the page's default colours.
pub(crate) fn log_tints(lines: &[String]) -> Vec<Vec<crate::vim::Tint>> {
    let mut level = None;
    lines
        .iter()
        .map(|line| {
            if line.starts_with('[') && line.contains("] ") {
                level = if line.contains(" — error ") {
                    Some(crate::draw::ERR)
                } else if line.contains(" — warning ") {
                    Some(crate::draw::WARN)
                } else {
                    None
                };
                return Vec::new();
            }
            match level {
                Some(color) if !line.is_empty() => vec![(0, color)],
                _ => Vec::new(),
            }
        })
        .collect()
}

/// Local wall-clock time as `HH:MM:SS`, for stamping logged errors.
#[cfg(windows)]
pub(crate) fn now_hms() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
}

#[cfg(not(windows))]
pub(crate) fn now_hms() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let s = secs % 86_400;
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

/// Local wall-clock as `YYYY-MM-DD HH:MM`, for stamping a saved `:ai` chat's
/// creation time (shown in the `:aihist` picker).
#[cfg(windows)]
pub(crate) fn now_stamp() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute
    )
}

#[cfg(not(windows))]
pub(crate) fn now_stamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let (days, tod) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's days-from-civil, inverted: civil date from days since epoch (UTC).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as i64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        y,
        m,
        d,
        tod / 3600,
        (tod % 3600) / 60
    )
}

/// The `:commands` command table as (anchor key, signature, description) — the
/// anchor key doubles as what `:help <topic>` matches first (any word of the
/// signature matches too, so `:help t` finds ":tabopen · :t").
const CMD_ROWS: &[(&str, &str, &str)] = &[
    ("open", ":open <url|query> · :o", "open in THIS tab (non-URL → search engine); -t = new tab, -n = private, combinable (-tn)"),
    ("tabopen", ":tabopen · :t", "open in a new tab (same as :open -t); -n = private; bare, it asks for the address"),
    ("reopen", ":reopen", "reopen the last closed tab where it was (also Ctrl+Shift+T)"),
    ("undo", ":undo · :redo", "undo / redo the last change, whatever it was — opening or closing a tab or pane, a split, moving, swapping or breaking out a pane, flipping or resizing a split, moving a tab (also u / Ctrl+R); an undone close reopens the page where it was, an undone open closes the tab"),
    ("research", ":research <url|query> · :rs", "lighter browse: JS on, images kept, media/embeds stripped (-t = new tab, -n = private)"),
    ("edit", ":edit · :e", "edit the current URL (re-opens in the tab's own mode)"),
    ("yank", ":y · :yank", "copy the current URL to the clipboard (also yy; yf copies a link you pick by hint)"),
    ("read", ":read [url|query]", "engine-free reader (no WebView2) in this tab; -t = new tab; non-URL → search. With nothing after it, reads the page open in this tab as it is now (after its scripts ran, signed in), and on a read tab goes back to the full page. H / L return to read pages instantly, where you left them"),
    ("readwidth", ":readwidth [n|full|reset]", "how many characters wide read mode's text column is, centred in the pane (90 by default; full uses the whole pane)"),
    ("search", ":search [name|template]", "show/set the search engine — a name (ddg/google/wiki…) or a %s URL"),
    ("ai", ":ai [question]", "AI tab (Groq): i to ask; Normal mode is a vim buffer (v/y select, / find); H/L step through past chats (persisted)"),
    ("aihist", ":aihist · :aihistory", "saved-chat picker in a vim tab: each row shows created time · size · name (first prompt); Enter opens that chat, d deletes the row/selection"),
    ("model", ":model [id]", "show/set the :ai model (Tab cycles the model list); persisted"),
    ("te", ":te", "native terminal (Ctrl+V pastes · drag to select and copy, double/triple-click takes a word/line · Ctrl+S → vim copy-mode: hjkl/w/b/f-find navigate, v/y yank, i resumes) · :w/:wq remembers the cwd and restores it — cmd/nushell automatic; pwsh and WSL need a one-line prompt hook (see the user guide, docs/user-guide.md, or ask :ai)"),
    ("terun", ":te <command>", "run a local command, result in the command bar"),
    ("shell", ":shell <program>", "set the terminal shell (e.g. :shell nu, :shell cmd; default: PowerShell)"),
    ("theme", ":theme [key value]", "appearance: no args opens config.toml in an editor (closing it applies); a key + value sets one field (bar_bg, bar_fg, accent, bg, bar_height_pct, term_font, term_font_px, term_scheme, term_bg, term_fg — 'default' resets); :theme install <scheme> downloads a terminal scheme; :theme reload / show"),
    ("engine", ":engine [provider] · :engine default <provider>", "inspect or select the web engine; changes reopen the URL"),
    ("engines", ":engines", "list installed providers and supported view options"),
    ("extensions", ":extensions", "browser-extension picker in a vim tab (Enter toggles one on/off)"),
    ("js", ":js", "toggle JavaScript (reloads this tab; applies to new tabs)"),
    ("nojs", ":nojs <url>", "open a single page with JavaScript disabled"),
    ("adblock", ":ads · :adblock [on|off]", "no args: toggle · on (default): uBlock Origin Lite blocks ads, trackers and YouTube ads, and the built-in guard stops forced redirects and popunders · off: none · the pages on screen reload so the change takes hold"),
    ("default", ":default [remove]", "register browser with Windows so it can be your default browser, then open Settings → Default apps to pick it (Windows doesn't let programs set themselves). Links from other apps open as a new tab in the running window. remove unregisters it"),
    ("downloads", ":downloads · :dl [dir <path>]", "every download asks first (y/Enter saves, n/Esc cancels; programs and installers get a warning) and shows its progress in the status bar · :downloads lists this session's downloads: Enter opens, e shows in folder, d cancels / forgets · dir shows or changes where they're saved (default: your Downloads folder)"),
    ("mute", ":mute · :audio", "toggle muting all page audio/video (live, all tabs)"),
    ("mutetab", ":mutetab [N] · :mt", "mute or unmute one tab (tab N, or this one)"),
    ("set", ":set [key [on|off|<number>|default]]", "change a setting (no value flips a switch; key? explains it); bare :set lists them"),
    ("settings", ":settings [word]", "every setting, its value and what it does (only the matching ones with a word)"),
    ("css", ":css", "toggle page styling off/on (live, all tabs)"),
    ("scrollbar", ":scrollbar · :sb", "toggle hiding the pages' scrollbars (live, all tabs)"),
    ("video", ":video [url]", "no url: toggle stripping video/players off pages (live, all tabs); with a url: play it in mpv/vlc"),
    ("close", ":close · :bd", "close the current tab"),
    ("split", ":vsplit · :split · :sp", "split into tmux-style panes (Ctrl+W h/j/k/l to move between them). Note :sp takes no argument — :sp <name> is :saveprofile"),
    ("reload", ":reload · :r", "reload"),
    ("tabnext", ":tabnext · :tn · :tabprev · :tp", "switch tabs"),
    ("back", ":back · :forward", "history navigation"),
    ("fullscreen", ":f · :fullscreen", "toggle fullscreen; the bars stay (`;` hides them). A page's own fullscreen (YouTube's button) hides them while it lasts"),
    ("sidebar", ":sidebar [on|off] · :vtabs", "tabs in a vertical sidebar on the left instead of the top strip (toggles; saved like :theme — it's `:theme tabs side|top`). Click a tab to switch, drag the empty part to move the window"),
    ("hud", ":hud", "hide / show the tab strip (or sidebar) and command bar — same as `;`"),
    ("unzap", ":unzap", "bring back every part of this page hidden with z (Z brings back just the last)"),
    ("glance", ":glance <url> · :glance clicks [on|off]", "open a page in a glance: a card floating over this page, which stays dimmed behind it (`t` keeps it as a tab, `x` / Esc / a click on the page closes it). `clicks on` makes every plain link click open a glance, like Zen; off, it's `q` hints and the right-click menu"),
    ("button", ":button <label> <command> · :unbutton <label> · :buttons [off|reset]", "the clickable buttons on the tab strip (or the sidebar's top row): back, forward, reload and + (new tab) by default. Add one that runs any command (`:button ✉ open -t mail.google.com`), remove one, hide them, or bring the defaults back. :buttons opens a page of them: Enter runs one, d removes, K/J reorder, and a list of ready-made ones (close, reopen, save, history, terminal…) to add with Enter"),
    (
        "resize",
        ":resize · :move",
        "window-control modes (then hjkl, Esc); with values: :resize 1200x800 or 50%x80%, :move 100 50, 10% 5% or center/left/right/top/bottom",
    ),
    ("error", ":error · :err", "latest error in a read-only vim tab (v/y to select & copy)"),
    ("errors", ":errors · :errs", "every error this session (newest last), same vim tab"),
    ("warn", ":warn · :warns", "latest warning / every warning this session (blocked pop-ups and redirects, engine helpers that restarted, …)"),
    ("msg", ":msg · :messages", "everything the status bar has said this session — messages, warnings and errors"),
    ("resources", ":res · :resources", "live memory/CPU/disk across the whole browser tree (freezes while you select)"),
    ("freeze", ":freeze · :unfreeze", "stop the web engine to free its memory, keeping every tab; :unfreeze reloads them"),
    ("save", ":save [name] · :favorite · :bookmark", "keep the current page for later, optionally under a short name (re-saving the same page renames it instead of duplicating)"),
    ("saved", ":saved · :favorites", "the saved pages in a vim tab (Enter opens, ⇧Enter new tab, d deletes the line/selection); kept in their own file, so profiles and :restore never touch them"),
    ("unsave", ":unsave <name|url>", "remove a saved page (same as d on its row in :saved)"),
    ("logs", ":logs · :logs folder", "this launch's diagnostic log (every command, page, save, mode change, click and error, with times) in a vim tab; :logs folder opens all logs and crash dumps. Early development: it records nearly everything except what you type into pages — see the README"),
    ("history", ":history · :hist", "visited URLs in a vim tab (Enter opens, ⇧Enter new tab, v/y select, d deletes the line/selection); :history clear wipes it"),
    ("clear", ":clear <what> [period] [site]", "erase data: history/cookies/cache/all, optionally a window (15m/1h/24h/7d) or only one site (e.g. :clear cookies reddit.com); cookies/cache need a page open"),
    ("alias", ":alias [name] [cmd] · :unalias", "list / set / remove command aliases (e.g. :alias gh open github.com → :gh)"),
    ("restore", ":restore", "reset all customization to defaults — also Ctrl+Alt+Shift+R, which works in any mode"),
    ("help", ":commands · :help [topic]", "this page; a topic jumps to its section (e.g. :help theme, :help selection)"),
    ("version", ":version", "version and build information"),
    ("news", ":news · :changelog", "what changed in each release, newest first, in a new tab (f follows a commit link)"),
    ("saveprofile", ":saveprofile <name> · :sp <name>", "snapshot the open tabs, splits, window and UI state as a named profile — the ONLY thing that writes a profile (:w saves the session, never a profile)"),
    ("profile", ":profile <name> · :p", "load a saved profile (no args: the picker — Enter switches, d deletes); :profile default returns to the live session. What you had open is written to the session first, so it's never lost"),
    ("profiles", ":profiles · :profs", "list the saved profiles in a vim tab (same picker as bare :profile)"),
    ("delprofile", ":delprofile <name> · :dp", "delete a saved profile (the tabs stay open)"),
    ("scratch", ":scratch · :scr · :sc", "clean slate: park everything you have open and start empty; :scratch again brings the parked layout back"),
    ("inspect", ":inspect · :devtools", "open the developer tools for this page (also F12, Ctrl+Shift+I, or right-click → Inspect)"),
    ("source", ":source · :viewsource · :src", "view this page's source in a new tab (also Ctrl+Shift+U, or right-click → View page source)"),
    ("update", ":update · :update install · :update auto|notify|off", "check for a newer version and show what's in it; install installs it now and restarts the browser with your tabs. auto (the default): updates download in the background and install when you quit; notify: only announce them; off: no checks"),
    ("detach", ":detach (Ctrl+W d) · :detach!", "move the focused pane into a browser window of its own (in a split, just that pane, and the split closes up; :detach! takes the whole split); the page keeps going (no reload) and a terminal keeps running. Dragging a tab out of the window does the same at once: its new window follows the pointer until you let go, and letting go over another window's tab strip puts the tab there. Ctrl+drag inside a pane pulls just that pane out"),
    ("attach", ":attach [N] (Ctrl+W a)", "in a detached window: send its tabs back to where they came from (a pane back into its split, beside the same pane) or into window N, after its tabs, and close it"),
    ("newwindow", ":newwindow · :nw (Ctrl+W n)", "open an empty browser window; it stays open when its last tab closes, and :attach N merges it into window N"),
    ("focus", ":focus N (Ctrl+W ] / [)", "give window N the keyboard and bring it to the front (Ctrl+W ] and [ go to the next and previous window; Alt+Tab works too)"),
    ("windows", ":windows", "list the browser's windows and what each shows; with more than one, titles and the bar say which is which"),
    ("cancel", ":cancel · :stop", "stop everything in progress: an update or engine download (:update install, :engine install), page downloads, and :ai answers still coming in"),
    ("write", ":w · :write", "save the current session (open tabs + UI state) to disk"),
    ("wl", ":wl", "save the session, then quit (:w then :leave)"),
    ("quit", ":quit · :leave · :l", "quit WITHOUT saving (the last :w'd session is kept; :w first to save). :q, :wq and :x don't quit, so a vim habit can't close the browser"),
];

/// Help sections: element id, TOC label, and the extra `:help` aliases that reach
/// them (beyond words already caught by a command row or action name).
const HELP_SECTIONS: &[(&str, &str, &[&str])] = &[
    (
        "sec-normal",
        "Normal mode",
        &[
            "normal",
            "keys",
            "keybinds",
            "keybindings",
            "bindings",
            "keyboard",
            "caret",
            "selection",
            "hints",
            "panes",
        ],
    ),
    (
        "sec-cmdline",
        "Command-line editing",
        &["cmdline", "commandline", "editing", "bar", "commandbar"],
    ),
    (
        "sec-modes",
        "Other modes",
        &["modes", "mode", "passthrough", "hint", "insert"],
    ),
    (
        "sec-pager",
        "Vim pager",
        &["pager", "vim", "vimpager", "visual", "motions"],
    ),
    ("sec-commands", "Commands", &["commands", "command"]),
    ("sec-actions", "AI actions", &["actions", "action"]),
    ("sec-bangs", "Bangs", &["bangs", "bang"]),
    (
        "sec-maths",
        "Quick maths",
        &["maths", "math", "calc", "calculator"],
    ),
];

/// Every `:help <topic>` value worth Tab-cycling in the command bar: command
/// anchors first (the most common jump), then action names and each section's
/// primary alias. All of them resolve through [`help_anchor`].
pub(crate) fn help_topics() -> Vec<String> {
    let mut v: Vec<String> = CMD_ROWS
        .iter()
        .map(|(id, _, _)| (*id).to_string())
        .collect();
    for a in crate::actions::ACTIONS {
        if !v.iter().any(|x| x == a.name) {
            v.push(a.name.to_string());
        }
    }
    for (_, _, names) in HELP_SECTIONS {
        if let Some(n) = names.first() {
            if !v.iter().any(|x| x == n) {
                v.push((*n).to_string());
            }
        }
    }
    v
}

/// Resolve a `:help <topic>` to the element id it should jump to: a command row
/// first (by anchor key, then any word of its signature), then an AI action name,
/// then a section name/alias. `None` means "no such topic" (the caller shows the
/// whole page and says so).
pub(crate) fn help_anchor(topic: &str) -> Option<String> {
    let t = topic.trim().trim_start_matches(':').to_ascii_lowercase();
    if t.is_empty() {
        return None;
    }
    for (id, sig, _) in CMD_ROWS {
        let word_hit = sig
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| !w.is_empty() && w.eq_ignore_ascii_case(&t));
        if *id == t || word_hit {
            return Some(format!("cmd-{id}"));
        }
    }
    if crate::actions::ACTIONS.iter().any(|a| a.name == t) {
        return Some(format!("act-{t}"));
    }
    HELP_SECTIONS
        .iter()
        .find(|(_, _, names)| names.contains(&t.as_str()))
        .map(|(id, _, _)| id.to_string())
}

/// Escape `text` for Markdown, leaving `backtick` code spans working: the command
/// descriptions use them, while `<path>` or `*` would otherwise be read as HTML or
/// emphasis.
fn md(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '*' | '_' | '<' | '>' | '[' | ']' | '#' | '|') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A Markdown list of `key — what it does` rows, the key as code.
fn md_rows(rows: &[(&str, &str)]) -> String {
    rows.iter()
        .map(|(k, d)| format!("- `{k}` — {}\n", md(d)))
        .collect()
}

/// The `:commands` page as Markdown, shown in the native read view (wrapped, coloured,
/// `/` to search, `v` to select, `f` to follow a link). `:help <topic>` scrolls to a
/// line of it — see [`help_jump_text`].
pub(crate) fn commands_markdown() -> String {
    let normal = md_rows(&[
        (":", "open the command bar"),
        ("o / O", "open a page in THIS tab / in a new tab (prefills “open ” / “open -t ”)"),
        ("j / k", "scroll down / up"),
        ("h / l", "scroll left / right (web pages)"),
        ("Ctrl+D / Ctrl+U", "scroll half a page down / up"),
        ("gg / G", "jump to top / bottom"),
        ("/", "find in page — type to search live; works on web, read & error tabs"),
        ("n / N", "next / previous match (while a search is active); Esc clears"),
        ("i", "insert mode (passthrough on a terminal tab)"),
        ("f / F", "hint mode — label every link, type the label to follow (F: open in a new tab)"),
        ("yf", "hint mode, but the label COPIES that link's address instead of going there (cyan labels)"),
        ("q", "hint mode, but the label opens that link in a GLANCE over this page (purple labels; see :glance)"),
        ("t", "in a glance: keep it as a tab of its own (x or Esc closes it)"),
        ("z / Z", "zap: label the parts of the page in red, type one to hide it (stays on for the next; u undoes, Esc ends); Z brings back the last, :unzap all"),
        ("s", "hint scrollable boxes; pick a label, then hjkl, gg/G, Ctrl+D/U or PgUp/PgDn scroll that box; v selects text inside it; Esc exits"),
        ("yy", "copy this page's address to the clipboard (same as :y)"),
        ("v / V", "selection mode on read & web tabs — hjkl/w/b move, v/V select, y yank, Esc exits"),
        ("x", "close the current tab"),
        ("u / Ctrl+R", "undo the last change (an opened or closed tab, a split, a pane or tab move, a resize…) / redo it"),
        ("Ctrl+Shift+T", "reopen the last closed tab"),
        ("r", "reload the page"),
        ("H / L", "history back / forward"),
        ("n / p", "next / previous tab"),
        ("1 – 9", "jump straight to tab N"),
        ("Shift+1 – 9", "jump to tab 10+N (the 11th – 19th)"),
        ("< / >", "move the current tab left / right"),
        ("Ctrl+W then h/j/k/l", "move focus between split panes"),
        ("Ctrl+W then H/J/K/L", "resize the focused pane in that direction"),
        ("Ctrl+W then s / v", "split the pane stacked / side-by-side (also :split / :vsplit)"),
        ("Ctrl+W then c", "close the focused pane"),
        ("Ctrl+W then b / T", "move the focused pane out of the split into a tab of its own"),
        ("Ctrl+W then 1 – 9", "pull that tab into the split, beside the focused pane"),
        ("Ctrl+W then m", "grab the focused pane: h/j/k/l swap it with its neighbours, Enter keeps, Esc reverts"),
        ("Ctrl+W then r", "flip the focused pane's split between side-by-side and stacked"),
        ("Ctrl+V", "passthrough mode (every key to the page)"),
        (";", "hide / show the HUD (tabs + command bar); `:` and `/` still bring the bar up while you type, passthrough shows it too"),
        ("+ / - / )", "zoom the page content in / out / reset (web tabs)"),
        ("Ctrl +/-/0", "zoom the browser UI and terminals in / out / reset"),
    ]);
    let cmdline = md_rows(&[
        ("Enter", "run the command"),
        ("Esc / Ctrl+C", "cancel (Ctrl+C copies first if text is selected)"),
        ("Left / Right", "move the caret a character"),
        ("Ctrl+Left / Right", "move the caret a word"),
        ("Home / End", "jump to start / end of line"),
        ("Tab / Right / Ctrl+Right", "accept the autocomplete suggestion (Right: with the caret at the end of the line) (verb, or :open URL from history); on a fixed-choice argument (:model, :adblock, :clear, :theme, :search, :help, …) Tab / Shift+Tab cycle the choices"),
        ("Shift+ movement", "extend the selection (with arrows, Ctrl+arrows, Home/End)"),
        ("Ctrl+A", "select the whole line"),
        ("Ctrl+C / Ctrl+X / Ctrl+V", "copy / cut / paste"),
        ("Backspace / Delete", "delete back / forward (or the selection)"),
        ("Ctrl+W · Ctrl/Alt+Backspace", "delete the previous word"),
        ("Ctrl+Delete", "delete the next word"),
        ("Ctrl+U", "delete to the start of the line"),
    ]);
    let modes = md_rows(&[
        ("Insert", "i (or clicking / hinting a text field) types into a page field; Esc (which also closes the field's popup), clicking away or navigating leaves"),
        ("Passthrough", "Ctrl+V sends every key to the page and survives clicks and navigation; Ctrl+S or Shift+Esc leaves. On a terminal i enters it; Esc goes to the shell and Ctrl+S leaves"),
        ("Hint", "type a label to follow it (type it UPPERCASE to open in a new tab); entered with yf only links are labelled and the label copies the address; Esc cancels"),
        ("Resize / Move", "hjkl to size / reposition the window; Esc finishes"),
        ("Questions", "a download or a site's permission request asks in the bar: y / Enter yes, n / Esc no"),
    ]);
    let pager = md_rows(&[
        ("h j k l · arrows", "move the cursor"),
        ("w / b / e", "next / previous / end of word"),
        ("0 / ^ / $", "start / first non-blank / end of line"),
        (
            "f / t  (F / T)",
            "jump to / before a char forward (back); ; , repeat",
        ),
        ("gg / G", "top / bottom; Ctrl+D / Ctrl+U half-page"),
        ("v / V", "charwise / linewise visual select"),
        (
            "y",
            "yank: the selection, or with a motion (yy, yw, y$, yf), yt;)",
        ),
        (
            "yiw · yi( · ya\"",
            "yank inner/around a text object (word, (), {}, [], <>, quotes)",
        ),
    ]);
    let commands: String = CMD_ROWS
        .iter()
        .map(|(_, sig, d)| format!("- `{sig}` — {}\n", md(d)))
        .collect();
    // Actions come straight from the one registry, so help and the AI never drift.
    let actions: String = crate::actions::ACTIONS
        .iter()
        .map(|a| format!("- `{}` — {}\n", action_signature(a), md(a.summary)))
        .collect();
    format!(
        "Not customizable yet — these are the built-in bindings. `:help <topic>` jumps \
         straight to a command, action or section, e.g. `:help theme`, `:help selection`, \
         `:help bangs`. `/` searches this page.\n\n\
         ## Normal mode\n\n{normal}\n\
         ## Command-line editing\n\n{cmdline}\n\
         ## Other modes\n\n{modes}\n\
         ## Vim pager\n\n\
         The engine-free pages (`:errors`, `:res`, `:history`, `:version`, …) and `v` on a \
         read page.\n\n{pager}\n\
         ## Commands\n\n{commands}\n\
         ## AI actions\n\n\
         Operations the `:ai` assistant can perform on request — e.g. “open github and gmail \
         side by side”, “wipe my cookies”, “make ‘gh’ open github”. Several map to the \
         commands above; `:restore` (or Ctrl+Alt+Shift+R) resets all customization.\n\n\
         {actions}\n\
         ## Bangs\n\n\
         A `!key` token in any open/search target jumps to that site's search (no query → \
         the site's home). Trailing form works too: `dragon scimitar !osrs`. The bangs are \
         the 13,000+ of [Kagi's list](https://github.com/kagisearch/bangs) (the ones Helium \
         uses): `:bangs` lists them all (`/` searches the list), `:bangs <word>` filters by \
         key or name, and `:bang <key>` says what one does. `:bang <key> <url>` adds your \
         own, with `%s` where the search goes (`:bang rs https://runescape.wiki/?search=%s`); \
         it wins over Kagi's for the same key. `:unbang <key>` removes one (yours, or \
         switches off Kagi's) and `:resetbangs [key]` brings it back, or every bang with no \
         key.\n\n\
         ## Quick maths\n\n\
         Type an arithmetic expression in the command bar (`+ - * / % ^`, parentheses) to \
         see the result live, e.g. `:20*8` → `= 160`. Press Enter to replace the line with \
         the result so you can copy it or keep calculating (`160+10`).\n"
    )
}

/// An AI action's signature: its name, then each parameter — `<required>` or
/// `[optional]`, a fixed set of values written `a|b|c`.
fn action_signature(a: &crate::actions::ActionSpec) -> String {
    let mut sig = a.name.to_string();
    for p in a.params {
        let slot = if p.values.is_empty() {
            p.name.to_string()
        } else {
            p.values.join("|")
        };
        if p.required {
            sig.push_str(&format!(" <{slot}>"));
        } else {
            sig.push_str(&format!(" [{slot}]"));
        }
    }
    sig
}

/// The text of the `:commands` line a [`help_anchor`] id points at, for scrolling there.
pub(crate) fn help_jump_text(anchor: &str) -> Option<String> {
    if let Some(id) = anchor.strip_prefix("cmd-") {
        return CMD_ROWS
            .iter()
            .find(|(row, _, _)| *row == id)
            .map(|(_, sig, _)| sig.chars().take(24).collect());
    }
    if let Some(name) = anchor.strip_prefix("act-") {
        return crate::actions::ACTIONS
            .iter()
            .find(|a| a.name == name)
            .map(|a| action_signature(a).chars().take(24).collect());
    }
    HELP_SECTIONS
        .iter()
        .find(|(id, _, _)| *id == anchor)
        .map(|(_, label, _)| (*label).to_string())
}

/// The `:extensions` picker body: a header plus one row per installed extension —
/// `[on ]`/`[off]` state, name, then the extension id (kept as the last token so Enter can
/// parse it back out to toggle that exact extension). See `open_extensions_page`.
pub(crate) fn ext_lines(exts: &[crate::ExtInfo]) -> Vec<String> {
    let mut lines = Vec::with_capacity(exts.len() + 3);
    lines.push(format!(
        "extensions — {} installed    (Enter: toggle on/off · :adblock on|off for the whole stack)",
        exts.len()
    ));
    lines.push(String::new());
    if exts.is_empty() {
        lines.push("(none installed)".into());
    }
    for e in exts {
        let mark = if e.enabled { "[on ]" } else { "[off]" };
        let name = if e.name.trim().is_empty() {
            "(unnamed extension)"
        } else {
            e.name.trim()
        };
        lines.push(format!("{mark}  {name}    {}", e.id));
    }
    lines
}

/// Plain-text lines for the `:history` vim pager: a header plus the visited URLs,
/// most-recent first, one per line (full URLs so they stay selectable/openable).
pub(crate) fn history_lines(visited: &crate::visited::Visited) -> Vec<String> {
    let mut lines = Vec::with_capacity(visited.len() + 2);
    lines.push(format!(
        "history — {} entries    (Enter: open · Shift+Enter: new tab · d: delete · v: select · :clear history to wipe)",
        visited.len()
    ));
    lines.push(String::new());
    lines.extend(visited.urls().map(str::to_string));
    lines
}

/// Plain-text lines for the `:aihist` vim pager: a header then one row per saved
/// chat NEWEST-FIRST — `created   size   name` — so a row's display position maps to
/// chat index `len-1-position` (see [`App::open_ai_history_entry`]). The name is the
/// chat's first prompt; an un-stamped (migrated) chat shows `—` for its time.
pub(crate) fn ai_history_lines(chats: &[crate::ai::AiChat]) -> Vec<String> {
    let n = chats.len();
    let mut lines = Vec::with_capacity(n + 2);
    lines.push(format!(
        "ai chats — {n} saved    (Enter: open · d: delete · v: select · y: yank · H/L step chats inside :ai)"
    ));
    lines.push(String::new());
    for chat in chats.iter().rev() {
        let when = if chat.created.is_empty() {
            "—".to_string()
        } else {
            chat.created.clone()
        };
        let size = fmt_chat_size(chat.size_bytes());
        lines.push(format!(
            "{when:<16}  {size:>8}  {}",
            truncate_name(&chat.name(), 80)
        ));
    }
    lines
}

/// The number of header lines `ai_history_lines` emits before the chat rows.
pub(crate) const AIHIST_HEADER: usize = 2;

/// Map a buffer row span `[lo, hi]` on the NEWEST-FIRST `:aihist` page to the
/// contiguous `[start, end]` range of `ai_chats` indices it covers (`n` = chat count).
/// Display position `p = row - HEADER` is chat index `n-1-p`, so the span inverts.
/// Rows above the first chat are clamped in; `None` if the span hits no chat rows.
pub(crate) fn aihist_rows_to_chat_range(n: usize, lo: usize, hi: usize) -> Option<(usize, usize)> {
    if n == 0 || hi < AIHIST_HEADER {
        return None;
    }
    let lo_row = lo.max(AIHIST_HEADER);
    let hi_row = hi.min(AIHIST_HEADER + n - 1);
    if lo_row > hi_row {
        return None;
    }
    Some((
        n - 1 - (hi_row - AIHIST_HEADER),
        n - 1 - (lo_row - AIHIST_HEADER),
    ))
}

/// Compact chat size: KB up to 1 MB, then MB — so a few-KB chat doesn't read `0.0 MB`.
fn fmt_chat_size(bytes: u64) -> String {
    let kb = bytes as f64 / 1024.0;
    if kb >= 1024.0 {
        format!("{:.1} MB", kb / 1024.0)
    } else {
        format!("{kb:.1} KB")
    }
}

/// Truncate a name to `max` characters, appending `…` when shortened. Shared by the
/// `:aihist` and `:saved` pickers, whose name columns have a fixed width.
pub(crate) fn truncate_name(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let kept: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{kept}…")
}

/// Plain-text lines for the `:alias` vim pager: a header plus `:name → expansion`
/// rows (sorted, since the source is a BTreeMap).
pub(crate) fn alias_lines(aliases: &std::collections::BTreeMap<String, String>) -> Vec<String> {
    let mut lines = Vec::with_capacity(aliases.len() + 2);
    lines.push(format!(
        "aliases — {} defined    (:unalias <name> to remove)",
        aliases.len()
    ));
    lines.push(String::new());
    lines.extend(aliases.iter().map(|(k, v)| {
        if crate::actions::shadows_builtin(k) {
            format!(":{k} → {v}    (ignored: :{k} is a built-in command)")
        } else {
            format!(":{k} → {v}")
        }
    }));
    lines
}

/// Plain-text lines for the `:version` pager: build/runtime details about this
/// browser, navigable and yankable with vim motions.
pub(crate) fn version_lines() -> Vec<String> {
    let kv = [
        ("Name", "browser"),
        ("Version", env!("CARGO_PKG_VERSION")),
        ("Description", env!("CARGO_PKG_DESCRIPTION")),
        ("Authors", env!("CARGO_PKG_AUTHORS")),
        // The library versions come from Cargo.lock at build time (build.rs).
        (
            "Engine",
            concat!(
                "WebView2 (Chromium) via wry ",
                env!("DEP_VERSION_WRY"),
                " — loaded on demand"
            ),
        ),
        (
            "Windowing",
            concat!(
                "tao ",
                env!("DEP_VERSION_TAO"),
                " + softbuffer/fontdue native chrome"
            ),
        ),
        (
            "Terminal",
            "native alacritty_terminal VT engine + a browser-pty-host companion (ConPTY)",
        ),
        ("Platform", std::env::consts::OS),
        ("Architecture", std::env::consts::ARCH),
    ];
    let mut lines = vec![
        format!("browser {}", env!("CARGO_PKG_VERSION")),
        String::new(),
    ];
    for (k, v) in kv {
        lines.push(format!("  {:<14}{}", format!("{k}:"), v));
    }
    lines.push(String::new());
    lines.push("A modal, mode-dispatching browser — only what's needed, when needed.".into());
    lines
}

/// The `:settings` page: a header, then one block per setting, grouped by table —
/// `key = value` (marked when changed from the default) and what it does below it.
/// `filter` keeps the settings whose key or description contains it.
pub(crate) fn settings_lines(config: &crate::config::Config, filter: &str) -> Vec<String> {
    use crate::config::{NUMBERS, SETTINGS};
    let filter = filter.trim().to_lowercase();
    let mut rows: Vec<(&str, String, String)> = Vec::new();
    for s in SETTINGS {
        let default = if s.default { "on" } else { "off" };
        rows.push((s.key, format!("default {default}"), s.desc.to_string()));
    }
    for n in NUMBERS {
        rows.push((
            n.key,
            format!("default {}, {}–{} {}", n.default, n.min, n.max, n.unit),
            n.desc.to_string(),
        ));
    }
    rows.retain(|(key, _, desc)| {
        filter.is_empty() || key.contains(&filter) || desc.to_lowercase().contains(&filter)
    });
    rows.sort_by_key(|(key, _, _)| key.split('.').next().unwrap_or(key).to_string());
    let mut out = vec![
        format!(
            "settings — :set <key> <value> changes one, :set <key> default resets it ({} shown)",
            rows.len()
        ),
        String::new(),
    ];
    let mut table = "";
    for (key, default, desc) in rows {
        let t = key.split('.').next().unwrap_or(key);
        if t != table {
            if !table.is_empty() {
                out.push(String::new());
            }
            out.push(format!("[{t}]"));
            table = t;
        }
        let value = config.value_text(key).unwrap_or_default();
        let changed = if config.is_default(key) {
            ""
        } else {
            "  *changed*"
        };
        out.push(format!("  {key} = {value}   ({default}){changed}"));
        out.extend(
            wrap_words(&desc, 84)
                .into_iter()
                .map(|l| format!("      {l}")),
        );
    }
    out
}

/// `text` broken into lines of at most `width` characters, at spaces (a longer word
/// gets a line of its own).
fn wrap_words(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_anchor_resolves_commands_actions_and_sections() {
        // A command row wins first: by its anchor key or any word of the signature.
        assert_eq!(help_anchor("theme").as_deref(), Some("cmd-theme"));
        assert_eq!(help_anchor(":open").as_deref(), Some("cmd-open"));
        // ":tabopen · :t"
        assert_eq!(help_anchor("t").as_deref(), Some("cmd-tabopen"));
        // Actions not shadowed by a command resolve to their card.
        assert_eq!(
            help_anchor("install_scheme").as_deref(),
            Some("act-install_scheme")
        );
        // Section names and aliases.
        assert_eq!(help_anchor("caret").as_deref(), Some("sec-normal"));
        assert_eq!(help_anchor("selection").as_deref(), Some("sec-normal"));
        assert_eq!(help_anchor("bangs").as_deref(), Some("sec-bangs"));
        assert_eq!(help_anchor("math").as_deref(), Some("sec-maths"));
        // Unknown topics are None (the caller shows the full page and says so).
        assert_eq!(help_anchor("zzzz"), None);
        assert_eq!(help_anchor(""), None);
    }

    #[test]
    fn every_tab_cycle_help_topic_resolves() {
        // The `:help` Tab-cycle candidates must all be real jump targets, or the
        // cycle would offer a topic that falls back to the full page.
        for topic in help_topics() {
            assert!(
                help_anchor(&topic).is_some(),
                "help topic '{topic}' doesn't resolve"
            );
        }
    }

    #[test]
    fn every_help_topic_has_a_line_to_jump_to() {
        let page = crate::markdown::to_document(&commands_markdown(), "browser://commands");
        let text: String = page
            .blocks
            .iter()
            .map(|b| format!("{b:?}"))
            .collect::<Vec<_>>()
            .join("\n");
        for topic in help_topics() {
            let anchor = help_anchor(&topic).unwrap();
            let jump =
                help_jump_text(&anchor).unwrap_or_else(|| panic!("no jump text for {anchor}"));
            assert!(
                text.contains(&jump),
                "'{topic}' → '{jump}' isn't on the page"
            );
        }
        // Markdown-looking text in a description stays text.
        assert!(
            text.contains("dir <path>"),
            "a <path> must not vanish as HTML"
        );
    }

    fn entry(time: &str, command: Option<&str>, level: Level, message: &str) -> LogEntry {
        LogEntry {
            time: time.into(),
            command: command.map(Into::into),
            level,
            message: message.into(),
        }
    }

    #[test]
    fn res_names_each_engines_processes_from_its_own_list() {
        let engines = [("trident", vec![20]), ("servo", vec![30])];
        let label = |pid| engine_label("browser.exe", pid, 10, &engines);
        assert_eq!(label(20), "browser.exe (trident)");
        assert_eq!(label(30), "browser.exe (servo)");
        assert_eq!(label(10), "browser.exe");
        // Another copy no engine claims isn't guessed at.
        assert_eq!(label(40), "browser.exe");
    }

    #[test]
    fn latest_error_has_header_then_message_lines() {
        let log = vec![
            entry("00:00:01", Some(":open a"), Level::Err, "boom"),
            entry("00:00:02", None, Level::Err, "bad\nthings"),
            entry("00:00:03", None, Level::Msg, "opened"),
        ];
        let lines = log_lines(&log, Some(Level::Err), false);
        assert_eq!(lines[0], "[00:00:02] (no command) — error 2");
        assert_eq!(&lines[1..], &["bad".to_string(), "things".to_string()]);
    }

    #[test]
    fn each_log_page_keeps_its_level_and_msg_keeps_everything() {
        let log = vec![
            entry("00:00:01", None, Level::Msg, "opened a"),
            entry("00:00:02", None, Level::Warn, "blocked pop-up"),
            entry("00:00:03", Some(":read x"), Level::Err, "read failed"),
        ];
        let warn = log_lines(&log, Some(Level::Warn), true);
        assert_eq!(
            warn,
            vec!["[00:00:02] (no command) — warning 1", "blocked pop-up"]
        );
        let all = log_lines(&log, None, true);
        assert_eq!(all.iter().filter(|l| l.starts_with('[')).count(), 3);
        assert!(all.contains(&"[00:00:03] :read x — error 3".to_string()));
        // Each message is tinted by its own entry's level; headers are left alone.
        let tints = log_tints(&all);
        let at = |text: &str| tints[all.iter().position(|l| l == text).unwrap()].clone();
        assert_eq!(at("opened a"), vec![]);
        assert_eq!(at("blocked pop-up"), vec![(0, crate::draw::WARN)]);
        assert_eq!(at("read failed"), vec![(0, crate::draw::ERR)]);
        assert_eq!(at("[00:00:03] :read x — error 3"), vec![]);
    }

    #[test]
    fn ai_history_lines_are_newest_first_with_header() {
        use crate::ai::{AiChat, AiMessage, AiRole};
        let mk = |created: &str, prompt: &str| AiChat {
            created: created.into(),
            messages: vec![AiMessage {
                role: AiRole::You,
                text: prompt.into(),
            }],
        };
        let chats = vec![
            mk("2026-06-20 10:00", "first"),
            mk("2026-06-21 11:00", "second"),
        ];
        let lines = ai_history_lines(&chats);
        assert!(lines[0].starts_with("ai chats — 2 saved"));
        assert_eq!(lines[1], "");
        // Newest-first: the row at display position 0 (chat index len-1) is "second".
        assert!(lines[2].contains("second") && lines[2].contains("2026-06-21 11:00"));
        assert!(lines[3].contains("first"));
        // An empty created stamp renders as "—".
        let migrated = ai_history_lines(&[mk("", "old chat")]);
        assert!(migrated[2].trim_start().starts_with('—'));
    }

    #[test]
    fn aihist_row_span_inverts_to_chat_indices_newest_first() {
        // 3 chats: rows 2,3,4 show chats 2,1,0 (newest-first).
        assert_eq!(aihist_rows_to_chat_range(3, 2, 2), Some((2, 2))); // newest row → chat 2
        assert_eq!(aihist_rows_to_chat_range(3, 4, 4), Some((0, 0))); // oldest row → chat 0
        assert_eq!(aihist_rows_to_chat_range(3, 2, 3), Some((1, 2))); // two newest rows
        assert_eq!(aihist_rows_to_chat_range(3, 2, 4), Some((0, 2))); // all rows

        // A header-only or out-of-range span deletes nothing.
        assert_eq!(aihist_rows_to_chat_range(3, 0, 1), None);
        assert_eq!(aihist_rows_to_chat_range(0, 2, 2), None);
        // A span starting in the header clamps to the chat rows.
        assert_eq!(aihist_rows_to_chat_range(3, 0, 2), Some((2, 2)));
    }

    #[test]
    fn history_lines_keep_order_with_a_count_header() {
        let h = crate::visited::Visited::from_saved(
            vec![
                "https://a.test/".to_string(),
                "https://b.test/x".to_string(),
            ],
            vec![2, 1],
        );
        let lines = history_lines(&h);
        assert!(lines[0].starts_with("history — 2 entries"));
        assert_eq!(lines[1], ""); // blank under the header
        assert_eq!(
            &lines[2..],
            &[
                "https://a.test/".to_string(),
                "https://b.test/x".to_string()
            ]
        );
    }

    #[test]
    fn all_errors_are_oldest_first_with_command_and_time() {
        let errs = vec![
            entry("00:00:01", Some(":open a"), Level::Err, "e1"),
            entry("00:00:09", Some(":bad"), Level::Err, "e2"),
        ];
        let lines = log_lines(&errs, Some(Level::Err), true);
        assert_eq!(lines[0], "[00:00:01] :open a — error 1");
        assert_eq!(lines[1], "e1");
        assert_eq!(lines[2], ""); // blank separator
        assert_eq!(lines[3], "[00:00:09] :bad — error 2");
        assert_eq!(lines[4], "e2");
    }

    #[test]
    fn the_settings_page_lists_every_setting_and_filters() {
        let mut c = crate::config::Config::default();
        let all = settings_lines(&c, "").join(
            "
",
        );
        for k in crate::config::SETTING_KEYS {
            assert!(all.contains(&format!("  {k} = ")), "{k} missing");
        }
        assert!(all.contains("[tabs]") && all.contains("[term]"));
        assert!(!all.contains("*changed*"));
        c.set_number("tabs.sleep_after", Some(10)).unwrap();
        let tabs = settings_lines(&c, "sleep").join(
            "
",
        );
        assert!(tabs.contains("tabs.sleep_after = 10") && tabs.contains("*changed*"));
        assert!(!tabs.contains("term.ime"));
        // Descriptions wrap, so the page reads without scrolling sideways.
        assert!(settings_lines(&c, "")
            .iter()
            .all(|l| l.chars().count() <= 100));
    }

    #[test]
    fn words_wrap_at_spaces() {
        assert_eq!(wrap_words("one two three", 7), ["one two", "three"]);
        assert_eq!(
            wrap_words("averyveryverylongword x", 5),
            ["averyveryverylongword", "x"]
        );
        assert!(wrap_words("", 10).is_empty());
    }
}
