//! The engine picker (`browser://engines/pick`): one page to choose the optional
//! engines, shown once on the first launch that has it (`engines.picker_on_launch`)
//! and any time with `:engine pick`.
//!
//! Each optional engine is a row with a checkbox, ticked if it's installed. Enter on a
//! row ticks or unticks it; Enter on the apply row installs the ticked ones and
//! removes the unticked ones, through the same `:engine install` / `remove` paths
//! (so a download shows its progress in the status bar), then closes the page.
use crate::App;

pub(crate) const URL: &str = "browser://engines/pick";

/// An engine the picker offers.
struct Choice {
    id: &'static str,
    what: &'static str,
}

const CHOICES: &[Choice] = &[
    Choice {
        id: "servo",
        what: "Servo: an independent engine written in Rust. About a 50 MB download.",
    },
    Choice {
        id: "gecko",
        what: "Gecko: Firefox's engine. About a 95 MB download; you don't need Firefox.",
    },
    Choice {
        id: "webkit",
        what: "WebKit: Safari's engine, for testing: no sandbox. About a 65 MB download.",
    },
    Choice {
        id: "trident",
        what: "Trident: Internet Explorer 11's engine, for old sites. Built into Windows.",
    },
];

const APPLY: &str = "[ Apply: install the ticked engines, remove the unticked ones ]";

/// The page's text for the current ticks.
fn lines(ticked: &[&'static str], installed: &dyn Fn(&str) -> bool) -> Vec<String> {
    let mut out = vec![
        "Choose your engines    (Enter: tick or untick · Enter on Apply: done · x: close without changes)".into(),
        String::new(),
        "WebView2 (Microsoft Edge's engine) comes with Windows and is always there. Extras:".into(),
        String::new(),
    ];
    for c in CHOICES {
        let mark = if ticked.contains(&c.id) { "[x]" } else { "[ ]" };
        let state = if installed(c.id) { "  (installed)" } else { "" };
        out.push(format!("{mark} {:<8} {}{state}", c.id, c.what));
    }
    out.extend([
        String::new(),
        APPLY.into(),
        String::new(),
        "Change it any time: :engine pick shows this again, or :engine install <name> / :engine remove <name>.".into(),
    ]);
    out
}

/// The engine a picker line is about, if it's an engine row.
fn engine_on(line: &str) -> Option<&'static str> {
    let rest = line
        .strip_prefix("[x] ")
        .or_else(|| line.strip_prefix("[ ] "))?;
    let id = rest.split_whitespace().next()?;
    CHOICES.iter().find(|c| c.id == id).map(|c| c.id)
}

/// What applying the ticks does to each engine: install it, remove it, or nothing.
fn plan(ticked: &[&'static str], installed: &dyn Fn(&str) -> bool) -> Vec<(&'static str, bool)> {
    CHOICES
        .iter()
        .filter_map(|c| {
            let want = ticked.contains(&c.id);
            (want != installed(c.id)).then_some((c.id, want))
        })
        .collect()
}

impl App {
    /// Whether optional engine `id` is installed (or, for Trident, switched on).
    fn engine_installed(&self, id: &str) -> bool {
        match id {
            "trident" => self.config.setting("engines.trident"),
            "servo" if cfg!(feature = "servo-engine") => true,
            _ => super::packages::is_installed(id),
        }
    }

    /// `:engine pick`, and the first launch: open the picker with each engine ticked
    /// if it's installed.
    pub(crate) fn open_engine_picker(&mut self) {
        self.engine_picks = CHOICES
            .iter()
            .map(|c| c.id)
            .filter(|id| self.engine_installed(id))
            .collect();
        let lines = lines(&self.engine_picks, &|id| self.engine_installed(id));
        // The cursor starts on the first engine row.
        let mut buffer = crate::vim::TextBuffer::new(lines);
        buffer.cy = 4;
        self.open_pager(URL, buffer);
    }

    /// Enter on the picker: tick or untick the row's engine, or apply on the apply row.
    pub(crate) fn engine_picker_enter(&mut self) {
        let Some(line) = self.active_vim().map(|b| b.line_text(b.cy)) else {
            return;
        };
        if line == APPLY {
            return self.apply_engine_picks();
        }
        let Some(id) = engine_on(&line) else { return };
        if let Some(pos) = self.engine_picks.iter().position(|p| *p == id) {
            self.engine_picks.remove(pos);
        } else {
            self.engine_picks.push(id);
        }
        let lines = lines(&self.engine_picks, &|id| self.engine_installed(id));
        self.relist_active_pager(lines, None);
    }

    fn apply_engine_picks(&mut self) {
        let changes = plan(&self.engine_picks, &|id| self.engine_installed(id));
        self.close_active();
        if changes.is_empty() {
            self.set_status("engines unchanged");
            return;
        }
        for (id, install) in changes {
            if install {
                self.install_engine(id);
            } else {
                self.remove_engine(id);
            }
        }
    }

    /// The first launch with the picker: show it once.
    pub(crate) fn engine_picker_on_launch(&mut self) {
        if self.config.engine_picker_seen || !self.config.setting("engines.picker_on_launch") {
            return;
        }
        self.config.engine_picker_seen = true;
        crate::config::save(&self.config);
        self.open_engine_picker();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_show_ticks_and_what_is_installed() {
        let text = lines(&["servo"], &|id| id == "trident");
        let servo = text.iter().find(|l| l.contains(" servo ")).unwrap();
        let trident = text.iter().find(|l| l.contains(" trident ")).unwrap();
        assert!(servo.starts_with("[x] ") && !servo.contains("(installed)"));
        assert!(trident.starts_with("[ ] ") && trident.ends_with("(installed)"));
        assert!(text.iter().any(|l| l == APPLY));
    }

    #[test]
    fn only_engine_rows_name_an_engine() {
        let text = lines(&[], &|_| false);
        let engines: Vec<_> = text.iter().filter_map(|l| engine_on(l)).collect();
        assert_eq!(engines, vec!["servo", "gecko", "webkit", "trident"]);
        assert_eq!(engine_on(APPLY), None);
    }

    #[test]
    fn applying_installs_new_ticks_and_removes_cleared_ones() {
        // Servo ticked but missing; Trident on but unticked.
        let installed = |id: &str| id == "trident";
        assert_eq!(
            plan(&["servo"], &installed),
            vec![("servo", true), ("trident", false)]
        );
        // Ticks that match what's there change nothing.
        assert!(plan(&["trident"], &installed).is_empty());
    }
}
