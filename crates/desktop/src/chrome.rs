//! The native chrome: softbuffer painting of panes (read/pager/terminal/blank),
//! the tab bar, the command/status bar, and the welcome screen.

use std::num::NonZeroU32;

use anyhow::Result;

use crate::draw::{self, Painter};
use crate::find::FindState;
use crate::hints::{HintAct, NativeHint};
use crate::panes::{PaneRect, FOCUS_BORDER};
use crate::{pty_term, read_view, App, ModeKind, Tab, TERM_PAD};

/// Partition the shell surface around native web children. The backing buffer
/// still contains their background for use after a view is hidden or closed.
fn native_damage(
    w: u32,
    h: u32,
    web_rects: impl IntoIterator<Item = PaneRect>,
) -> Vec<softbuffer::Rect> {
    let mut regions = vec![(0i64, 0i64, i64::from(w), i64::from(h))];
    for web in web_rects {
        let (wx0, wy0) = (i64::from(web.x), i64::from(web.y));
        let (wx1, wy1) = (wx0 + i64::from(web.w.max(0)), wy0 + i64::from(web.h.max(0)));
        regions = regions
            .into_iter()
            .flat_map(|(x0, y0, x1, y1)| {
                let (l, t, r, b) = (x0.max(wx0), y0.max(wy0), x1.min(wx1), y1.min(wy1));
                if l >= r || t >= b {
                    return vec![(x0, y0, x1, y1)];
                }
                vec![
                    (x0, y0, x1, t),
                    (x0, b, x1, y1),
                    (x0, t, l, b),
                    (r, t, x1, b),
                ]
                .into_iter()
                .filter(|&(l, t, r, b)| l < r && t < b)
                .collect()
            })
            .collect();
    }
    regions
        .into_iter()
        .filter_map(|(x0, y0, x1, y1)| {
            Some(softbuffer::Rect {
                x: x0 as u32,
                y: y0 as u32,
                width: NonZeroU32::new((x1 - x0) as u32)?,
                height: NonZeroU32::new((y1 - y0) as u32)?,
            })
        })
        .collect()
}

#[cfg(test)]
mod damage_tests {
    use super::*;

    #[test]
    fn web_pixels_are_never_presented_but_borders_and_native_panes_are() {
        // Includes adjacent split panes, an overlapping rectangle, and a child
        // extending beyond the surface during a resize. Empty covers frozen mode.
        for web in [
            vec![],
            vec![
                PaneRect {
                    x: 1,
                    y: 2,
                    w: 4,
                    h: 5,
                },
                PaneRect {
                    x: 7,
                    y: 2,
                    w: 4,
                    h: 5,
                },
            ],
            vec![
                PaneRect {
                    x: -2,
                    y: 3,
                    w: 7,
                    h: 9,
                },
                PaneRect {
                    x: 3,
                    y: 2,
                    w: 4,
                    h: 4,
                },
            ],
        ] {
            let damage = native_damage(12, 10, web.iter().copied());
            let mut hits = [[0; 12]; 10];
            for r in damage {
                assert!(r.x + r.width.get() <= 12 && r.y + r.height.get() <= 10);
                for y in r.y..r.y + r.height.get() {
                    for x in r.x..r.x + r.width.get() {
                        hits[y as usize][x as usize] += 1;
                    }
                }
            }
            for y in 0..10i32 {
                for x in 0..12i32 {
                    let covered = web
                        .iter()
                        .any(|r| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h);
                    assert_eq!(
                        hits[y as usize][x as usize],
                        if covered { 0 } else { 1 },
                        "pixel {x},{y}"
                    );
                }
            }
        }
    }
}

/// Paint one pane's native content into `rect`: an engine-free read document,
/// the vim error/res pager, a terminal grid, or the blank-pane prompt. Web panes
/// paint nothing here (their webview HWND covers the rect). `focused` gates the
/// Draw a badge with its label over each native hint whose label starts with what's
/// been typed (`f` on a read tab, Ctrl+Shift+O in a terminal), kept inside
/// `(left, right, top, bottom)`. Each hint's `y` is its text baseline.
fn draw_hint_badges(
    p: &Painter,
    buf: &mut [u32],
    (wz, hz): (usize, usize),
    native_hints: &[NativeHint],
    hint_input: &str,
    hint_act: HintAct,
    (left, right, top, bottom): (i32, i32, i32, i32),
) {
    let lh = p.line_height() as i32;
    for hint in native_hints {
        if !hint.label.starts_with(hint_input) {
            continue;
        }
        let label = if hint_act.upper() {
            hint.label.to_uppercase()
        } else {
            hint.label.clone()
        };
        let lw = p.measure(&label) as i32;
        let bx = hint.x.max(0);
        let by = hint.y - lh * 3 / 4;
        let (x0, y0) = (bx.max(left), by.max(top));
        let (x1, y1) = ((bx + lw + 4).min(right), (by + lh).min(bottom));
        if x1 > x0 && y1 > y0 {
            draw::fill_rect(
                buf,
                wz,
                hz,
                x0 as usize,
                y0 as usize,
                x1 as usize,
                y1 as usize,
                hint_act.badge_rgb(),
            );
        }
        p.text_rect(
            buf,
            wz,
            hz,
            bx + 2,
            hint.y.max(0) as usize,
            &label,
            (0x10, 0x10, 0x10),
            left,
            right,
            top,
            bottom,
        );
    }
}

/// overlays that only apply to the active pane: find highlights, the read caret,
/// and hint badges. Everything is clipped to `rect` so it never bleeds into a
/// neighbouring pane. A free fn (not a method) so it can borrow individual App
/// fields while the render buffer separately borrows `self.frames[self.focused].surface`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_pane(
    t: &Tab,
    p: &Painter,
    term_p: &Painter,
    term_style: &pty_term::TermStyle,
    term_opts: pty_term::RenderOpts,
    find: &FindState,
    mode: ModeKind,
    native_hints: &[NativeHint],
    hint_input: &str,
    hint_act: HintAct,
    focused: bool,
    cursor_on: bool,
    rect: PaneRect,
    buf: &mut [u32],
    wz: usize,
    hz: usize,
) {
    const MARGIN: i32 = 8;
    let left = rect.x + MARGIN;
    let top = rect.y;
    let bottom = rect.y + rect.h;
    let right = rect.x + rect.w;
    let find_on = focused && (find.active || mode == ModeKind::Find);
    // Fill confined to the pane (clamped on all sides).
    let fill = |buf: &mut [u32], x0: i32, y0: i32, x1: i32, y1: i32, c: draw::Rgb| {
        let (x0, y0) = (x0.max(rect.x), y0.max(top));
        let (x1, y1) = (x1.min(right), y1.min(bottom));
        if x1 > x0 && y1 > y0 {
            draw::fill_rect(
                buf,
                wz,
                hz,
                x0 as usize,
                y0 as usize,
                x1 as usize,
                y1 as usize,
                c,
            );
        }
    };

    if let Some(nr) = t.native() {
        let line_h = nr.layout.line_h;
        // The text column (centred when narrower than the pane).
        let left = left + nr.layout.left;
        for (li, line) in nr.layout.lines.iter().enumerate() {
            let y_top = top - nr.scroll + li as i32 * line_h;
            if y_top + line_h < top || y_top > bottom {
                continue;
            }
            if line.rule {
                let ry = y_top + line_h / 2;
                fill(buf, left, ry, left + nr.layout.width, ry + 1, draw::DIM);
                continue;
            }
            let baseline = y_top + line_h * 3 / 4;
            // Vim `cursorline`: tint the caret's whole row (under the find/selection
            // highlights and the text). Steady — only the block itself blinks.
            if focused && nr.caret.as_ref().is_some_and(|c| c.cy == li) {
                fill(
                    buf,
                    rect.x + MARGIN,
                    y_top,
                    right - MARGIN,
                    y_top + line_h,
                    draw::CURSORLINE,
                );
            }
            if find_on {
                let chars: Vec<char> = line.runs.iter().flat_map(|r| r.text.chars()).collect();
                let base = left + line.indent;
                for (mi, m) in find.matches.iter().enumerate() {
                    if m.line != li {
                        continue;
                    }
                    let s = m.start.min(chars.len());
                    let e = m.end.min(chars.len());
                    let x0 = line_col_x(&line.runs, s, base, p);
                    let x1 = line_col_x(&line.runs, e, base, p);
                    let col = if mi == find.current {
                        draw::FIND_CUR
                    } else {
                        draw::FIND
                    };
                    fill(buf, x0, y_top, x1, y_top + line_h, col);
                }
            }
            if focused {
                if let Some((s0, s1)) = nr.caret.as_ref().and_then(|c| c.selection_on_row(li)) {
                    let base = left + line.indent;
                    let x0 = line_col_x(&line.runs, s0, base, p);
                    let x1 = line_col_x(&line.runs, s1, base, p);
                    fill(buf, x0, y_top, x1, y_top + line_h, draw::SEL);
                }
            }
            let mut x = left + line.indent;
            for run in &line.runs {
                x = p.text_rect(
                    buf,
                    wz,
                    hz,
                    x,
                    baseline as usize,
                    &run.text,
                    run.color,
                    left,
                    right,
                    top,
                    bottom,
                );
            }
            if focused && cursor_on {
                if let Some(caret) = &nr.caret {
                    if li == caret.cy {
                        let chars: Vec<char> =
                            line.runs.iter().flat_map(|r| r.text.chars()).collect();
                        let cx0 = line_col_x(&line.runs, caret.cx, left + line.indent, p);
                        // A stable cell width, including on narrow glyphs and
                        // at the empty end-of-line slot.
                        let cwid = (p.measure("M") * 3 / 4).max(1) as i32;
                        fill(buf, cx0, y_top, cx0 + cwid, y_top + line_h, draw::ACCENT);
                        if let Some(ch) = chars.get(caret.cx) {
                            p.text_rect(
                                buf,
                                wz,
                                hz,
                                cx0.max(left),
                                baseline as usize,
                                &ch.to_string(),
                                draw::BG,
                                left,
                                right.min(cx0 + cwid),
                                top,
                                bottom,
                            );
                        }
                    }
                }
            }
        }
        if focused && mode == ModeKind::Hint {
            draw_hint_badges(
                p,
                buf,
                (wz, hz),
                native_hints,
                hint_input,
                hint_act,
                (left, right, top, bottom),
            );
        }
        return;
    }

    // The vim pager and the `:ai` pane. The AI pane IS a vim buffer (rebuilt each frame
    // by refresh_ai_layout), so both draw the same way; the AI one adds its own
    // per-line colours and, while typing, a caret at the end of the input (last) line.
    let ai = t.ai();
    if let Some(vb) = t.vim().or(ai.map(|a| &a.buf)) {
        let line_h = p.line_height() as i32;
        let cw = p.measure("M").max(1) as i32;
        let leftcol = vb.left;
        let col_x = |line: &[char], col: usize| -> i32 {
            if col <= leftcol {
                return left;
            }
            let end = col.min(line.len());
            let slice: String = line[leftcol..end].iter().collect();
            let mut x = left + p.measure(&slice) as i32;
            if col > line.len() {
                x += (col - line.len()) as i32 * cw;
            }
            x
        };
        // Typing into the AI field (passthrough) shows a caret at the end of the
        // input line; otherwise the vim block cursor shows on the current row.
        let typing = ai.is_some() && mode == ModeKind::Passthrough;
        for r in vb.top..vb.lines.len() {
            let y_top = top + (r - vb.top) as i32 * line_h;
            if y_top >= bottom {
                break;
            }
            let line = &vb.lines[r];
            let style = ai.and_then(|a| a.styles.get(r));
            if let Some(bg) = style.and_then(|s| s.bg) {
                fill(buf, left, y_top, right, y_top + line_h, bg);
            }
            if let Some((s0, s1)) = vb.selection_on_row(r) {
                fill(
                    buf,
                    col_x(line, s0),
                    y_top,
                    col_x(line, s1),
                    y_top + line_h,
                    draw::SEL,
                );
            }
            if find_on {
                for (mi, m) in find.matches.iter().enumerate() {
                    if m.line != r {
                        continue;
                    }
                    let col = if mi == find.current {
                        draw::FIND_CUR
                    } else {
                        draw::FIND
                    };
                    fill(
                        buf,
                        col_x(line, m.start),
                        y_top,
                        col_x(line, m.end),
                        y_top + line_h,
                        col,
                    );
                }
            }
            let baseline = (y_top + line_h * 3 / 4) as usize;
            if ai.is_some() {
                // Each colour run from its own column (a line with no runs, or text past
                // the last run, is drawn in the default colour). Columns left of the
                // horizontal scroll are skipped.
                let runs = style.map(|s| s.runs.as_slice()).unwrap_or(&[]);
                let covered = runs.last().map_or(0, |r| r.end).min(line.len());
                let segments = runs
                    .iter()
                    .map(|r| (r.start, r.end.min(line.len()), r.color))
                    .chain(std::iter::once((covered, line.len(), draw::FG)));
                for (start, end, color) in segments {
                    let start = start.max(vb.left);
                    if start >= end {
                        continue;
                    }
                    let text: String = line[start..end].iter().collect();
                    p.text_rect(
                        buf,
                        wz,
                        hz,
                        col_x(line, start),
                        baseline,
                        &text,
                        color,
                        left,
                        right,
                        top,
                        bottom,
                    );
                }
            } else if vb.left < line.len() {
                // Colour switches along the line: the page's own (`TextBuffer::tints`),
                // else the page's default colours (`page_colors`). Text before the
                // first switch keeps the normal colour.
                let switches = match vb.tints.get(r) {
                    Some(own) if !own.is_empty() => own.clone(),
                    _ => crate::page_colors::line_colors(&t.url, r, line),
                };
                let mut runs = vec![(vb.left, draw::FG)];
                for (at, colour) in switches {
                    let at = at.min(line.len());
                    if at <= vb.left {
                        runs[0].1 = colour;
                    } else {
                        runs.push((at, colour));
                    }
                }
                for (i, &(from, colour)) in runs.iter().enumerate() {
                    let to = runs.get(i + 1).map_or(line.len(), |r| r.0);
                    if from >= to {
                        continue;
                    }
                    let text: String = line[from..to].iter().collect();
                    p.text_rect(
                        buf,
                        wz,
                        hz,
                        col_x(line, from),
                        baseline,
                        &text,
                        colour,
                        left,
                        right,
                        top,
                        bottom,
                    );
                }
            }
            if focused && typing && r + 1 == vb.lines.len() {
                let cx0 = col_x(line, line.len());
                fill(buf, cx0, y_top, cx0 + cw, y_top + line_h, draw::ACCENT);
            } else if focused && !typing && r == vb.cy {
                let cx0 = col_x(line, vb.cx);
                let cx1 = col_x(line, vb.cx + 1).max(cx0 + cw);
                fill(buf, cx0, y_top, cx1, y_top + line_h, draw::FG);
                if let Some(ch) = line.get(vb.cx) {
                    p.text_rect(
                        buf,
                        wz,
                        hz,
                        cx0.max(left),
                        baseline,
                        &ch.to_string(),
                        draw::BG,
                        left,
                        right,
                        top,
                        bottom,
                    );
                }
            }
        }
        return;
    }

    if let Some(s) = t.term() {
        let (cw, ch) = (
            term_p.measure("M").max(1) as i32,
            term_p.line_height() as i32,
        );
        fill(buf, rect.x, top, right, bottom, term_style.bg);
        // The cursor has the keyboard when this pane is focused and keys reach the
        // terminal: Passthrough types into it, copy mode moves its cursor.
        let has_keys = focused && (mode == ModeKind::Passthrough || s.pty.is_vi());
        pty_term::render(
            &s.pty,
            term_p,
            buf,
            wz,
            hz,
            rect.x + TERM_PAD,
            top,
            cw,
            ch,
            bottom,
            term_style,
            pty_term::RenderOpts {
                focused: term_opts.focused && has_keys,
                ..term_opts
            },
        );
        // Ctrl+Shift+O: badges over the links on screen.
        if focused && mode == ModeKind::Hint {
            draw_hint_badges(
                p,
                buf,
                (wz, hz),
                native_hints,
                hint_input,
                hint_act,
                (rect.x, right, top, bottom),
            );
        }
        // The bell: a brief wash of the text colour over the pane.
        if s.bell_at.is_some() {
            draw::tint_rect(
                buf,
                wz,
                hz,
                (rect.x.max(0) as usize, top.max(0) as usize),
                (right.max(0) as usize, bottom.max(0) as usize),
                term_style.fg,
                40,
            );
        }
        return;
    }

    if matches!(t.content, crate::tabs::TabContent::Frozen { .. }) {
        paint_note(p, buf, wz, hz, rect, "frozen", FROZEN);
        return;
    }
    // A restored tab about to build its page (it loads as soon as it's shown): leave
    // the band blank rather than flash the empty-pane prompt.
    if matches!(t.content, crate::tabs::TabContent::Unloaded { .. }) {
        return;
    }

    // Blank pane: a quiet prompt centred in the rect.
    let msg = "empty pane — :open a page · :te terminal";
    let mw = p.measure(msg) as i32;
    let tx = rect.x + ((rect.w - mw) / 2).max(MARGIN);
    let ty = top + rect.h / 2;
    p.text_rect(
        buf,
        wz,
        hz,
        tx,
        ty as usize,
        msg,
        draw::DIM,
        left,
        right,
        top,
        bottom,
    );
}

/// Whether tab `t` is a web page that covers its pane, so the shell must not draw there.
fn covers_pane(t: &Tab) -> bool {
    t.webview().is_some_and(|page| page.has_picture())
}

/// The name of the engine tab `t` waits for, while that engine starts.
fn starting_engine(t: &Tab) -> Option<&'static str> {
    let page = t.webview().filter(|page| !page.has_picture())?;
    crate::engines::resolve(&page.identity().provider, "")
        .ok()
        .map(|engine| engine.display_name)
}

/// How to undo `:freeze`, for [`paint_note`].
const FROZEN: &str = ":unfreeze to resume this tab";

/// Say in a web pane why it shows no page: a title and a dim line under it. The content
/// band is already cleared to the theme's background by the caller, so the pane reads as
/// deliberately empty instead of a blank gap.
fn paint_note(
    p: &Painter,
    buf: &mut [u32],
    wz: usize,
    hz: usize,
    rect: PaneRect,
    title: &str,
    detail: &str,
) {
    const MARGIN: i32 = 8;
    let lh = p.line_height() as i32;
    let cy = rect.y + rect.h / 2;
    let centered = |buf: &mut [u32], y: i32, text: &str, color: draw::Rgb| {
        let tw = p.measure(text) as i32;
        let x = (rect.x + (rect.w - tw) / 2).max(rect.x + MARGIN);
        p.text_rect(
            buf,
            wz,
            hz,
            x,
            y as usize,
            text,
            color,
            rect.x,
            rect.x + rect.w,
            rect.y,
            rect.y + rect.h,
        );
    };
    centered(buf, cy - lh, title, draw::AI);
    centered(buf, cy + lh, detail, draw::DIM);
}

#[cfg(test)]
mod pane_paint_tests {
    use super::*;
    use crate::ai::AiState;
    use crate::find::NativeMatch;
    use crate::markdown::{LineStyle, Run};
    use crate::tabs::TabContent;
    use crate::vim::TextBuffer;

    const W: usize = 400;
    const H: usize = 120;
    const PX: f32 = 15.0;

    fn packed(color: draw::Rgb) -> u32 {
        let mut px = [0u32];
        draw::fill_rect(&mut px, 1, 1, 0, 0, 1, 1, color);
        px[0]
    }

    /// Paint `tab` alone in a W×H pane over the page background.
    fn paint(tab: &Tab, find: &FindState, mode: ModeKind, focused: bool) -> Vec<u32> {
        let p = Painter::new(PX).unwrap();
        let mut buf = vec![packed(draw::BG); W * H];
        let rect = PaneRect {
            x: 0,
            y: 0,
            w: W as i32,
            h: H as i32,
        };
        paint_pane(
            tab,
            &p,
            &p,
            &pty_term::TermStyle::default(),
            pty_term::RenderOpts::default(),
            find,
            mode,
            &[],
            "",
            HintAct::Follow,
            focused,
            true,
            rect,
            &mut buf,
            W,
            H,
        );
        buf
    }

    /// A page whose engine is still starting, until its picture is there.
    struct Starting(browser_engine::ViewIdentity, bool);

    impl browser_engine::EngineView for Starting {
        fn identity(&self) -> &browser_engine::ViewIdentity {
            &self.0
        }
        fn has_picture(&self) -> bool {
            self.1
        }
        fn load_url(&self, _: &str) -> browser_engine::EngineResult {
            Ok(())
        }
        fn reload(&self) -> browser_engine::EngineResult {
            Ok(())
        }
        fn url(&self) -> browser_engine::EngineResult<String> {
            Ok(String::new())
        }
        fn set_bounds(&self, _: browser_engine::RectPx) -> browser_engine::EngineResult {
            Ok(())
        }
        fn set_visible(&self, _: bool) -> browser_engine::EngineResult {
            Ok(())
        }
        fn zoom(&self, _: f64) -> browser_engine::EngineResult {
            Ok(())
        }
        fn focus(&self) -> browser_engine::EngineResult {
            Ok(())
        }
        fn focus_parent(&self) -> browser_engine::EngineResult {
            Ok(())
        }
        fn evaluate_script(&self, _: &str) -> browser_engine::EngineResult {
            Ok(())
        }
    }

    #[test]
    fn the_shell_draws_in_a_web_pane_until_the_page_has_a_picture() {
        let tab = |picture| {
            let identity = browser_engine::ViewIdentity {
                id: browser_engine::ViewId::allocate(),
                provider: "gecko".into(),
                storage: browser_engine::StorageMode::Persistent,
            };
            let mut tab = Tab::blank();
            let page = Box::new(Starting(identity, picture));
            tab.content = TabContent::Web(page, Default::default());
            tab
        };
        let starting = tab(false);
        assert!(!covers_pane(&starting));
        assert_eq!(starting_engine(&starting), Some("Gecko (Firefox)"));
        let shown = tab(true);
        assert!(covers_pane(&shown) && starting_engine(&shown).is_none());
        assert!(!covers_pane(&Tab::blank()));
    }

    /// The pixels of text row `row`.
    fn row(buf: &[u32], row: usize) -> &[u32] {
        let lh = Painter::new(PX).unwrap().line_height();
        &buf[row * lh * W..(row + 1) * lh * W]
    }

    fn has(pixels: &[u32], color: draw::Rgb) -> bool {
        pixels.contains(&packed(color))
    }

    fn pager(buffer: TextBuffer) -> Tab {
        let mut tab = Tab::blank();
        tab.url = "browser://test".into();
        tab.content = TabContent::Pager(buffer);
        tab
    }

    fn ai(buf: TextBuffer, styles: Vec<LineStyle>) -> Tab {
        let mut tab = Tab::blank();
        tab.content = TabContent::Ai(AiState {
            id: 1,
            messages: Vec::new(),
            input: String::new(),
            pending: false,
            turn: 0,
            waiting: None,
            pending_prompt: None,
            buf,
            styles,
            rendered: None,
            follow: true,
            chat_idx: None,
        });
        tab
    }

    fn three_lines() -> TextBuffer {
        TextBuffer::new(vec!["alpha one".into(), "beta two".into(), "gamma".into()])
    }

    #[test]
    fn a_pager_shows_its_selection_find_matches_and_cursor() {
        let mut buffer = three_lines();
        // Rows 0 and 1 selected, the cursor on row 1; a find match on row 2.
        (buffer.cy, buffer.cx, buffer.anchor) = (1, 2, Some((0, 1)));
        let tab = pager(buffer);
        let find = FindState {
            active: true,
            matches: vec![NativeMatch {
                line: 2,
                start: 0,
                end: 3,
            }],
            ..Default::default()
        };
        let focused = paint(&tab, &find, ModeKind::Normal, true);
        assert!(has(row(&focused, 0), draw::SEL));
        assert!(has(row(&focused, 1), draw::SEL));
        assert!(!has(row(&focused, 2), draw::SEL));
        assert!(has(row(&focused, 2), draw::FIND_CUR));
        // Without focus the find highlight and the block cursor go; the selection stays.
        let unfocused = paint(&tab, &find, ModeKind::Normal, false);
        assert!(has(row(&unfocused, 0), draw::SEL));
        assert!(!has(row(&unfocused, 2), draw::FIND_CUR));
        assert_eq!(row(&focused, 0), row(&unfocused, 0));
        assert_ne!(row(&focused, 1), row(&unfocused, 1), "the cursor row");
    }

    #[test]
    fn a_pager_line_takes_its_tint() {
        const TINT: draw::Rgb = (0x12, 0xf0, 0x34);
        let mut buffer = three_lines();
        buffer.tints = vec![Vec::new(), vec![(0, TINT)]];
        let buf = paint(
            &pager(buffer),
            &FindState::default(),
            ModeKind::Normal,
            false,
        );
        assert!(!has(row(&buf, 0), TINT));
        assert!(has(row(&buf, 1), TINT));
    }

    #[test]
    fn the_ai_pane_draws_its_styles_and_the_typing_caret() {
        const BAND: draw::Rgb = (0x01, 0x40, 0x02);
        const RUN: draw::Rgb = (0xf0, 0x12, 0x34);
        let styles = vec![
            LineStyle {
                runs: vec![Run {
                    start: 0,
                    end: 5,
                    color: RUN,
                }],
                bg: Some(BAND),
            },
            LineStyle {
                runs: Vec::new(),
                bg: None,
            },
        ];
        let tab = ai(
            TextBuffer::new(vec!["hello there".into(), "> ask".into()]),
            styles,
        );
        let find = FindState::default();
        // Typing: an accent caret closes the input (last) line.
        let typing = paint(&tab, &find, ModeKind::Passthrough, true);
        assert!(has(row(&typing, 0), BAND));
        assert!(has(row(&typing, 0), RUN));
        assert!(has(row(&typing, 0), draw::FG), "text past the run");
        assert!(!has(row(&typing, 1), BAND));
        assert!(has(row(&typing, 1), draw::ACCENT));
        // Normal: the block cursor instead, on the cursor row (row 0 here).
        let normal = paint(&tab, &find, ModeKind::Normal, true);
        assert!(!has(row(&normal, 1), draw::ACCENT));
        assert_ne!(row(&normal, 0), row(&typing, 0));
        // Unfocused: neither.
        let idle = paint(&tab, &find, ModeKind::Passthrough, false);
        assert!(!has(row(&idle, 1), draw::ACCENT));
        assert_eq!(row(&idle, 0), row(&typing, 0));
    }
}

/// Draw a 2px accent outline around the focused pane (only shown while split, as
/// the cue for which pane the keyboard acts on).
pub(crate) fn draw_pane_border(
    r: PaneRect,
    buf: &mut [u32],
    wz: usize,
    hz: usize,
    accent: draw::Rgb,
) {
    let (x0, y0, x1, y1) = (r.x.max(0), r.y.max(0), r.x + r.w, r.y + r.h);
    let t = FOCUS_BORDER;
    draw::fill_rect(
        buf,
        wz,
        hz,
        x0 as usize,
        y0 as usize,
        x1 as usize,
        (y0 + t) as usize,
        accent,
    );
    draw::fill_rect(
        buf,
        wz,
        hz,
        x0 as usize,
        (y1 - t).max(y0) as usize,
        x1 as usize,
        y1 as usize,
        accent,
    );
    draw::fill_rect(
        buf,
        wz,
        hz,
        x0 as usize,
        y0 as usize,
        (x0 + t) as usize,
        y1 as usize,
        accent,
    );
    draw::fill_rect(
        buf,
        wz,
        hz,
        (x1 - t).max(x0) as usize,
        y0 as usize,
        x1 as usize,
        y1 as usize,
        accent,
    );
}

impl App {
    pub(crate) fn draw(&mut self) -> Result<()> {
        self.last_draw = std::time::Instant::now();
        self.term_redraw_at = None;
        // Keep the engine-free read layout current (cheap no-op unless something
        // that affects layout changed) before we read it for painting.
        self.refresh_read_layout();
        // Cache each AI pane's content height for scroll clamping (and bottom-stick).
        self.refresh_ai_layout();
        // Keep the active terminal's grid matched to the window/zoom.
        self.sync_active_term_size();
        let (w, h) = self.inner();
        // Gather all dynamic text + zoom-scaled metrics up front, while we can
        // still borrow &self.
        let tab_labels = self.tab_labels();
        // Copy the (Copy) chrome theme up front so the paint closures can read it
        // without holding a borrow of `self`.
        let theme = self.theme;
        let welcome = self.active.is_none();
        // The pane tiling: each (tab, rect) to paint + the divider rects. With no
        // split this is just the active tab filling the whole content band.
        let (panes, dividers) = self.pane_layout();
        // Hoisted before the `buf` borrow below (which holds `self.frames[self.focused].surface`): a method
        // call would borrow all of `self` and clash with that.
        let is_split = self.is_split();
        // We must repaint native content (and any divider/border) ourselves; only the
        // pure single-web-tab case can take the cheap bars-only damage present.
        let any_native = panes
            .iter()
            .any(|(t, _)| self.tabs.get(*t).is_some_and(|t| !covers_pane(t)));
        let bar_h = self.bar_h() as usize;
        let tab_h = self.tab_bar_h() as usize;
        let side_w = self.sidebar_w() as usize;
        // The clickable buttons, and what's left of the strip / sidebar for the tabs.
        let buttons = self.button_cells();
        let button_labels: Vec<String> = self.buttons().into_iter().map(|b| b.label).collect();
        let button_hover = self.button_at(
            self.frames[self.focused].cursor_pos.0,
            self.frames[self.focused].cursor_pos.1,
        );
        let hot_tab_button = self
            .tab_button_at(
                self.frames[self.focused].cursor_pos.0,
                self.frames[self.focused].cursor_pos.1,
            )
            .map(|(_, b)| b);
        let strip_w = self.tab_strip_w() as usize;
        let rows_top = self.sidebar_rows_top();
        // Minimized / degenerate size: skip the frame. The tab + command bars are a
        // FIXED height; in a window shorter than they are (e.g. during Show Desktop /
        // minimize, where the client area collapses) drawing them writes past the
        // bottom of the pixel buffer (buf.len() == w*h) and panics. Nothing is
        // visible when minimized anyway, so there's nothing to paint.
        if (h as usize) < tab_h + bar_h + 4 || (w as usize) < side_w + 8 {
            return Ok(());
        }
        // Command bar: draw the `:`-line with horizontal scroll-to-caret so editing
        // a long URL (e.g. after `:edit`, caret parked at the end) keeps the caret —
        // and the tail of the URL — visible. `cmd` is Some((line, scroll_px)) in
        // Command mode and replaces the normal segment list; `caret` is the lit
        // block cursor (x, width) already shifted by the same scroll.
        const MARGIN: i32 = 8;
        let cw = ((self.zoom * 2.0).round() as i32).max(2);
        let (segments, cmd, caret, sel) = if matches!(self.mode, ModeKind::Command | ModeKind::Find)
        {
            // `:` for a command, `/` for a find-in-page search.
            let pre = if self.mode == ModeKind::Find {
                '/'
            } else {
                ':'
            };
            let text = self.cmdline.text();
            let line = format!("{pre}{text}");
            let prefix = format!("{pre}{}", &text[..self.cmdline.cursor()]);
            let caret_un = MARGIN + self.painter.measure(&prefix) as i32;
            // Keep the caret a hair inside the right edge; scroll only when it would
            // otherwise fall off the end of the bar.
            let right_bound = (w as i32 - cw - 2).max(MARGIN);
            let scroll = (caret_un - right_bound).max(0);
            let caret = if self.cursor_on {
                Some(((caret_un - scroll) as usize, cw as usize))
            } else {
                None
            };
            // Selection highlight rect (x range), in the same scrolled coordinates,
            // clipped to the left margin.
            let sel = self.cmdline.selection().map(|(a, b)| {
                let x_of = |k: usize| {
                    MARGIN - scroll + self.painter.measure(&format!("{pre}{}", &text[..k])) as i32
                };
                (x_of(a).max(MARGIN).max(0) as usize, x_of(b).max(0) as usize)
            });
            // Remember the scroll so a mouse click in the bar maps to a caret offset.
            self.bar_cmd_scroll = scroll;
            (Vec::new(), Some((line, scroll)), caret, sel)
        } else {
            (self.bar_segments(), None, None, None)
        };
        // Quick-maths live result, shown right-aligned in the command bar while the
        // typed line is an arithmetic expression (`:20*8` → `= 160`).
        let math = (self.mode == ModeKind::Command)
            .then(|| self.math_preview())
            .flatten()
            .map(|r| format!("= {r}"));
        // Autocomplete ghost: the un-typed tail of the suggestion, drawn dim after
        // the command text (Tab, Right at the end of the line, or Ctrl+Right accepts it).
        let cmd_suffix = self
            .command_suggestion()
            .and_then(|s| s.strip_prefix(self.cmdline.text()).map(str::to_string))
            .filter(|t| !t.is_empty());
        // Hovered-link target, shown right-aligned in the Normal-mode bar (like a
        // browser status bar). Only for a live web page; mutually exclusive with the
        // command-mode math readout above.
        let hover = (self.mode == ModeKind::Normal && self.active_webview().is_some())
            .then(|| self.hover_link.clone())
            .flatten();

        // The IME's composition window follows the terminal cursor.
        self.place_ime();
        // Terminal style/cursor settings and focus, read before the buffer borrows,
        // and live `/` searches re-run over output that arrived since the last frame.
        let term_opts = self.term_render_opts();
        self.refresh_term_searches();

        self.frames[self.focused]
            .surface
            .resize(NonZeroU32::new(w).unwrap(), NonZeroU32::new(h).unwrap())
            .map_err(|e| anyhow::anyhow!("resize: {e}"))?;
        let mut buf = self.frames[self.focused]
            .surface
            .buffer_mut()
            .map_err(|e| anyhow::anyhow!("buffer: {e}"))?;

        // `p` is a disjoint field borrow from `self.frames[self.focused].surface`, so it coexists with `buf`.
        let p = &self.painter;
        // Terminal panes render with their own painter/style when customized.
        let term_p = self.term_painter.as_ref().unwrap_or(&self.painter);
        let term_style = &self.term_style;
        let (wz, hz) = (w as usize, h as usize);
        let bar_top = hz.saturating_sub(bar_h);

        let baseline = bar_top + (bar_h * 2 / 3);
        // Draw the opaque command bar; called LAST so nothing bleeds through it.
        let draw_bar = |buf: &mut [u32]| {
            // Chrome hidden (`;`, or a page fullscreen) → bar height is 0. Drawing anyway
            // would paint the command line at `baseline == hz`, i.e. a sliver clipped at
            // the very bottom edge of the screen — the "command bar cut off in
            // fullscreen" bug. Skip it entirely; `:` un-hides the bar by switching mode.
            if bar_h == 0 {
                return;
            }
            draw::fill_band(buf, wz, hz, bar_top, hz, theme.bar_bg);
            if let Some((text, scroll)) = &cmd {
                // Selection highlight first, so the text paints on top of it.
                if let Some((sx0, sx1)) = sel {
                    let lh = p.line_height();
                    let y0 = baseline.saturating_sub(lh * 3 / 4);
                    let y1 = (baseline + lh / 6).min(hz);
                    draw::fill_rect(buf, wz, hz, sx0, y0, sx1, y1, draw::SEL);
                }
                // Command line, scrolled left by `scroll` px; clip at the left
                // margin so scrolled-off text doesn't bleed into the edge.
                let endx = p.text_clipped(
                    buf,
                    wz,
                    hz,
                    MARGIN - *scroll,
                    baseline,
                    text,
                    theme.bar_fg,
                    MARGIN,
                );
                // Autocomplete ghost text (dim) continuing from the caret.
                if let Some(sfx) = &cmd_suffix {
                    p.text_clipped(buf, wz, hz, endx, baseline, sfx, draw::DIM, MARGIN);
                }
            } else {
                let mut x = 8;
                for (text, color) in &segments {
                    x = p.text(buf, wz, hz, x, baseline, text, *color) + 6;
                }
            }
            if let Some((cx, cw)) = caret {
                let lh = p.line_height();
                let y0 = baseline.saturating_sub(lh * 3 / 4);
                let y1 = (baseline + lh / 6).min(hz);
                draw::fill_rect(buf, wz, hz, cx, y0, cx + cw, y1, theme.bar_fg);
            }
            // Right-aligned quick-maths result, painted last so it sits on top.
            if let Some(text) = &math {
                let tw = p.measure(text) as i32;
                let x = (wz as i32 - MARGIN - tw).max(0) as usize;
                p.text(buf, wz, hz, x, baseline, text, theme.accent);
            }
            // Right-aligned hovered-link URL, dimmed. Truncated to the right ~70% of
            // the bar so it doesn't swamp the page URL; a bg patch behind it keeps any
            // overlapping left text from bleeding through.
            if let Some(url) = &hover {
                let shown = elide_to_width(p, url, (wz as i32 * 7 / 10).max(40));
                let tw = p.measure(&shown) as i32;
                let x = (wz as i32 - MARGIN - tw).max(MARGIN);
                let lh = p.line_height();
                let y0 = baseline.saturating_sub(lh * 3 / 4);
                let y1 = (baseline + lh / 6).min(hz);
                draw::fill_rect(
                    buf,
                    wz,
                    hz,
                    (x - 6).max(0) as usize,
                    y0,
                    wz,
                    y1,
                    theme.bar_bg,
                );
                p.text(buf, wz, hz, x as usize, baseline, &shown, draw::DIM);
            }
        };
        // Draw the chrome above and beside the pages: the tab strip (or sidebar) and
        // the buttons on it.
        let draw_top = |buf: &mut [u32]| {
            draw::fill_band(buf, wz, hz, 0, tab_h, theme.bar_bg);
            draw_tab_bar(
                p,
                buf,
                wz,
                tab_h,
                strip_w,
                &tab_labels,
                theme.accent,
                hot_tab_button,
            );
            draw_sidebar(
                p,
                buf,
                wz,
                side_w,
                rows_top,
                bar_top,
                &tab_labels,
                theme.bar_bg,
                theme.accent,
                hot_tab_button,
            );
            draw_buttons(
                p,
                buf,
                wz,
                hz,
                &buttons,
                &button_labels,
                button_hover,
                theme.bar_fg,
            );
        };

        if welcome {
            // No engine running: paint the welcome screen, THEN the bar on top so a
            // long welcome list can't bleed into the command bar.
            draw::fill_band(&mut buf, wz, hz, 0, bar_top, theme.bg);
            draw_welcome(p, &mut buf, wz, hz, self.zoom as f32, theme.accent);
            draw_bar(&mut buf);
            buf.present().map_err(|e| anyhow::anyhow!("present: {e}"))?;
        } else if any_native || is_split || self.frozen {
            // At least one pane is native, we're split, or we're frozen: repaint the
            // content band ourselves. Native panes are drawn into their rects; LIVE web
            // panes are left to their webview HWNDs (which sit on top of our surface);
            // a FROZEN web pane is hidden, so paint a placeholder over its (now empty)
            // rect. Then the dividers, the focused-pane border (only while split), the
            // bars, and a full present.
            draw::fill_band(&mut buf, wz, hz, 0, bar_top, theme.bg);
            for (t, r) in &panes {
                let is_web = self.tabs.get(*t).is_some_and(|tb| tb.webview().is_some());
                if !is_web {
                    paint_pane(
                        &self.tabs[*t],
                        p,
                        term_p,
                        term_style,
                        term_opts,
                        &self.find,
                        self.mode,
                        &self.native_hints,
                        &self.hint_input,
                        self.hint_act,
                        Some(*t) == self.active,
                        self.cursor_on,
                        *r,
                        &mut buf,
                        wz,
                        hz,
                    );
                } else if self.frozen {
                    paint_note(p, &mut buf, wz, hz, *r, "frozen", FROZEN);
                } else if let Some(engine) = starting_engine(&self.tabs[*t]) {
                    paint_note(p, &mut buf, wz, hz, *r, "starting", engine);
                }
            }
            for d in &dividers {
                draw::fill_rect(
                    &mut buf,
                    wz,
                    hz,
                    d.x.max(0) as usize,
                    d.y.max(0) as usize,
                    (d.x + d.w) as usize,
                    (d.y + d.h) as usize,
                    draw::DIM,
                );
            }
            if is_split || self.mode == ModeKind::PaneMove {
                if let Some((_, r)) = panes.iter().find(|(t, _)| Some(*t) == self.active) {
                    // The pane being moved is highlighted yellow; the ordinary focused
                    // pane keeps the theme accent.
                    let col = if self.mode == ModeKind::PaneMove {
                        draw::GRAB
                    } else {
                        theme.accent
                    };
                    draw_pane_border(*r, &mut buf, wz, hz, col);
                }
            }
            draw_top(&mut buf);
            draw_bar(&mut buf);
            // GDI's full-window copy can overwrite an OpenGL child surface until
            // its next frame. Present only chrome/native areas, preserving live
            // web pixels during typing, cursor blinks and loading-bar updates.
            let web_rects = panes.iter().filter_map(|(t, r)| {
                if self.frozen || !self.tabs.get(*t).is_some_and(covers_pane) {
                    return None;
                }
                let inset = if is_split { FOCUS_BORDER } else { 0 };
                Some(PaneRect {
                    x: r.x + inset,
                    y: r.y + inset,
                    w: (r.w - 2 * inset).max(1),
                    h: (r.h - 2 * inset).max(1),
                })
            });
            let damage = native_damage(w, h, web_rects);
            buf.present_with_damage(&damage)
                .map_err(|e| anyhow::anyhow!("present: {e}"))?;
        } else {
            // Single web tab: a webview covers the whole content band, so we only
            // repaint the bars and present just those rects — never over the page.
            draw_bar(&mut buf);
            draw_top(&mut buf);
            let mut damage = Vec::new();
            if side_w > 0 && bar_top > 0 {
                damage.push(softbuffer::Rect {
                    x: 0,
                    y: 0,
                    width: NonZeroU32::new(side_w as u32).unwrap(),
                    height: NonZeroU32::new(bar_top as u32).unwrap(),
                });
            }
            if tab_h > 0 {
                damage.push(softbuffer::Rect {
                    x: 0,
                    y: 0,
                    width: NonZeroU32::new(w).unwrap(),
                    height: NonZeroU32::new(tab_h as u32).unwrap(),
                });
            }
            if bar_h > 0 {
                damage.push(softbuffer::Rect {
                    x: 0,
                    y: bar_top as u32,
                    width: NonZeroU32::new(w).unwrap(),
                    height: NonZeroU32::new(bar_h as u32).unwrap(),
                });
            }
            buf.present_with_damage(&damage)
                .map_err(|e| anyhow::anyhow!("present: {e}"))?;
        }
        Ok(())
    }

    /// One [`TabEntry`] per tab-strip entry (one per tmux-style window), in order. A
    /// split window is labelled by its focused pane with a ` ⁝N` pane-count suffix so it
    /// reads as one entry containing N panes. The `:ai` singleton has no window, so it's
    /// omitted — see [`entry_strip`](App::entry_strip).
    pub(crate) fn tab_labels(&self) -> Vec<TabEntry> {
        let aw = self.active_entry();
        let tints = self.config.setting("tabs.type_tints");
        let favicons = self.config.setting("tabs.favicons");
        let sweep = self.config.setting("tabs.load_animation");
        self.entry_strip()
            .into_iter()
            .enumerate()
            .filter_map(|(wi, (rep, panes))| {
                let t = self.tabs.get(rep)?;
                let active = Some(wi) == aw;
                // Private tabs keep their colour even with `tabs.type_tints` off: it's
                // how you tell at a glance that a tab isn't being remembered.
                let color = if tints && t.term().is_some() {
                    draw::TERM
                } else if tints && t.vim().is_some() {
                    draw::ERR
                } else if t.private {
                    draw::PRIVATE
                } else if tints && t.read {
                    draw::READ
                } else if tints && t.research {
                    draw::RESEARCH
                } else if active {
                    self.theme.accent
                } else {
                    draw::DIM
                };
                // Terminals label themselves by the running program's OSC title
                // (vim → the open file, Claude Code → "Claude Code"); fall back to
                // the shell name until something sets a title. A blank split pane
                // reads as "new".
                let mut label = if t.is_blank() {
                    "new".to_string()
                } else {
                    t.term()
                        .and_then(|s| s.pty.title())
                        .map(|title| term_label(&title))
                        .unwrap_or_else(|| short_label(&t.url))
                };
                // Private tabs are marked in the strip (colour alone is easy to miss).
                if t.private {
                    label.insert_str(0, "[p] ");
                }
                // So are Trident (IE11) tabs: old security, testing only.
                if t.provider() == Some("trident") {
                    label.insert_str(0, "[ie] ");
                }
                // A terminal with news for you (a long command finished, the bell)
                // while off screen: ✓ / ✗ / • before its label until you look.
                if self.config.setting("term.notify_done") {
                    let mut leaves = Vec::new();
                    if let Some(tree) = self.entries.get(wi) {
                        tree.leaves(&mut leaves);
                    }
                    let news = leaves
                        .iter()
                        .find_map(|&i| self.tabs.get(i)?.term()?.activity);
                    if let Some(news) = news {
                        label.insert_str(0, &format!("{} ", news.marker()));
                    }
                }
                // A split window shows how many panes it holds, tmux-style.
                if panes > 1 {
                    label.push_str(&format!(" ¦{panes}"));
                }
                let page = t.page_state();
                let web =
                    page.is_some() || matches!(t.content, crate::tabs::TabContent::Unloaded { .. });
                Some(TabEntry {
                    label,
                    active,
                    color,
                    loading: page.and_then(|p| p.loading_for()).filter(|_| sweep),
                    icon: page
                        .and_then(|p| p.icon.lock().ok().and_then(|g| g.clone()))
                        .filter(|_| favicons),
                    // An unloaded restored tab is a web tab too: reserving its icon
                    // slot now keeps the label still when the page loads.
                    web,
                    // With `tabs.favicons` off no slot is reserved at all.
                    icon_slot: web && favicons,
                    sound: self.strip_sound(wi),
                    show_speaker: self.config.setting("tabs.speaker"),
                    hovered: self.frames[self.focused].tab_hover == Some(wi),
                })
            })
            .collect()
    }

    /// Whether any tab is mid-load — the shell keeps waking to animate the strip's
    /// progress sweep while this holds, and goes back to idle when it doesn't.
    pub(crate) fn any_tab_loading(&self) -> bool {
        self.config.setting("tabs.load_animation")
            && self
                .tabs
                .iter()
                .any(|t| t.page_state().is_some_and(|p| p.loading_for().is_some()))
    }

    /// Whether the active tab is a read-mode tab.
    pub(crate) fn active_is_read(&self) -> bool {
        self.active
            .and_then(|i| self.tabs.get(i))
            .map(|t| t.read)
            .unwrap_or(false)
    }

    /// Whether the active tab is a research-mode tab.
    pub(crate) fn active_is_research(&self) -> bool {
        self.active
            .and_then(|i| self.tabs.get(i))
            .map(|t| t.research)
            .unwrap_or(false)
    }

    /// The command verb that re-opens the active tab in its own mode, for `:edit`.
    pub(crate) fn active_reopen_verb(&self) -> &'static str {
        match self.active.and_then(|i| self.tabs.get(i)) {
            Some(t) if t.research && t.private => "research -n",
            Some(t) if t.research => "research",
            Some(t) if t.read => "read",
            Some(t) if t.nojs && t.private => "nojs -n",
            Some(t) if t.nojs => "nojs",
            Some(t) if t.private => "open -n",
            _ => "open",
        }
    }

    /// Build the bar as a sequence of (text, color) segments drawn left to right.
    pub(crate) fn bar_segments(&self) -> Vec<(String, draw::Rgb)> {
        // Themed chrome colours (the mode tags use the accent; typed text uses bar_fg).
        let accent = self.theme.accent;
        let fg = self.theme.bar_fg;
        match self.mode {
            // The blinking caret is drawn separately (at the byte cursor), so the
            // text segment is just the literal command line. (Command/Find are drawn
            // via the dedicated caret path in `draw`, so these arms are unreached.)
            ModeKind::Command => vec![(format!(":{}", self.cmdline.text()), fg)],
            ModeKind::Find => vec![(format!("/{}", self.cmdline.text()), fg)],
            ModeKind::Resize => vec![
                ("[RESIZE]".into(), accent),
                (
                    "  hjkl resize window (Shift: fine · Ctrl: big) · Esc done".into(),
                    draw::DIM,
                ),
            ],
            ModeKind::Move => vec![
                ("[MOVE]".into(), accent),
                (
                    "  hjkl move window (Shift: fine · Ctrl: big) · Esc done".into(),
                    draw::DIM,
                ),
            ],
            ModeKind::PaneResize => vec![
                ("[RESIZE PANE]".into(), accent),
                ("  hjkl resize · Esc done".into(), draw::DIM),
            ],
            ModeKind::PaneMove => vec![
                ("[MOVE PANE]".into(), draw::GRAB),
                ("  hjkl swap · Enter set · Esc cancel".into(), draw::DIM),
            ],
            ModeKind::Hint => vec![
                (
                    match self.hint_act {
                        HintAct::NewTab => "[HINT »]",
                        HintAct::Copy => "[HINT y]",
                        HintAct::Follow => "[HINT]",
                        HintAct::Scroll => "[SCROLL HINT]",
                        HintAct::Glance => "[HINT glance]",
                        HintAct::Zap => "[ZAP]",
                    }
                    .into(),
                    accent,
                ),
                (format!(" {}", self.hint_input), fg),
                (
                    match self.hint_act {
                        HintAct::NewTab => "   label opens a new tab · Esc cancel".into(),
                        HintAct::Copy => "   label copies the link address · Esc cancel".into(),
                        HintAct::Scroll => "   label selects a scrollable box · Esc cancel".into(),
                        HintAct::Glance => {
                            "   label opens the link in a glance · Esc cancel".into()
                        }
                        HintAct::Follow => {
                            "   type a label (UPPERCASE = new tab) · Esc cancel".into()
                        }
                        HintAct::Zap => {
                            "   label hides that part · u brings the last back · Esc done".into()
                        }
                    },
                    draw::DIM,
                ),
            ],
            ModeKind::Scroll => vec![
                ("[SCROLL]".into(), accent),
                (
                    "  hjkl · gg/G · Ctrl+D/U · PgUp/PgDn · v select · Esc exit".into(),
                    draw::DIM,
                ),
            ],
            ModeKind::ScrollCaret => vec![
                ("[SCROLL SELECTION]".into(), accent),
                (
                    "  hjkl/w/b/gg/G move · v/V select · y yank · Esc back".into(),
                    draw::DIM,
                ),
            ],
            ModeKind::Ask => self.ask_segments(),
            ModeKind::Caret => vec![
                ("[SELECTION]".into(), accent),
                (
                    "  hjkl/w/b/0/$/gg/G move · v/V select · y yank · Esc exit".into(),
                    draw::DIM,
                ),
            ],
            // Light field-typing mode (web only): reads as [INSERT], with the field's
            // page URL and the leave/promote hint.
            ModeKind::Insert => vec![
                ("[INSERT]".into(), accent),
                (self.active_url().unwrap_or("").to_string(), fg),
                (
                    "   type into the field · Esc or click away to leave".into(),
                    draw::DIM,
                ),
            ],
            // Sticky typing mode — always reads as [PASS], whatever the content; only the
            // trailing hint differs (how to leave / use this content).
            ModeKind::Passthrough => {
                if self.active_is_ai() {
                    let hint = if self.groq_key.is_none() {
                        "   paste your Groq key · Enter saves · Esc to leave"
                    } else {
                        "   ask anything · Enter sends · Ctrl+U clear · Esc to leave"
                    };
                    return vec![("[PASS]".into(), accent), (hint.into(), draw::DIM)];
                }
                if self.active_is_term() {
                    return vec![
                        ("[PASS]".into(), accent),
                        (
                            "   typing to the shell · Ctrl+V paste · Ctrl+S to leave".into(),
                            draw::DIM,
                        ),
                    ];
                }
                let url = self.active_url().unwrap_or("").to_string();
                vec![
                    ("[PASS]".into(), accent),
                    (url, fg),
                    (
                        "   every key to the page · Ctrl+S or Shift+Esc to leave".into(),
                        draw::DIM,
                    ),
                ]
            }
            ModeKind::Normal => {
                let label = match self.active_url() {
                    Some(url) => {
                        let n = self.tabs.len();
                        let i = self.active.map(|i| i + 1).unwrap_or(0);
                        // Idle: show the host only. Hovering reveals the full LIVE url
                        // — SPA navigations (e.g. a YouTube watch page) aren't reflected
                        // in the stored tab url, so read it from the webview.
                        let shown = if self.frames[self.focused].bar_hover {
                            self.current_url().unwrap_or_else(|| url.to_string())
                        } else {
                            bar_short_url(url)
                        };
                        // With detached windows, which one this is.
                        let window = if self.frames.len() > 1 {
                            format!("win {}  ", self.focused + 1)
                        } else {
                            String::new()
                        };
                        format!("{window}{i}/{n}  {shown}")
                    }
                    None => ":open <url>  (or press o)".to_string(),
                };
                let mut segs = vec![("[N]".into(), accent), (label, fg)];
                // Which profile these tabs belong to — nothing on the plain default
                // session, so the bar only speaks up when you're somewhere else.
                match self.profile_label() {
                    Some("scratch") => segs.push(("   [scratch]".into(), accent)),
                    Some(name) => segs.push((format!("   [{name}]"), draw::DIM)),
                    None => {}
                }
                if self.frozen {
                    segs.push(("   [FROZEN]  :unfreeze".into(), draw::AI));
                }
                if let Some(note) = self.downloads.status() {
                    segs.push((format!("   {note}"), accent));
                }
                for (note, state) in self.transfers.status() {
                    let colour = match state {
                        crate::progress::State::Running => accent,
                        crate::progress::State::Done => draw::OK,
                        crate::progress::State::Failed => draw::ERR,
                    };
                    segs.push((format!("   {note}"), colour));
                }
                if let Some(note) = self.update_note() {
                    segs.push((format!("   {note}"), draw::READ));
                }
                if self.active_is_read() {
                    segs.push(("   [read]".into(), draw::READ));
                    // Read-mode caret: show [VISUAL]/[VISUAL LINE] (or [SELECTION]) + hint.
                    if let Some(caret) = self
                        .active
                        .and_then(|i| self.tabs.get(i))
                        .and_then(|t| t.native())
                        .and_then(|n| n.caret.as_ref())
                    {
                        let m = caret.mode_label().unwrap_or("SELECTION");
                        segs.push((format!("   [{m}]"), accent));
                        segs.push(("  motions select · y yank · Esc exit".into(), draw::DIM));
                    }
                }
                if self.active_is_research() {
                    segs.push(("   [research]".into(), draw::RESEARCH));
                }
                if self.active_is_ai() {
                    let label = self
                        .active
                        .and_then(|i| self.tabs.get(i))
                        .and_then(|t| t.ai())
                        .and_then(|a| a.buf.mode_label());
                    match label {
                        Some(m) => {
                            segs.push((format!("   [{m}]"), draw::AI));
                            segs.push(("  motions select · y yank · Esc".into(), draw::DIM));
                        }
                        None => segs
                            .push(("   [ai]  i: ask · H/L: chats · v/y select".into(), draw::AI)),
                    }
                }
                // Terminal: a hint only when it isn't in copy mode. Normal mode on a
                // terminal IS copy mode, and its key list was just noise in the bar.
                if self.active_is_glance() {
                    segs.push((
                        "   [glance]  t: keep as a tab · x / Esc: close".into(),
                        draw::AI,
                    ));
                }
                if self.active_is_term() && !self.active_term_vi() {
                    segs.push(("   [term]  i: type · Ctrl+S: copy-mode".into(), draw::TERM));
                }
                // Vim pager tabs (`:error`/`:errors`, `:res`): show [VISUAL]/[VISUAL
                // LINE] while selecting, else a hint keyed to the tab — the red [error]
                // hint must NOT bleed onto the `:res` monitor.
                if let Some(t) = self.active.and_then(|i| self.tabs.get(i)) {
                    if let Some(vb) = t.vim() {
                        match vb.mode_label() {
                            Some(m) => segs.push((format!("   [{m}]"), accent)),
                            None if t.url == "browser://error" => segs.push((
                                "   [error]  v select · y yank · yi( inner ()".into(),
                                draw::ERR,
                            )),
                            None if t.url == "browser://warn" => {
                                segs.push(("   [warning]  v select · y yank".into(), draw::WARN))
                            }
                            None => segs.push(("   v select · y yank".into(), draw::DIM)),
                        }
                    }
                }
                if self.nojs {
                    segs.push(("   [no-js]".into(), accent));
                }
                // Active find-in-page: show the query and (for native tabs) the
                // current/total match counter; `n`/`N` step, Esc clears.
                if self.find.active {
                    let label = if self.active_webview().is_some() {
                        format!("   /{}  · n/N · Esc", self.find.query)
                    } else {
                        format!("   {}  · n/N · Esc", self.find_count_label())
                    };
                    segs.push((label, draw::FIND_CUR));
                }
                if !self.status.text().is_empty() {
                    segs.push(("   ".into(), draw::DIM));
                    segs.extend(self.status.segments());
                }
                segs
            }
        }
    }
}

/// Pixel x of character column `col` within a read-view line, computed by
/// replicating exactly how the line is painted: the pen runs in f32 within a run
/// but is floored to an `i32` at every run boundary (because `text_clipped` takes
/// and returns an `i32` x). Using `measure()` of the flattened prefix instead drifts
/// to the right as the column and zoom grow (TODO #8) — the per-run floors add up.
pub(crate) fn line_col_x(runs: &[read_view::Run], col: usize, base: i32, p: &Painter) -> i32 {
    let mut x = base as f32;
    let mut c = 0usize;
    for run in runs {
        for ch in run.text.chars() {
            if c == col {
                return x as i32;
            }
            x += p.advance(ch);
            c += 1;
        }
        x = x.floor(); // text_clipped returns `pen as i32` between runs
    }
    x as i32
}

/// Compact display form of a URL for autocomplete: scheme + `www.` + trailing
/// slash stripped (e.g. `https://www.youtube.com/` → `youtube.com`). The result is
/// still openable (`resolve_target` re-adds the scheme).
pub(crate) fn history_display(url: &str) -> String {
    let s = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let s = s.strip_prefix("www.").unwrap_or(s);
    s.trim_end_matches('/').to_string()
}

/// Compact the URL for the idle Normal-mode command bar: just the host (scheme and
/// `www.` stripped), with a trailing `/…` when a path or query was dropped — a cue
/// that there's more. The full URL shows again on hover or once the command bar is
/// open. Non-web URLs (`browser://…`, native tabs) are left untouched.
pub(crate) fn bar_short_url(url: &str) -> String {
    let Some(s) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return url.to_string();
    };
    let s = s.strip_prefix("www.").unwrap_or(s);
    match s.split_once('/') {
        Some((host, rest)) if !rest.trim_end_matches('/').is_empty() => format!("{host}/…"),
        Some((host, _)) => host.to_string(),
        None => s.to_string(),
    }
}

/// Truncate `s` to fit within `max_px` at the painter's current size, appending an
/// ellipsis if it was cut. Keeps the START of the string (host/path of a link — the
/// useful part), unlike a plain right-clip.
fn elide_to_width(p: &Painter, s: &str, max_px: i32) -> String {
    if p.measure(s) as i32 <= max_px {
        return s.to_string();
    }
    let ell_w = p.measure("…") as i32;
    let mut out = String::new();
    let mut w = 0i32;
    for ch in s.chars() {
        let cw = p.advance(ch) as i32;
        if w + cw + ell_w > max_px {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

/// A short tab label: the host without scheme/`www.`, truncated.
pub(crate) fn short_label(url: &str) -> String {
    // The browser's own pages read as their name (`res`, `commands`), not "browser:".
    if let Some(page) = url.strip_prefix("browser://") {
        return truncate_label(page);
    }
    let s = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let host = s.split('/').next().unwrap_or(s);
    let host = host.strip_prefix("www.").unwrap_or(host);
    truncate_label(host)
}

/// Turn a terminal's raw OSC title into a tidy tab label. Strips the editor suffix
/// vim/nvim append (`<file> (<dir>) - VIM`) and reduces a bare path to its final
/// component, so a shell sitting in `C:\projects\browser` reads as `browser` and an
/// open file reads as just its name; anything else (e.g. `Claude Code`) is kept.
pub(crate) fn term_label(title: &str) -> String {
    let t = title.trim();
    // vim/nvim: "<file> (<dir>) - VIM"/"- NVIM" → keep the part before " - ".
    let t = t.split(" - ").next().unwrap_or(t).trim();
    // Drop the trailing "(<dir>)" annotation vim appends after the filename.
    let t = t.split(" (").next().unwrap_or(t).trim();
    // A bare path → its last segment; otherwise leave the text alone.
    let last = t
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(t);
    truncate_label(if last.is_empty() { t } else { last })
}

/// Cap a tab label at 22 characters, appending an ellipsis when it overflows.
pub(crate) fn truncate_label(s: &str) -> String {
    let mut label = s.to_string();
    if label.chars().count() > 22 {
        label = label.chars().take(21).collect::<String>();
        label.push('…');
    }
    label
}

/// Draw the top tab bar: `[1:host]` for the active tab, ` 2:host ` for others.
/// Read-mode tabs are tinted green.
/// Truncate `s` with a trailing `…` so it renders within `max_px` (unchanged when
/// it already fits; empty when not even the ellipsis fits).
fn fit_px(p: &Painter, s: &str, max_px: usize) -> String {
    if p.measure(s) <= max_px {
        return s.to_string();
    }
    let mut out = s.to_string();
    while !out.is_empty() {
        out.pop();
        let cand = format!("{out}…");
        if p.measure(&cand) <= max_px {
            return cand;
        }
    }
    String::new()
}

/// One tab-strip entry, as [`App::tab_labels`] hands it to the layout/painter.
pub(crate) struct TabEntry {
    pub(crate) label: String,
    pub(crate) active: bool,
    pub(crate) color: draw::Rgb,
    /// How long this tab's page has been loading, or `None` once it's settled — the
    /// phase of its progress sweep (see [`draw_tab_bar`]).
    pub(crate) loading: Option<std::time::Duration>,
    /// The page's favicon, once WebView2 has decoded one for it.
    pub(crate) icon: Option<std::sync::Arc<crate::favicon::Icon>>,
    /// Whether this is a web tab. Web cells RESERVE the favicon slot even before the
    /// icon arrives, so the label doesn't jump sideways when it lands; native tabs
    /// (terminals, read, `:ai`) never get one and start their label at the cell edge.
    /// Web tabs also get the hover mute button.
    pub(crate) web: bool,
    /// Whether the cell reserves the favicon slot: a web tab, with `tabs.favicons` on.
    pub(crate) icon_slot: bool,
    /// The speaker at the end of the entry: playing, muted or none.
    pub(crate) sound: crate::audio::Sound,
    /// Whether to paint that speaker (`tabs.speaker`). The hover mute button shows
    /// either way.
    pub(crate) show_speaker: bool,
    /// The pointer is over this entry: it widens to show its whole label and gets its
    /// close (and, for web tabs, mute) buttons.
    pub(crate) hovered: bool,
}

/// A button on a hovered tab-strip entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabButton {
    /// Mute or unmute the tab's pages.
    Mute,
    /// Close the tab, every pane in it.
    Close,
}

/// One laid-out tab cell. The label is painted as two runs so the favicon can sit
/// between the `N:` prefix and the label text.
pub(crate) struct TabCell {
    /// The `[1:` / ` 1:` frame prefix, painted at `x`.
    pub(crate) prefix: String,
    /// The truncated label plus its closing `]`/space, painted at `label_x`.
    pub(crate) label: String,
    pub(crate) x: usize,
    pub(crate) w: usize,
    pub(crate) label_x: usize,
    /// Top-left x of the reserved favicon square, for entries that have one.
    pub(crate) icon_x: Option<usize>,
    /// Top-left x of the speaker square, for entries playing sound or muted.
    pub(crate) sound_x: Option<usize>,
    /// Top-left x of the hovered entry's mute button (web tabs only).
    pub(crate) mute_x: Option<usize>,
    /// Top-left x of the hovered entry's close button.
    pub(crate) close_x: Option<usize>,
}

/// Side of the favicon square. Sized off the font (which scales with zoom exactly as
/// the bar does) at about half a line, so it sits inside the strip at roughly the
/// height of the label's capitals rather than towering over them.
pub(crate) fn icon_px(p: &Painter) -> usize {
    (p.line_height() / 2).max(6)
}

/// Lay out the tab strip as FIXED-width cells that shrink as tabs are added
/// (browser-style): every entry gets the same slot — `bar width / n`, clamped so a
/// lone tab doesn't stretch across the window and a crowd can't shrink to nothing —
/// and its label is truncated with `…` to fit. Predictable slots keep every tab's
/// number visible instead of one long URL crowding the rest off the bar. Entries past
/// the right edge are dropped (the bar shows a trailing `…`). Shared by
/// [`draw_tab_bar`] and [`App::tab_at_pixel`] so clicks always agree with what's
/// painted.
pub(crate) fn tab_cells(p: &Painter, w: usize, entries: &[TabEntry]) -> Vec<TabCell> {
    if entries.is_empty() {
        return Vec::new();
    }
    let em = p.measure("m").max(1);
    let ic = icon_px(p);
    let avail = w.saturating_sub(16); // 8px margin each side
    let base = (avail / entries.len()).clamp(em * 5, em * 14);
    let mut out = Vec::new();
    let mut x = 8usize;
    for (i, e) in entries.iter().enumerate() {
        // The hovered entry's buttons, at its right end: close, and mute before it on
        // a tab that's playing sound (or muted, so it can be unmuted). The mute button
        // replaces the speaker, since it shows the same state. (4px of air before
        // them, so the label's `]` doesn't touch the first.)
        let mutable = e.web && e.sound != crate::audio::Sound::Silent;
        let buttons = if !e.hovered {
            0
        } else if mutable {
            2 * (ic + 4) + 4
        } else {
            ic + 4 + 4
        };
        let (open, close) = if e.active { ("[", "]") } else { (" ", " ") };
        let prefix = format!("{open}{}:", i + 1);
        let slot = if e.icon_slot { ic + 3 } else { 0 };
        let speaker = e.show_speaker && e.sound != crate::audio::Sound::Silent && !e.hovered;
        let sound_slot = if speaker { ic + 4 } else { 0 };
        let frame = format!("{prefix}{close}");
        // Hovering widens the entry to fit its whole label (already capped at 22
        // characters) and buttons, within what's left of the strip; the entries after
        // it shift right. Its left edge stays put, so the pointer stays over it.
        let cell = if e.hovered {
            let whole = p.measure(&frame) + slot + p.measure(&e.label) + buttons + 6;
            let room = w.saturating_sub(8).saturating_sub(x);
            whole.min(room).max(base)
        } else {
            base
        };
        if x + cell > w.saturating_sub(8) && !out.is_empty() {
            break; // no room for this cell — the strip overflows with `…`
        }
        // The `N:` prefix (and the active brackets) always stay visible; only the
        // label part is truncated to what's left of the cell (6px inter-cell gap),
        // minus the favicon slot on web tabs and the speaker or buttons at the end.
        let label_px = cell
            .saturating_sub(6)
            .saturating_sub(slot)
            .saturating_sub(sound_slot)
            .saturating_sub(buttons)
            .saturating_sub(p.measure(&frame));
        let close_x = e.hovered.then(|| (x + cell).saturating_sub(6 + ic));
        let prefix_w = p.measure(&prefix);
        out.push(TabCell {
            label: format!("{}{close}", fit_px(p, &e.label, label_px)),
            label_x: x + prefix_w + slot,
            icon_x: e.icon_slot.then_some(x + prefix_w),
            sound_x: speaker.then(|| (x + cell).saturating_sub(6 + ic)),
            mute_x: close_x
                .filter(|_| mutable)
                .map(|cx| cx.saturating_sub(ic + 4)),
            close_x,
            prefix,
            x,
            w: cell,
        });
        x += cell;
    }
    out
}

#[cfg(test)]
mod tab_cell_tests {
    use super::*;

    fn entries(n: usize) -> Vec<TabEntry> {
        (0..n)
            .map(|i| TabEntry {
                label: format!("really-long-label-{i}.example.com/path"),
                active: i == 0,
                color: draw::DIM,
                loading: None,
                icon: None,
                web: true,
                icon_slot: true,
                sound: crate::audio::Sound::Silent,
                show_speaker: true,
                hovered: false,
            })
            .collect()
    }

    /// Total painted width of a cell: prefix + favicon slot + label.
    fn used(p: &Painter, c: &TabCell) -> usize {
        (c.label_x - c.x) + p.measure(&c.label)
    }

    #[test]
    fn internal_pages_are_labelled_by_name() {
        assert_eq!(short_label("browser://res"), "res");
        assert_eq!(short_label("browser://commands"), "commands");
        assert_eq!(short_label("https://www.github.com/kayfgit"), "github.com");
    }

    #[test]
    fn cells_are_uniform_and_shrink_with_count() {
        let p = Painter::new(15.0).unwrap();
        let few = tab_cells(&p, 1200, &entries(3));
        let many = tab_cells(&p, 1200, &entries(12));
        // Every cell in a strip has the same width; more tabs → narrower cells.
        assert!(few.iter().all(|c| c.w == few[0].w));
        assert!(many.iter().all(|c| c.w == many[0].w));
        assert!(
            many[0].w < few[0].w,
            "12 tabs should get narrower cells than 3"
        );
        // Cells tile left-to-right with no gaps or overlaps.
        for c in few.windows(2) {
            assert_eq!(c[0].x + c[0].w, c[1].x);
        }
        // Each entry's contents actually fit its cell.
        for c in &many {
            assert!(used(&p, c) <= c.w, "{:?} wider than its cell", c.label);
        }
    }

    #[test]
    fn long_labels_truncate_with_ellipsis_and_keep_their_number() {
        let p = Painter::new(15.0).unwrap();
        let cells = tab_cells(&p, 900, &entries(10));
        // The 10th entry still shows its number prefix even at minimum width.
        assert!(
            cells.last().unwrap().prefix.contains("10:"),
            "number prefix lost"
        );
        assert!(
            cells.iter().any(|c| c.label.contains('…')),
            "nothing truncated"
        );
    }

    #[test]
    fn overflow_drops_trailing_entries_but_never_the_first() {
        let p = Painter::new(15.0).unwrap();
        // A tiny window can't fit 30 minimum-width cells: the layout keeps as many
        // as fit (at least the first) and reports fewer cells than labels.
        let cells = tab_cells(&p, 300, &entries(30));
        assert!(!cells.is_empty());
        assert!(cells.len() < 30);
    }

    #[test]
    fn a_tab_playing_sound_gets_a_speaker_inside_its_cell() {
        let p = Painter::new(15.0).unwrap();
        let mut es = entries(3);
        es[1].sound = crate::audio::Sound::Playing;
        es[2].sound = crate::audio::Sound::Muted;
        let cells = tab_cells(&p, 1200, &es);
        assert!(cells[0].sound_x.is_none(), "a silent tab shows no speaker");
        let ic = icon_px(&p);
        for c in &cells[1..] {
            let sx = c.sound_x.expect("speaker slot");
            // Inside the cell, clear of the label.
            assert!(sx + ic <= c.x + c.w);
            assert!(
                c.label_x + p.measure(&c.label) <= sx,
                "{:?} runs into the speaker",
                c.label
            );
        }
    }

    #[test]
    fn hovering_widens_the_entry_to_its_whole_label_and_adds_buttons() {
        let p = Painter::new(15.0).unwrap();
        let mut es = entries(8);
        // Real labels are capped at 22 characters (`truncate_label`).
        for e in &mut es {
            e.label = "a-22-character-label-x".into();
        }
        es[2].sound = crate::audio::Sound::Playing;
        let plain = tab_cells(&p, 1600, &es);
        es[2].hovered = true;
        let hovered = tab_cells(&p, 1600, &es);
        // Entries before it don't move, so the pointer stays over the hovered one.
        for i in 0..=2 {
            assert_eq!(plain[i].x, hovered[i].x);
        }
        assert!(hovered[2].w > plain[2].w, "the hovered entry should widen");
        assert!(
            !hovered[2].label.contains('…'),
            "its whole label should show"
        );
        // Close at the right end, mute just before it, both inside the cell.
        let ic = icon_px(&p);
        let (m, x) = (hovered[2].mute_x.unwrap(), hovered[2].close_x.unwrap());
        assert!(m + ic <= x && x + ic <= hovered[2].x + hovered[2].w);
        assert!(hovered[2].label_x + p.measure(&hovered[2].label) <= m);
        // The ones after it shift right by the same amount and keep their width.
        let shift = hovered[2].w - plain[2].w;
        assert_eq!(hovered[3].x, plain[3].x + shift);
        assert_eq!(hovered[3].w, plain[3].w);
        assert!(hovered[3].close_x.is_none() && plain[2].close_x.is_none());
    }

    #[test]
    fn turning_the_speaker_off_hides_it_but_keeps_the_mute_button() {
        let p = Painter::new(15.0).unwrap();
        let mut es = entries(2);
        es[1].sound = crate::audio::Sound::Playing;
        es[1].show_speaker = false;
        assert!(tab_cells(&p, 1200, &es)[1].sound_x.is_none());
        assert!(side_rows(&p, 300, 0, 600, &es)[1].sound_x.is_none());
        es[1].hovered = true;
        assert!(tab_cells(&p, 1200, &es)[1].mute_x.is_some());
    }

    #[test]
    fn the_mute_button_shows_only_on_a_tab_playing_sound_or_muted() {
        use crate::audio::Sound;
        let p = Painter::new(15.0).unwrap();
        for (sound, shown) in [
            (Sound::Silent, false),
            (Sound::Playing, true),
            (Sound::Muted, true),
        ] {
            let mut es = entries(2);
            es[1].sound = sound;
            es[1].hovered = true;
            let cell = &tab_cells(&p, 1200, &es)[1];
            assert!(cell.close_x.is_some(), "{sound:?}: close is always there");
            assert_eq!(cell.mute_x.is_some(), shown, "{sound:?}: mute button");
            let row = &side_rows(&p, 300, 0, 600, &es)[1];
            assert_eq!(
                row.mute_x.is_some(),
                shown,
                "{sound:?}: sidebar mute button"
            );
        }
    }

    #[test]
    fn a_hovered_native_tab_gets_only_a_close_button() {
        let p = Painter::new(15.0).unwrap();
        let mut es = entries(2);
        es[1].web = false;
        es[1].hovered = true;
        let cells = tab_cells(&p, 1200, &es);
        assert!(cells[1].close_x.is_some());
        assert!(cells[1].mute_x.is_none(), "a terminal has nothing to mute");
    }

    #[test]
    fn a_hovered_entry_never_grows_past_the_strip() {
        let p = Painter::new(15.0).unwrap();
        let mut es = entries(3);
        es[2].label = "an extremely long page title that would never fit ".repeat(4);
        es[2].hovered = true;
        let cells = tab_cells(&p, 700, &es);
        let last = cells.last().unwrap();
        assert!(last.x + last.w <= 700 - 8);
    }

    #[test]
    fn only_web_tabs_reserve_a_favicon_slot() {
        let p = Painter::new(15.0).unwrap();
        let mut mixed = entries(2);
        mixed[1].web = false; // a terminal / read tab
        mixed[1].icon_slot = false;
        let cells = tab_cells(&p, 1200, &mixed);
        assert!(cells[0].icon_x.is_some());
        assert!(cells[1].icon_x.is_none());
        // The native tab's label starts right after its prefix — no reserved gap.
        assert_eq!(cells[1].label_x, cells[1].x + p.measure(&cells[1].prefix));
        // The web tab's label is pushed right by the slot, and its icon sits in it.
        assert!(cells[0].label_x > cells[0].icon_x.unwrap());
    }

    #[test]
    fn favicons_off_frees_the_slot_but_keeps_the_mute_button() {
        let p = Painter::new(15.0).unwrap();
        let mut es = entries(1);
        es[0].icon_slot = false; // tabs.favicons off
        es[0].hovered = true;
        es[0].sound = crate::audio::Sound::Playing;
        let cells = tab_cells(&p, 1200, &es);
        assert!(cells[0].icon_x.is_none());
        assert_eq!(cells[0].label_x, cells[0].x + p.measure(&cells[0].prefix));
        assert!(cells[0].mute_x.is_some(), "a web tab can still be muted");
    }
}

/// `strip_w` is how much of the bar the tabs may use: the buttons take the rest.
/// `hot` is the hovered tab's button under the pointer, if any.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_tab_bar(
    p: &Painter,
    buf: &mut [u32],
    w: usize,
    h: usize,
    strip_w: usize,
    entries: &[TabEntry],
    accent: draw::Rgb,
    hot: Option<TabButton>,
) {
    // Hidden (fullscreen) or no visible tabs → zero height; drawing would paint the
    // labels as a clipped sliver at the very top edge, so skip it.
    if h == 0 {
        return;
    }
    let baseline = h * 2 / 3;
    let ic = icon_px(p);
    let cells = tab_cells(p, strip_w, entries);
    for (c, e) in cells.iter().zip(entries.iter()) {
        p.text(buf, w, h, c.x, baseline, &c.prefix, e.color);
        p.text(buf, w, h, c.label_x, baseline, &c.label, e.color);
        if let (Some(ix), Some(icon)) = (c.icon_x, &e.icon) {
            // Centre the square on the text's x-height so it reads as part of the row.
            let iy = baseline.saturating_sub(ic * 5 / 6);
            crate::favicon::blit(icon, buf, w, h, ix as i32, iy as i32, ic);
        }
        let iy = baseline.saturating_sub(ic * 5 / 6);
        if let Some(sx) = c.sound_x {
            crate::audio::draw_speaker(buf, w, h, sx, iy, ic, e.color, e.sound);
        }
        draw_tab_buttons(buf, w, h, (c.mute_x, c.close_x), iy, ic, e, hot);
        if let Some(age) = e.loading {
            draw_load_sweep(buf, w, h, c, age, accent);
        }
    }
    // More entries than fit even at minimum cell width → mark the overflow.
    if cells.len() < entries.len() {
        let x = cells.last().map(|c| c.x + c.w).unwrap_or(8);
        p.text(buf, w, h, x, baseline, "…", draw::DIM);
    }
}

/// Paint a hovered entry's buttons, whose squares start at `mute_x` / `close_x`
/// (top edge `y`, side `ic`): the mute button as the tab's speaker (crossed out while
/// muted), the close button as an ×. The one under the pointer (`hot`) sits on a
/// highlighted square.
#[allow(clippy::too_many_arguments)]
fn draw_tab_buttons(
    buf: &mut [u32],
    w: usize,
    h: usize,
    (mute_x, close_x): (Option<usize>, Option<usize>),
    y: usize,
    ic: usize,
    e: &TabEntry,
    hot: Option<TabButton>,
) {
    let pad = 2;
    let highlight = |buf: &mut [u32], x: usize| {
        draw::fill_rect(
            buf,
            w,
            h,
            x.saturating_sub(pad),
            y.saturating_sub(pad),
            x + ic + pad,
            y + ic + pad,
            draw::SEL,
        );
    };
    if let Some(mx) = mute_x {
        if hot == Some(TabButton::Mute) {
            highlight(buf, mx);
        }
        let shown = if e.sound == crate::audio::Sound::Muted {
            crate::audio::Sound::Muted
        } else {
            crate::audio::Sound::Playing
        };
        crate::audio::draw_speaker(buf, w, h, mx, y, ic, e.color, shown);
    }
    if let Some(cx) = close_x {
        if hot == Some(TabButton::Close) {
            highlight(buf, cx);
        }
        // An × inset a little from its square, two pixels thick from 12px up.
        let t = if ic >= 12 { 2 } else { 1 };
        let inset = ic / 5;
        let n = ic.saturating_sub(2 * inset + t);
        for k in 0..=n {
            let (x0, y0, y1) = (cx + inset + k, y + inset + k, y + inset + n - k);
            draw::fill_rect(buf, w, h, x0, y0, x0 + t, y0 + t, e.color);
            draw::fill_rect(buf, w, h, x0, y1, x0 + t, y1 + t, e.color);
        }
    }
}

/// One cycle of the loading sweep, in ms. Slow enough to read as deliberate motion,
/// fast enough that a quick page shows at least one pass.
const SWEEP_MS: u128 = 900;

/// Paint the indeterminate load bar for one cell: a short segment sliding left → right
/// along the bottom edge of the tab, restarting until the page settles. Indeterminate
/// because WebView2 reports no completion fraction — only "started" and "finished".
fn draw_load_sweep(
    buf: &mut [u32],
    w: usize,
    h: usize,
    c: &TabCell,
    age: std::time::Duration,
    accent: draw::Rgb,
) {
    let thickness = (h / 12).clamp(2, 4);
    if h <= thickness {
        return;
    }
    let (x0, x1) = sweep_span(c.x, c.w, age);
    draw::fill_rect(buf, w, h, x0, h - thickness, x1, h, accent);
}

/// The x range of the loading sweep's segment inside a cell `[x, x + w)` at `age`.
/// The segment enters from off the left edge and leaves past the right one, so the
/// sweep reads as continuous travel rather than a bar that pops in and out.
fn sweep_span(x: usize, w: usize, age: std::time::Duration) -> (usize, usize) {
    let cell = w.saturating_sub(4);
    let seg = (cell / 3).max(4);
    let travel = (cell + seg) as u128;
    let phase = (age.as_millis() % SWEEP_MS) * travel / SWEEP_MS;
    let left = phase as i64 - seg as i64;
    let x0 = (x as i64 + 2 + left.max(0)) as usize;
    let x1 = (x as i64 + 2 + (left + seg as i64).min(cell as i64)).max(x0 as i64) as usize;
    (x0, x1)
}

/// One row of the vertical tab sidebar (`:sidebar`): the `N:` number, the favicon
/// slot and the label, like a [`TabCell`] stood on its side.
pub(crate) struct SideRow {
    pub(crate) prefix: String,
    pub(crate) label: String,
    /// Top edge and height of the row.
    pub(crate) y: usize,
    pub(crate) h: usize,
    pub(crate) label_x: usize,
    pub(crate) icon_x: Option<usize>,
    /// Top-left x of the speaker square, for entries playing sound or muted.
    pub(crate) sound_x: Option<usize>,
    /// Top-left x of the hovered row's mute button (web tabs only).
    pub(crate) mute_x: Option<usize>,
    /// Top-left x of the hovered row's close button.
    pub(crate) close_x: Option<usize>,
}

/// Lay out the sidebar: one row per tab-strip entry, top to bottom, inside a column
/// `sw` px wide that ends at `bottom` (the command bar). The numbers share one width
/// so the labels line up; rows past the bottom are dropped (marked with `…`). Shared
/// by [`draw_sidebar`] and [`App::sidebar_tab_at`] so clicks match the pixels. The
/// first row starts at `top` (below the button row, when there is one).
pub(crate) fn side_rows(
    p: &Painter,
    sw: usize,
    top: usize,
    bottom: usize,
    entries: &[TabEntry],
) -> Vec<SideRow> {
    let row_h = side_row_h(p);
    let ic = icon_px(p);
    let num_w = p.measure(&format!("{}:", entries.len())) + p.measure(" ");
    let mut out = Vec::new();
    let mut y = top;
    for (i, e) in entries.iter().enumerate() {
        if y + row_h > bottom {
            break;
        }
        let slot = if e.icon_slot { ic + 4 } else { 0 };
        let label_x = 8 + num_w + slot;
        // A hovered row shows its buttons at the right end, in place of the speaker.
        let speaker = e.show_speaker && e.sound != crate::audio::Sound::Silent && !e.hovered;
        let mutable = e.web && e.sound != crate::audio::Sound::Silent;
        let end = if e.hovered {
            if mutable {
                2 * (ic + 4)
            } else {
                ic + 4
            }
        } else if speaker {
            ic + 4
        } else {
            0
        };
        let close_x = e.hovered.then(|| sw.saturating_sub(8 + ic));
        out.push(SideRow {
            prefix: format!("{}:", i + 1),
            label: fit_px(p, &e.label, sw.saturating_sub(label_x + 8 + end)),
            y,
            h: row_h,
            label_x,
            icon_x: e.icon_slot.then_some(8 + num_w),
            sound_x: speaker.then(|| sw.saturating_sub(8 + ic)),
            mute_x: close_x
                .filter(|_| mutable)
                .map(|cx| cx.saturating_sub(ic + 4)),
            close_x,
        });
        y += row_h;
    }
    out
}

/// Paint the vertical tab sidebar into the column `[0, sw)` above the command bar
/// (`bottom`): the active tab on a highlighted row, each with its number, favicon,
/// label and loading sweep, and a thin edge where the page begins.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_sidebar(
    p: &Painter,
    buf: &mut [u32],
    w: usize,
    sw: usize,
    top: usize,
    bottom: usize,
    entries: &[TabEntry],
    bar_bg: draw::Rgb,
    accent: draw::Rgb,
    hot: Option<TabButton>,
) {
    if sw == 0 || bottom == 0 {
        return;
    }
    draw::fill_rect(buf, w, bottom, 0, 0, sw, bottom, bar_bg);
    draw::fill_rect(buf, w, bottom, sw - 1, 0, sw, bottom, draw::SEL);
    let ic = icon_px(p);
    let rows = side_rows(p, sw, top, bottom, entries);
    for (r, e) in rows.iter().zip(entries.iter()) {
        if e.active {
            draw::fill_rect(buf, w, bottom, 3, r.y, sw - 4, r.y + r.h, draw::SEL);
        }
        let baseline = r.y + r.h * 2 / 3;
        p.text(buf, w, bottom, 8, baseline, &r.prefix, e.color);
        p.text(buf, w, bottom, r.label_x, baseline, &r.label, e.color);
        if let (Some(ix), Some(icon)) = (r.icon_x, &e.icon) {
            let iy = baseline.saturating_sub(ic * 5 / 6);
            crate::favicon::blit(icon, buf, w, bottom, ix as i32, iy as i32, ic);
        }
        let iy = baseline.saturating_sub(ic * 5 / 6);
        if let Some(sx) = r.sound_x {
            crate::audio::draw_speaker(buf, w, bottom, sx, iy, ic, e.color, e.sound);
        }
        draw_tab_buttons(buf, w, bottom, (r.mute_x, r.close_x), iy, ic, e, hot);
        if let Some(age) = e.loading {
            let (x0, x1) = sweep_span(3, sw - 7, age);
            let y1 = r.y + r.h;
            draw::fill_rect(buf, w, bottom, x0, y1 - 2, x1, y1, accent);
        }
    }
    if rows.len() < entries.len() {
        let y = rows.last().map(|r| r.y + r.h).unwrap_or(0);
        p.text(buf, w, bottom, 8, y + p.line_height(), "…", draw::DIM);
    }
}

/// Height of one sidebar row (a tab, or the button row above them).
pub(crate) fn side_row_h(p: &Painter) -> usize {
    let lh = p.line_height();
    lh + lh / 2
}

/// Where one clickable shell button (`:button`) sits, in window pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ButtonCell {
    pub(crate) x: usize,
    pub(crate) y: usize,
    pub(crate) w: usize,
    pub(crate) h: usize,
}

/// Lay `labels` out as a row of buttons from `x`, in a band `h` tall from `y`: each
/// as wide as its label plus a space either side, a small gap between them. Shared by
/// the painter and [`App::button_at`] so clicks match the pixels.
pub(crate) fn button_row(
    p: &Painter,
    labels: &[String],
    x: usize,
    y: usize,
    h: usize,
) -> Vec<ButtonCell> {
    let pad = p.measure(" ");
    let mut x = x;
    labels
        .iter()
        .map(|l| {
            let w = p.measure(l) + 2 * pad;
            let cell = ButtonCell { x, y, w, h };
            x += w + 2;
            cell
        })
        .collect()
}

/// The width [`button_row`] takes for `labels`.
pub(crate) fn button_row_w(p: &Painter, labels: &[String]) -> usize {
    button_row(p, labels, 0, 0, 0)
        .last()
        .map_or(0, |c| c.x + c.w)
}

/// Paint the buttons: their labels, and a highlight behind the one under the pointer.
#[allow(clippy::too_many_arguments)]
fn draw_buttons(
    p: &Painter,
    buf: &mut [u32],
    w: usize,
    h: usize,
    cells: &[ButtonCell],
    labels: &[String],
    hover: Option<usize>,
    color: draw::Rgb,
) {
    let pad = p.measure(" ");
    for (i, (c, label)) in cells.iter().zip(labels).enumerate() {
        if hover == Some(i) {
            draw::fill_rect(
                buf,
                w,
                h,
                c.x,
                c.y + 2,
                c.x + c.w,
                (c.y + c.h).saturating_sub(2),
                draw::SEL,
            );
        }
        p.text(buf, w, h, c.x + pad, c.y + c.h * 2 / 3, label, color);
    }
}

/// Paint the engine-free welcome screen: title + a key/command cheat-sheet.
/// `scale` is the global zoom factor so column offsets track the scaled font.
pub(crate) fn draw_welcome(
    p: &Painter,
    buf: &mut [u32],
    w: usize,
    h: usize,
    _scale: f32,
    accent: draw::Rgb,
) {
    let lh = p.line_height();
    // A clean splash: the name + tagline centered, with one quiet hint below.
    let name = "browser";
    let tag = "  — lightweight modal shell";
    let title_w = p.measure(name) + p.measure(tag);
    let tx = w.saturating_sub(title_w) / 2;
    let ty = h / 2 - lh;
    let after = p.text(buf, w, h, tx, ty, name, accent);
    p.text(buf, w, h, after, ty, tag, draw::DIM);
    let hint = ":open <url> to start   ·   :commands for all keybindings";
    let hint_w = p.measure(hint);
    p.text(
        buf,
        w,
        h,
        w.saturating_sub(hint_w) / 2,
        ty + lh * 2,
        hint,
        draw::DIM,
    );
}
