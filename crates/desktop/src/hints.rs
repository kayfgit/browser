//! Hint mode (`f`/`F`/`yf`/`s`/`q`/`z`): label targets and act on the picked one.
//! Web tabs inject HINT_JS and filter in-page; native read tabs place labels
//! over visible links and match them shell-side.

use tao::event::KeyEvent;
use tao::keyboard::{Key, KeyCode};

use crate::app::KeyPrefix;
use crate::{read_view, App, ModeKind, HINT_JS};

/// What picking a hint does with its target.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HintAct {
    /// `f` — follow it in this tab (or click it, for non-links).
    Follow,
    /// `F` (or Shift held mid-pick) — open the link in a new tab.
    NewTab,
    /// `yf` — copy the link address instead of going there. Only links are
    /// labelled in this mode, and Shift doesn't flip it to new-tab.
    Copy,
    /// `s` — select an overflowing container for keyboard scrolling.
    Scroll,
    /// `q` — open the link in a glance over this page. Only links are labelled.
    Glance,
    /// `z` — hide the picked box (a sidebar, a banner, …) from the page, then label
    /// what's left for the next one. `u` brings the last one back.
    Zap,
}

impl HintAct {
    /// The badge style cue: labels render UPPERCASE for new-tab, and copy mode
    /// paints them cyan instead of the usual yellow.
    pub(crate) fn upper(self) -> bool {
        self == HintAct::NewTab
    }
    pub(crate) fn badge_rgb(self) -> crate::draw::Rgb {
        if self == HintAct::Copy {
            (0x00, 0xe5, 0xff)
        } else if self == HintAct::Glance {
            crate::draw::AI
        } else if self == HintAct::Zap {
            (0xff, 0x6b, 0x6b)
        } else {
            (0xff, 0xd4, 0x00)
        }
    }
    /// The name HINT_JS switches on (`window.__hintMode`).
    fn js_name(self) -> &'static str {
        match self {
            HintAct::Follow => "follow",
            HintAct::NewTab => "newtab",
            HintAct::Copy => "copy",
            HintAct::Scroll => "scroll",
            HintAct::Glance => "glance",
            HintAct::Zap => "zap",
        }
    }
}

/// A placed hint label over a native read link: the typed label and target URL.
pub(crate) struct NativeHint {
    pub(crate) label: String,
    pub(crate) url: String,
    pub(crate) x: i32,
    pub(crate) y: i32,
}

/// Generate `n` fixed-width, prefix-free hint labels from the home-row charset
/// (matches the web HINT_JS scheme, so the muscle memory is the same).
pub(crate) fn hint_labels(n: usize) -> Vec<String> {
    const CH: &[u8] = b"asdfghjkl";
    if n == 0 {
        return Vec::new();
    }
    let (mut width, mut cap) = (1usize, CH.len());
    while cap < n {
        width += 1;
        cap *= CH.len();
    }
    (0..n)
        .map(|i| {
            let mut buf = vec![0u8; width];
            let mut x = i;
            for w in 0..width {
                buf[width - 1 - w] = CH[x % CH.len()];
                x /= CH.len();
            }
            String::from_utf8(buf).unwrap()
        })
        .collect()
}

impl App {
    /// Enter hint mode with the action the picked target gets: [`HintAct::Follow`]
    /// (`f`), [`HintAct::NewTab`] (`F`, badges uppercase), or [`HintAct::Copy`]
    /// (`yf`, links only, badges cyan), or [`HintAct::Scroll`] (`s`, scrollable boxes).
    pub(crate) fn enter_hint(&mut self, act: HintAct) {
        let Some(idx) = self.active else {
            self.set_status("no page — open one first");
            return;
        };
        if act == HintAct::Scroll && self.tabs[idx].webview().is_none() {
            self.set_status("scroll hints need a web page");
            return;
        }
        if act == HintAct::Zap && self.tabs[idx].webview().is_none() {
            self.set_status("zapping needs a web page");
            return;
        }
        self.hint_act = act;
        // Engine-free read tab: hints are computed and drawn natively.
        if self.tabs[idx].native().is_some() {
            self.hint_input.clear();
            self.mode = ModeKind::Hint;
            self.build_native_hints();
            if self.native_hints.is_empty() {
                self.mode = ModeKind::Normal;
                self.set_status("no links on screen");
            }
            self.window.request_redraw();
            return;
        }
        if self.tabs[idx].nojs {
            self.set_status("hint mode needs JavaScript (this tab is no-js)");
            return;
        }
        self.hint_input.clear();
        self.mode = ModeKind::Hint;
        if act == HintAct::Scroll {
            self.set_page_mode("scroll-hint");
            self.clear_status();
        }
        if let Some(wv) = self.tabs[idx].webview() {
            if act == HintAct::Scroll {
                let _ = wv.evaluate_script(include_str!("../scripts/scroll.js"));
            }
            let _ = wv.evaluate_script(&format!("window.__hintMode={:?};", act.js_name()));
            let _ = wv.evaluate_script(HINT_JS);
        }
    }

    /// Place hint labels over the links currently visible in the native read tab.
    pub(crate) fn build_native_hints(&mut self) {
        self.native_hints.clear();
        let Some(i) = self.active else { return };
        // Place hints within the focused pane's rect (offset by its left edge).
        let pane = self.focused_pane_rect();
        let (top, bottom) = (pane.y, pane.y + pane.h);
        let painter = &self.painter;
        let Some(nr) = self.tabs[i].native() else {
            return;
        };
        let links = read_view::visible_links(&nr.layout, nr.scroll, top, bottom, painter);
        let labels = hint_labels(links.len());
        let mut hints = Vec::with_capacity(links.len());
        for ((id, x, y), label) in links.into_iter().zip(labels) {
            if let Some(url) = nr.doc.link_url(id) {
                // +8 to match the content's left draw margin; +pane.x for the column.
                hints.push(NativeHint {
                    label,
                    url: url.to_string(),
                    x: pane.x + x + 8,
                    y,
                });
            }
        }
        self.native_hints = hints;
    }

    pub(crate) fn key_hint(&mut self, key: &KeyEvent) {
        let native = !self.native_hints.is_empty();
        match &key.logical_key {
            Key::Escape => self.exit_hint(),
            Key::Backspace => {
                self.hint_input.pop();
                if native {
                    self.window.request_redraw();
                } else {
                    self.hint_send();
                }
            }
            // Zap mode: `u` isn't a label letter, so it can bring back the last box.
            Key::Character("u") if self.hint_act == HintAct::Zap => {
                self.hint_input.clear();
                self.zap_undo(false);
            }
            Key::Character(s) => {
                let c = *s;
                if !c.is_empty() && c.chars().all(|ch| ch.is_ascii_alphabetic()) {
                    // Typing a label uppercase switches this pick to new-tab mode,
                    // even if hint mode was entered with plain `f`. Copy and scroll
                    // modes are deliberate choices, so Shift doesn't hijack them.
                    if c.chars().any(|ch| ch.is_ascii_uppercase())
                        && !matches!(
                            self.hint_act,
                            HintAct::Copy | HintAct::Scroll | HintAct::Glance | HintAct::Zap
                        )
                    {
                        self.hint_act = HintAct::NewTab;
                    }
                    self.hint_input.push_str(&c.to_lowercase());
                    if native {
                        self.hint_match_native();
                    } else {
                        self.hint_send();
                    }
                }
            }
            _ => {}
        }
    }

    /// Live feedback while picking a hint: holding Shift flips every badge to
    /// UPPERCASE (and arms new-tab mode); releasing it returns to lowercase. The
    /// actual open then follows whatever Shift state is held when a label completes.
    /// Copy (`yf`) and scroll (`s`) opt out so Shift cannot turn them into navigation.
    pub(crate) fn on_modifiers_changed(&mut self) {
        if self.mode != ModeKind::Hint
            || matches!(
                self.hint_act,
                HintAct::Copy | HintAct::Scroll | HintAct::Glance | HintAct::Zap
            )
        {
            return;
        }
        let shift = self.modifiers.shift_key();
        if shift == (self.hint_act == HintAct::NewTab) {
            return;
        }
        self.hint_act = if shift {
            HintAct::NewTab
        } else {
            HintAct::Follow
        };
        if self.native_hints.is_empty() {
            self.hint_send(); // repaint the page's badges in the new case
        } else {
            self.window.request_redraw();
        }
    }

    /// Forward the current label string to the page to filter/activate hints.
    pub(crate) fn hint_send(&self) {
        if let Some(wv) = self.active_webview() {
            // Following a hint may navigate this tab cross-site via a synthetic click the
            // native guard would otherwise read as a forced redirect — stamp intent so it
            // passes. (Harmless when the hint resolves to a button/in-page action.)
            if !matches!(self.hint_act, HintAct::Scroll | HintAct::Zap) {
                wv.authorize_navigation();
            }
            let _ = wv.evaluate_script(&format!(
                "window.__hintInput&&window.__hintInput({:?},{:?})",
                self.hint_input,
                self.hint_act.js_name()
            ));
        }
    }

    /// Native hint input: on an exact label match, act on the link (copy its
    /// address, or re-extract it into a read tab); reset if the typed prefix
    /// matches nothing.
    pub(crate) fn hint_match_native(&mut self) {
        if let Some(h) = self
            .native_hints
            .iter()
            .find(|h| h.label == self.hint_input)
        {
            let url = h.url.clone();
            let act = self.hint_act;
            // A terminal's link opens in a new tab (replacing the terminal makes no
            // sense); one that can't open leaves you where you were.
            if self.active_is_term() {
                let back = std::mem::take(&mut self.hint_back_to_passthrough);
                self.exit_hint();
                if !self.open_term_link(&url) && back {
                    self.enter_passthrough();
                }
                return;
            }
            self.exit_hint();
            match act {
                HintAct::Copy => self.copy_text(&url),
                // New-tab mode opens a fresh read tab; otherwise follow in place.
                HintAct::NewTab => self.start_read(&url, false, true),
                HintAct::Follow => {
                    if !self.jump_in_read(&url) {
                        self.start_read(&url, true, true);
                    }
                }
                HintAct::Glance => self.open_glance(&url),
                HintAct::Scroll | HintAct::Zap => {}
            }
            return;
        }
        if !self
            .native_hints
            .iter()
            .any(|h| h.label.starts_with(&self.hint_input))
        {
            self.hint_input.clear();
        }
        self.window.request_redraw();
    }

    pub(crate) fn exit_hint(&mut self) {
        self.set_page_mode("normal");
        if let Some(wv) = self.active_webview() {
            let _ = wv.evaluate_script("window.__hintClear&&window.__hintClear()");
        }
        self.native_hints.clear();
        self.hint_input.clear();
        self.hint_act = HintAct::Follow;
        self.mode = ModeKind::Normal;
        // Labels called up while typing in a terminal: back to typing.
        if std::mem::take(&mut self.hint_back_to_passthrough) && self.active_is_term() {
            self.enter_passthrough();
        }
        self.window.request_redraw();
    }

    /// Bring back the last box zapped on this page (`Z`, or `u` while zapping), or
    /// every one of them (`:unzap`). The page answers with `zap-undone`.
    pub(crate) fn zap_undo(&mut self, all: bool) {
        let Some(wv) = self.active_webview() else {
            self.set_status("nothing hidden here");
            return;
        };
        let _ = wv.evaluate_script(&format!(
            "window.__zapUndo?window.__zapUndo({all}):window.__post('zap-undone:0,0')"
        ));
    }

    /// The page hid a zapped box (`zapped` = how many are hidden now): label the
    /// rest for the next pick, staying in zap mode until Esc.
    pub(crate) fn on_zapped(&mut self, zapped: usize) {
        if self.mode != ModeKind::Hint || self.hint_act != HintAct::Zap {
            return;
        }
        self.enter_hint(HintAct::Zap);
        self.set_status(format!(
            "hid it — {zapped} hidden on this page · u brings it back · Esc when done"
        ));
        // The page, not a key, ended this pick: nothing else repaints the bar.
        self.window.request_redraw();
    }

    /// The page brought zapped boxes back: say so, and relabel if still zapping
    /// (the returned box needs a label again).
    pub(crate) fn on_zap_undone(&mut self, back: usize, left: usize) {
        if self.mode == ModeKind::Hint && self.hint_act == HintAct::Zap {
            self.enter_hint(HintAct::Zap);
        }
        self.set_status(match (back, left) {
            (0, _) => "nothing hidden on this page".to_string(),
            (n, 0) => format!("brought back {n} — nothing hidden now"),
            (n, left) => {
                format!("brought back {n} — {left} still hidden (Z for the next, :unzap for all)")
            }
        });
        self.window.request_redraw();
    }

    /// Scroll mode deliberately consumes unrelated keys until Escape releases the box.
    pub(crate) fn key_scroll(&mut self, key: &KeyEvent) {
        if key.logical_key == Key::Escape {
            self.exit_to_normal();
            return;
        }
        // `gg` = top, as on the page itself: a lone `g` only arms the prefix.
        let go_armed = self
            .pending_prefix
            .take()
            .is_some_and(|(p, at)| p == KeyPrefix::Go && at.elapsed() <= p.timeout(&self.config));
        let action = if self.modifiers.control_key() {
            match key.physical_key {
                KeyCode::KeyD => "half-down",
                KeyCode::KeyU => "half-up",
                KeyCode::KeyF => "page-down",
                KeyCode::KeyB => "page-up",
                _ => return,
            }
        } else {
            match &key.logical_key {
                Key::Character("v" | "V") => {
                    self.enter_web_caret();
                    return;
                }
                Key::Character("j") | Key::ArrowDown => "down",
                Key::Character("k") | Key::ArrowUp => "up",
                Key::Character("h") | Key::ArrowLeft => "left",
                Key::Character("l") | Key::ArrowRight => "right",
                Key::Character("g") if !go_armed => {
                    self.pending_prefix = Some((KeyPrefix::Go, std::time::Instant::now()));
                    return;
                }
                Key::Character("g") | Key::Home => "top",
                Key::Character("G") | Key::End => "bottom",
                Key::Character(" ") if self.modifiers.shift_key() => "page-up",
                Key::Character(" ") | Key::PageDown => "page-down",
                Key::PageUp => "page-up",
                _ => return,
            }
        };
        if let Some(wv) = self.active_webview() {
            let _ = wv.evaluate_script(&format!(
                "window.__scrollMove?window.__scrollMove({action:?}):window.__post('scroll-exit')"
            ));
        }
    }
}
