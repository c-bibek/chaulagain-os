// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One paragraph laid out for a code editor: the caller makes the lines,
//! each with its own width and position. Offsets are UTF-8 bytes. Trailing
//! spaces count in a line's width but never push a word to the next line.
//! Tabs advance to the next stop from the line's start.
//!
//! Advances follow the window's scale: whole pixels where metrics are
//! hinted (scale 1 with full or medium hinting), unrounded otherwise. Text
//! is shaped with HarfBuzz per run of one font, direction and style, with
//! fontconfig's fallback; right-to-left runs are ordered visually per line.
//!
//! On the thread of the text context only: the fonts and metrics it caches
//! are shared by every layout without a lock.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use skia_safe::font_style::{Slant, Weight, Width};
use skia_safe::shaper::run_handler::{Buffer, RunInfo};
use skia_safe::shaper::{RunHandler, Shaper};
use skia_safe::{Font, FontHinting, FontStyle, GlyphId, Paint, Point, Rect as SkRect, Typeface};

use super::context::TextContext;
use super::icu;
use super::line_breaks::line_breaks;
use super::lines::{PositionedRun, draw_runs_for_target};
use super::metrics::{FontFallback, FontMetrics, FontSpec, pixel_size_for_points};
use crate::geometry::{Color, PointF};
use crate::painter::Painter;

/// Characters a font set remembers the fallback of before it starts over.
const MAXIMUM_FALLBACKS: usize = 65536;

/// FreeType's oblique shear, 0x0366A in 16.16.
pub(crate) const OBLIQUE_SKEW: f32 = -(0x0366A as f32) / 65536.0;

/// A run of a paragraph drawn differently: colour, weight, slant,
/// underline. UTF-8 byte offsets. Where ranges overlap, the later one wins.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextFormatRange {
    pub start: usize,
    pub length: usize,
    pub color: Option<Color>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

/// How lines wrap.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Wrap {
    #[default]
    None,
    /// At word boundaries, and anywhere within a word too long for a line.
    WordOrAnywhere,
}

/// A laid-out line.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub text_start: usize,
    pub text_length: usize,
    /// Trailing spaces included.
    pub natural_text_width: f64,
    pub width: f64,
    pub position: PointF,
    pub ascent: f64,
    pub descent: f64,
}

/// The typefaces of one family and style, and the fallbacks found for
/// characters it lacks, shared by every layout of that font.
struct FontSet {
    primary: Option<Typeface>,
    emoji: Option<Typeface>,
    fallbacks: HashMap<u32, Option<Typeface>>,
    fallback: Option<FontFallback>,
    family: String,
    style: FontStyle,
    /// Whether the primary typeface draws each ASCII character: 1 yes, 0
    /// no, -1 not asked yet.
    ascii_in_primary: [i8; 128],
}

fn font_set(family: &str, bold: bool, italic: bool) -> Rc<RefCell<FontSet>> {
    thread_local! {
        static SETS: RefCell<HashMap<(String, bool, bool), Rc<RefCell<FontSet>>>> = RefCell::default();
    }
    SETS.with(|sets| {
        let key = (family.to_owned(), bold, italic);
        if let Some(set) = sets.borrow().get(&key) {
            return set.clone();
        }
        let style = FontStyle::new(
            if bold { Weight::BOLD } else { Weight::NORMAL },
            Width::NORMAL,
            if italic { Slant::Italic } else { Slant::Upright },
        );
        let context = TextContext::current();
        let manager = context.font_manager();
        let primary = manager
            .match_family_style(family, style)
            .or_else(|| manager.match_family_style(context.family(), style))
            .or_else(|| manager.legacy_make_typeface(None::<&str>, style));
        let emoji = manager.match_family_style("emoji", FontStyle::default());
        let set = Rc::new(RefCell::new(FontSet {
            primary,
            emoji,
            fallbacks: HashMap::new(),
            fallback: None,
            family: family.to_owned(),
            style,
            ascii_in_primary: [-1; 128],
        }));
        sets.borrow_mut().insert(key, set.clone());
        set
    })
}

fn has_glyph(typeface: &Typeface, c: u32) -> bool {
    typeface.unichar_to_glyph(c as i32) != 0
}

fn same(a: &Option<Typeface>, b: &Option<Typeface>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.unique_id() == b.unique_id(),
        (None, None) => true,
        _ => false,
    }
}

fn typeface_for(set: &mut FontSet, c: u32) -> Option<Typeface> {
    // No ASCII character has the emoji presentation.
    if c < 0x80 {
        let known = &mut set.ascii_in_primary[c as usize];
        if *known < 0 {
            *known = i8::from(set.primary.as_ref().is_none_or(|primary| c < 0x20 || has_glyph(primary, c)));
        }
        if *known != 0 {
            return set.primary.clone();
        }
    }
    // Emoji presentation goes to the colour emoji font first.
    if icu::has_binary_property(c, icu::PROPERTY_EMOJI_PRESENTATION) {
        if let Some(emoji) = set.emoji.as_ref().filter(|emoji| has_glyph(emoji, c)) {
            return Some(emoji.clone());
        }
    }
    if set.primary.as_ref().is_none_or(|primary| has_glyph(primary, c)) || c < 0x20 {
        return set.primary.clone();
    }
    if let Some(found) = set.fallbacks.get(&c) {
        return found.clone();
    }
    let fallback = {
        let (family, style) = (set.family.clone(), set.style);
        let fallback = set.fallback.get_or_insert_with(|| FontFallback::new(family, style));
        char::from_u32(c).and_then(|c| fallback.typeface_for(c))
    };
    let fallback = fallback.or_else(|| set.primary.clone());
    if set.fallbacks.len() >= MAXIMUM_FALLBACKS {
        set.fallbacks.clear();
    }
    set.fallbacks.insert(c, fallback.clone());
    fallback
}

/// The typeface of the character ending at `next`: the emoji font when the
/// emoji variation selector follows it.
fn presented_typeface(set: &mut FontSet, text: &str, c: u32, next: usize) -> Option<Typeface> {
    let face = typeface_for(set, c);
    if let Some(emoji) = set.emoji.clone() {
        if !same(&face, &Some(emoji.clone()))
            && text.as_bytes().get(next..next + 3) == Some(b"\xEF\xB8\x8F")
            && has_glyph(&emoji, c)
        {
            return Some(emoji);
        }
    }
    face
}

/// Glyphs of one shaped piece: one font, direction and style.
struct GlyphRun {
    typeface: Typeface,
    bold: bool,
    italic: bool,
    glyphs: Vec<GlyphId>,
    /// Each glyph's pen position and offset, relative to its cluster's
    /// start.
    x: Vec<f32>,
    y: Vec<f32>,
    /// The typeface's line metrics.
    ascent: f64,
    descent: f64,
}

/// The smallest unit a line holds: one or more characters that shape
/// together, with the glyphs that draw them.
#[derive(Copy, Clone, Debug, Default)]
struct Cluster {
    start: usize,
    end: usize,
    advance: f64,
    level: u8,
    tab: bool,
    space: bool,
    run: Option<usize>,
    glyph_start: usize,
    glyph_count: usize,
}

struct LaidLine {
    line: Line,
    first_cluster: usize,
    cluster_count: usize,
    /// Per cluster of the line, logical order: its left edge and advance.
    left: Vec<f64>,
    advance: Vec<f64>,
}

/// Collects a piece's shaped runs as glyph runs and clusters.
struct Collector<'a> {
    runs: &'a mut Vec<GlyphRun>,
    base: usize,
    level: u8,
    bold: bool,
    italic: bool,
    round: bool,
    spacing: f64,
    glyphs: Vec<GlyphId>,
    positions: Vec<Point>,
    offsets: Vec<Point>,
    clusters: Vec<u32>,
    pending: Vec<Cluster>,
}

impl RunHandler for Collector<'_> {
    fn begin_line(&mut self) {}
    fn run_info(&mut self, _info: &RunInfo) {}
    fn commit_run_info(&mut self) {}

    fn run_buffer(&mut self, info: &RunInfo) -> Buffer {
        let count = info.glyph_count;
        self.glyphs.clear();
        self.glyphs.resize(count, 0);
        self.positions.clear();
        self.positions.resize(count, Point::default());
        self.offsets.clear();
        self.offsets.resize(count, Point::default());
        self.clusters.clear();
        self.clusters.resize(count, 0);
        Buffer {
            glyphs: &mut self.glyphs,
            positions: &mut self.positions,
            offsets: Some(&mut self.offsets),
            clusters: Some(&mut self.clusters),
            point: Point::default(),
        }
    }

    fn commit_run_buffer(&mut self, info: &RunInfo) {
        let count = info.glyph_count;
        let position = |j: usize| if j < count { self.positions[j].x } else { info.advance.x };
        let run_index = self.runs.len();
        let mut run = GlyphRun {
            typeface: info.font.typeface(),
            bold: self.bold,
            italic: self.italic,
            glyphs: self.glyphs[..count].to_vec(),
            x: vec![0.0; count],
            y: vec![0.0; count],
            ascent: 0.0,
            descent: 0.0,
        };
        // Glyphs grouped by cluster value, in the run's (visual) order.
        let mut made: Vec<Cluster> = Vec::new();
        let mut i = 0;
        while i < count {
            let value = self.clusters[i];
            let mut cluster = Cluster {
                start: self.base + value as usize,
                level: self.level,
                run: Some(run_index),
                glyph_start: i,
                ..Cluster::default()
            };
            let mut pen = 0.0f64;
            let mut j = i;
            while j < count && self.clusters[j] == value {
                let advance = f64::from(position(j + 1) - position(j));
                run.x[j] = (pen + f64::from(self.offsets[j].x)) as f32;
                run.y[j] = self.offsets[j].y;
                pen += if self.round { (advance + self.spacing).round() } else { advance + self.spacing };
                j += 1;
            }
            cluster.glyph_count = j - i;
            cluster.advance = pen;
            made.push(cluster);
            i = j;
        }
        // Logical order: right to left runs come reversed.
        if self.level & 1 != 0 {
            made.reverse();
        }
        // Ends from the next cluster's start, in logical order.
        for k in 0..made.len() {
            made[k].end = if k + 1 < made.len() { made[k + 1].start } else { self.base + info.utf8_range.end };
        }
        self.runs.push(run);
        self.pending.extend(made);
    }

    fn commit_line(&mut self) {}
}

/// Whether the typeface draws colour glyphs, such as emoji.
pub(crate) fn has_color_glyphs(typeface: &Typeface) -> bool {
    let has = |tag: &[u8; 4]| typeface.get_table_size(u32::from_be_bytes(*tag)).unwrap_or(0) > 0;
    has(b"CBDT") || has(b"COLR") || has(b"sbix") || has(b"SVG ")
}

/// The glyphs drawn in one colour.
struct Batch {
    color: Color,
    runs: Vec<PositionedRun>,
}

thread_local! {
    static SHAPER: Option<Shaper> = skia_safe::shapers::hb::shape_dont_wrap_or_reorder(None);
    /// Measured once per font and scale: every line of a document shares it.
    static METRICS: RefCell<HashMap<(String, u64, bool, bool, u64, bool), Rc<FontMetrics>>> = RefCell::default();
}

fn metrics_for(font: &FontSpec, scale: f64, hinted_layout: bool) -> Rc<FontMetrics> {
    let key = (font.family.clone(), font.point_size.to_bits(), font.bold, font.italic, scale.to_bits(), hinted_layout);
    METRICS.with(|cache| {
        if let Some(metrics) = cache.borrow().get(&key) {
            return metrics.clone();
        }
        let metrics = Rc::new(FontMetrics::new(font, scale, hinted_layout));
        cache.borrow_mut().insert(key, metrics.clone());
        metrics
    })
}

/// A paragraph of code laid out line by line; see the module's notes.
pub struct TextLayout {
    text: String,
    font: FontSpec,
    scale: f64,
    hinted_layout: bool,
    wrap: Wrap,
    tab_stop: f64,
    letter_spacing: f64,
    formats: Vec<TextFormatRange>,
    default_color: Color,
    opaque_color_glyphs: bool,

    shaped: bool,
    pixel_size: f64,
    ascent: f64,
    descent: f64,
    space_advance: f64,
    underline_position: f64,
    underline_thickness: f64,
    runs: Vec<GlyphRun>,
    clusters: Vec<Cluster>,
    /// Whether a line may break before the cluster.
    break_before: Vec<bool>,
    /// Grapheme boundaries at UTF-8 offsets, for breaking anywhere.
    grapheme_start: Vec<bool>,

    lines: Vec<LaidLine>,
    next_cluster: usize,
    laid_out: bool,

    // Drawing cache: runs per colour and the underlines, in device pixels
    // from the layout's origin.
    batches: Vec<Batch>,
    underlines: Vec<(SkRect, Color)>,
    draw_cached: bool,
    draw_scale: f64,
}

impl Default for TextLayout {
    fn default() -> Self {
        TextLayout::new(String::new(), &FontSpec::default(), 1.0, true)
    }
}

impl TextLayout {
    pub fn new(text: impl Into<String>, font: &FontSpec, scale: f64, hinted_layout: bool) -> TextLayout {
        TextLayout {
            text: text.into(),
            font: font.clone(),
            scale,
            hinted_layout,
            wrap: Wrap::None,
            tab_stop: 0.0,
            letter_spacing: 0.0,
            formats: Vec::new(),
            default_color: Color::rgb(0x000000),
            opaque_color_glyphs: false,
            shaped: false,
            pixel_size: 0.0,
            ascent: 0.0,
            descent: 0.0,
            space_advance: 0.0,
            underline_position: 0.0,
            underline_thickness: 1.0,
            runs: Vec::new(),
            clusters: Vec::new(),
            break_before: Vec::new(),
            grapheme_start: Vec::new(),
            lines: Vec::new(),
            next_cluster: 0,
            laid_out: false,
            batches: Vec::new(),
            underlines: Vec::new(),
            draw_cached: false,
            draw_scale: 0.0,
        }
    }

    fn invalidate(&mut self) {
        self.shaped = false;
        self.draw_cached = false;
        self.lines.clear();
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.invalidate();
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// The family and point size.
    pub fn set_font(&mut self, font: &FontSpec) {
        self.font = font.clone();
        self.invalidate();
    }

    pub fn font(&self) -> &FontSpec {
        &self.font
    }

    /// The window's scale, for advances and drawing.
    pub fn set_scale(&mut self, scale: f64, hinted_layout: bool) {
        self.scale = scale;
        self.hinted_layout = hinted_layout;
        self.invalidate();
    }

    pub fn set_wrap(&mut self, wrap: Wrap) {
        self.wrap = wrap;
    }

    /// Logical pixels between stops; 0 for eight spaces.
    pub fn set_tab_stop_distance(&mut self, distance: f64) {
        self.tab_stop = distance;
    }

    /// Space added after each glyph, in ems of the font.
    pub fn set_letter_spacing(&mut self, ems: f64) {
        self.letter_spacing = ems;
        self.invalidate();
    }

    pub fn set_formats(&mut self, formats: Vec<TextFormatRange>) {
        self.formats = formats;
        self.invalidate();
    }

    /// For text outside every coloured range.
    pub fn set_default_color(&mut self, color: Color) {
        self.default_color = color;
        self.draw_cached = false;
    }

    /// Colour glyphs (emoji) drawn at full opacity whatever the alpha of the
    /// text's colour, so dimmed text dims its letters only.
    pub fn set_opaque_color_glyphs(&mut self, opaque: bool) {
        self.opaque_color_glyphs = opaque;
        self.draw_cached = false;
    }

    fn format_at(&self, offset: usize) -> Option<&TextFormatRange> {
        self.formats.iter().rev().find(|range| offset >= range.start && offset < range.start + range.length)
    }

    fn style_at(&self, offset: usize) -> (bool, bool) {
        match self.format_at(offset) {
            Some(format) => (format.bold || self.font.bold, format.italic || self.font.italic),
            None => (self.font.bold, self.font.italic),
        }
    }

    fn shape(&mut self) {
        if self.shaped {
            return;
        }
        self.shaped = true;
        self.runs.clear();
        self.clusters.clear();
        self.draw_cached = false;

        let metrics = metrics_for(&self.font, self.scale, self.hinted_layout);
        self.pixel_size = metrics.pixel_size();
        self.ascent = metrics.ascent_f();
        self.descent = metrics.descent_f();
        self.underline_position = metrics.underline_position_f();
        self.underline_thickness = metrics.line_width_f();
        self.space_advance = metrics.horizontal_advance_f(" ");
        let context = TextContext::current();
        let round_advances = context.rounds_metrics(self.scale, self.hinted_layout);
        if self.pixel_size <= 0.0 {
            self.pixel_size = pixel_size_for_points(self.font.point_size);
        }

        let text = std::mem::take(&mut self.text);
        let bytes = text.as_bytes();
        // UTF-16, for ICU and the line break rules, and the way back to
        // UTF-8.
        let mut utf16: Vec<u16> = Vec::with_capacity(text.len());
        let mut utf8_of: Vec<usize> = Vec::with_capacity(text.len() + 1);
        let mut utf16_of: Vec<usize> = vec![0; text.len() + 1];
        for (start, c) in text.char_indices() {
            for slot in &mut utf16_of[start..start + c.len_utf8()] {
                *slot = utf16.len();
            }
            let mut units = [0u16; 2];
            let encoded = c.encode_utf16(&mut units);
            for _ in 0..encoded.len() {
                utf8_of.push(start);
            }
            utf16.extend_from_slice(encoded);
        }
        utf16_of[text.len()] = utf16.len();
        utf8_of.push(text.len());

        // ASCII text, most of a code editor's, has level 0 throughout and a
        // grapheme per byte but for CR LF.
        let ascii = utf16.len() == text.len();

        // Bidirectional embedding levels, for splitting runs.
        let mut levels = vec![0u8; text.len()];
        if !utf16.is_empty() && !ascii {
            let unit_levels = icu::bidi_levels(&utf16);
            for (i, level) in levels.iter_mut().enumerate() {
                *level = unit_levels[utf16_of[i]];
            }
        }

        self.grapheme_start = vec![ascii; text.len() + 1];
        self.grapheme_start[0] = true;
        self.grapheme_start[text.len()] = true;
        if ascii {
            for k in 1..text.len() {
                if bytes[k - 1] == b'\r' && bytes[k] == b'\n' {
                    self.grapheme_start[k] = false;
                }
            }
        } else if !utf16.is_empty() {
            for boundary in icu::grapheme_boundaries(&utf16) {
                self.grapheme_start[utf8_of[boundary]] = true;
            }
        }

        let locale = context.locale();
        let language = if locale.is_empty() { "en".to_owned() } else { locale };
        let decode = |at: usize| -> (u32, usize) {
            let c = text[at..].chars().next().unwrap_or('\u{FFFD}');
            (u32::from(c), at + c.len_utf8())
        };

        // Pieces of one typeface, level and style; tabs stand alone,
        // unshaped.
        let mut i = 0;
        while i < text.len() {
            if bytes[i] == b'\t' {
                self.clusters.push(Cluster {
                    start: i,
                    end: i + 1,
                    level: levels[i],
                    tab: true,
                    space: true,
                    ..Cluster::default()
                });
                i += 1;
                continue;
            }
            let (bold, italic) = self.style_at(i);
            let set = font_set(&self.font.family, bold, italic);
            let mut set = set.borrow_mut();
            let (c, next) = decode(i);
            let mut face = presented_typeface(&mut set, &text, c, next);
            let level = levels[i];
            let mut end = next;
            let mut cluster_start = i;
            // Marks and joiners stay with what they follow. A mark that
            // typeface lacks takes its cluster to a typeface that has both.
            while end < text.len() && bytes[end] != b'\t' && levels[end] == level {
                if self.style_at(end) != (bold, italic) {
                    break;
                }
                if bytes[end] < 0x80 {
                    if !same(&typeface_for(&mut set, u32::from(bytes[end])), &face) {
                        break;
                    }
                    cluster_start = end;
                    end += 1;
                    continue;
                }
                let (d, after) = decode(end);
                let category = icu::char_type(d);
                let mark = category == icu::category::NON_SPACING_MARK
                    || category == ENCLOSING_MARK
                    || category == icu::category::COMBINING_SPACING_MARK;
                let joins = mark
                    || d == 0x200D
                    || (0xFE00..=0xFE0F).contains(&d)
                    || (0x1F3FB..=0x1F3FF).contains(&d)
                    || (0xE0020..=0xE007F).contains(&d);
                if !joins && !same(&presented_typeface(&mut set, &text, d, after), &face) {
                    break;
                }
                if mark && !(0xFE00..=0xFE0F).contains(&d) && face.as_ref().is_some_and(|face| !has_glyph(face, d)) {
                    let other = typeface_for(&mut set, d);
                    let (base, _) = decode(cluster_start);
                    if !same(&other, &face) && other.as_ref().is_some_and(|other| has_glyph(other, base)) {
                        if cluster_start > i {
                            end = cluster_start;
                            break;
                        }
                        face = other;
                    }
                }
                if !joins {
                    cluster_start = end;
                }
                end = after;
            }
            drop(set);

            if let Some(face) = face {
                let mut font = Font::new(face.clone(), self.pixel_size as f32);
                font.set_hinting(FontHinting::None);
                font.set_linear_metrics(true);
                font.set_subpixel(true);
                let face_style = face.font_style();
                if bold && *face_style.weight() < *Weight::BOLD && !face.is_fixed_pitch() {
                    font.set_embolden(true);
                }
                if italic && face_style.slant() == Slant::Upright {
                    font.set_skew_x(OBLIQUE_SKEW);
                }
                let piece = &text[i..end];
                let length = piece.len();
                let mut collector = Collector {
                    runs: &mut self.runs,
                    base: i,
                    level,
                    bold,
                    italic,
                    round: round_advances,
                    spacing: self.letter_spacing * self.pixel_size,
                    glyphs: Vec::new(),
                    positions: Vec::new(),
                    offsets: Vec::new(),
                    clusters: Vec::new(),
                    pending: Vec::new(),
                };
                SHAPER.with(|shaper| {
                    let Some(shaper) = shaper else { return };
                    let mut font_runs = Shaper::new_trivial_font_run_iterator(&font, length);
                    let mut bidi_runs = skia_safe::shapers::primitive::trivial_bidi_run_iterator(level, length);
                    let mut script = Shaper::new_hb_icu_script_run_iterator(piece);
                    let mut language = Shaper::new_trivial_language_run_iterator(&language, length);
                    shaper.shape_with_iterators(
                        piece,
                        &mut font_runs,
                        &mut bidi_runs,
                        &mut script,
                        &mut language,
                        f32::MAX,
                        &mut collector,
                    );
                });
                // Clusters of all runs, in logical order.
                let mut pending = std::mem::take(&mut collector.pending);
                if !pending.is_sorted_by_key(|cluster| cluster.start) {
                    pending.sort_by_key(|cluster| cluster.start);
                }
                self.clusters.extend(pending);
            }
            i = end;
        }
        if !self.clusters.is_sorted_by_key(|cluster| cluster.start) {
            self.clusters.sort_by_key(|cluster| cluster.start);
        }
        // Distinct typefaces are few, however many runs alternate between
        // them.
        let mut measured: Vec<(u32, f64, f64)> = Vec::new();
        for run in &mut self.runs {
            let id = run.typeface.unique_id();
            let entry = match measured.iter().find(|entry| entry.0 == id) {
                Some(entry) => *entry,
                None => {
                    let metrics = context.metrics(Some(&run.typeface), self.pixel_size, self.scale, self.hinted_layout);
                    measured.push((id, metrics.ascent, metrics.descent));
                    *measured.last().unwrap()
                }
            };
            run.ascent = entry.1;
            run.descent = entry.2;
        }
        for cluster in &mut self.clusters {
            if !cluster.tab {
                let first = bytes[cluster.start];
                cluster.space = first == b' ' || first == b'\t';
            }
        }

        // Line break opportunities, at cluster starts.
        let breaks = line_breaks(&utf16);
        self.break_before = self
            .clusters
            .iter()
            .map(|cluster| breaks.get(utf16_of[cluster.start]).copied().unwrap_or(false))
            .collect();
        self.text = text;
    }

    /// Lines are made between this and [`TextLayout::end_layout`]; earlier
    /// lines are dropped.
    pub fn begin_layout(&mut self) {
        self.shape();
        self.lines.clear();
        self.next_cluster = 0;
        self.laid_out = false;
        self.draw_cached = false;
    }

    /// The next line, `width` wide, at `position`; none when the text is all
    /// laid out. An empty text has one empty line.
    pub fn create_line(&mut self, width: f64, position: PointF) -> Option<usize> {
        let empty = self.clusters.is_empty();
        if self.next_cluster >= self.clusters.len() && !(empty && self.lines.is_empty()) {
            return None;
        }

        let tab_stop = if self.tab_stop > 0.0 { self.tab_stop } else { self.space_advance * 8.0 };
        let tab_advance = |x: f64| {
            if tab_stop <= 0.0 {
                return 0.0;
            }
            let next = ((x / tab_stop + 1e-9).floor() + 1.0) * tab_stop;
            next - x
        };

        // Takes clusters while they fit; a break is allowed before a cluster
        // whose break_before is set, and trailing spaces never overflow.
        let first = self.next_cluster;
        let mut end = first;
        let mut x = 0.0;
        let mut last_break = first;
        let mut advances: Vec<f64> = Vec::new();
        if !empty {
            for k in first..self.clusters.len() {
                let cluster = &self.clusters[k];
                let advance = if cluster.tab { tab_advance(x) } else { cluster.advance };
                if k > first && self.break_before[k] {
                    last_break = k;
                }
                let wraps = self.wrap == Wrap::WordOrAnywhere;
                if wraps && k > first && !cluster.space && x + advance > width + 1e-6 {
                    // Back to the last break; a word wider than the line
                    // breaks at a grapheme instead.
                    if last_break > first {
                        end = last_break;
                    } else {
                        end = k;
                        while end > first + 1 && !self.grapheme_start[self.clusters[end].start] {
                            end -= 1;
                        }
                    }
                    break;
                }
                x += advance;
                advances.push(advance);
                end = k + 1;
            }
        }

        let cluster_count = end - first;
        let text_start = if empty { 0 } else { self.clusters[first].start };
        let text_end = if empty || end == first { text_start } else { self.clusters[end - 1].end };
        let mut line = Line {
            text_start,
            text_length: text_end - text_start,
            natural_text_width: 0.0,
            width,
            position,
            // The largest of the fonts the line uses, fallbacks included:
            // each run takes the ascent of every font its glyphs came from.
            ascent: self.ascent,
            descent: self.descent,
        };
        let mut last_run = None;
        for cluster in &self.clusters[first..end] {
            let Some(run) = cluster.run else { continue };
            if Some(run) == last_run {
                continue;
            }
            last_run = Some(run);
            line.ascent = line.ascent.max(self.runs[run].ascent);
            line.descent = line.descent.max(self.runs[run].descent);
        }
        advances.resize(cluster_count, 0.0);
        let mut natural = 0.0;
        for advance in &advances {
            natural += advance;
        }
        line.natural_text_width = natural;

        // Visual order by levels (UAX #9 L2), then each cluster's left edge.
        let mut order: Vec<usize> = (0..cluster_count).collect();
        let mut highest = 0u8;
        let mut lowest_odd = 255u8;
        for k in 0..cluster_count {
            let level = self.clusters[first + k].level;
            highest = highest.max(level);
            if level & 1 != 0 {
                lowest_odd = lowest_odd.min(level);
            }
        }
        let mut level = i32::from(highest);
        while level >= i32::from(lowest_odd) && level > 0 {
            let mut k = 0;
            while k < order.len() {
                if i32::from(self.clusters[first + order[k]].level) >= level {
                    let mut j = k;
                    while j < order.len() && i32::from(self.clusters[first + order[j]].level) >= level {
                        j += 1;
                    }
                    order[k..j].reverse();
                    k = j;
                } else {
                    k += 1;
                }
            }
            level -= 1;
        }
        let mut left = vec![0.0; cluster_count];
        let mut pen = 0.0;
        for &index in &order {
            left[index] = pen;
            pen += advances[index];
        }

        self.next_cluster = end;
        self.lines.push(LaidLine { line, first_cluster: first, cluster_count, left, advance: advances });
        self.draw_cached = false;
        Some(self.lines.len() - 1)
    }

    pub fn end_layout(&mut self) {
        self.laid_out = true;
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// The line; an empty one past the end.
    pub fn line_at(&self, index: usize) -> Line {
        self.lines.get(index).map(|laid| laid.line).unwrap_or_default()
    }

    /// The line holding the offset; the last line for the end.
    pub fn line_for_text_position(&self, offset: usize) -> usize {
        self.lines
            .iter()
            .position(|laid| offset < laid.line.text_start + laid.line.text_length)
            .unwrap_or(self.lines.len().saturating_sub(1))
    }

    /// The widest line's natural width.
    pub fn maximum_width(&self) -> f64 {
        self.lines.iter().fold(0.0, |widest, laid| f64::max(widest, laid.line.natural_text_width))
    }

    /// Where the caret goes before the offset, in the layout's coordinates;
    /// offsets inside a cluster share its edge.
    pub fn cursor_to_x(&self, line_index: usize, offset: usize) -> f64 {
        let Some(laid) = self.lines.get(line_index) else { return 0.0 };
        let line = &laid.line;
        let base = line.position.x;
        if laid.cluster_count == 0 {
            return base;
        }
        let mut x = 0.0;
        let mut found = false;
        for k in 0..laid.cluster_count {
            let cluster = &self.clusters[laid.first_cluster + k];
            if offset < cluster.start || offset >= cluster.end {
                continue;
            }
            found = true;
            // At the start of a run of another direction, the caret stays
            // after what comes before.
            if offset == cluster.start && k > 0 {
                let previous = &self.clusters[laid.first_cluster + k - 1];
                if previous.level != cluster.level {
                    x = if previous.level & 1 != 0 {
                        laid.left[k - 1]
                    } else {
                        laid.left[k - 1] + laid.advance[k - 1]
                    };
                    break;
                }
            }
            // Inside a ligature, the share of its graphemes; a position
            // inside a grapheme goes to its end.
            let mut graphemes = 0;
            let mut before = 0;
            let mut snapped = offset;
            while snapped < cluster.end && !self.grapheme_start[snapped] {
                snapped += 1;
            }
            for i in cluster.start..cluster.end {
                if self.grapheme_start[i] {
                    graphemes += 1;
                    if i < snapped {
                        before += 1;
                    }
                }
            }
            let fraction = if graphemes > 0 { f64::from(before) / f64::from(graphemes) } else { 0.0 };
            let along = laid.advance[k] * fraction;
            let rtl = cluster.level & 1 != 0;
            x = if rtl { laid.left[k] + laid.advance[k] - along } else { laid.left[k] + along };
            break;
        }
        if !found {
            // The end of the line: after its last logical cluster.
            let last = laid.cluster_count - 1;
            let cluster = &self.clusters[laid.first_cluster + last];
            x = if cluster.level & 1 != 0 { laid.left[last] } else { laid.left[last] + laid.advance[last] };
        }
        // Wrapped, trailing spaces past the width stop at its edge.
        if self.wrap != Wrap::None && x > line.width {
            x = line.width;
        }
        base + x
    }

    /// The cluster boundary nearest to x on the line; past either end, the
    /// line's end or start.
    pub fn x_to_cursor(&self, line_index: usize, x: f64) -> usize {
        let Some(laid) = self.lines.get(line_index) else { return 0 };
        let line = &laid.line;
        let local = x - line.position.x;
        if laid.cluster_count == 0 {
            return line.text_start;
        }
        let mut leftmost = f64::MAX;
        let mut rightmost = f64::MIN;
        for k in 0..laid.cluster_count {
            leftmost = leftmost.min(laid.left[k]);
            rightmost = rightmost.max(laid.left[k] + laid.advance[k]);
            if local < laid.left[k] || local >= laid.left[k] + laid.advance[k] {
                continue;
            }
            let cluster = &self.clusters[laid.first_cluster + k];
            let before = local < laid.left[k] + laid.advance[k] / 2.0;
            let rtl = cluster.level & 1 != 0;
            return if before != rtl { cluster.start } else { cluster.end };
        }
        let rtl_line = self.clusters[laid.first_cluster].level & 1 != 0;
        let end = line.text_start + line.text_length;
        if local < leftmost {
            return if rtl_line { end } else { line.text_start };
        }
        if rtl_line { line.text_start } else { end }
    }

    fn build_draw_cache(&mut self) {
        self.batches.clear();
        self.underlines.clear();
        let context = TextContext::current();
        let draw_scale = self.draw_scale;
        // Glyphs per colour, in the order the colours are met, each with
        // its run.
        let mut pending: Vec<(Color, Vec<(usize, GlyphId, Point)>)> = Vec::new();
        for laid in &self.lines {
            let baseline = ((laid.line.position.y + laid.line.ascent) * draw_scale).round();
            for k in 0..laid.cluster_count {
                let cluster = &self.clusters[laid.first_cluster + k];
                let format = self.format_at(cluster.start);
                let color = format.and_then(|format| format.color).unwrap_or(self.default_color);
                let left = (laid.line.position.x + laid.left[k]) * draw_scale;
                if format.is_some_and(|format| format.underline) {
                    let top = baseline + (self.underline_position * draw_scale).round();
                    self.underlines.push((
                        SkRect::from_xywh(
                            left as f32,
                            top as f32,
                            (laid.advance[k] * draw_scale) as f32,
                            (self.underline_thickness * draw_scale).round().max(1.0) as f32,
                        ),
                        color,
                    ));
                }
                let Some(run_index) = cluster.run else { continue };
                let run = &self.runs[run_index];
                let color = if self.opaque_color_glyphs && has_color_glyphs(&run.typeface) {
                    color.with_alpha(1.0)
                } else {
                    color
                };
                let entry = match pending.iter().position(|entry| entry.0 == color) {
                    Some(index) => index,
                    None => {
                        pending.push((color, Vec::new()));
                        pending.len() - 1
                    }
                };
                for g in 0..cluster.glyph_count {
                    let index = cluster.glyph_start + g;
                    let point = Point::new(
                        (left + f64::from(run.x[index]) * draw_scale) as f32,
                        (baseline + f64::from(run.y[index]) * draw_scale) as f32,
                    );
                    pending[entry].1.push((run_index, run.glyphs[index], point));
                }
            }
        }
        let unhinted = TextContext::draws_unhinted(draw_scale);
        let hinting = if unhinted { FontHinting::None } else { context.fontconfig_hinting() };
        for (color, mut glyphs) in pending {
            // One run per glyph run (font), in order met.
            glyphs.sort_by_key(|glyph| glyph.0);
            let mut runs = Vec::new();
            let mut i = 0;
            while i < glyphs.len() {
                let run_index = glyphs[i].0;
                let mut j = i;
                while j < glyphs.len() && glyphs[j].0 == run_index {
                    j += 1;
                }
                let run = &self.runs[run_index];
                let mut font = Font::new(run.typeface.clone(), (self.pixel_size * draw_scale) as f32);
                font.set_edging(context.edging());
                // As labels: unhinted at fractional scales, else fontconfig's
                // hinting, on whole pixels when that hints horizontally too.
                font.set_hinting(hinting);
                font.set_subpixel(unhinted || !matches!(hinting, FontHinting::Normal | FontHinting::Full));
                let style = run.typeface.font_style();
                if run.bold && *style.weight() < *Weight::BOLD && !run.typeface.is_fixed_pitch() {
                    font.set_embolden(true);
                }
                if run.italic && style.slant() == Slant::Upright {
                    font.set_skew_x(OBLIQUE_SKEW);
                }
                runs.push(PositionedRun {
                    font,
                    glyphs: glyphs[i..j].iter().map(|glyph| glyph.1).collect(),
                    positions: glyphs[i..j].iter().map(|glyph| glyph.2).collect(),
                });
                i = j;
            }
            self.batches.push(Batch { color, runs });
        }
        self.draw_cached = true;
    }

    /// Every line at its position, `origin` added, glyphs on the line's
    /// baseline, coloured by the formats.
    pub fn draw(&mut self, painter: &mut Painter, origin: PointF) {
        if painter.scale() != self.draw_scale {
            self.draw_scale = painter.scale();
            self.draw_cached = false;
        }
        if !self.draw_cached {
            self.build_draw_cache();
        }
        let canvas = painter.canvas();
        canvas.save();
        // Whole device pixels, so a layout drawn again elsewhere looks the
        // same.
        let offset = painter.offset();
        canvas.translate((
            painter.to_device(offset.x + origin.x) as f32,
            painter.to_device(offset.y + origin.y) as f32,
        ));
        let opacity = painter.opacity();
        let sk_color = |color: Color| {
            skia_safe::Color::from_argb(
                (f64::from(color.a) * opacity).round() as u8,
                color.r,
                color.g,
                color.b,
            )
        };
        for (rect, color) in &self.underlines {
            let mut paint = Paint::default();
            paint.set_color(sk_color(*color));
            canvas.draw_rect(rect, &paint);
        }
        for batch in &self.batches {
            if batch.runs.is_empty() {
                continue;
            }
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            paint.set_color(sk_color(batch.color));
            draw_runs_for_target(canvas, &batch.runs, Point::default(), &paint);
        }
        canvas.restore();
    }
}

/// `UCharCategory`'s enclosing mark.
const ENCLOSING_MARK: i8 = 7;

/// The system's fixed-pitch font: the theme's fixed family ("Noto Mono"
/// unless set) at the theme's point size.
pub fn system_fixed_font() -> FontSpec {
    FontSpec::system_fixed()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mono() -> FontSpec {
        FontSpec { family: "Noto Mono".into(), point_size: 10.0, bold: false, italic: false }
    }

    fn installed(family: &str) -> bool {
        FontMetrics::new(&FontSpec::new(family, 10.0), 1.0, true).family() == family
    }

    // The references were measured with hinted metrics (fontconfig's full
    // hinting); other settings measure otherwise.
    fn hinted_reference() -> bool {
        installed("Noto Mono") && TextContext::current().rounds_metrics(1.0, true)
    }

    fn emoji_installed() -> bool {
        TextContext::current()
            .font_manager()
            .match_family_style("emoji", FontStyle::default())
            .is_some_and(|emoji| has_color_glyphs(&emoji))
    }

    fn lay_out(layout: &mut TextLayout, width: f64) -> Vec<(usize, usize, f64)> {
        layout.set_wrap(if width > 0.0 { Wrap::WordOrAnywhere } else { Wrap::None });
        layout.begin_layout();
        while layout.create_line(if width > 0.0 { width } else { 100000.0 }, PointF::default()).is_some() {}
        layout.end_layout();
        (0..layout.line_count())
            .map(|i| {
                let line = layout.line_at(i);
                (line.text_start, line.text_length, line.natural_text_width)
            })
            .collect()
    }

    /// The layout drawn on white at (2, 4), as premultiplied RGBA rows.
    fn drawn(layout: &mut TextLayout, width: i32, height: i32) -> Vec<[u8; 4]> {
        let info = skia_safe::ImageInfo::new(
            (width, height),
            skia_safe::ColorType::RGBA8888,
            skia_safe::AlphaType::Premul,
            None,
        );
        let properties = TextContext::current().surface_props(true);
        let mut surface = skia_safe::surfaces::raster(&info, None, Some(&properties)).unwrap();
        surface.canvas().clear(skia_safe::Color::WHITE);
        {
            let mut painter = Painter::new(surface.canvas(), 1.0);
            layout.draw(&mut painter, PointF::new(2.0, 4.0));
        }
        let mut bytes = vec![0u8; (width * height * 4) as usize];
        assert!(surface.read_pixels(&info, &mut bytes, width as usize * 4, (0, 0)));
        bytes.chunks(4).map(|pixel| [pixel[0], pixel[1], pixel[2], pixel[3]]).collect()
    }

    // Reference line breaks and widths for the same text, font and widths
    // (word or anywhere wrapping, trailing spaces counted), measured on the
    // laptop with hinted metrics at scale 1.
    #[test]
    fn breaks_match_reference() {
        if !hinted_reference() {
            crate::text::skip_test("Noto Mono with full hinting");
            return;
        }
        let mut code = TextLayout::new("int main(int argc, char** argv) { return 0; }", &mono(), 1.0, true);
        assert_eq!(lay_out(&mut code, 120.0), vec![(0, 13, 104.0), (13, 13, 104.0), (26, 15, 120.0), (41, 4, 32.0)]);
        let mut word =
            TextLayout::new("a_very_long_identifier_without_any_break_opportunity_at_all", &mono(), 1.0, true);
        assert_eq!(
            lay_out(&mut word, 100.0),
            vec![(0, 12, 96.0), (12, 12, 96.0), (24, 12, 96.0), (36, 12, 96.0), (48, 11, 88.0)]
        );
        let mut spaced =
            TextLayout::new("word1 word2   word3 word4 word5 word6", &FontSpec::new("Noto Mono", 12.0), 1.0, true);
        assert_eq!(
            lay_out(&mut spaced, 70.0),
            vec![(0, 6, 60.0), (6, 8, 80.0), (14, 6, 60.0), (20, 6, 60.0), (26, 6, 60.0), (32, 5, 50.0)]
        );
        let mut empty = TextLayout::new("", &mono(), 1.0, true);
        assert_eq!(lay_out(&mut empty, 0.0), vec![(0, 0, 0.0)]);
    }

    #[test]
    fn tabs_advance_to_stops_from_the_line_start() {
        if !hinted_reference() {
            crate::text::skip_test("Noto Mono with full hinting");
            return;
        }
        let mut layout = TextLayout::new("\tif (x)\t{ y = 1; }   ", &mono(), 1.0, true);
        assert_eq!(lay_out(&mut layout, 0.0), vec![(0, 21, 232.0)]);
        // Eight spaces of 8 px per stop.
        assert_eq!(layout.cursor_to_x(0, 1), 64.0);
        assert_eq!(layout.cursor_to_x(0, 7), 112.0);
        assert_eq!(layout.cursor_to_x(0, 8), 128.0);
        assert_eq!(layout.cursor_to_x(0, 21), 232.0);
        // Hits go to the nearest boundary; past the end, the line's end.
        assert_eq!(layout.x_to_cursor(0, 66.0), 1);
        assert_eq!(layout.x_to_cursor(0, 125.0), 8);
        assert_eq!(layout.x_to_cursor(0, 1000.0), 21);
        assert_eq!(layout.x_to_cursor(0, -5.0), 0);
    }

    #[test]
    fn caret_snaps_to_graphemes() {
        if !hinted_reference() {
            crate::text::skip_test("Noto Mono with full hinting");
            return;
        }
        // e and a combining acute accent are one grapheme.
        let mut layout = TextLayout::new("e\u{301}t", &mono(), 1.0, true);
        lay_out(&mut layout, 0.0);
        assert_eq!(layout.cursor_to_x(0, 1), 8.0);
        assert_eq!(layout.cursor_to_x(0, 3), 8.0);
        assert_eq!(layout.x_to_cursor(0, 5.0), 3);
    }

    #[test]
    fn lines_have_their_own_widths_and_positions() {
        if !hinted_reference() {
            crate::text::skip_test("Noto Mono with full hinting");
            return;
        }
        let mut layout = TextLayout::new("    hanging indent for wrapped lines of code", &mono(), 1.0, true);
        layout.set_wrap(Wrap::WordOrAnywhere);
        layout.begin_layout();
        layout.create_line(200.0, PointF::default());
        // A hanging indent: the rest start four spaces in, narrower.
        while layout.create_line(168.0, PointF::new(32.0, 20.0 * layout.line_count() as f64)).is_some() {}
        layout.end_layout();
        assert!(layout.line_count() >= 2);
        assert_eq!(layout.line_at(1).position.x, 32.0);
        assert!(layout.line_at(1).natural_text_width <= 168.0 + 8.0 * 4.0);
        assert_eq!(layout.cursor_to_x(1, layout.line_at(1).text_start), 32.0);
        assert_eq!(layout.line_for_text_position(layout.line_at(1).text_start), 1);
        assert_eq!(layout.line_for_text_position(layout.text().len()), layout.line_count() - 1);
    }

    #[test]
    fn draws_formats_in_their_colours() {
        if !installed("Noto Mono") {
            crate::text::skip_test("Noto Mono");
            return;
        }
        let mut layout = TextLayout::new("red green", &mono(), 1.0, true);
        layout.set_default_color(Color::rgb(0x000000));
        layout.set_formats(vec![
            TextFormatRange { start: 0, length: 3, color: Some(Color::rgb(0xFF0000)), ..Default::default() },
            TextFormatRange {
                start: 4,
                length: 5,
                color: Some(Color::rgb(0x00A000)),
                underline: true,
                ..Default::default()
            },
        ]);
        lay_out(&mut layout, 0.0);
        let pixels = drawn(&mut layout, 100, 30);
        assert!(pixels.iter().any(|c| c[0] > 200 && c[1] < 80 && c[2] < 80));
        assert!(pixels.iter().any(|c| c[1] > 120 && c[0] < 80 && c[2] < 80));
    }

    // A heart asked for as emoji (U+2764 U+FE0F) comes from the colour emoji
    // font, though text fonts have a plain black heart.
    #[test]
    fn variation_selector_asks_for_emoji() {
        if !installed("Inter") || !emoji_installed() {
            crate::text::skip_test("Inter and a colour emoji font");
            return;
        }
        // Also where the character follows text the text font draws.
        let mut layout = TextLayout::new("a\u{2764}\u{FE0F}b", &FontSpec::new("Inter", 24.0), 1.0, true);
        layout.set_default_color(Color::rgb(0x000000));
        lay_out(&mut layout, 0.0);
        let pixels = drawn(&mut layout, 100, 40);
        assert!(pixels.iter().any(|c| c[0] > 180 && c[1] < 80 && c[2] < 80));
    }

    // Opaque colour glyphs keep the emoji's red whole in faint text, which
    // otherwise fades it with the letters.
    #[test]
    fn opaque_color_glyphs_ignore_the_text_alpha() {
        if !installed("Inter") || !emoji_installed() {
            crate::text::skip_test("Inter and a colour emoji font");
            return;
        }
        let reddest = |opaque: bool| {
            let mut layout = TextLayout::new("a\u{2764}\u{FE0F}b", &FontSpec::new("Inter", 24.0), 1.0, true);
            layout.set_default_color(Color::rgb(0x000000).with_alpha(0.2));
            layout.set_opaque_color_glyphs(opaque);
            lay_out(&mut layout, 0.0);
            drawn(&mut layout, 100, 40).iter().map(|c| i32::from(c[0]) - i32::from(c[1])).max().unwrap_or(0)
        };
        assert!(reddest(true) > 150);
        assert!(reddest(false) < 80);
    }

    // A mark the text font lacks (U+0335 after U+02C3, which Inter has)
    // moves its cluster to a font with both instead of drawing a
    // missing-glyph box.
    #[test]
    fn mark_takes_its_cluster_to_a_font_that_has_it() {
        if !installed("Inter") {
            crate::text::skip_test("Inter");
            return;
        }
        let ink = |text: &str| {
            let mut layout = TextLayout::new(text, &FontSpec::new("Inter", 24.0), 1.0, true);
            layout.set_default_color(Color::rgb(0x000000));
            lay_out(&mut layout, 0.0);
            drawn(&mut layout, 100, 40).iter().filter(|c| c[0] < 128).count()
        };
        let plain = ink("\u{02C3}");
        let marked = ink("\u{02C3}\u{0335}");
        assert!(plain > 0);
        assert!(marked < plain * 2);
    }

    #[test]
    fn code_lines_lay_out_quickly() {
        let line =
            "    for (std::size_t index = 0; index < values.size(); ++index) { total += values[index]; } // sum";
        let mut warm = TextLayout::new(line, &mono(), 1.0, true);
        lay_out(&mut warm, 0.0);
        let start = std::time::Instant::now();
        for _ in 0..200 {
            let mut layout = TextLayout::new(line, &mono(), 1.0, true);
            layout.set_tab_stop_distance(32.0);
            lay_out(&mut layout, 0.0);
        }
        let each = start.elapsed().as_secs_f64() * 1e6 / 200.0;
        println!("one {}-byte code line: {each:.1} us", line.len());
        let mut segment = String::new();
        while segment.len() < 1024 {
            segment += "lorem ipsum dolor sit amet, ";
        }
        segment.truncate(1024);
        let segment_start = std::time::Instant::now();
        let mut layout = TextLayout::new(segment, &mono(), 1.0, true);
        lay_out(&mut layout, 600.0);
        println!(
            "one 1024-byte segment wrapped: {:.2} ms ({} lines)",
            segment_start.elapsed().as_secs_f64() * 1e3,
            layout.line_count()
        );
        // Debug builds are several times slower than the C++ release build
        // this bound was set for.
        assert!(each < 5000.0);
    }

    // Code lines as an editor draws them: one layout per line, 2000 laid
    // out and then drawn at 1.5.
    #[test]
    fn code_lines_cost() {
        let font = system_fixed_font();
        let start = std::time::Instant::now();
        let mut layouts = Vec::new();
        for i in 0..2000 {
            let mut line = TextLayout::new(
                format!("    if (value_{i} > limit) {{ return compute(value, \"text\", 0x{}); }}", i * 31),
                &font,
                1.5,
                true,
            );
            line.set_formats(vec![
                TextFormatRange { start: 4, length: 2, color: Some(Color::from_argb(0xff0000ff)), bold: true, ..Default::default() },
                TextFormatRange { start: 30, length: 7, color: Some(Color::from_argb(0xff008000)), ..Default::default() },
            ]);
            line.begin_layout();
            line.create_line(780.0, PointF::default());
            line.end_layout();
            layouts.push(line);
        }
        let laid_out = start.elapsed().as_secs_f64() * 1e3;
        let info = skia_safe::ImageInfo::new_n32_premul((1200, 900), None);
        let mut surface = skia_safe::surfaces::raster(&info, None, None).unwrap();
        let start = std::time::Instant::now();
        {
            let mut painter = Painter::new(surface.canvas(), 1.5);
            for (i, layout) in layouts.iter_mut().take(600 / 18).enumerate() {
                layout.draw(&mut painter, PointF::new(0.0, i as f64 * 18.0));
            }
        }
        let drawn = start.elapsed().as_secs_f64() * 1e3;
        println!("code lines: 2000 laid out {laid_out:.2} ms, a screen drawn {drawn:.2} ms");
    }

    #[test]
    fn system_fixed_font_follows_the_theme() {
        let font = system_fixed_font();
        assert!(!font.family.is_empty());
        assert!(font.point_size > 0.0);
    }

    // A line takes the largest ascent and descent of the fonts it uses: CJK
    // through fallback sits lower under Noto Mono.
    #[test]
    fn lines_take_the_tallest_fonts_metrics() {
        if !installed("Noto Mono") {
            crate::text::skip_test("Noto Mono");
            return;
        }
        let cjk = TextContext::current().font_manager().match_family_style("Noto Sans CJK SC", FontStyle::default());
        for scale in [1.0, 1.5] {
            let metrics = FontMetrics::new(&mono(), scale, true);
            let mut latin = TextLayout::new("int main()", &mono(), scale, true);
            lay_out(&mut latin, 0.0);
            assert_eq!(latin.line_at(0).ascent, metrics.ascent_f(), "{scale}");
            assert_eq!(latin.line_at(0).descent, metrics.descent_f(), "{scale}");
            if cjk.is_none() {
                continue;
            }
            let mut mixed = TextLayout::new("int \u{4E2D}\u{6587} main()\nint main()", &mono(), scale, true);
            mixed.set_wrap(Wrap::WordOrAnywhere);
            mixed.begin_layout();
            mixed.create_line(80.0, PointF::default());
            mixed.create_line(1000.0, PointF::new(0.0, 20.0));
            mixed.end_layout();
            assert!(mixed.line_at(0).ascent >= metrics.ascent_f(), "{scale}");
            assert!(mixed.line_at(0).descent >= metrics.descent_f(), "{scale}");
            assert!(mixed.line_at(0).ascent + mixed.line_at(0).descent > metrics.height_f(), "{scale}");
            // The reference for the same text at scale 1: 15 and 4.
            if scale == 1.0 && hinted_reference() {
                assert_eq!(mixed.line_at(0).ascent, 15.0);
                assert_eq!(mixed.line_at(0).descent, 4.0);
            }
            assert_eq!(mixed.line_at(1).ascent, metrics.ascent_f(), "{scale}");
        }
    }

    #[test]
    fn right_to_left_runs_read_visually() {
        if !installed("Noto Mono") {
            crate::text::skip_test("Noto Mono");
            return;
        }
        // Hebrew after Latin: the caret at the Hebrew run's start stays
        // after the Latin, and the run's logical end lies at its left.
        let text = "ab \u{05E9}\u{05DC}\u{05D5}\u{05DD}";
        let mut layout = TextLayout::new(text, &mono(), 1.0, true);
        lay_out(&mut layout, 0.0);
        assert_eq!(layout.line_count(), 1);
        let start = layout.cursor_to_x(0, 3);
        let second = layout.cursor_to_x(0, 5);
        let end = layout.cursor_to_x(0, text.len());
        assert!(start > 0.0);
        assert_eq!(end, start);
        assert!(second > start, "{second} after {start}");
        // A hit just left of the run's right edge is before its first letter.
        assert_eq!(layout.x_to_cursor(0, layout.maximum_width() - 1.0), 3);
    }
}
