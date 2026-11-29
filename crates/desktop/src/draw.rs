//! Minimal native text rendering for the shell chrome (welcome screen + command
//! bar). Uses `fontdue` to rasterize glyphs into a `softbuffer` pixel buffer.
//! This is what keeps the shell engine-free at idle: no WebView is involved in
//! drawing the UI.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{anyhow, Result};
use fontdue::{Font, FontSettings};

/// Pixel buffer format is 0x00RRGGBB (softbuffer ignores the top byte).
pub type Rgb = (u8, u8, u8);

pub const BG: Rgb = (0x1e, 0x1e, 0x1e);
pub const FG: Rgb = (0xd0, 0xd0, 0xd0);
pub const DIM: Rgb = (0x80, 0x80, 0x80);
pub const BAR_BG: Rgb = (0x2d, 0x2d, 0x2d);
pub const BAR_FG: Rgb = (0xf0, 0xf0, 0xf0);
pub const ACCENT: Rgb = (0x6c, 0xb6, 0xff);
pub const READ: Rgb = (0x7c, 0xd9, 0x92);
pub const TERM: Rgb = (0xe6, 0xa5, 0x5e);
pub const RESEARCH: Rgb = (0x5e, 0xc8, 0xd9);
/// The `:ai` tab accent (lilac).
pub const AI: Rgb = (0xc6, 0x9c, 0xf6);
/// Private (`:open -n`) tab-strip entries (muted violet, InPrivate-ish).
pub const PRIVATE: Rgb = (0x9d, 0x7c, 0xd8);
/// Error/failure messages in the status bar.
pub const ERR: Rgb = (0xe0, 0x6c, 0x6c);
/// Success (a finished download's `✓`): the same green as read mode.
pub const OK: Rgb = READ;
/// Warnings (`:warn`, a blocked pop-up on the bar): amber.
pub const WARN: Rgb = (0xe0, 0xb0, 0x5c);
/// Command-bar text-selection highlight.
pub const SEL: Rgb = (0x2d, 0x4f, 0x7a);
/// Read-mode caret: the row the cursor is on (vim's `cursorline` — a touch
/// lighter than [`BG`] so text stays readable through it).
pub const CURSORLINE: Rgb = (0x2c, 0x2c, 0x2c);
/// Find-in-page: all matches (dim) and the current match (bright).
pub const FIND: Rgb = (0x5a, 0x52, 0x14);
pub const FIND_CUR: Rgb = (0xc8, 0x64, 0x1e);
/// The yellow highlight around a pane being moved (`Ctrl+W` move-pane mode).
pub const GRAB: Rgb = (0xf2, 0xc6, 0x4f);

/// The live, resolved chrome theme used at paint time — the customizable subset of the
/// colours above plus a bar-height multiplier. Built from the persisted
/// [`ThemeConfig`](crate::config::ThemeConfig) by
/// [`rebuild_theme`](crate::App::rebuild_theme); any unset override keeps its default
/// (the constants above). Only chrome is themed — page/content text keeps [`FG`]/[`BG`].
#[derive(Clone, Copy)]
pub struct Theme {
    /// Multiplier on the command/status bar height (1.0 = default).
    pub bar_scale: f32,
    pub bar_bg: Rgb,
    pub bar_fg: Rgb,
    pub accent: Rgb,
    pub bg: Rgb,
    /// Tabs in a vertical sidebar on the left instead of the top strip.
    pub sidebar: bool,
}

impl Default for Theme {
    fn default() -> Self {
        Theme {
            bar_scale: 1.0,
            bar_bg: BAR_BG,
            bar_fg: BAR_FG,
            accent: ACCENT,
            bg: BG,
            sidebar: false,
        }
    }
}

/// Parse a colour written as a `#rrggbb` / `rrggbb` hex string or a common colour
/// name (case- and space-insensitive). Returns `None` for anything unrecognised, so a
/// caller can report a typo instead of silently choosing the wrong colour.
pub fn parse_color(s: &str) -> Option<Rgb> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        let n = u32::from_str_radix(hex, 16).ok()?;
        return Some((
            ((n >> 16) & 0xff) as u8,
            ((n >> 8) & 0xff) as u8,
            (n & 0xff) as u8,
        ));
    }
    let name: String = s
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    Some(match name.as_str() {
        "black" => (0x10, 0x10, 0x10),
        "white" => (0xf0, 0xf0, 0xf0),
        "gray" | "grey" => (0x80, 0x80, 0x80),
        "darkgray" | "darkgrey" => (0x3a, 0x3a, 0x3a),
        "red" => (0xe0, 0x6c, 0x6c),
        "green" => (0x3f, 0xb9, 0x50),
        "darkgreen" => (0x0a, 0x2a, 0x0a),
        "blue" => (0x6c, 0xb6, 0xff),
        "navy" | "darkblue" => (0x10, 0x1f, 0x40),
        "yellow" => (0xe6, 0xc5, 0x4e),
        "orange" => (0xe6, 0xa5, 0x5e),
        "purple" | "violet" => (0xc6, 0x9c, 0xf6),
        "pink" | "magenta" => (0xf6, 0x9c, 0xd0),
        "cyan" | "teal" => (0x5e, 0xc8, 0xd9),
        _ => return None,
    })
}

/// Fonts are shared by every [`Painter`]. fontdue parses every glyph outline when it
/// loads a face, so a face costs far more memory than its file: Segoe UI Symbol (2.4 MB
/// on disk) takes about 45 MB, Yu Gothic about 190 MB, and drawing a list with some CJK
/// in it pulled in over 600 MB that was never freed. So only the primary faces, drawn
/// all the time, go through fontdue; each fallback is a [`LazyFace`], mapped when a
/// glyph first reaches it and read one glyph at a time.
///
/// The system monospace face (Consolas → Segoe UI → Arial), which covers normal text.
/// Keep the shell's own UI text within it: one symbol it lacks loads a fallback face.
static SYSTEM_FONT: OnceLock<Font> = OnceLock::new();

/// A fallback face for glyphs the primary lacks, opened on first use (`None` when it
/// isn't installed or doesn't parse).
struct Fallback {
    path: &'static str,
    /// Only characters in CJK, kana and Hangul ranges try this face, so an icon no font
    /// has (a private-use prompt glyph, say) doesn't open every CJK face.
    cjk_only: bool,
    face: OnceLock<Option<LazyFace>>,
}

/// A font read straight from its memory-mapped file, one glyph at a time: it costs no
/// private memory (the OS pages the file in and out as needed), at the price of parsing
/// and rasterizing each glyph when it's drawn. Fine for fallbacks, which draw few.
struct LazyFace {
    data: memmap2::Mmap,
}

impl LazyFace {
    fn open(path: &str) -> Option<Self> {
        let file = std::fs::File::open(path).ok()?;
        // SAFETY: system font files aren't modified while they're in use.
        let data = unsafe { memmap2::Mmap::map(&file) }.ok()?;
        ttf_parser::Face::parse(&data, 0).ok()?;
        Some(LazyFace { data })
    }

    fn face(&self) -> ttf_parser::Face<'_> {
        ttf_parser::Face::parse(&self.data, 0).expect("parsed when opened")
    }

    fn has(&self, ch: char) -> bool {
        self.face().glyph_index(ch).is_some()
    }

    fn advance(&self, ch: char, px: f32) -> f32 {
        let face = self.face();
        let scale = px / face.units_per_em() as f32;
        face.glyph_index(ch)
            .and_then(|g| face.glyph_hor_advance(g))
            .map_or(0.0, |a| a as f32 * scale)
    }

    fn rasterize(&self, ch: char, px: f32) -> Glyph {
        let face = self.face();
        let scale = px / face.units_per_em() as f32;
        let Some(id) = face.glyph_index(ch) else {
            return Glyph::default();
        };
        let advance = face.glyph_hor_advance(id).map_or(0.0, |a| a as f32 * scale);
        let Some(bbox) = face.glyph_bounding_box(id) else {
            // Nothing to draw (a space): just the advance.
            return Glyph {
                advance,
                ..Glyph::default()
            };
        };
        let xmin = (bbox.x_min as f32 * scale).floor();
        let ymin = (bbox.y_min as f32 * scale).floor();
        let xmax = (bbox.x_max as f32 * scale).ceil();
        let ymax = (bbox.y_max as f32 * scale).ceil();
        let (width, height) = ((xmax - xmin) as usize, (ymax - ymin) as usize);
        if width == 0 || height == 0 {
            return Glyph {
                advance,
                ..Glyph::default()
            };
        }
        let mut outline = Outline {
            raster: ab_glyph_rasterizer::Rasterizer::new(width, height),
            scale,
            xmin,
            ymax,
            start: ab_glyph_rasterizer::point(0.0, 0.0),
            last: ab_glyph_rasterizer::point(0.0, 0.0),
        };
        face.outline_glyph(id, &mut outline);
        let mut coverage = vec![0u8; width * height];
        outline.raster.for_each_pixel(|i, alpha| {
            coverage[i] = (alpha.clamp(0.0, 1.0) * 255.0) as u8;
        });
        Glyph {
            xmin: xmin as i32,
            ymin: ymin as i32,
            width,
            height,
            advance,
            coverage,
        }
    }
}

/// Feeds a glyph outline (font units, y up) into a rasterizer (pixels, y down).
struct Outline {
    raster: ab_glyph_rasterizer::Rasterizer,
    scale: f32,
    xmin: f32,
    ymax: f32,
    start: ab_glyph_rasterizer::Point,
    last: ab_glyph_rasterizer::Point,
}

impl Outline {
    fn at(&self, x: f32, y: f32) -> ab_glyph_rasterizer::Point {
        ab_glyph_rasterizer::point(x * self.scale - self.xmin, self.ymax - y * self.scale)
    }
}

impl ttf_parser::OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.start = self.at(x, y);
        self.last = self.start;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.at(x, y);
        self.raster.draw_line(self.last, p);
        self.last = p;
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (c, p) = (self.at(x1, y1), self.at(x, y));
        self.raster.draw_quad(self.last, c, p);
        self.last = p;
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (c1, c2, p) = (self.at(x1, y1), self.at(x2, y2), self.at(x, y));
        self.raster.draw_cubic(self.last, c1, c2, p);
        self.last = p;
    }
    fn close(&mut self) {
        if self.last != self.start {
            self.raster.draw_line(self.last, self.start);
        }
        self.last = self.start;
    }
}

/// One rasterized glyph: its coverage bitmap (row-major, top row first), where it sits
/// relative to the pen and baseline (y up, like fontdue's metrics), and its advance.
#[derive(Default)]
struct Glyph {
    xmin: i32,
    ymin: i32,
    width: usize,
    height: usize,
    advance: f32,
    coverage: Vec<u8>,
}

/// What a [`Painter`] keeps about one character at its current size: the advance,
/// and the bitmap once something draws it (measuring text never rasterizes).
struct CachedGlyph {
    advance: f32,
    bitmap: Option<Glyph>,
}

/// The most bitmap bytes a painter keeps for characters outside ASCII before it starts
/// over. Several screenfuls of CJK fit at the largest zoom; past it the painter just
/// rasterizes again, as it did before it kept anything.
const GLYPH_CACHE_BYTES: usize = 2 << 20;

/// The most characters outside ASCII a painter remembers anything about. Advances are
/// kept for text that is measured but never drawn, so laying out a long document fills
/// this well before the byte budget.
const GLYPH_CACHE_CHARS: usize = 16_384;

/// A painter's glyphs at its current size, so a character is measured and rasterized
/// once instead of on every frame. ASCII has a slot per character (ordinary text never
/// hashes); everything else shares a map that is emptied when it outgrows its budget.
struct GlyphCache {
    ascii: Vec<Option<CachedGlyph>>,
    other: HashMap<char, CachedGlyph>,
    /// Bitmap bytes held in `other`.
    bytes: usize,
}

impl Default for GlyphCache {
    fn default() -> Self {
        GlyphCache {
            ascii: (0..128).map(|_| None).collect(),
            other: HashMap::new(),
            bytes: 0,
        }
    }
}

impl GlyphCache {
    /// Start over outside ASCII once the budget is spent.
    fn trim(&mut self) {
        if self.bytes > GLYPH_CACHE_BYTES || self.other.len() > GLYPH_CACHE_CHARS {
            self.other = HashMap::new();
            self.bytes = 0;
        }
    }
}

/// The face that draws a character: a fully parsed primary one, or a lazy fallback.
enum Face<'a> {
    Parsed(&'a Font),
    Lazy(&'a LazyFace),
}

impl Face<'_> {
    fn advance(&self, ch: char, px: f32) -> f32 {
        match self {
            Face::Parsed(font) => font.metrics(ch, px).advance_width,
            Face::Lazy(face) => face.advance(ch, px),
        }
    }

    fn rasterize(&self, ch: char, px: f32) -> Glyph {
        match self {
            Face::Parsed(font) => {
                let (m, coverage) = font.rasterize(ch, px);
                Glyph {
                    xmin: m.xmin,
                    ymin: m.ymin,
                    width: m.width,
                    height: m.height,
                    advance: m.advance_width,
                    coverage,
                }
            }
            Face::Lazy(face) => face.rasterize(ch, px),
        }
    }
}

const fn fallback(path: &'static str, cjk_only: bool) -> Fallback {
    Fallback {
        path,
        cjk_only,
        face: OnceLock::new(),
    }
}

/// Tried in order, so terminals and pages show real glyphs rather than `.notdef` tofu
/// boxes: symbols (Braille, dingbats) and other Latin first, then CJK — Japanese first
/// so the Han ideographs shared across CJK render in Japanese forms, then Korean, then
/// Chinese. `.ttc` collections load their first face (fontdue's default).
static FALLBACKS: [Fallback; 7] = [
    fallback(r"C:\Windows\Fonts\seguisym.ttf", false), // Segoe UI Symbol
    fallback(r"C:\Windows\Fonts\arial.ttf", false),
    fallback(r"C:\Windows\Fonts\YuGothR.ttc", true), // Yu Gothic — Japanese
    fallback(r"C:\Windows\Fonts\msgothic.ttc", true), // MS Gothic — Japanese
    fallback(r"C:\Windows\Fonts\malgun.ttf", true),  // Malgun Gothic — Korean
    fallback(r"C:\Windows\Fonts\msyh.ttc", true),    // Microsoft YaHei — Chinese
    fallback(r"C:\Windows\Fonts\simsun.ttc", true),  // SimSun — Chinese
];

/// Which face of the family a character is drawn in (terminal bold/italic text).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontStyle {
    Regular,
    Bold,
    Italic,
    BoldItalic,
}

/// How far synthesized italics lean: x shift per pixel above the baseline (about
/// 11°, what fonts' own obliques use).
const SLANT: f32 = 0.2;

pub struct Painter {
    /// A custom primary face (the terminal's configured font), tried before the
    /// system face.
    custom: Option<Font>,
    system: &'static Font,
    /// The primary face's file (the custom one, else the system one), whose family's
    /// bold and italic files [`FontStyle`] draws with.
    primary_path: Option<PathBuf>,
    px: f32,
    /// Glyphs at `px`. Behind a `RefCell` because drawing and measuring take `&self`;
    /// a painter belongs to the UI thread.
    cache: RefCell<GlyphCache>,
    /// The family's bold, italic and bold-italic faces, looked up the first time a
    /// styled character is drawn; `None` where the family has no such file, and the
    /// style is then synthesized from the regular face. Lazy (memory-mapped), so they
    /// cost no memory a terminal without styled text would pay.
    styled_faces: OnceCell<[Option<LazyFace>; 3]>,
    /// Glyphs at `px` for bold, italic and bold-italic.
    styled_cache: [RefCell<GlyphCache>; 3],
}

impl Painter {
    /// Load the monospace primary (Consolas → Segoe UI → Arial) plus best-effort
    /// symbol fallbacks for broad glyph coverage. CJK faces are deferred (see `cjk`).
    pub fn new(px: f32) -> Result<Self> {
        Self::with_primary(None, px)
    }

    /// Like [`new`](Self::new), but with an explicit primary font FILE in front (the
    /// terminal's custom font). The system monospace + symbol fallbacks still load
    /// behind it, so glyphs the custom face lacks don't render as tofu.
    pub fn with_primary(primary: Option<&std::path::Path>, px: f32) -> Result<Self> {
        let custom = match primary {
            Some(path) => {
                let bytes = std::fs::read(path)
                    .map_err(|e| anyhow!("reading font {}: {e}", path.display()))?;
                Some(
                    Font::from_bytes(bytes, FontSettings::default())
                        .map_err(|e| anyhow!("parsing font {}: {e}", path.display()))?,
                )
            }
            None => None,
        };
        Ok(Painter {
            custom,
            system: system_font()?,
            primary_path: primary
                .map(Path::to_path_buf)
                .or_else(|| system_font_path().map(PathBuf::from)),
            px,
            cache: RefCell::default(),
            styled_faces: OnceCell::new(),
            styled_cache: Default::default(),
        })
    }

    /// The family's bold, italic and bold-italic faces (see `styled_faces`).
    fn styled_faces(&self) -> &[Option<LazyFace>; 3] {
        self.styled_faces.get_or_init(|| {
            let siblings = self
                .primary_path
                .as_deref()
                .map(style_siblings)
                .unwrap_or_default();
            siblings.map(|p| p.and_then(|p| LazyFace::open(p.to_str()?)))
        })
    }

    /// Rasterize `ch` in `style`: from the family's own bold/italic face when it has
    /// one with the glyph, else synthesized from the regular glyph (emboldened by a
    /// pixel, slanted for italics), as terminals do for fonts without those files.
    fn rasterize_styled(&self, ch: char, style: FontStyle) -> Glyph {
        let faces = self.styled_faces();
        let px = self.px;
        let real = |i: usize| faces[i].as_ref().filter(|f| f.has(ch));
        let regular = || self.font_for(ch).rasterize(ch, px);
        match style {
            FontStyle::Regular => regular(),
            FontStyle::Bold => match real(0) {
                Some(f) => f.rasterize(ch, px),
                None => embolden(regular()),
            },
            FontStyle::Italic => match real(1) {
                Some(f) => f.rasterize(ch, px),
                None => slant(regular()),
            },
            FontStyle::BoldItalic => match (real(2), real(0), real(1)) {
                (Some(f), _, _) => f.rasterize(ch, px),
                (None, Some(bold), _) => slant(bold.rasterize(ch, px)),
                (None, None, Some(italic)) => embolden(italic.rasterize(ch, px)),
                (None, None, None) => slant(embolden(regular())),
            },
        }
    }

    /// The first font that has a glyph for `ch` (else the primary, which renders its
    /// `.notdef`): the custom and system faces first — the hot path for ordinary text
    /// — then the [`FALLBACKS`] in order, each loaded when a glyph first reaches it.
    fn font_for(&self, ch: char) -> Face<'_> {
        let has = |f: &&Font| f.lookup_glyph_index(ch) != 0;
        if let Some(f) = self.custom.iter().chain([self.system]).find(has) {
            return Face::Parsed(f);
        }
        let cjk = is_cjk(ch);
        FALLBACKS
            .iter()
            .filter(|fb| cjk || !fb.cjk_only)
            .find_map(|fb| {
                fb.face
                    .get_or_init(|| LazyFace::open(fb.path))
                    .as_ref()
                    .filter(|f| f.has(ch))
            })
            .map(Face::Lazy)
            .unwrap_or(Face::Parsed(self.custom.as_ref().unwrap_or(self.system)))
    }

    pub fn line_height(&self) -> usize {
        (self.px * 1.45).ceil() as usize
    }

    /// Current font size in px (used to key the read-mode layout cache to zoom).
    pub fn px(&self) -> f32 {
        self.px
    }

    /// Rescale the font (for global zoom). The glyphs kept for the old size are
    /// dropped, so the new size takes effect on the next paint.
    pub fn set_px(&mut self, px: f32) {
        if px != self.px {
            self.px = px;
            *self.cache.get_mut() = GlyphCache::default();
            self.styled_cache = Default::default();
        }
    }

    /// The cache's entry for `ch`, measuring the character if this is the first time
    /// it's seen at this size.
    fn cached<'a>(&self, cache: &'a mut GlyphCache, ch: char) -> &'a mut CachedGlyph {
        let measure = || CachedGlyph {
            advance: self.font_for(ch).advance(ch, self.px),
            bitmap: None,
        };
        if (ch as usize) < cache.ascii.len() {
            cache.ascii[ch as usize].get_or_insert_with(measure)
        } else {
            cache.other.entry(ch).or_insert_with(measure)
        }
    }

    /// The bitmap of `ch`, rasterized the first time it's drawn at this size.
    fn cached_glyph<'a>(&self, cache: &'a mut GlyphCache, ch: char) -> &'a Glyph {
        self.cached_styled_glyph(cache, ch, FontStyle::Regular)
    }

    /// [`cached_glyph`](Self::cached_glyph) in a style; `cache` is that style's.
    fn cached_styled_glyph<'a>(
        &self,
        cache: &'a mut GlyphCache,
        ch: char,
        style: FontStyle,
    ) -> &'a Glyph {
        cache.trim();
        if self.cached(cache, ch).bitmap.is_none() {
            let glyph = match style {
                FontStyle::Regular => self.font_for(ch).rasterize(ch, self.px),
                _ => self.rasterize_styled(ch, style),
            };
            if ch as usize >= cache.ascii.len() {
                cache.bytes += glyph.coverage.len();
            }
            self.cached(cache, ch).bitmap = Some(glyph);
        }
        self.cached(cache, ch)
            .bitmap
            .as_ref()
            .expect("rasterized above")
    }

    /// Pixel width of `s` at the current size — matches what [`Painter::text`]
    /// advances, so it can position a caret at a byte offset within a string.
    pub fn measure(&self, s: &str) -> usize {
        let mut cache = self.cache.borrow_mut();
        cache.trim();
        let mut pen = 0f32;
        for ch in s.chars() {
            pen += self.cached(&mut cache, ch).advance;
        }
        pen as usize
    }

    /// Horizontal advance of a single glyph (f32), so callers can accumulate caret
    /// positions exactly as [`Painter::text_clipped`] does (which keeps the pen in
    /// f32 within a run). Using `measure()` of a whole multi-run prefix instead
    /// drifts, because each run boundary floors the pen — the drift grows with the
    /// column and the font size.
    pub fn advance(&self, ch: char) -> f32 {
        let mut cache = self.cache.borrow_mut();
        cache.trim();
        self.cached(&mut cache, ch).advance
    }

    /// Draw one character in `style` with its baseline at `baseline` and its pen at
    /// `x`: [`text`](Self::text) without a string to build, for callers that place
    /// every cell themselves (the terminal grid).
    #[allow(clippy::too_many_arguments)]
    pub fn put_char_styled(
        &self,
        buf: &mut [u32],
        w: usize,
        h: usize,
        x: usize,
        baseline: usize,
        ch: char,
        color: Rgb,
        style: FontStyle,
    ) {
        let cell = match style {
            FontStyle::Regular => &self.cache,
            FontStyle::Bold => &self.styled_cache[0],
            FontStyle::Italic => &self.styled_cache[1],
            FontStyle::BoldItalic => &self.styled_cache[2],
        };
        let mut cache = cell.borrow_mut();
        let glyph = self.cached_styled_glyph(&mut cache, ch, style);
        let (x, baseline) = (x as i32, baseline as i32);
        blit(buf, w, glyph, x, baseline, color, 0, w as i32, 0, h as i32);
    }

    /// Draw a string with its baseline at `baseline`, left edge at `x`.
    /// Returns the pen x position after the string.
    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &self,
        buf: &mut [u32],
        w: usize,
        h: usize,
        x: usize,
        baseline: usize,
        s: &str,
        color: Rgb,
    ) -> usize {
        self.text_clipped(buf, w, h, x as i32, baseline, s, color, 0)
            .max(0) as usize
    }

    /// Like [`Painter::text`] but the start `x` may be negative (for horizontal
    /// scrolling) and pixels left of `clip_x0` are dropped, so text can scroll
    /// under a left margin with a clean vertical edge. Returns the pen x after the
    /// string (may exceed `w`; right/top/bottom are clipped to the buffer).
    #[allow(clippy::too_many_arguments)]
    pub fn text_clipped(
        &self,
        buf: &mut [u32],
        w: usize,
        h: usize,
        x: i32,
        baseline: usize,
        s: &str,
        color: Rgb,
        clip_x0: i32,
    ) -> i32 {
        self.text_rect(
            buf, w, h, x, baseline, s, color, clip_x0, w as i32, 0, h as i32,
        )
    }

    /// Like [`Painter::text_clipped`] but confined to a sub-rect: pixels outside
    /// `[clip_x0, clip_x1)` × `[clip_y0, clip_y1)` are dropped, so text painted into a
    /// tmux pane stays inside it with clean edges instead of bleeding into a neighbour.
    #[allow(clippy::too_many_arguments)]
    pub fn text_rect(
        &self,
        buf: &mut [u32],
        w: usize,
        h: usize,
        x: i32,
        baseline: usize,
        s: &str,
        color: Rgb,
        clip_x0: i32,
        clip_x1: i32,
        clip_y0: i32,
        clip_y1: i32,
    ) -> i32 {
        let (left, right) = (clip_x0.max(0), clip_x1.min(w as i32));
        let (top, bottom) = (clip_y0.max(0), clip_y1.min(h as i32));
        let mut cache = self.cache.borrow_mut();
        let mut pen = x as f32;
        for ch in s.chars() {
            let glyph = self.cached_glyph(&mut cache, ch);
            blit(
                buf,
                w,
                glyph,
                pen as i32,
                baseline as i32,
                color,
                left,
                right,
                top,
                bottom,
            );
            pen += glyph.advance;
        }
        pen as i32
    }
}

/// Blend `glyph` into `buf` (rows of `w` pixels) with its pen at `pen_x` on
/// `baseline`, keeping to `[x0, x1)` × `[y0, y1)`, which the caller has already
/// confined to the buffer's own width and height.
#[allow(clippy::too_many_arguments)]
fn blit(
    buf: &mut [u32],
    w: usize,
    glyph: &Glyph,
    pen_x: i32,
    baseline: i32,
    color: Rgb,
    x0: i32,
    x1: i32,
    y0: i32,
    y1: i32,
) {
    // Where the bitmap's top-left pixel lands, then the part of it inside the clip.
    let gx = pen_x + glyph.xmin;
    let gy = baseline - glyph.ymin - glyph.height as i32;
    let cols = (x0 - gx).max(0)..(x1 - gx).min(glyph.width as i32);
    let rows = (y0 - gy).max(0)..(y1 - gy).min(glyph.height as i32);
    if cols.is_empty() {
        return;
    }
    for row in rows {
        let coverage =
            &glyph.coverage[row as usize * glyph.width..][cols.start as usize..cols.end as usize];
        // Defensive: callers pass chrome metrics (tab/command-bar height) that can
        // momentarily exceed the buffer during minimize/resize. The clip normally
        // covers this, but bound the raw span too so a geometry mismatch can never
        // panic the render.
        let start = (gy + row) as usize * w + (gx + cols.start) as usize;
        let end = (start + coverage.len()).min(buf.len());
        let Some(pixels) = buf.get_mut(start..end) else {
            continue;
        };
        for (pixel, &cov) in pixels.iter_mut().zip(coverage) {
            if cov != 0 {
                *pixel = blend(*pixel, color, cov);
            }
        }
    }
}

/// Fill a horizontal band [y0, y1) with a solid color.
pub fn fill_band(buf: &mut [u32], w: usize, h: usize, y0: usize, y1: usize, color: Rgb) {
    let v = pack(color);
    let y1 = y1.min(h);
    for y in y0..y1 {
        let row = &mut buf[y * w..y * w + w];
        row.iter_mut().for_each(|p| *p = v);
    }
}

/// Fill a rectangle [x0, x1) × [y0, y1) with a solid color (used for the caret).
#[allow(clippy::too_many_arguments)]
pub fn fill_rect(
    buf: &mut [u32],
    w: usize,
    h: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    color: Rgb,
) {
    let v = pack(color);
    let x1 = x1.min(w);
    let y1 = y1.min(h);
    if x0 >= x1 {
        return;
    }
    for y in y0..y1 {
        buf[y * w + x0..y * w + x1].iter_mut().for_each(|p| *p = v);
    }
}

/// Blend `color` over the rectangle [x0, x1) × [y0, y1) at `alpha` (0–255) out of
/// 255, keeping what's drawn there visible beneath (the terminal bell's flash).
pub fn tint_rect(
    buf: &mut [u32],
    w: usize,
    h: usize,
    (x0, y0): (usize, usize),
    (x1, y1): (usize, usize),
    color: Rgb,
    alpha: u8,
) {
    let (x1, y1) = (x1.min(w), y1.min(h));
    if x0 >= x1 {
        return;
    }
    for y in y0..y1 {
        for px in &mut buf[y * w + x0..y * w + x1] {
            *px = blend(*px, color, alpha);
        }
    }
}

fn pack((r, g, b): Rgb) -> u32 {
    ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

fn blend(bg: u32, fg: Rgb, cov: u8) -> u32 {
    let a = cov as u32;
    let inv = 255 - a;
    let br = (bg >> 16) & 0xff;
    let bgc = (bg >> 8) & 0xff;
    let bb = bg & 0xff;
    let r = (fg.0 as u32 * a + br * inv) / 255;
    let g = (fg.1 as u32 * a + bgc * inv) / 255;
    let b = (fg.2 as u32 * a + bb * inv) / 255;
    (r << 16) | (g << 8) | b
}

/// The shared system monospace face, loaded on first use.
fn system_font() -> Result<&'static Font> {
    if let Some(f) = SYSTEM_FONT.get() {
        return Ok(f);
    }
    let font = Font::from_bytes(load_system_font()?, FontSettings::default())
        .map_err(|e| anyhow!("parsing font: {e}"))?;
    Ok(SYSTEM_FONT.get_or_init(|| font))
}

/// Whether `ch` is in a CJK, kana or Hangul block — the characters the CJK fallback
/// faces exist for.
fn is_cjk(ch: char) -> bool {
    matches!(ch as u32,
        0x1100..=0x11FF // Hangul Jamo
        | 0x2E80..=0x2FDF // CJK radicals
        | 0x3000..=0x33FF // CJK punctuation, kana, bopomofo, Hangul compatibility, enclosed
        | 0x3400..=0x4DBF // CJK extension A
        | 0x4E00..=0x9FFF // CJK unified ideographs
        | 0xA960..=0xA97F // Hangul Jamo extended A
        | 0xAC00..=0xD7FF // Hangul syllables, Jamo extended B
        | 0xF900..=0xFAFF // CJK compatibility ideographs
        | 0xFE30..=0xFE4F // CJK compatibility forms
        | 0xFF00..=0xFFEF // half- and full-width forms
        | 0x20000..=0x3FFFF // CJK extensions B and later
    )
}

/// The system face, in order of preference.
const SYSTEM_FONT_CANDIDATES: &[&str] = &[
    r"C:\Windows\Fonts\consola.ttf",
    r"C:\Windows\Fonts\segoeui.ttf",
    r"C:\Windows\Fonts\arial.ttf",
];

/// The file the system face is loaded from.
fn system_font_path() -> Option<&'static str> {
    SYSTEM_FONT_CANDIDATES
        .iter()
        .copied()
        .find(|p| Path::new(p).is_file())
}

/// The bold, italic and bold-italic files of `regular`'s family, from the same
/// folder, by the names families use: Windows' short suffixes (consola → consolab,
/// consolai, consolaz; cour → courbd, couri, courbi) and spelled-out ones
/// (JetBrainsMono-Regular → -Bold, -Italic, -BoldItalic). `None` where there's no
/// such file (Cascadia's bold lives inside a variable font fontdue can't select).
fn style_siblings(regular: &Path) -> [Option<PathBuf>; 3] {
    let norm = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let Some(stem) = regular.file_stem().and_then(|s| s.to_str()) else {
        return Default::default();
    };
    let stem = norm(stem);
    let base = ["regular", "book", "roman"]
        .iter()
        .find_map(|s| stem.strip_suffix(s).filter(|b| !b.is_empty()))
        .unwrap_or(&stem)
        .to_string();
    let files: Vec<(String, PathBuf)> = regular
        .parent()
        .and_then(|d| std::fs::read_dir(d).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let ext = path.extension()?.to_str()?.to_ascii_lowercase();
            matches!(ext.as_str(), "ttf" | "otf" | "ttc")
                .then(|| Some((norm(path.file_stem()?.to_str()?), path)))?
        })
        .collect();
    let find = |suffixes: &[&str]| {
        suffixes.iter().find_map(|s| {
            let want = format!("{base}{s}");
            files
                .iter()
                .find(|(n, _)| *n == want)
                .map(|(_, p)| p.clone())
        })
    };
    [
        find(&["bold", "b", "bd"]),
        find(&["italic", "i", "it", "oblique"]),
        find(&["bolditalic", "z", "bi", "boldoblique"]),
    ]
}

/// A glyph a pixel bolder: each pixel takes the stronger of itself and its left
/// neighbour, widening every stroke by one pixel (synthetic bold).
fn embolden(g: Glyph) -> Glyph {
    if g.width == 0 {
        return g;
    }
    let width = g.width + 1;
    let mut coverage = vec![0u8; width * g.height];
    for row in 0..g.height {
        let src = &g.coverage[row * g.width..][..g.width];
        let dst = &mut coverage[row * width..][..width];
        for (x, out) in dst.iter_mut().enumerate() {
            let here = src.get(x).copied().unwrap_or(0);
            let left = x.checked_sub(1).map_or(0, |l| src[l]);
            *out = here.max(left);
        }
    }
    Glyph {
        width,
        coverage,
        ..g
    }
}

/// A glyph leaned right by [`SLANT`] (synthetic italic): each row shifts by its
/// height above the baseline, split between two pixels so the edges stay smooth.
fn slant(g: Glyph) -> Glyph {
    if g.width == 0 || g.height == 0 {
        return g;
    }
    // Height above the baseline of a row's centre (row 0 is the top).
    let rise = |row: usize| (g.ymin + g.height as i32 - 1 - row as i32) as f32 + 0.5;
    let lo = (rise(g.height - 1) * SLANT).floor();
    let hi = (rise(0) * SLANT).ceil();
    let width = g.width + (hi - lo) as usize + 1;
    let mut coverage = vec![0u8; width * g.height];
    for row in 0..g.height {
        let shift = rise(row) * SLANT - lo;
        let (whole, frac) = (shift.floor() as usize, shift.fract());
        let src = &g.coverage[row * g.width..][..g.width];
        let dst = &mut coverage[row * width..][..width];
        for (x, &c) in src.iter().enumerate() {
            let c = c as f32;
            let a = &mut dst[x + whole];
            *a = (*a as f32 + c * (1.0 - frac)).min(255.0) as u8;
            let b = &mut dst[x + whole + 1];
            *b = (*b as f32 + c * frac).min(255.0) as u8;
        }
    }
    Glyph {
        xmin: g.xmin + lo as i32,
        width,
        coverage,
        ..g
    }
}

fn load_system_font() -> Result<Vec<u8>> {
    for path in SYSTEM_FONT_CANDIDATES {
        if let Ok(bytes) = std::fs::read(path) {
            return Ok(bytes);
        }
    }
    Err(anyhow!(
        "no system font found (looked for Consolas/Segoe UI/Arial)"
    ))
}

/// Resolve a font NAME (e.g. "Cascadia Code", "jetbrains mono") or explicit file
/// path to a font file. Names are matched case/space-insensitively against the
/// filenames in the system (`C:\Windows\Fonts`) and per-user font directories;
/// among matches the best score wins (exact > prefix > contains), ties broken by
/// the shortest name — so "cascadia code" picks CascadiaCode.ttf over
/// CascadiaCodeItalic.ttf. `None` when nothing matches (the caller reports it).
pub fn find_font(query: &str) -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    // An explicit path (or a bare filename with an extension) is used as-is.
    if query.contains(['/', '\\']) || query.contains('.') {
        let p = PathBuf::from(query);
        return p.is_file().then_some(p);
    }
    let norm = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let q = norm(query);
    if q.is_empty() {
        return None;
    }
    let mut dirs = vec![PathBuf::from(r"C:\Windows\Fonts")];
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        // Per-user installed fonts (the default for "Install for me" on Windows 10+).
        dirs.push(PathBuf::from(local).join(r"Microsoft\Windows\Fonts"));
    }
    let mut best: Option<(u32, usize, PathBuf)> = None;
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .map(str::to_ascii_lowercase);
            if !matches!(ext.as_deref(), Some("ttf" | "otf" | "ttc")) {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let ns = norm(stem);
            let score = if ns == q {
                0
            } else if ns.starts_with(&q) {
                1
            } else if ns.contains(&q) || q.contains(&ns) {
                2
            } else {
                continue;
            };
            if best
                .as_ref()
                .is_none_or(|(s, l, _)| (score, ns.len()) < (*s, *l))
            {
                best = Some((score, ns.len(), path));
            }
        }
    }
    best.map(|(_, _, p)| p)
}

#[cfg(test)]
mod tests {
    use super::{
        is_cjk, parse_color, Face, FontStyle, Glyph, LazyFace, Painter, GLYPH_CACHE_BYTES,
    };
    use std::path::{Path, PathBuf};

    /// A small frame with `text` drawn into it by `p`.
    fn frame(p: &Painter, text: &str) -> Vec<u32> {
        let (w, h) = (360, 48);
        let mut buf = vec![0u32; w * h];
        p.text(&mut buf, w, h, 3, 30, text, (0xd0, 0xd0, 0xd0));
        buf
    }

    #[test]
    fn kept_glyphs_draw_the_same_pixels() {
        let text = "Glyphs, kept: 漢字 ⠿ gjpqy";
        let p = Painter::new(15.0).unwrap();
        let first = frame(&p, text);
        assert!(first.iter().any(|&px| px != 0));
        assert_eq!(frame(&p, text), first, "the second draw reuses the glyphs");
        assert_eq!(frame(&Painter::new(15.0).unwrap(), text), first);
    }

    #[test]
    fn a_new_size_drops_the_old_glyphs() {
        let text = "Resize 漢字";
        let mut p = Painter::new(15.0).unwrap();
        let small = frame(&p, text);
        p.set_px(24.0);
        let fresh = Painter::new(24.0).unwrap();
        assert_eq!(frame(&p, text), frame(&fresh, text));
        assert_eq!(p.measure(text), fresh.measure(text));
        p.set_px(15.0);
        assert_eq!(frame(&p, text), small);
    }

    #[test]
    fn measuring_never_rasterizes() {
        let p = Painter::new(15.0).unwrap();
        assert!(p.measure("measure 漢") > 0);
        let cache = p.cache.borrow();
        let m = cache.ascii[b'm' as usize].as_ref().expect("measured");
        assert!(m.advance > 0.0 && m.bitmap.is_none());
        assert!(cache.other[&'漢'].bitmap.is_none());
        assert_eq!(cache.bytes, 0);
    }

    #[test]
    fn the_cache_starts_over_past_its_budget() {
        let p = Painter::new(15.0).unwrap();
        frame(&p, "a漢");
        {
            let mut cache = p.cache.borrow_mut();
            assert!(cache.bytes > 0 && cache.other.contains_key(&'漢'));
            cache.bytes = GLYPH_CACHE_BYTES + 1;
        }
        // The next draw empties everything outside ASCII, then keeps what it draws.
        let again = frame(&p, "a字");
        {
            let cache = p.cache.borrow();
            assert!(!cache.other.contains_key(&'漢') && cache.other.contains_key(&'字'));
            assert!(cache.bytes > 0 && cache.bytes < GLYPH_CACHE_BYTES);
            let a = cache.ascii[b'a' as usize].as_ref().expect("drawn");
            assert!(a.bitmap.is_some(), "ASCII is always kept");
        }
        assert_eq!(again, frame(&Painter::new(15.0).unwrap(), "a字"));
    }

    #[test]
    fn put_char_draws_what_text_draws() {
        let p = Painter::new(15.0).unwrap();
        let (w, h) = (40, 40);
        for ch in ['g', '漢', ' '] {
            let (mut a, mut b) = (vec![0u32; w * h], vec![0u32; w * h]);
            p.text(&mut a, w, h, 5, 28, &ch.to_string(), (255, 255, 255));
            p.put_char_styled(&mut b, w, h, 5, 28, ch, (255, 255, 255), FontStyle::Regular);
            assert_eq!(a, b, "{ch:?}");
        }
    }

    /// Consolas ships its bold/italic files under Windows' short names, and spelled-out
    /// families (JetBrains Mono) are found by theirs.
    #[cfg(windows)]
    #[test]
    fn a_familys_bold_and_italic_files_are_found() {
        let [b, i, z] = super::style_siblings(Path::new(r"C:\Windows\Fonts\consola.ttf"));
        let name = |p: Option<PathBuf>| {
            p.and_then(|p| Some(p.file_name()?.to_str()?.to_ascii_lowercase()))
        };
        assert_eq!(name(b).as_deref(), Some("consolab.ttf"));
        assert_eq!(name(i).as_deref(), Some("consolai.ttf"));
        assert_eq!(name(z).as_deref(), Some("consolaz.ttf"));

        let dir = std::env::temp_dir().join(format!("browser-fonts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in [
            "JetBrainsMono-Regular.ttf",
            "JetBrainsMono-Bold.ttf",
            "Other-Italic.ttf",
        ] {
            std::fs::write(dir.join(f), b"").unwrap();
        }
        let [b, i, z] = super::style_siblings(&dir.join("JetBrainsMono-Regular.ttf"));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(name(b).as_deref(), Some("jetbrainsmono-bold.ttf"));
        assert_eq!(i, None, "another family's italic isn't this one's");
        assert_eq!(z, None);
    }

    /// Bold and italic text differs from regular text, whether the face comes from the
    /// family's own file or is synthesized; a synthesized bold covers more pixels and a
    /// synthesized italic leans (its top row starts further right than its bottom).
    #[test]
    fn styled_glyphs_differ_from_regular() {
        use super::{embolden, slant};
        let p = Painter::new(20.0).unwrap();
        let (w, h) = (40, 40);
        let draw = |style| {
            let mut buf = vec![0u32; w * h];
            p.put_char_styled(&mut buf, w, h, 10, 30, 'l', (255, 255, 255), style);
            buf
        };
        let regular = draw(FontStyle::Regular);
        for style in [FontStyle::Bold, FontStyle::Italic, FontStyle::BoldItalic] {
            assert_ne!(draw(style), regular, "{style:?}");
        }

        let face = super::system_font().unwrap();
        let (m, coverage) = face.rasterize('l', 20.0);
        let glyph = || Glyph {
            xmin: m.xmin,
            ymin: m.ymin,
            width: m.width,
            height: m.height,
            advance: m.advance_width,
            coverage: coverage.clone(),
        };
        let ink = |g: &Glyph| g.coverage.iter().map(|&c| c as u32).sum::<u32>();
        let bold = embolden(glyph());
        assert_eq!(bold.width, m.width + 1);
        assert!(ink(&bold) > ink(&glyph()));
        let italic = slant(glyph());
        let first_inked = |g: &Glyph, row: usize| {
            g.coverage[row * g.width..][..g.width]
                .iter()
                .position(|&c| c > 0)
                .map(|x| x as i32 + g.xmin)
        };
        let (top, bottom) = (
            first_inked(&italic, 0),
            first_inked(&italic, italic.height - 1),
        );
        assert!(top > bottom, "top {top:?} bottom {bottom:?}");
    }

    #[test]
    fn text_past_the_edges_stays_in_bounds() {
        // The buffer is shorter than the height the caller claims, as it can be
        // for a moment during a minimize: drawing must clip, not panic.
        let p = Painter::new(15.0).unwrap();
        let (w, h) = (30, 20);
        let mut buf = vec![0u32; w * (h - 4)];
        p.text(&mut buf, w, h, 20, 19, "gjpqy|", (255, 255, 255));
        p.text_rect(
            &mut buf,
            w,
            h,
            -8,
            6,
            "gjpqy|",
            (255, 255, 255),
            -20,
            90,
            -20,
            90,
        );
        p.put_char_styled(
            &mut buf,
            w,
            h,
            29,
            19,
            'g',
            (255, 255, 255),
            FontStyle::Regular,
        );
        assert!(buf.iter().any(|&px| px != 0));
    }

    #[test]
    fn a_lazy_face_draws_the_same_glyph_as_fontdue() {
        // Arial through both paths: same advance, same box, near-identical coverage.
        let path = r"C:\Windows\Fonts\arial.ttf";
        let lazy = LazyFace::open(path).expect("arial is installed");
        let parsed = fontdue::Font::from_bytes(
            std::fs::read(path).unwrap(),
            fontdue::FontSettings::default(),
        )
        .unwrap();
        let (a, b) = (
            Face::Lazy(&lazy).rasterize('g', 20.0),
            Face::Parsed(&parsed).rasterize('g', 20.0),
        );
        assert!((a.advance - b.advance).abs() < 0.01);
        assert!((a.xmin - b.xmin).abs() <= 1 && (a.ymin - b.ymin).abs() <= 1);
        assert!(a.width.abs_diff(b.width) <= 1 && a.height.abs_diff(b.height) <= 1);
        let ink = |g: &super::Glyph| g.coverage.iter().map(|&c| c as u32).sum::<u32>();
        let (ia, ib) = (ink(&a), ink(&b));
        assert!(ia.abs_diff(ib) * 20 < ib, "ink {ia} vs {ib}");
    }

    #[test]
    fn cjk_text_is_drawn_from_a_fallback_face() {
        let p = Painter::new(16.0).unwrap();
        assert!(matches!(p.font_for('漢'), Face::Lazy(_)));
        assert!(p.advance('漢') > 0.0);
        assert!(p
            .font_for('漢')
            .rasterize('漢', 16.0)
            .coverage
            .iter()
            .any(|&c| c > 0));
        assert!(matches!(p.font_for('a'), Face::Parsed(_)));
    }

    #[test]
    fn only_cjk_kana_and_hangul_reach_the_cjk_fonts() {
        for ch in ['漢', 'か', 'カ', '한', '。', 'Ａ', '𠀋'] {
            assert!(is_cjk(ch), "{ch:?} should use the CJK fonts");
        }
        // A private-use prompt icon, an emoji, Braille and Latin never load them.
        for ch in ['\u{E0B0}', '🙂', '⠿', 'é', '→'] {
            assert!(!is_cjk(ch), "{ch:?} must not load the CJK fonts");
        }
    }

    #[test]
    fn parse_color_accepts_hex_and_names() {
        assert_eq!(parse_color("#0a2a0a"), Some((0x0a, 0x2a, 0x0a)));
        assert_eq!(parse_color("0a2a0a"), Some((0x0a, 0x2a, 0x0a)));
        assert_eq!(parse_color("#FFFFFF"), Some((0xff, 0xff, 0xff)));
        // Names are case- and space-insensitive.
        assert_eq!(parse_color("green"), parse_color("GREEN"));
        assert_eq!(parse_color("dark green"), parse_color("darkgreen"));
        assert!(parse_color("green").is_some());
        // Unrecognised input is reported, not silently coerced.
        assert_eq!(parse_color("chartreuse"), None);
        assert_eq!(parse_color("#12"), None);
        assert_eq!(parse_color("#xyzxyz"), None);
    }
}
