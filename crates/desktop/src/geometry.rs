//! `:resize` / `:move` with values: parsing what was typed, and working out the
//! window's new size or place on its screen. Pure, so it's tested here; the window
//! itself is changed by `App::resize_window_to` / `App::move_window_to`.
//!
//! A length is pixels (`1200`) or a share of the screen's work area (`50%`, the
//! screen minus the taskbar). `:resize 1200x800`, `:resize 1200 800`, `:resize 50%x80%`;
//! one length sets the width alone. `:move 100 50` puts the top-left corner there
//! (from the work area's corner); `:move center|left|right|top|bottom` snaps to it.

/// One length: physical pixels, or a percentage of the work area.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Len {
    Px(i32),
    Pct(f64),
}

impl Len {
    /// This length along an axis `span` pixels long.
    fn resolve(self, span: i32) -> i32 {
        match self {
            Len::Px(n) => n,
            Len::Pct(p) => (span as f64 * p / 100.0).round() as i32,
        }
    }
}

/// A rectangle in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rect {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: i32,
    pub(crate) h: i32,
}

/// Where `:move` puts the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum MoveTo {
    /// The top-left corner at this point, from the work area's top-left.
    At(Len, Len),
    Center,
    Left,
    Right,
    Top,
    Bottom,
}

/// The smallest window `:resize` makes, so it stays usable.
pub(crate) const MIN_W: i32 = 240;
pub(crate) const MIN_H: i32 = 160;

fn parse_len(s: &str) -> Result<Len, String> {
    let s = s.trim();
    let bad = || format!("{s:?} isn't a size: use pixels (1200) or a share of the screen (50%)");
    if let Some(p) = s.strip_suffix('%') {
        let p: f64 = p.trim().parse().map_err(|_| bad())?;
        if !(0.0..=100.0).contains(&p) {
            return Err(format!("{s} isn't between 0% and 100%"));
        }
        Ok(Len::Pct(p))
    } else {
        s.parse::<i32>().map(Len::Px).map_err(|_| bad())
    }
}

/// Split `a b`, `axb` or `a,b` into its one or two parts.
fn parts(arg: &str) -> Vec<&str> {
    arg.split(|c: char| c.is_whitespace() || c == 'x' || c == 'X' || c == ',')
        .filter(|p| !p.is_empty())
        .collect()
}

/// `:resize`'s arguments: a width and, optionally, a height (unset: unchanged).
pub(crate) fn parse_size(arg: &str) -> Result<(Len, Option<Len>), String> {
    let p = parts(arg);
    let len = |s: &str| {
        let l = parse_len(s)?;
        match l {
            Len::Px(n) if n <= 0 => Err(format!("{n} isn't a size")),
            Len::Pct(p) if p <= 0.0 => Err(format!("{s} isn't a size")),
            l => Ok(l),
        }
    };
    match p.as_slice() {
        [w] => Ok((len(w)?, None)),
        [w, h] => Ok((len(w)?, Some(len(h)?))),
        _ => Err(
            "usage: :resize 1200x800, :resize 1200 800, :resize 50%x80% (or no values for hjkl)"
                .into(),
        ),
    }
}

/// `:move`'s arguments.
pub(crate) fn parse_move(arg: &str) -> Result<MoveTo, String> {
    match arg.trim().to_ascii_lowercase().as_str() {
        "center" | "centre" | "c" => return Ok(MoveTo::Center),
        "left" => return Ok(MoveTo::Left),
        "right" => return Ok(MoveTo::Right),
        "top" | "up" => return Ok(MoveTo::Top),
        "bottom" | "down" => return Ok(MoveTo::Bottom),
        _ => {}
    }
    match parts(arg).as_slice() {
        [x, y] => Ok(MoveTo::At(parse_len(x)?, parse_len(y)?)),
        _ => Err("usage: :move 100 50, :move 10% 5%, :move center|left|right|top|bottom (or no values for hjkl)".into()),
    }
}

/// The window's size after `:resize w [h]` on a screen whose work area is `work`.
/// Never smaller than [`MIN_W`]×[`MIN_H`] nor larger than the work area.
pub(crate) fn resized(current: (i32, i32), w: Len, h: Option<Len>, work: Rect) -> (i32, i32) {
    let w = w.resolve(work.w).clamp(MIN_W, work.w.max(MIN_W));
    let h = h
        .map_or(current.1, |h| h.resolve(work.h))
        .clamp(MIN_H, work.h.max(MIN_H));
    (w, h)
}

/// The window's top-left corner after `:move`, for a window `size` big at `pos`.
pub(crate) fn moved(pos: (i32, i32), size: (i32, i32), to: MoveTo, work: Rect) -> (i32, i32) {
    let (w, h) = size;
    match to {
        MoveTo::At(x, y) => (work.x + x.resolve(work.w), work.y + y.resolve(work.h)),
        MoveTo::Center => (work.x + (work.w - w) / 2, work.y + (work.h - h) / 2),
        MoveTo::Left => (work.x, pos.1),
        MoveTo::Right => (work.x + work.w - w, pos.1),
        MoveTo::Top => (pos.0, work.y),
        MoveTo::Bottom => (pos.0, work.y + work.h - h),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Rect = Rect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1040,
    };

    #[test]
    fn sizes_are_pixels_or_a_share_of_the_screen() {
        assert_eq!(
            parse_size("1200x800").unwrap(),
            (Len::Px(1200), Some(Len::Px(800)))
        );
        assert_eq!(
            parse_size(" 1200 800 ").unwrap(),
            (Len::Px(1200), Some(Len::Px(800)))
        );
        assert_eq!(
            parse_size("50%x80%").unwrap(),
            (Len::Pct(50.0), Some(Len::Pct(80.0)))
        );
        assert_eq!(
            parse_size("50% 600").unwrap(),
            (Len::Pct(50.0), Some(Len::Px(600)))
        );
        assert_eq!(parse_size("900").unwrap(), (Len::Px(900), None));
        for bad in ["", "big", "0x10", "0%x50%", "-5", "120%", "1 2 3", "50%%"] {
            assert!(parse_size(bad).is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn resizing_resolves_against_the_work_area_and_stays_usable() {
        let now = (800, 600);
        assert_eq!(
            resized(now, Len::Px(1200), Some(Len::Px(700)), WORK),
            (1200, 700)
        );
        assert_eq!(
            resized(now, Len::Pct(50.0), Some(Len::Pct(50.0)), WORK),
            (960, 520)
        );
        // One length keeps the height.
        assert_eq!(resized(now, Len::Px(1000), None, WORK), (1000, 600));
        // Too small grows to the minimum, too big shrinks to the screen.
        assert_eq!(
            resized(now, Len::Px(10), Some(Len::Px(10)), WORK),
            (MIN_W, MIN_H)
        );
        assert_eq!(
            resized(now, Len::Px(5000), Some(Len::Px(5000)), WORK),
            (1920, 1040)
        );
    }

    #[test]
    fn moves_place_the_corner_or_snap_to_an_edge() {
        assert_eq!(
            parse_move("100 50").unwrap(),
            MoveTo::At(Len::Px(100), Len::Px(50))
        );
        assert_eq!(
            parse_move("10%,5%").unwrap(),
            MoveTo::At(Len::Pct(10.0), Len::Pct(5.0))
        );
        assert_eq!(parse_move("Center").unwrap(), MoveTo::Center);
        assert!(parse_move("100").is_err());
        assert!(parse_move("nowhere").is_err());

        // A second screen to the right, below a top taskbar.
        let work = Rect {
            x: 1920,
            y: 40,
            w: 1920,
            h: 1040,
        };
        let (pos, size) = ((2000, 300), (800, 600));
        let at = |to| moved(pos, size, to, work);
        assert_eq!(at(MoveTo::At(Len::Px(100), Len::Px(50))), (2020, 90));
        assert_eq!(at(MoveTo::At(Len::Pct(50.0), Len::Pct(0.0))), (2880, 40));
        assert_eq!(at(MoveTo::Center), (2480, 260));
        assert_eq!(at(MoveTo::Left), (1920, 300));
        assert_eq!(at(MoveTo::Right), (3040, 300));
        assert_eq!(at(MoveTo::Top), (2000, 40));
        assert_eq!(at(MoveTo::Bottom), (2000, 480));
    }
}
