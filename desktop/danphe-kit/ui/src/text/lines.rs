// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A laid-out paragraph's lines as Danphe measures and draws them: each
//! line as tall as the ascent and descent of the fonts its glyphs use, each
//! glyph at its advance truncated to 26.6 fixed point (whole pixels where
//! metrics are hinted), baselines on whole device rows, and glyphs hinted
//! as fontconfig asks at whole scales and unhinted at fractional ones.
//! Subpixel text over translucent targets is blended per channel.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};

use skia_safe::font::Edging;
use skia_safe::textlayout::Paragraph;
use skia_safe::{
    AlphaType, Blender, Canvas, Color as SkColor, ColorType, Data, Font, FontHinting, GlyphId, IRect,
    ISize, Image, ImageInfo, M44, Paint, PixelGeometry, Point, Rect, RoundOut, RuntimeEffect, SamplingOptions,
    SurfaceProps, SurfacePropsFlags, TextBlob, TextBlobBuilder, Typeface, surfaces,
};

use super::context::TextContext;
use super::line_breaks::{break_attributes, utf16_with_offsets};
use crate::geometry::{PointF, RectF};

/// A line of a paragraph as Danphe places it, in logical pixels from the
/// paragraph's top: the greatest ascent and descent of the fonts its glyphs
/// use, fallback fonts included, and as tall as both rounded up.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct TextLineBox {
    pub top: f64,
    pub height: f64,
    pub ascent: f64,
}

/// How glyph advances are taken: rounded to whole pixels when metrics are
/// hinted, with absolute letter spacing added to each glyph's, the last
/// one's too.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct AdvanceRule {
    pub round: bool,
    pub letter_spacing: f64,
}

impl AdvanceRule {
    pub fn new(round: bool, letter_spacing: f64) -> AdvanceRule {
        AdvanceRule { round, letter_spacing }
    }
}

impl From<bool> for AdvanceRule {
    fn from(round: bool) -> Self {
        AdvanceRule { round, letter_spacing: 0.0 }
    }
}

/// The line boxes of a paragraph laid out at the logical pixel size, in
/// logical units. A line without glyphs takes `typeface`'s metrics.
pub fn text_line_boxes(
    paragraph: Option<&mut Paragraph>,
    typeface: Option<&Typeface>,
    pixel_size: f64,
    scale: f64,
    hinted_layout: bool,
) -> Vec<TextLineBox> {
    let context = TextContext::current();
    let count = paragraph.as_ref().map_or(0, |paragraph| paragraph.line_number()).max(1);
    let mut faces: Vec<Vec<Typeface>> = vec![Vec::new(); count];
    if let Some(paragraph) = paragraph {
        paragraph.visit(|line, info| {
            let Some(info) = info else { return };
            if info.count() == 0 || line >= count {
                return;
            }
            let face = info.font().typeface();
            let used = &mut faces[line];
            if !used.iter().any(|other| other.unique_id() == face.unique_id()) {
                used.push(face);
            }
        });
    }

    let mut lines = Vec::with_capacity(count);
    let mut top = 0.0;
    for used in &faces {
        let mut ascent: i64 = 0;
        let mut descent: i64 = 0;
        let mut add = |face: Option<&Typeface>| {
            let metrics = context.metrics(face, pixel_size, scale, hinted_layout);
            ascent = ascent.max((metrics.ascent * 64.0).round() as i64);
            descent = descent.max((metrics.descent * 64.0).round() as i64);
        };
        if used.is_empty() {
            add(typeface);
        }
        for face in used {
            add(Some(face));
        }
        // The 26.6 sum rounded up to whole pixels.
        let height = ((ascent + descent + 63) & -64) as f64 / 64.0;
        lines.push(TextLineBox { top, height, ascent: ascent as f64 / 64.0 });
        top += height;
    }
    lines
}

pub fn text_height(lines: &[TextLineBox]) -> f64 {
    lines.last().map_or(0.0, |line| line.top + line.height)
}

/// An advance in 26.6 fixed point, truncated.
fn truncated(advance: f64) -> f64 {
    (advance * 64.0).floor() / 64.0
}

/// A run of glyphs of one font on a line, at the paragraph's positions.
#[derive(Clone)]
struct GlyphRun {
    font: Font,
    glyphs: Vec<GlyphId>,
    /// From the paragraph's left, one per glyph.
    x: Vec<f64>,
    /// Where each glyph's cluster starts in the text.
    clusters: Vec<usize>,
    utf8_offset: usize,
    clip_right: f64,
}

/// A line's runs in visual order, each glyph with its truncated advance.
#[derive(Clone, Default)]
struct GlyphLine {
    runs: Vec<GlyphRun>,
    advances: Vec<Vec<f64>>,
    /// What alignment uses.
    advance: f64,
    /// The advance with the last glyph's overhang, which sizes the text.
    width: f64,
}

/// A paragraph's glyphs line by line at their truncated advances, for a
/// paragraph whose layout does not change.
#[derive(Clone, Default)]
pub struct LineGlyphs {
    lines: Vec<GlyphLine>,
}

impl LineGlyphs {
    pub fn new(paragraph: &mut Paragraph, rule: AdvanceRule) -> LineGlyphs {
        LineGlyphs { lines: glyph_lines(paragraph, rule) }
    }

    /// The widest line's width.
    pub fn natural_width(&self) -> f64 {
        self.lines.iter().map(|line| line.width).fold(0.0, f64::max)
    }

    /// Each line's width.
    pub fn line_widths(&self) -> Vec<f64> {
        self.lines.iter().map(|line| line.width).collect()
    }
}

/// The right bearing: the whole-pixel advance less the glyph's whole-pixel
/// right edge.
fn right_bearing(run_font: &Font, glyph: GlyphId, advance: f64) -> f64 {
    let mut font = run_font.clone();
    font.set_subpixel(false);
    font.set_hinting(FontHinting::None);
    font.set_linear_metrics(true);
    let mut bounds = [Rect::default()];
    font.get_bounds(&[glyph], &mut bounds, None);
    if bounds[0].is_empty() {
        return 0.0;
    }
    (advance + 0.5).floor() - f64::from(bounds[0].right.ceil())
}

fn glyph_lines(paragraph: &mut Paragraph, rule: AdvanceRule) -> Vec<GlyphLine> {
    let mut lines = vec![GlyphLine::default(); paragraph.line_number()];
    let count = lines.len();
    paragraph.visit(|line, info| {
        let Some(info) = info else { return };
        if info.count() == 0 || line >= count {
            return;
        }
        let origin = info.origin();
        let starts = info.utf8_starts();
        let run = GlyphRun {
            font: info.font().clone(),
            glyphs: info.glyphs().to_vec(),
            x: info.positions().iter().map(|position| f64::from(origin.x + position.x)).collect(),
            clusters: starts[..info.count()].iter().map(|&start| start as usize).collect(),
            utf8_offset: starts[0] as usize,
            // The run's clip, already from the paragraph's left.
            clip_right: f64::from(info.advance_x()),
        };
        lines[line].runs.push(run);
    });

    for line in &mut lines {
        line.runs.sort_by(|a, b| a.x[0].total_cmp(&b.x[0]));
        // Each glyph reaches to the next one, the last by its own advance.
        for r in 0..line.runs.len() {
            let run = &line.runs[r];
            let mut advances = Vec::with_capacity(run.glyphs.len());
            for i in 0..run.glyphs.len() {
                let advance = if i + 1 < run.glyphs.len() {
                    run.x[i + 1] - run.x[i]
                } else if let Some(next) = line.runs.get(r + 1) {
                    next.x[0] - run.x[i]
                } else {
                    let mut width = [0.0f32];
                    run.font.get_widths(&[run.glyphs[i]], &mut width);
                    f64::from(width[0])
                };
                let advance = truncated(advance);
                // Spacing comes on top of the glyph's own advance, after
                // rounding.
                let advance = if rule.round { (advance + 0.5).floor() } else { advance } + rule.letter_spacing;
                line.width += advance;
                advances.push(advance);
            }
            line.advances.push(advances);
        }
        line.advance = line.width;
        // The width counts the last glyph's overhang past its advance.
        if let (Some(last), Some(advances)) = (line.runs.last(), line.advances.last()) {
            if let (Some(&glyph), Some(&advance)) = (last.glyphs.last(), advances.last()) {
                let bearing = right_bearing(&last.font, glyph, advance);
                if bearing < 0.0 {
                    line.width -= bearing;
                }
            }
        }
    }
    lines
}

/// The widest line's advance: each glyph's design advance truncated to
/// 26.6, kerning included, rounded to whole pixels when metrics are hinted,
/// and the last glyph's overhang.
pub fn natural_width(paragraph: &mut Paragraph, rule: AdvanceRule) -> f64 {
    LineGlyphs::new(paragraph, rule).natural_width()
}

/// Each line's width, as [`natural_width`] measures it.
pub fn line_widths(paragraph: &mut Paragraph, rule: AdvanceRule) -> Vec<f64> {
    LineGlyphs::new(paragraph, rule).line_widths()
}

/// How lines wrap: not at all, at word boundaries, at any character, or at
/// word boundaries and at any character where a word does not fit.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LineWrap {
    None,
    Word,
    Anywhere,
    WordOrAnywhere,
}

/// A glyph cluster in text order, with what line breaking asks of the
/// characters it starts at.
#[derive(Copy, Clone, Default)]
struct Cluster {
    start: usize,
    advance: f64,
    /// Its run, by line and run index, in the glyph lines it came from.
    run: Option<(usize, usize)>,
    last_glyph: GlyphId,
    last_advance: f64,
    space: bool,
    line_break: bool,
    separator: bool,
}

impl Cluster {
    fn at(start: usize) -> Cluster {
        Cluster { start, ..Cluster::default() }
    }

    fn has_glyph(&self) -> bool {
        self.run.is_some()
    }
}

/// A line feed, or U+2028 or U+2029 with a byte after it.
fn is_separator(text: &[u8], offset: usize) -> bool {
    if offset >= text.len() {
        return false;
    }
    if text[offset] == b'\n' {
        return true;
    }
    offset + 2 < text.len()
        && text[offset] == 0xE2
        && text[offset + 1] == 0x80
        && matches!(text[offset + 2], 0xA8 | 0xA9)
}

fn clusters_of(lines: &[GlyphLine], text: &str) -> Vec<Cluster> {
    let bytes = text.as_bytes();
    let mut clusters: Vec<Cluster> = Vec::new();
    for (l, line) in lines.iter().enumerate() {
        for (r, run) in line.runs.iter().enumerate() {
            for (i, &glyph) in run.glyphs.iter().enumerate() {
                let advance = line.advances[r][i];
                if clusters.last().is_none_or(|cluster| cluster.start != run.clusters[i]) {
                    clusters.push(Cluster::at(run.clusters[i]));
                }
                let cluster = clusters.last_mut().expect("just pushed");
                cluster.advance += advance;
                cluster.run = Some((l, r));
                cluster.last_glyph = glyph;
                cluster.last_advance = advance;
            }
        }
    }
    // Separators end lines whether or not they have glyphs of their own.
    let separators: Vec<Cluster> = (0..bytes.len()).filter(|&i| is_separator(bytes, i)).map(Cluster::at).collect();
    // Left-to-right text comes in order already; ties keep glyphs first.
    if !clusters.windows(2).all(|pair| pair[0].start <= pair[1].start) {
        clusters.sort_by_key(|cluster| cluster.start);
    }
    let mut ordered = Vec::with_capacity(clusters.len() + separators.len());
    let (mut a, mut b) = (clusters.into_iter().peekable(), separators.into_iter().peekable());
    loop {
        let take_a = match (a.peek(), b.peek()) {
            (Some(x), Some(y)) => x.start <= y.start,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        ordered.push(if take_a { a.next() } else { b.next() }.expect("peeked"));
    }
    let mut merged: Vec<Cluster> = Vec::with_capacity(ordered.len());
    for cluster in ordered {
        if let Some(last) = merged.last_mut() {
            if last.start == cluster.start {
                if cluster.has_glyph() {
                    *last = cluster;
                }
                continue;
            }
        }
        merged.push(cluster);
    }

    // The break attributes, at the UTF-16 position of each cluster.
    let (utf16, utf16_at) = utf16_with_offsets(text);
    let attributes = break_attributes(&utf16);
    for cluster in &mut merged {
        let position = utf16_at[cluster.start.min(text.len())];
        cluster.separator = is_separator(bytes, cluster.start);
        cluster.space = !cluster.separator && attributes.breakable_space[position];
        cluster.line_break = attributes.line_break[position];
        if cluster.separator {
            cluster.advance = 0.0;
        }
    }
    merged
}

/// One line being filled with clusters.
struct LineFill<'a> {
    clusters: &'a [Cluster],
    lines: &'a [GlyphLine],
    width: f64,
    manual_wrap: bool,
    line_width: f64,
    line_length: usize,
    tmp_width: f64,
    tmp_length: usize,
    space_width: f64,
    space_length: usize,
    /// The overhang of the glyph ending the line, once known.
    right_bearing: Option<f64>,
}

impl LineFill<'_> {
    fn bearing_of(&self, index: isize) -> f64 {
        if index < 0 {
            return 0.0;
        }
        let cluster = &self.clusters[index as usize];
        let Some((l, r)) = cluster.run else { return 0.0 };
        right_bearing(&self.lines[l].runs[r].font, cluster.last_glyph, cluster.last_advance).min(0.0)
    }

    fn negative_bearing(&self) -> f64 {
        self.right_bearing.map_or(0.0, |bearing| -bearing)
    }

    /// Whether what is pending overflows the line; when not, it joins it.
    fn full(&mut self) -> bool {
        let new_width = self.line_width + self.tmp_width + self.space_width + self.negative_bearing();
        if self.line_length > 0 && !self.manual_wrap && new_width > self.width {
            return true;
        }
        self.line_width += self.tmp_width + self.space_width;
        self.line_length += self.tmp_length + self.space_length;
        self.tmp_width = 0.0;
        self.space_width = 0.0;
        self.tmp_length = 0;
        self.space_length = 0;
        false
    }
}

/// Fills one line from the cluster that starts it: the cluster the next line
/// starts at, and the line's width.
fn layout_line(
    clusters: &[Cluster],
    lines: &[GlyphLine],
    from: usize,
    width: f64,
    manual_wrap: bool,
    break_any: bool,
) -> (usize, f64) {
    let count = clusters.len();
    let mut fill = LineFill {
        clusters,
        lines,
        width,
        manual_wrap,
        line_width: 0.0,
        line_length: 0,
        tmp_width: 0.0,
        tmp_length: 0,
        space_width: 0.0,
        space_length: 0,
        right_bearing: None,
    };
    let mut white_space_or_object = true;
    let mut previous_glyph: isize = -1;
    let mut k = from;
    loop {
        if k >= count {
            fill.full();
            break;
        }
        fill.right_bearing = None;
        let cluster = clusters[k];
        if cluster.separator {
            white_space_or_object = true;
            fill.tmp_length += 1;
            k += 1;
            fill.right_bearing = Some(fill.bearing_of(previous_glyph));
            fill.line_width += fill.tmp_width;
            fill.line_length += fill.tmp_length;
            fill.tmp_width = 0.0;
            fill.tmp_length = 0;
            break;
        }
        if cluster.space {
            if k > 0 && !clusters[k - 1].space {
                previous_glyph = k as isize - 1;
            }
            white_space_or_object = true;
            while k < count && clusters[k].space {
                fill.space_width += clusters[k].advance;
                fill.space_length += 1;
                k += 1;
            }
            continue;
        }
        if !manual_wrap && fill.space_width > width {
            break;
        }
        white_space_or_object = false;
        if k == 0 || previous_glyph < 0 || !clusters[k - 1].space {
            previous_glyph = k as isize - 1;
        }
        let mut boundary = false;
        loop {
            fill.tmp_width += clusters[k].advance;
            fill.tmp_length += 1;
            k += 1;
            if k >= count || clusters[k].space || clusters[k].line_break || clusters[k].separator {
                boundary = true;
                break;
            }
            if break_any {
                break;
            }
        }
        if boundary || break_any {
            let previous_bearing = fill.right_bearing;
            fill.right_bearing = Some(fill.bearing_of(k as isize - 1));
            if fill.full() {
                fill.right_bearing = Some(previous_bearing.unwrap_or_else(|| fill.bearing_of(previous_glyph)));
                break;
            }
        }
        previous_glyph = k as isize - 1;
    }

    if fill.right_bearing.is_none() && !white_space_or_object && k > 0 {
        fill.right_bearing = Some(fill.bearing_of(k as isize - 1));
    }
    let mut text_width = fill.line_width + fill.negative_bearing();
    if fill.line_length == 0 {
        text_width += fill.tmp_width;
        fill.line_length += fill.tmp_length;
    }
    (from + fill.line_length + fill.space_length, text_width)
}

/// Where each line of the text starts at the width, by the truncated
/// advances and Danphe's line break opportunities: UTF-8 offsets, the first
/// 0. The paragraph holds the text laid out at an unbounded width.
pub fn line_starts(unbounded: &mut Paragraph, text: &str, width: f64, wrap: LineWrap, rule: AdvanceRule) -> Vec<usize> {
    let mut starts = vec![0];
    let glyphs = glyph_lines(unbounded, rule);
    let clusters = clusters_of(&glyphs, text);
    let manual_wrap = wrap == LineWrap::None;
    let mut from = 0;
    while from < clusters.len() {
        let (mut next, text_width) =
            layout_line(&clusters, &glyphs, from, width, manual_wrap, wrap == LineWrap::Anywhere);
        // A word wider than the line starts it and breaks anywhere.
        if wrap == LineWrap::WordOrAnywhere && text_width > width {
            next = layout_line(&clusters, &glyphs, from, width, manual_wrap, true).0;
        }
        next = next.max(from + 1);
        if next >= clusters.len() {
            // A separator at the very end leaves an empty last line.
            if clusters.last().is_some_and(|cluster| cluster.separator) {
                starts.push(text.len());
            }
            break;
        }
        starts.push(clusters[next].start);
        from = next;
    }
    starts
}

/// Subpixel text, also on translucent targets: the glyph's per-channel
/// coverage m, times the text's alpha, mixes the text colour over the
/// target, and the alpha takes the average coverage.
const SUBPIXEL_BLEND: &str = r"
uniform half4 color;
half4 main(half4 src, half4 dst) {
    half3 m = src.rgb * color.a;
    half average = (src.r + src.g + src.b) / 3 * color.a;
    return half4(color.rgb * m + dst.rgb * (1 - m), average + dst.a * (1 - average));
}
";

fn subpixel_blender(color: SkColor) -> Option<Blender> {
    thread_local! {
        static EFFECT: Option<RuntimeEffect> = RuntimeEffect::make_for_blender(SUBPIXEL_BLEND, None)
            .map_err(|error| eprintln!("danphe-ui: {error}"))
            .ok();
    }
    let value = [
        f32::from(color.r()) / 255.0,
        f32::from(color.g()) / 255.0,
        f32::from(color.b()) / 255.0,
        f32::from(color.a()) / 255.0,
    ];
    let bytes: Vec<u8> = value.iter().flat_map(|v| v.to_ne_bytes()).collect();
    EFFECT.with(|effect| effect.as_ref()?.make_blender(Data::new_copy(&bytes), None))
}

/// Whether the canvas may be translucent under text: it has no pixel
/// geometry, or it is the canvas of a window with a transparent background.
fn translucent_target(context: &TextContext, canvas: &Canvas) -> bool {
    canvas.base_props().pixel_geometry() == PixelGeometry::Unknown || context.transparent_window()
}

/// Whether glyphs go through the subpixel blend: the fonts ask for subpixel
/// edging, but the target is translucent, where Skia would draw them grey
/// or, given a pixel geometry, with opaque edges.
fn draws_subpixel_blended(context: &TextContext, canvas: &Canvas, edging: Edging) -> bool {
    edging == Edging::SubpixelAntiAlias
        && context.translucent_subpixel()
        && translucent_target(context, canvas)
        && context.pixel_geometry() != PixelGeometry::Unknown
}

/// Subpixel glyphs Skia would draw itself on a translucent target go
/// greyscale: its subpixel masks assume an opaque target.
fn greyscale_on_translucent(context: &TextContext, canvas: &Canvas, font: &mut Font) {
    if font.edging() == Edging::SubpixelAntiAlias && translucent_target(context, canvas) {
        font.set_edging(Edging::AntiAlias);
    }
}

/// Whether the canvas draws at a fractional device scale.
fn canvas_draws_unhinted(canvas: &Canvas) -> bool {
    let matrix = canvas.local_to_device_as_3x3();
    matrix.is_scale_translate() && TextContext::draws_unhinted(f64::from(matrix.scale_y()))
}

/// Unhinted at quarter-pixel positions at a fractional scale; at a whole
/// scale hinted as fontconfig asks, on whole pixels when that hints
/// horizontally too.
fn hint_for(context: &TextContext, font: &mut Font, unhinted: bool) {
    if unhinted {
        font.set_hinting(FontHinting::None);
        font.set_subpixel(true);
        font.set_baseline_snap(true);
        return;
    }
    let hinting = context.fontconfig_hinting();
    font.set_hinting(hinting);
    if matches!(hinting, FontHinting::Normal | FontHinting::Full) {
        font.set_subpixel(false);
    }
}

/// Glyphs of one font at positions from a common origin, as a text blob
/// holds them.
#[derive(Clone, Debug, PartialEq)]
pub struct PositionedRun {
    pub font: Font,
    pub glyphs: Vec<GlyphId>,
    pub positions: Vec<Point>,
}

fn make_blob(runs: &[PositionedRun]) -> Option<TextBlob> {
    let mut builder = TextBlobBuilder::new();
    for run in runs {
        let count = run.glyphs.len().min(run.positions.len());
        if count == 0 {
            continue;
        }
        let (glyphs, points) = builder.alloc_run_pos(&run.font, count, None);
        glyphs.copy_from_slice(&run.glyphs[..count]);
        points.copy_from_slice(&run.positions[..count]);
    }
    builder.make()
}

/// What a coverage image was rasterised from.
struct CoverageEntry {
    hash: u64,
    runs: Vec<PositionedRun>,
    matrix: [f32; 16],
    origin: Point,
    size: ISize,
    geometry: PixelGeometry,
    image: Image,
}

/// Coverage of recently drawn runs, most recent first: text painted again
/// as it was is blended from the image it had instead of being rasterised
/// again.
#[derive(Default)]
struct CoverageCache {
    entries: VecDeque<CoverageEntry>,
    bytes: usize,
    /// Lookups since the last hit: text that moves by fractions of a pixel
    /// every frame never hits, and is only sampled once this many missed.
    misses: u32,
}

const COVERAGE_CACHE_BYTES: usize = 4 << 20;
const COVERAGE_CACHE_ENTRIES: usize = 512;
const COVERAGE_MISSES_BEFORE_SAMPLING: u32 = 256;
const COVERAGE_SAMPLING: u32 = 16;

thread_local! {
    static COVERAGE: RefCell<CoverageCache> = RefCell::default();
}

/// Forgets the coverage kept for subpixel text over translucent targets, as
/// after a change of theme, font or scale.
pub fn clear_subpixel_coverage() {
    COVERAGE.with(|cache| *cache.borrow_mut() = CoverageCache::default());
}

fn coverage_hash(
    runs: &[PositionedRun],
    matrix: &[f32; 16],
    origin: Point,
    size: ISize,
    geometry: PixelGeometry,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    for run in runs {
        run.font.typeface().unique_id().hash(&mut hasher);
        run.font.size().to_bits().hash(&mut hasher);
        run.glyphs.hash(&mut hasher);
        for position in &run.positions {
            position.x.to_bits().hash(&mut hasher);
            position.y.to_bits().hash(&mut hasher);
        }
    }
    for value in matrix {
        value.to_bits().hash(&mut hasher);
    }
    origin.x.to_bits().hash(&mut hasher);
    origin.y.to_bits().hash(&mut hasher);
    size.width.hash(&mut hasher);
    size.height.hash(&mut hasher);
    (geometry as i32).hash(&mut hasher);
    hasher.finish()
}

impl CoverageCache {
    fn find(
        &mut self,
        hash: u64,
        runs: &[PositionedRun],
        matrix: &[f32; 16],
        origin: Point,
        size: ISize,
        geometry: PixelGeometry,
    ) -> Option<Image> {
        let index = self.entries.iter().position(|entry| {
            entry.hash == hash
                && entry.matrix == *matrix
                && entry.origin == origin
                && entry.size == size
                && entry.geometry == geometry
                && entry.runs == runs
        })?;
        let entry = self.entries.remove(index)?;
        let image = entry.image.clone();
        self.entries.push_front(entry);
        self.misses = 0;
        Some(image)
    }

    fn keep(&mut self, entry: CoverageEntry) {
        self.misses += 1;
        if self.misses >= COVERAGE_MISSES_BEFORE_SAMPLING && self.misses % COVERAGE_SAMPLING != 0 {
            return;
        }
        if let Some(index) = self.entries.iter().position(|old| old.hash == entry.hash) {
            if let Some(old) = self.entries.remove(index) {
                self.bytes -= old.image.image_info().compute_min_byte_size();
            }
        }
        self.bytes += entry.image.image_info().compute_min_byte_size();
        self.entries.push_front(entry);
        while self.entries.len() > 1
            && (self.bytes > COVERAGE_CACHE_BYTES || self.entries.len() > COVERAGE_CACHE_ENTRIES)
        {
            if let Some(oldest) = self.entries.pop_back() {
                self.bytes -= oldest.image.image_info().compute_min_byte_size();
            }
        }
    }
}

/// The runs' per-channel coverage, white subpixel text on opaque black with
/// fontconfig's pixel geometry, blended into the canvas at whole device
/// pixels through the subpixel blend.
fn draw_subpixel_blended(
    context: &TextContext,
    canvas: &Canvas,
    runs: &[PositionedRun],
    origin: Point,
    color: SkColor,
) {
    let Some(blob) = make_blob(runs) else { return };
    let matrix = canvas.local_to_device_as_3x3();
    let (bounds, _) = matrix.map_rect(blob.bounds().with_offset(origin));
    let whole: IRect = bounds.round_out();
    let whole = whole.with_outset((1, 1));
    let Some(clip) = canvas.device_clip_bounds() else { return };
    let Some(device) = IRect::intersect(&whole, &clip) else { return };
    let geometry = context.pixel_geometry();

    // As translate() and concat() would make it on the coverage canvas.
    let mut coverage_matrix = M44::new_identity();
    if device.left != 0 || device.top != 0 {
        coverage_matrix.pre_translate(-device.left as f32, -device.top as f32, None);
    }
    if !matrix.is_identity() {
        coverage_matrix.pre_concat(&M44::from(&matrix));
    }
    let mut matrix_values = [0.0f32; 16];
    coverage_matrix.get_col_major(&mut matrix_values);

    // Only runs the clip leaves whole: where the image starts decides how the
    // glyph positions round.
    let cacheable =
        device == whole && i64::from(whole.width()) * i64::from(whole.height()) <= (COVERAGE_CACHE_BYTES / 16) as i64;
    let hash = cacheable.then(|| coverage_hash(runs, &matrix_values, origin, device.size(), geometry));
    let cached = hash.and_then(|hash| {
        COVERAGE.with(|cache| {
            cache.borrow_mut().find(hash, runs, &matrix_values, origin, device.size(), geometry)
        })
    });

    let image = match cached {
        Some(image) => image,
        None => {
            let info = ImageInfo::new(device.size(), ColorType::N32, AlphaType::Opaque, None);
            let properties = SurfaceProps::new_with_text_properties(SurfacePropsFlags::empty(), geometry, 0.0, 1.0);
            // On the CPU on every path: the raster backend's LCD masks are the
            // pixel reference.
            let Some(mut surface) = surfaces::raster(&info, None, Some(&properties)) else { return };
            let coverage = surface.canvas();
            coverage.clear(SkColor::BLACK);
            coverage.set_matrix(&coverage_matrix);
            let mut white = Paint::default();
            white.set_anti_alias(true);
            white.set_color(SkColor::WHITE);
            coverage.draw_text_blob(&blob, origin, &white);
            let image = surface.image_snapshot();
            if let Some(hash) = hash {
                let entry = CoverageEntry {
                    hash,
                    runs: runs.to_vec(),
                    matrix: matrix_values,
                    origin,
                    size: device.size(),
                    geometry,
                    image: image.clone(),
                };
                COVERAGE.with(|cache| cache.borrow_mut().keep(entry));
            }
            image
        }
    };

    let Some(blender) = subpixel_blender(color) else { return };
    let mut paint = Paint::default();
    paint.set_blender(blender);
    canvas.save();
    canvas.reset_matrix();
    canvas.draw_image_with_sampling_options(
        &image,
        Point::new(device.left as f32, device.top as f32),
        SamplingOptions::default(),
        Some(&paint),
    );
    canvas.restore();
}

/// Draws runs of positioned glyphs as paragraphs' glyphs are drawn: subpixel
/// runs on a translucent target through the subpixel blend when the window
/// allows it, else greyscale.
pub fn draw_runs_for_target(canvas: &Canvas, runs: &[PositionedRun], origin: Point, paint: &Paint) {
    let context = TextContext::current();
    let subpixel = runs.iter().any(|run| run.font.edging() == Edging::SubpixelAntiAlias);
    if subpixel && draws_subpixel_blended(&context, canvas, Edging::SubpixelAntiAlias) {
        draw_subpixel_blended(&context, canvas, runs, origin, paint.color());
        return;
    }
    let grey;
    let runs = if subpixel && translucent_target(&context, canvas) {
        grey = runs
            .iter()
            .map(|run| {
                let mut run = run.clone();
                greyscale_on_translucent(&context, canvas, &mut run.font);
                run
            })
            .collect::<Vec<_>>();
        &grey[..]
    } else {
        runs
    };
    if let Some(blob) = make_blob(runs) {
        canvas.draw_text_blob(&blob, origin, paint);
    }
}

/// Paints the paragraph as Skia paints it, its top left at (`x`, `y`) in
/// the canvas's coordinates, each run of glyphs hinted for the target (at a
/// fractional scale unhinted) and drawn through the subpixel blend on a
/// translucent target, else greyscale there. `color` gives the colour of
/// the run starting at a UTF-8 offset. Skia's own painting draws the
/// decorations, when `decorations` is set, from a twin of the paragraph
/// whose glyphs are transparent.
pub fn paint_paragraph(
    canvas: &Canvas,
    paragraph: &mut Paragraph,
    x: f64,
    y: f64,
    color: &dyn Fn(usize) -> SkColor,
    decorations: Option<&Paragraph>,
) {
    let context = TextContext::current();
    let unhinted = canvas_draws_unhinted(canvas);
    let mut records: Vec<(Point, PositionedRun, SkColor)> = Vec::new();
    paragraph.visit(|_, info| {
        let Some(info) = info else { return };
        if info.count() == 0 {
            return;
        }
        let mut font = info.font().clone();
        hint_for(&context, &mut font, unhinted);
        let start = info.utf8_starts().first().copied().unwrap_or(0) as usize;
        let run = PositionedRun { font, glyphs: info.glyphs().to_vec(), positions: info.positions().to_vec() };
        records.push((info.origin(), run, color(start)));
    });
    let blended = draws_subpixel_blended(&context, canvas, context.edging());
    for (origin, mut run, run_color) in records {
        let point = Point::new(x as f32 + origin.x, y as f32 + origin.y);
        if blended {
            draw_subpixel_blended(&context, canvas, std::slice::from_ref(&run), point, run_color);
            continue;
        }
        greyscale_on_translucent(&context, canvas, &mut run.font);
        if let Some(blob) = make_blob(std::slice::from_ref(&run)) {
            let mut paint = Paint::default();
            paint.set_color(run_color);
            canvas.draw_text_blob(&blob, point, &paint);
        }
    }
    if let Some(twin) = decorations {
        twin.paint(canvas, Point::new(x as f32, y as f32));
    }
}

/// Draws the glyphs on the boxes' baselines at their truncated advances,
/// offset in logical pixels, on a canvas that maps logical pixels to device
/// ones. `color` gives the colour at each run's UTF-8 offset. Lines start at
/// the left of a paragraph laid out left aligned; `align` 0, 0.5 or 1 places
/// each within `width` by its advance, overhang left out. Glyphs are
/// greyscale without `subpixel`, whatever fontconfig asks for.
#[allow(clippy::too_many_arguments)]
pub fn paint_text_lines(
    canvas: &Canvas,
    glyphs: &LineGlyphs,
    lines: &[TextLineBox],
    offset: PointF,
    width: f64,
    align: f64,
    color: &dyn Fn(usize) -> SkColor,
    subpixel: bool,
) {
    let context = TextContext::current();
    let unhinted = canvas_draws_unhinted(canvas);
    // The clip's rows in logical pixels: lines whose glyphs cannot reach it
    // are skipped, with two line heights of room for ink past the box.
    let mut clip_top = f64::MIN;
    let mut clip_bottom = f64::MAX;
    let total = canvas.local_to_device_as_3x3();
    if total.is_scale_translate() && total.scale_y() > 0.0 {
        let clip = canvas.device_clip_bounds().unwrap_or_default();
        clip_top = f64::from((clip.top as f32 - total.translate_y()) / total.scale_y());
        clip_bottom = f64::from((clip.bottom as f32 - total.translate_y()) / total.scale_y());
    }
    for (line, line_box) in glyphs.lines.iter().zip(lines) {
        if line.runs.is_empty() {
            continue;
        }
        let room = 2.0 * line_box.height;
        if offset.y + line_box.top + line_box.height + room < clip_top || offset.y + line_box.top - room > clip_bottom
        {
            continue;
        }
        // Aligned by the line's advance, without the overhang.
        let mut pen = line.runs[0].x[0] + (width - line.advance) * align;
        let mut logical_baseline = offset.y + line_box.top + line_box.ascent;
        if total.is_scale_translate() && total.scale_y() > 0.0 {
            // On the nearest device row, a half to the row below; float noise
            // in the mapping must not flip a half upwards.
            let scale_y = f64::from(total.scale_y());
            let translate_y = f64::from(total.translate_y());
            let device = logical_baseline * scale_y + translate_y;
            logical_baseline = ((device + 0.5 + 1e-3).floor() - translate_y) / scale_y;
        }
        let baseline = logical_baseline as f32;
        for (r, run) in line.runs.iter().enumerate() {
            let run_start = pen;
            let mut font = run.font.clone();
            if !subpixel && font.edging() == Edging::SubpixelAntiAlias {
                font.set_edging(Edging::AntiAlias);
            }
            hint_for(&context, &mut font, unhinted);
            let blended = draws_subpixel_blended(&context, canvas, font.edging());
            if !blended {
                greyscale_on_translucent(&context, canvas, &mut font);
            }
            // Each glyph's pen position from the run's start.
            let mut positions = Vec::with_capacity(run.glyphs.len());
            for advance in &line.advances[r] {
                positions.push((pen - run_start) as f32);
                pen += advance;
            }
            // Runs end where the paragraph cuts them, as at an ellipsis: the
            // glyphs it places before its clip, whole.
            let visible = run.x.iter().take_while(|&&x| x < run.clip_right - 1e-3).count();
            // A run is one font; its colours may change within it.
            let mut begin = 0;
            while begin < visible {
                let segment_color = color(run.clusters.get(begin).copied().unwrap_or(run.utf8_offset));
                let mut end = begin + 1;
                while end < visible && color(run.clusters[end]) == segment_color {
                    end += 1;
                }
                let segment = [PositionedRun {
                    font: font.clone(),
                    glyphs: run.glyphs[begin..end].to_vec(),
                    positions: positions[begin..end].iter().map(|&x| Point::new(x, 0.0)).collect(),
                }];
                begin = end;
                let origin = Point::new((offset.x + run_start) as f32, baseline);
                if blended {
                    draw_subpixel_blended(&context, canvas, &segment, origin, segment_color);
                } else if let Some(blob) = make_blob(&segment) {
                    let mut paint = Paint::default();
                    paint.set_anti_alias(true);
                    paint.set_color(segment_color);
                    canvas.draw_text_blob(&blob, origin, &paint);
                }
            }
        }
    }
}

/// Where a paragraph's text went, for carets, selections and hit tests:
/// every line's UTF-8 range and the x of each cluster as drawn.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextGeometry {
    pub lines: Vec<GeometryLine>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GeometryLine {
    pub start: usize,
    /// Before a line break.
    pub end: usize,
    /// Cluster starts and the line's end, by offset, with their x.
    pub stops: Vec<(usize, f64)>,
}

impl TextGeometry {
    pub fn line_of(&self, offset: usize) -> usize {
        for (l, line) in self.lines.iter().enumerate() {
            // At a soft break the caret goes to the next line's start.
            let next_starts_later = self.lines.get(l + 1).is_none_or(|next| next.start > offset);
            if offset < line.end || (offset == line.end && next_starts_later) {
                return l;
            }
        }
        self.lines.len().saturating_sub(1)
    }

    /// The caret's x at the offset, on its line.
    pub fn x(&self, offset: usize) -> f64 {
        let line = &self.lines[self.line_of(offset)];
        let mut result = line.stops[0].1;
        for &(stop, x) in &line.stops {
            if stop > offset {
                break;
            }
            result = x;
        }
        result
    }

    /// The cluster boundary nearest to x on the line.
    pub fn offset_at(&self, line: usize, x: f64) -> usize {
        let stops = &self.lines[line.min(self.lines.len() - 1)].stops;
        for pair in stops.windows(2) {
            if x < (pair[0].1 + pair[1].1) / 2.0 {
                return pair[0].0;
            }
        }
        stops[stops.len() - 1].0
    }
}

/// UTF-16 offsets into UTF-8 ones, walking on from the last offset asked
/// for while they grow, so a paragraph's lines cost one pass.
struct Utf8Offsets<'a> {
    text: &'a [u8],
    index: usize,
    units: usize,
}

impl<'a> Utf8Offsets<'a> {
    fn new(text: &'a str) -> Self {
        Utf8Offsets { text: text.as_bytes(), index: 0, units: 0 }
    }

    fn at(&mut self, utf16: usize) -> usize {
        if utf16 < self.units {
            self.index = 0;
            self.units = 0;
        }
        while self.index < self.text.len() {
            let byte = self.text[self.index];
            if byte & 0xC0 == 0x80 {
                self.index += 1;
                continue;
            }
            if self.units >= utf16 {
                break;
            }
            self.units += if byte >= 0xF0 { 2 } else { 1 };
            self.index += 1;
        }
        self.index
    }
}

/// The geometry of a paragraph whose text is `text`, as drawn with `glyphs`.
pub fn text_geometry(paragraph: &Paragraph, glyphs: &LineGlyphs, text: &str, width: f64, align: f64) -> TextGeometry {
    let mut geometry = TextGeometry::default();
    let metrics = paragraph.get_line_metrics();
    let mut starts = Utf8Offsets::new(text);
    let mut ends = Utf8Offsets::new(text);
    let bytes = text.as_bytes();
    for (l, metric) in metrics.iter().enumerate() {
        let (start, end) = (starts.at(metric.start_index), ends.at(metric.end_index));
        let mut line = GeometryLine { start, end, stops: Vec::new() };
        // A line's start leaves out the spaces a soft break left; keep them.
        if let Some(previous) = geometry.lines.last() {
            if previous.end < bytes.len() && bytes[previous.end] != b'\n' {
                line.start = line.start.min(previous.end);
            }
        }
        let mut pen;
        match glyphs.lines.get(l).filter(|glyph_line| !glyph_line.runs.is_empty()) {
            Some(glyph_line) => {
                pen = glyph_line.runs[0].x[0] + (width - glyph_line.advance) * align;
                for (run, advances) in glyph_line.runs.iter().zip(&glyph_line.advances) {
                    for (&cluster, advance) in run.clusters.iter().zip(advances) {
                        if line.stops.last().is_none_or(|&(last, _)| last < cluster) {
                            line.stops.push((cluster, pen));
                        }
                        pen += advance;
                    }
                }
            }
            None => pen = width * align,
        }
        // Spaces at a soft break have no glyphs; they end where the text does.
        if line.stops.last().is_none_or(|&(last, _)| last < line.end) {
            line.stops.push((line.end, pen));
        }
        if line.stops[0].0 > line.start {
            let first_x = line.stops[0].1;
            line.stops.insert(0, (line.start, first_x));
        }
        geometry.lines.push(line);
    }
    if geometry.lines.is_empty() {
        geometry.lines.push(GeometryLine { start: 0, end: 0, stops: vec![(0, width * align)] });
    }
    geometry
}

/// A pen position as the bounding rects take it: the glyph's x in 26.6,
/// truncated, in single precision.
fn pen_of(origin: Point, position: Point) -> f64 {
    f64::from(((origin.x + position.x) * 64.0).floor() / 64.0)
}

/// The ink bounds of the paragraph's first line, from the origin of its
/// baseline: whole-pixel glyph boxes at the truncated advances, hinted only
/// where metrics are.
pub fn tight_bounding_rect(paragraph: &mut Paragraph, pixel_size: f64, scale: f64, hinted_layout: bool) -> RectF {
    let hinted = TextContext::current().hints_glyph_metrics(scale, hinted_layout);
    let (mut left, mut top, mut right, mut bottom) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    paragraph.visit(|line, info| {
        let Some(info) = info else { return };
        if line != 0 {
            return;
        }
        let mut font = info.font().clone();
        font.set_size(pixel_size as f32);
        font.set_subpixel(false);
        font.set_hinting(if hinted { FontHinting::Full } else { FontHinting::None });
        font.set_linear_metrics(!hinted);
        let mut bounds = vec![Rect::default(); info.count()];
        font.get_bounds(info.glyphs(), &mut bounds, None);
        for (bounds, &position) in bounds.iter().zip(info.positions()) {
            if bounds.is_empty() {
                continue;
            }
            let pen = pen_of(info.origin(), position);
            let x = pen + f64::from(bounds.left.floor());
            let width = f64::from(bounds.right.ceil() - bounds.left.floor());
            let y = f64::from(bounds.top.floor());
            let height = f64::from(bounds.bottom.ceil() - bounds.top.floor());
            left = left.min(x);
            top = top.min(y);
            right = right.max(x.ceil() + width);
            bottom = bottom.max(y + height);
        }
    });
    if left > right {
        return RectF::default();
    }
    RectF::new(left, top, right - left, bottom - top)
}

/// The ink of the paragraph's first line, from the origin of its baseline
/// in logical pixels: the glyphs' outlines at the device size, hinted only
/// where metrics are, unrounded, at the truncated advances.
pub fn ink_bounding_rect(paragraph: &mut Paragraph, pixel_size: f64, scale: f64, hinted_layout: bool) -> RectF {
    let hinted = TextContext::current().hints_glyph_metrics(scale, hinted_layout);
    let (mut left, mut top, mut right, mut bottom) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    paragraph.visit(|line, info| {
        let Some(info) = info else { return };
        if line != 0 {
            return;
        }
        let mut font = info.font().clone();
        font.set_size((pixel_size * scale) as f32);
        font.set_subpixel(!hinted);
        font.set_hinting(if hinted { FontHinting::Full } else { FontHinting::None });
        font.set_linear_metrics(!hinted);
        let mut bounds = vec![Rect::default(); info.count()];
        font.get_bounds(info.glyphs(), &mut bounds, None);
        for (bounds, &position) in bounds.iter().zip(info.positions()) {
            if bounds.is_empty() {
                continue;
            }
            let pen = pen_of(info.origin(), position);
            left = left.min(pen + f64::from(bounds.left) / scale);
            top = top.min(f64::from(bounds.top) / scale);
            right = right.max(pen + f64::from(bounds.right) / scale);
            bottom = bottom.max(f64::from(bounds.bottom) / scale);
        }
    });
    if left > right {
        return RectF::default();
    }
    RectF::new(left, top, right - left, bottom - top)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(lines: &[(usize, usize, &[(usize, f64)])]) -> TextGeometry {
        TextGeometry {
            lines: lines
                .iter()
                .map(|&(start, end, stops)| GeometryLine { start, end, stops: stops.to_vec() })
                .collect(),
        }
    }

    #[test]
    fn separators_are_line_feeds_and_unicode_separators() {
        let text = "a\nb\u{2028}c\u{2029}d";
        let bytes = text.as_bytes();
        let found: Vec<usize> = (0..bytes.len()).filter(|&i| is_separator(bytes, i)).collect();
        assert_eq!(found, vec![1, 3, 7]);
        assert!(is_separator("x\u{2028}".as_bytes(), 1));
        // Not a sequence cut short.
        assert!(!is_separator(&[b'x', 0xE2, 0x80], 1));
    }

    #[test]
    fn utf8_offsets_walk_forward_and_restart() {
        let mut offsets = Utf8Offsets::new("a\u{E9}\u{1F44D}b");
        assert_eq!(offsets.at(0), 0);
        assert_eq!(offsets.at(2), 3);
        assert_eq!(offsets.at(4), 7);
        assert_eq!(offsets.at(1), 1);
        assert_eq!(offsets.at(5), 8);
    }

    #[test]
    fn geometry_puts_the_caret_on_the_next_line_at_a_soft_break() {
        let geometry = geometry(&[(0, 4, &[(0, 0.0), (2, 10.0), (4, 20.0)]), (4, 6, &[(4, 0.0), (6, 8.0)])]);
        assert_eq!(geometry.line_of(3), 0);
        assert_eq!(geometry.line_of(4), 1);
        assert_eq!(geometry.x(2), 10.0);
        assert_eq!(geometry.x(3), 10.0);
        assert_eq!(geometry.x(6), 8.0);
        assert_eq!(geometry.offset_at(0, 4.0), 0);
        assert_eq!(geometry.offset_at(0, 6.0), 2);
        assert_eq!(geometry.offset_at(0, 100.0), 4);
        assert_eq!(geometry.offset_at(5, 100.0), 6);
    }

    #[test]
    fn line_boxes_stack_whole_pixel_lines() {
        let line = TextLineBox { top: 0.0, height: 17.0, ascent: 13.0 };
        let lines = [line, TextLineBox { top: 17.0, ..line }];
        assert_eq!(text_height(&lines), 34.0);
        assert_eq!(text_height(&[]), 0.0);
    }
}
