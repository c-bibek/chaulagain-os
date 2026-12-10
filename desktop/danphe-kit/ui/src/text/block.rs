// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A block of text as a label shows it: laid out at a whole logical pixel
//! size with unhinted advances, each line as tall as the greatest ascent
//! and descent of its fonts rounded up, wrapped at Danphe's line breaks or
//! elided by whole graphemes, and drawn at the device size.
//!
//! A label view owns one, tells it the window's [`TextLayoutMode`] and
//! whether it is enabled, asks it for [`TextBlock::size_hint`] and
//! [`TextBlock::height_for_width`] in layout and calls
//! [`TextBlock::paint`] with its own rect.

use std::cell::RefCell;

use skia_safe::textlayout::{Paragraph, ParagraphBuilder, ParagraphStyle, TextAlign};
use skia_safe::{Color as SkColor, IRect, ImageInfo, Paint, Rect, RoundOut, surfaces};

use super::context::{TextContext, TextLayoutMode};
use super::icu;
use super::lines::{
    self, AdvanceRule, LineGlyphs, LineWrap, TextGeometry, TextLineBox, ink_bounding_rect, line_starts,
    natural_width, paint_text_lines, text_geometry, text_height, text_line_boxes, tight_bounding_rect,
};
use crate::colors::{ColorProvider, ColorRecipe};
use crate::geometry::{Color, PointF, RectF, SizeF};
use crate::painter::Painter;
use crate::theme::Theme;

/// Wide enough that nothing wraps while measuring.
const UNBOUNDED_WIDTH: f64 = 1e6;
const ELLIPSIS: &str = "\u{2026}";
/// GPU canvases draw text from 162 device pixels as distance fields; a pixel
/// of margin.
const DISTANCE_FIELD_TEXT_SIZE: f64 = 161.0;
/// Disabled text fades to this.
const DISABLED_OPACITY: f64 = 0.6;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum TextAlignment {
    #[default]
    Left,
    Center,
    Right,
}

/// Where a line too long for the block loses its text to an ellipsis.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Elide {
    /// The line runs past the block.
    None,
    #[default]
    Right,
    /// Applies to one line of text without spans.
    Middle,
}

/// The family a block's text is set in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FontFamily {
    /// The theme's, else fontconfig's sans-serif.
    #[default]
    System,
    /// The theme's fixed-pitch family ("Noto Mono" unless set).
    Fixed,
    /// A family by name; the theme's stands in for what it lacks.
    Named(String),
}

impl FontFamily {
    /// The family name text styles take; empty follows the theme.
    pub fn name(&self) -> String {
        match self {
            FontFamily::System => String::new(),
            FontFamily::Fixed => {
                let fixed = Theme::with(|theme| theme.fixed_font_family.clone());
                if fixed.is_empty() { "Noto Mono".into() } else { fixed }
            }
            FontFamily::Named(name) => name.clone(),
        }
    }
}

/// A raised or sunken look: the text drawn first in the colour one logical
/// pixel down (raised) or up (sunken), then the text over it. Such text is
/// greyscale.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub enum TextRelief {
    #[default]
    Flat,
    Raised(Color),
    Sunken(Color),
}

/// A run of the text in its own weight or colour; 0 and unset take the
/// block's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Span {
    pub text: String,
    pub weight: i32,
    pub color: Option<ColorRecipe>,
    pub italic: bool,
    pub underline: bool,
    /// Underlined, and found by [`TextBlock::link_at`].
    pub link: String,
}

impl Span {
    pub fn new(text: impl Into<String>) -> Span {
        Span { text: text.into(), ..Span::default() }
    }

    pub fn weight(mut self, weight: i32) -> Span {
        self.weight = weight;
        self
    }
}

/// A line as laid out: its natural width (its advance before alignment),
/// and its top, baseline and height in the block's logical coordinates.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct LineGeometry {
    pub width: f64,
    pub top: f64,
    pub baseline: f64,
    pub height: f64,
}

/// Which paragraph shows the text at a width.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Shown {
    Main,
    Elided,
    Wrapped,
}

/// The text broken into lines at a width.
struct Wrapping {
    /// None when the lines need no paragraph of their own.
    paragraph: Option<Paragraph>,
    /// Where a newline goes in the text, by UTF-8 offset.
    breaks: Vec<usize>,
    /// What is shown, the ellipsis included, without the newlines.
    text: String,
    width: f64,
    rounded: bool,
    elided: bool,
}

struct Cache {
    paragraph: Option<Paragraph>,
    paragraph_key: (bool, u64),
    layout_width: f64,
    elided: Option<Paragraph>,
    elided_text: String,
    elided_width: f64,
    wrapping: Option<Wrapping>,
    /// The wrapping at the width asked for before, as layouts ask for two
    /// widths in turn.
    previous_wrapping: Option<Wrapping>,
    /// Measured unbounded, for the rounding they were measured with.
    natural_width: f64,
    intrinsic_width: f64,
    natural_rounded: bool,
    measured_key: Option<(u64, u64)>,
    measured_size: Option<SizeF>,
    measured_heights: Vec<(f64, f64)>,
}

impl Default for Cache {
    fn default() -> Self {
        Cache {
            paragraph: None,
            paragraph_key: (true, 0),
            layout_width: -1.0,
            elided: None,
            elided_text: String::new(),
            elided_width: -1.0,
            wrapping: None,
            previous_wrapping: None,
            natural_width: -1.0,
            intrinsic_width: 0.0,
            natural_rounded: false,
            measured_key: None,
            measured_size: None,
            measured_heights: Vec::new(),
        }
    }
}

impl Cache {
    fn shown(&mut self, shown: Shown) -> &mut Paragraph {
        let paragraph = match shown {
            Shown::Main => self.paragraph.as_mut(),
            Shown::Elided => self.elided.as_mut(),
            Shown::Wrapped => self.wrapping.as_mut().and_then(|wrapping| wrapping.paragraph.as_mut()),
        };
        paragraph.expect("the paragraph shown exists")
    }

    fn forget_layouts(&mut self) {
        self.paragraph = None;
        self.elided = None;
        self.wrapping = None;
        self.previous_wrapping = None;
    }
}

/// The grapheme boundaries of `text[from..to]`, both ends included.
fn grapheme_boundaries(text: &str, from: usize, to: usize) -> Vec<usize> {
    let part = &text[from..to];
    let utf16: Vec<u16> = part.encode_utf16().collect();
    // UTF-16 positions back to UTF-8 offsets.
    // The UTF-8 offset of each UTF-16 position that starts a character.
    let mut utf8_at = vec![None; utf16.len() + 1];
    let mut position = 0;
    for (offset, c) in part.char_indices() {
        utf8_at[position] = Some(offset);
        position += c.len_utf16();
    }
    utf8_at[utf16.len()] = Some(part.len());
    let mut boundaries = vec![from];
    for boundary in icu::grapheme_boundaries(&utf16) {
        if let Some(Some(offset)) = utf8_at.get(boundary) {
            boundaries.push(from + offset);
        }
    }
    if boundaries.last() != Some(&to) {
        boundaries.push(to);
    }
    boundaries
}

/// Everything a label does but being a view.
pub struct TextBlock {
    text: String,
    spans: Vec<Span>,
    features: Vec<(String, i32)>,
    font_size: f64,
    weight: i32,
    family: FontFamily,
    color: Option<ColorRecipe>,
    fades_when_disabled: bool,
    enabled: bool,
    subpixel: bool,
    letter_spacing: f64,
    wrap: bool,
    wrap_anywhere: bool,
    fixed_line_height: f64,
    elide: Elide,
    maximum_line_count: usize,
    alignment: TextAlignment,
    vertically_centered: bool,
    baseline: f64,
    relief: TextRelief,
    mode: TextLayoutMode,
    /// Bumped by every change that moves what layout measured.
    generation: u64,
    cache: RefCell<Cache>,
}

impl Default for TextBlock {
    fn default() -> Self {
        TextBlock::new("")
    }
}

impl TextBlock {
    pub fn new(text: impl Into<String>) -> TextBlock {
        TextBlock {
            text: text.into(),
            spans: Vec::new(),
            features: Vec::new(),
            font_size: 0.0,
            weight: 400,
            family: FontFamily::System,
            color: None,
            fades_when_disabled: true,
            enabled: true,
            subpixel: true,
            letter_spacing: 0.0,
            wrap: false,
            wrap_anywhere: false,
            fixed_line_height: 0.0,
            elide: Elide::Right,
            maximum_line_count: 0,
            alignment: TextAlignment::Left,
            vertically_centered: false,
            baseline: -1.0,
            relief: TextRelief::Flat,
            mode: TextLayoutMode::default(),
            generation: 0,
            cache: RefCell::default(),
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        let text = text.into();
        if text == self.text && self.spans.is_empty() {
            return;
        }
        self.text = text;
        self.spans.clear();
        self.invalidate();
    }

    /// Replaces the text with runs of it, such as a bold month before a
    /// year.
    pub fn set_spans(&mut self, spans: Vec<Span>) {
        self.text = spans.iter().map(|span| span.text.as_str()).collect();
        self.spans = spans;
        self.invalidate();
    }

    pub fn spans(&self) -> &[Span] {
        &self.spans
    }

    /// Logical pixels, rounded to whole ones; 0 follows the theme.
    pub fn set_font_size(&mut self, size: f64) {
        if size != self.font_size {
            self.font_size = size;
            self.invalidate();
        }
    }

    pub fn font_size(&self) -> f64 {
        self.font_size
    }

    /// OpenType features, such as ("tnum", 1) for figures of one width.
    pub fn set_font_features(&mut self, features: Vec<(String, i32)>) {
        if features != self.features {
            self.features = features;
            self.invalidate();
        }
    }

    pub fn set_weight(&mut self, weight: i32) {
        if weight != self.weight {
            self.weight = weight;
            self.invalidate();
        }
    }

    pub fn weight(&self) -> i32 {
        self.weight
    }

    pub fn set_font_family(&mut self, family: FontFamily) {
        if family != self.family {
            self.family = family;
            self.invalidate();
        }
    }

    pub fn font_family(&self) -> &FontFamily {
        &self.family
    }

    /// Unset follows the theme's text colour, as does a recipe naming theme
    /// colours.
    pub fn set_color(&mut self, color: Option<ColorRecipe>) {
        self.color = color;
    }

    /// Disabled, a plain label fades to 0.6; a control's own label, which
    /// the control colours, does not.
    pub fn set_fades_when_disabled(&mut self, fades: bool) {
        self.fades_when_disabled = fades;
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Off: greyscale glyphs whatever fontconfig's subpixel order says.
    pub fn set_subpixel_antialiasing(&mut self, subpixel: bool) {
        self.subpixel = subpixel;
    }

    /// Absolute letter spacing: logical pixels after every glyph, the last
    /// one too, so the width (and centring) includes it.
    pub fn set_letter_spacing(&mut self, spacing: f64) {
        if spacing != self.letter_spacing {
            self.letter_spacing = spacing;
            self.cache.get_mut().natural_width = -1.0;
            self.invalidate();
        }
    }

    pub fn set_wrap(&mut self, wrap: bool) {
        if wrap != self.wrap {
            self.wrap = wrap;
            self.invalidate();
        }
    }

    pub fn wraps(&self) -> bool {
        self.wrap
    }

    /// Wrapped lines break at any character, mid-word too. Takes effect
    /// with wrapping on.
    pub fn set_wrap_anywhere(&mut self, anywhere: bool) {
        if anywhere != self.wrap_anywhere {
            self.wrap_anywhere = anywhere;
            self.invalidate();
        }
    }

    /// Every line box this many logical pixels, the text at its top; 0 for
    /// the font's own.
    pub fn set_fixed_line_height(&mut self, height: f64) {
        if height != self.fixed_line_height {
            self.fixed_line_height = height;
            self.generation += 1;
        }
    }

    /// Unwrapped lines elide at the right unless set otherwise.
    pub fn set_elide(&mut self, elide: Elide) {
        if elide != self.elide {
            self.elide = elide;
            self.invalidate();
        }
    }

    /// With wrapping, at most this many lines, the last one elided; 0 for
    /// any.
    pub fn set_maximum_line_count(&mut self, count: usize) {
        if count != self.maximum_line_count {
            self.maximum_line_count = count;
            self.invalidate();
        }
    }

    pub fn set_text_alignment(&mut self, alignment: TextAlignment) {
        self.alignment = alignment;
    }

    pub fn set_vertically_centered(&mut self, centered: bool) {
        self.vertically_centered = centered;
    }

    /// Pads above the text so the first baseline lands near `y` below the
    /// block's top, the padding snapped to the device grid. Negative turns
    /// it off.
    pub fn set_baseline(&mut self, y: f64) {
        if y != self.baseline {
            self.baseline = y;
            self.generation += 1;
        }
    }

    pub fn set_relief(&mut self, relief: TextRelief) {
        self.relief = relief;
    }

    pub fn relief(&self) -> TextRelief {
        self.relief
    }

    /// The window's scale and whether its layout is hinted; set before
    /// measuring and painting.
    pub fn set_layout_mode(&mut self, mode: TextLayoutMode) {
        if mode != self.mode {
            self.mode = mode;
            self.generation += 1;
        }
    }

    pub fn layout_mode(&self) -> TextLayoutMode {
        self.mode
    }

    fn invalidate(&mut self) {
        let cache = self.cache.get_mut();
        cache.forget_layouts();
        cache.wrapping = None;
        self.generation += 1;
    }

    fn scale(&self) -> f64 {
        self.mode.scale
    }

    fn family_name(&self) -> String {
        self.family.name()
    }

    fn pixel_size(&self) -> f64 {
        TextContext::pixel_size(if self.font_size > 0.0 { self.font_size } else { Theme::with(Theme::font_size) })
    }

    fn rounds_advances(&self) -> bool {
        TextContext::current().rounds_metrics(self.scale(), self.mode.hinted)
    }

    fn advance_rule(&self) -> AdvanceRule {
        AdvanceRule::new(self.rounds_advances(), self.letter_spacing)
    }

    /// Onto the device grid.
    fn snapped(&self, value: f64) -> f64 {
        (value * self.scale()).round() / self.scale()
    }

    fn uses_subpixel(&self) -> bool {
        self.relief == TextRelief::Flat && self.subpixel
    }

    fn text_color(&self) -> Color {
        match self.color {
            Some(recipe) => ColorProvider::current().make(recipe),
            None => Theme::with(|theme| theme.text),
        }
    }

    fn align(&self) -> f64 {
        match self.alignment {
            TextAlignment::Left => 0.0,
            TextAlignment::Center => 0.5,
            TextAlignment::Right => 1.0,
        }
    }

    fn vertical_metrics(&self) -> super::VerticalMetrics {
        let context = TextContext::current();
        let typeface = context.typeface(self.weight, &self.family_name());
        context.metrics(typeface.as_ref(), self.pixel_size(), self.scale(), self.mode.hinted)
    }

    /// The ascent of the block's font, unrounded.
    pub fn ascent(&self) -> f64 {
        self.vertical_metrics().ascent
    }

    pub fn descent(&self) -> f64 {
        self.vertical_metrics().descent
    }

    pub fn x_height(&self) -> f64 {
        self.vertical_metrics().x_height
    }

    fn line_boxes(&self, cache: &mut Cache, shown: Shown, scale: f64) -> Vec<TextLineBox> {
        let context = TextContext::current();
        let typeface = context.typeface(self.weight, &self.family_name());
        let mut lines =
            text_line_boxes(Some(cache.shown(shown)), typeface.as_ref(), self.pixel_size(), scale, self.mode.hinted);
        if self.fixed_line_height > 0.0 {
            for (i, line) in lines.iter_mut().enumerate() {
                line.top = i as f64 * self.fixed_line_height;
                line.height = self.fixed_line_height;
            }
        }
        lines
    }

    fn baseline_padding(&self) -> f64 {
        if self.baseline < 0.0 {
            return 0.0;
        }
        self.snapped(self.baseline - self.ascent()).max(0.0)
    }

    /// Logical pixels from the block's top to the top of the text.
    fn text_offset(&self, text_height: f64, box_height: f64) -> f64 {
        if self.baseline >= 0.0 {
            return self.baseline_padding();
        }
        // Centred: half the space left, not snapped.
        if self.vertically_centered {
            return (box_height - text_height) / 2.0;
        }
        0.0
    }

    fn build(&self, text: Option<&str>, breaks: Option<&[usize]>) -> Paragraph {
        let context = TextContext::current();
        let color = self.text_color();
        let family = self.family_name();
        let styled = |weight: i32, italic: bool| {
            let mut style = context.style(self.font_size, weight, italic, color, &family);
            for (feature, value) in &self.features {
                style.add_font_feature(feature, *value);
            }
            style
        };
        let style = styled(self.weight, false);

        let mut paragraph_style = ParagraphStyle::new();
        paragraph_style.set_text_style(&style);
        // Widths stay exact, not rounded to hundredths.
        paragraph_style.set_apply_rounding_hack(false);
        // Aligned when painted, by the truncated advances.
        paragraph_style.set_text_align(TextAlign::Left);
        if !self.wrap {
            paragraph_style.set_max_lines(1);
            if self.elide == Elide::Right {
                paragraph_style.set_ellipsis(ELLIPSIS);
            }
        } else if self.maximum_line_count > 0 {
            paragraph_style.set_max_lines(self.maximum_line_count);
            paragraph_style.set_ellipsis(ELLIPSIS);
        }

        let mut builder = ParagraphBuilder::new(&paragraph_style, context.font_collection());
        // A part of the text from the offset, with the newlines that fall in
        // it; a break at a part's end goes to the start of the next.
        let mut next_break = 0;
        let mut with_breaks = |part: &str, offset: usize| -> String {
            let Some(breaks) = breaks else { return part.to_owned() };
            let mut out = String::with_capacity(part.len() + 4);
            let mut from = 0;
            while next_break < breaks.len() && breaks[next_break] < offset + part.len() {
                let at = breaks[next_break] - offset;
                out.push_str(&part[from..at]);
                out.push('\n');
                from = at;
                next_break += 1;
            }
            out.push_str(&part[from..]);
            out
        };
        if text.is_some() || self.spans.is_empty() {
            let content = with_breaks(text.unwrap_or(self.text.as_str()), 0);
            builder.push_style(&style);
            builder.add_text(&content);
            builder.pop();
        } else {
            let mut offset = 0;
            for span in &self.spans {
                let span_style = if span.weight > 0 || span.italic {
                    styled(if span.weight > 0 { span.weight } else { self.weight }, span.italic)
                } else {
                    style.clone()
                };
                let content = with_breaks(&span.text, offset);
                builder.push_style(&span_style);
                builder.add_text(&content);
                builder.pop();
                offset += span.text.len();
            }
        }
        builder.build()
    }

    /// The main paragraph, made anew after the theme or enabled state
    /// changed.
    fn ensure_paragraph(&self, cache: &mut Cache) {
        let key = (self.enabled, Theme::generation());
        if cache.paragraph.is_some() && cache.paragraph_key == key {
            return;
        }
        cache.paragraph = Some(self.build(None, None));
        cache.paragraph_key = key;
        cache.layout_width = -1.0;
        cache.natural_width = -1.0;
        cache.elided = None;
        cache.wrapping = None;
        cache.previous_wrapping = None;
    }

    fn layout_main_unbounded(cache: &mut Cache) {
        if cache.layout_width != UNBOUNDED_WIDTH {
            cache.shown(Shown::Main).layout(UNBOUNDED_WIDTH as f32);
            cache.layout_width = UNBOUNDED_WIDTH;
        }
    }

    /// How much wider the paragraph's own advances make the text than the
    /// truncated ones.
    fn slack(&self, cache: &mut Cache) -> f64 {
        self.ensure_paragraph(cache);
        let round = self.rounds_advances();
        if cache.natural_width < 0.0 || cache.natural_rounded != round {
            Self::layout_main_unbounded(cache);
            let paragraph = cache.shown(Shown::Main);
            let natural = natural_width(paragraph, AdvanceRule::new(round, self.letter_spacing));
            cache.intrinsic_width = f64::from(paragraph.max_intrinsic_width());
            cache.natural_width = natural;
            cache.natural_rounded = round;
        }
        cache.intrinsic_width - cache.natural_width
    }

    /// The paragraph as drawn at the logical width: the text, the text
    /// elided, or wrapped.
    fn layout_paragraph(&self, cache: &mut Cache, width: f64) -> Shown {
        if self.wrap && width < UNBOUNDED_WIDTH {
            return self.wrapped_paragraph(cache, width);
        }
        self.ensure_paragraph(cache);
        let extra = if width < UNBOUNDED_WIDTH { self.slack(cache) + 1.0 / 64.0 } else { 0.0 };
        if width != cache.layout_width {
            // Breaks and elides where the truncated advances do.
            cache.shown(Shown::Main).layout((width + extra) as f32);
            cache.layout_width = width;
        }
        if self.elide == Elide::None || self.wrap || !self.spans.is_empty() || cache.natural_width <= width {
            return Shown::Main;
        }
        if cache.elided.is_some() && cache.elided_width == width {
            return Shown::Elided;
        }

        Self::layout_main_unbounded(cache);
        let candidate = self.elided_text(cache, &self.text, 0, self.text.len(), width, self.elide);
        cache.shown(Shown::Main).layout((width + extra) as f32);
        cache.layout_width = width;
        let mut best = self.build(Some(&candidate), None);
        best.layout((width + extra) as f32);
        cache.elided = Some(best);
        cache.elided_text = candidate;
        cache.elided_width = width;
        Shown::Elided
    }

    /// The lines the text breaks into at the width, the last one shown
    /// elided when there are more than the maximum.
    fn wrapped_paragraph(&self, cache: &mut Cache, width: f64) -> Shown {
        self.ensure_paragraph(cache);
        let round = self.rounds_advances();
        let shown = |wrapping: &Option<Wrapping>| {
            let own = wrapping.as_ref().is_some_and(|wrapping| wrapping.paragraph.is_some());
            if own { Shown::Wrapped } else { Shown::Main }
        };
        let matches = |wrapping: &Option<Wrapping>| {
            wrapping.as_ref().is_some_and(|wrapping| wrapping.width == width && wrapping.rounded == round)
        };
        if matches(&cache.wrapping) {
            return shown(&cache.wrapping);
        }
        if matches(&cache.previous_wrapping) {
            std::mem::swap(&mut cache.wrapping, &mut cache.previous_wrapping);
            return shown(&cache.wrapping);
        }
        // What is in use becomes the previous wrapping; this one is made anew.
        if cache.wrapping.is_some() {
            std::mem::swap(&mut cache.wrapping, &mut cache.previous_wrapping);
        }
        cache.wrapping = None;
        Self::layout_main_unbounded(cache);
        let content = self.text.clone();
        let wrap = if self.wrap_anywhere { LineWrap::Anywhere } else { LineWrap::WordOrAnywhere };
        let mut starts = line_starts(
            cache.shown(Shown::Main),
            &content,
            width,
            wrap,
            AdvanceRule::new(round, self.letter_spacing),
        );
        let mut elided = None;
        let count = self.maximum_line_count;
        if count > 0 && starts.len() > count {
            // The last line shown is elided with the next one at the end of
            // it, at the block's width; the rest of the text goes.
            let last = starts[count - 1];
            let next_end = starts.get(count + 1).copied().unwrap_or(content.len());
            let tail = self.elided_text(cache, &content, last, next_end, width, Elide::Right);
            elided = Some(format!("{}{}", &content[..last], tail));
            starts.truncate(count);
        }

        // A newline where each line starts, unless one already ends the line
        // before.
        let breaks: Vec<usize> =
            starts.iter().skip(1).copied().filter(|&start| content.as_bytes()[start - 1] != b'\n').collect();
        let paragraph = if breaks.is_empty() && elided.is_none() {
            None
        } else {
            let mut paragraph = self.build(elided.as_deref(), Some(&breaks));
            paragraph.layout(UNBOUNDED_WIDTH as f32);
            Some(paragraph)
        };
        cache.wrapping = Some(Wrapping {
            paragraph,
            breaks,
            elided: elided.is_some(),
            text: elided.unwrap_or(content),
            width,
            rounded: round,
        });
        shown(&cache.wrapping)
    }

    /// `content` (the main paragraph's text, laid out unbounded) from `from`
    /// to `to` elided to the width by whole graphemes, the ellipsis counted
    /// in.
    fn elided_text(&self, cache: &mut Cache, content: &str, from: usize, to: usize, width: f64, mode: Elide) -> String {
        let rule = self.advance_rule();
        let paragraph = cache.shown(Shown::Main);
        let glyphs = LineGlyphs::new(paragraph, rule);
        let geometry = text_geometry(paragraph, &glyphs, content, UNBOUNDED_WIDTH, 0.0);
        let mut clusters: Vec<(usize, f64)> = Vec::new();
        for line in &geometry.lines {
            for &stop in &line.stops {
                if clusters.last().is_none_or(|&(last, _)| stop.0 > last) {
                    clusters.push(stop);
                }
            }
        }
        // A range starting inside a cluster (a ligature) skips it, and one
        // ending inside takes all of it, so a ligature counts once.
        let last_x = clusters.last().map_or(0.0, |&(_, x)| x);
        let width_of = |start: usize, end: usize| {
            let left = clusters.iter().find(|&&(offset, _)| offset >= start).map_or(last_x, |&(_, x)| x);
            let right = clusters.iter().find(|&&(offset, _)| offset >= end).map_or(last_x, |&(_, x)| x);
            (right - left).max(0.0)
        };
        let graphemes = grapheme_boundaries(content, from, to);
        let count = graphemes.len() - 1;
        if mode == Elide::None || width_of(from, content.len()) <= width || count <= 1 {
            return content[from..to].to_owned();
        }

        let mut ellipsis = self.build(Some(ELLIPSIS), None);
        ellipsis.layout(UNBOUNDED_WIDTH as f32);
        let available = width - natural_width(&mut ellipsis, rule);
        if available < 0.0 {
            return String::new();
        }

        if mode == Elide::Right {
            // Graphemes from the start while their sum stays under the room.
            let mut current = 0.0;
            let mut position;
            let mut next = 0;
            loop {
                position = next;
                next += 1;
                current += width_of(graphemes[position], graphemes[next]);
                if !(next < count && current < available) {
                    break;
                }
            }
            return format!("{}{ELLIPSIS}", &content[from..graphemes[position]]);
        }

        // As many graphemes at each end, added in step while both fit.
        let (mut left_width, mut right_width) = (0.0, 0.0);
        let (mut left, mut right);
        let (mut next_left, mut next_right) = (0, count);
        loop {
            left = next_left;
            right = next_right;
            next_left += 1;
            next_right -= 1;
            left_width += width_of(graphemes[left], graphemes[next_left]);
            right_width += width_of(graphemes[next_right], graphemes[right]);
            if !(next_left < count && next_right > 0 && left_width + right_width < available) {
                break;
            }
        }
        format!("{}{ELLIPSIS}{}", &content[from..graphemes[left]], &content[graphemes[right]..to])
    }

    /// Forgets sizes measured for another theme, mode or setting.
    fn check_measurements(&self, cache: &mut Cache) {
        let key = (self.generation, Theme::generation());
        if cache.measured_key != Some(key) {
            cache.measured_key = Some(key);
            cache.measured_size = None;
            cache.measured_heights.clear();
        }
    }

    /// The unwrapped size: the natural width, unrounded, and the lines'
    /// height.
    pub fn size_hint(&self) -> SizeF {
        let cache = &mut *self.cache.borrow_mut();
        self.check_measurements(cache);
        if let Some(size) = cache.measured_size {
            return size;
        }
        let shown = self.layout_paragraph(cache, UNBOUNDED_WIDTH);
        let lines = self.line_boxes(cache, shown, self.scale());
        self.slack(cache);
        let size = SizeF::new(cache.natural_width, text_height(&lines) + self.baseline_padding());
        cache.measured_size = Some(size);
        size
    }

    /// The height at a width: wrapped there, or the one line.
    pub fn height_for_width(&self, width: f64) -> f64 {
        let cache = &mut *self.cache.borrow_mut();
        self.check_measurements(cache);
        let layout_width = if self.wrap { width } else { UNBOUNDED_WIDTH };
        if let Some(&(_, height)) = cache.measured_heights.iter().find(|&&(measured, _)| measured == layout_width) {
            return height;
        }
        let shown = self.layout_paragraph(cache, layout_width);
        let lines = self.line_boxes(cache, shown, self.scale());
        let height = text_height(&lines) + self.baseline_padding();
        cache.measured_heights.push((layout_width, height));
        height
    }

    /// From the block's top to its first baseline at the size, in logical
    /// pixels, not snapped.
    pub fn baseline_offset(&self, size: SizeF) -> f64 {
        let cache = &mut *self.cache.borrow_mut();
        let shown = self.layout_paragraph(cache, if self.wrap { size.width } else { UNBOUNDED_WIDTH });
        let lines = self.line_boxes(cache, shown, self.scale());
        self.text_offset(text_height(&lines), size.height) + lines[0].ascent
    }

    /// The height of a tight "H".
    pub fn cap_height(&self) -> f64 {
        let context = TextContext::current();
        let text = Theme::with(|theme| theme.text);
        let style = context.style(self.font_size, self.weight, false, text, &self.family_name());
        let mut paragraph_style = ParagraphStyle::new();
        paragraph_style.set_text_style(&style);
        let mut builder = ParagraphBuilder::new(&paragraph_style, context.font_collection());
        builder.push_style(&style);
        builder.add_text("H");
        builder.pop();
        let mut capital = builder.build();
        capital.layout(UNBOUNDED_WIDTH as f32);
        tight_bounding_rect(&mut capital, self.pixel_size(), self.scale(), self.mode.hinted).height
    }

    /// The middle of the capitals below the block's top, snapped to the
    /// device grid.
    pub fn cap_center(&self, size: SizeF) -> f64 {
        let baseline = if self.baseline >= 0.0 { self.baseline } else { self.baseline_offset(size) };
        self.snapped(self.snapped(baseline) - self.cap_height() / 2.0)
    }

    /// The ink bounds of the first line from the start of its baseline:
    /// whole pixels around the glyphs.
    pub fn tight_bounding_rect(&self) -> RectF {
        if self.text.is_empty() {
            return RectF::default();
        }
        let cache = &mut *self.cache.borrow_mut();
        let shown = self.layout_paragraph(cache, UNBOUNDED_WIDTH);
        tight_bounding_rect(cache.shown(shown), self.pixel_size(), self.scale(), self.mode.hinted)
    }

    /// The exact ink bounds of the first line from the start of its
    /// baseline, at the window's scale.
    pub fn ink_bounding_rect(&self) -> RectF {
        if self.text.is_empty() {
            return RectF::default();
        }
        let cache = &mut *self.cache.borrow_mut();
        let shown = self.layout_paragraph(cache, UNBOUNDED_WIDTH);
        ink_bounding_rect(cache.shown(shown), self.pixel_size(), self.scale(), self.mode.hinted)
    }

    /// Whether the text as last laid out lost some of itself to an ellipsis.
    pub fn is_elided(&self) -> bool {
        let cache = &mut *self.cache.borrow_mut();
        if self.wrap {
            return cache.wrapping.as_ref().is_some_and(|wrapping| wrapping.elided);
        }
        if cache.paragraph.is_none() || cache.layout_width < 0.0 || self.elide == Elide::None {
            return false;
        }
        if cache.elided.is_some() && cache.elided_width == cache.layout_width {
            return true;
        }
        cache.shown(Shown::Main).did_exceed_max_lines()
    }

    /// The text as last laid out, ellipsis included, without the newlines
    /// wrapping adds.
    pub fn shown_text(&self) -> String {
        let cache = self.cache.borrow();
        if self.wrap {
            return cache.wrapping.as_ref().map_or_else(|| self.text.clone(), |wrapping| wrapping.text.clone());
        }
        if cache.elided.is_some() && cache.elided_width == cache.layout_width {
            return cache.elided_text.clone();
        }
        self.text.clone()
    }

    /// The paragraph shown at the block's width; unwrapped text that does
    /// not elide runs past it.
    fn shown_at(&self, cache: &mut Cache, box_width: f64) -> (Shown, f64) {
        let mut width = box_width;
        if !self.wrap && self.elide == Elide::None {
            // The whole line, measured unbounded: a block painted before it
            // was ever measured must not keep only what fits its box.
            self.slack(cache);
            width = width.max(cache.natural_width);
        }
        (self.layout_paragraph(cache, width), width)
    }

    /// A line as laid out in a block of the size; none past the last.
    pub fn line_geometry(&self, line: usize, size: SizeF) -> Option<LineGeometry> {
        if self.text.is_empty() {
            return None;
        }
        let cache = &mut *self.cache.borrow_mut();
        let (shown, _) = self.shown_at(cache, size.width);
        let lines = self.line_boxes(cache, shown, self.scale());
        let widths = lines::line_widths(cache.shown(shown), self.advance_rule());
        let (line_box, width) = (lines.get(line)?, widths.get(line)?);
        let top = self.text_offset(text_height(&lines), size.height) + line_box.top;
        Some(LineGeometry { width: *width, top, baseline: top + line_box.ascent, height: line_box.height })
    }

    pub fn line_count(&self, width: f64) -> usize {
        if self.text.is_empty() {
            return 0;
        }
        let cache = &mut *self.cache.borrow_mut();
        let (shown, _) = self.shown_at(cache, width);
        cache.shown(shown).line_number()
    }

    /// Whether the shown paragraph is the text itself or its wrapping, where
    /// spans keep their offsets.
    fn spans_apply(&self, cache: &Cache, shown: Shown) -> (bool, bool) {
        let wrapped = shown == Shown::Wrapped && cache.wrapping.as_ref().is_some_and(|wrapping| !wrapping.elided);
        (!self.spans.is_empty() && (shown == Shown::Main || wrapped), wrapped)
    }

    /// Where the underlined and linked spans lie in a block of the size.
    fn span_boxes(&self, cache: &mut Cache, shown: Shown, size: SizeF, scale: f64) -> Vec<SpanBox> {
        let (applies, wrapped) = self.spans_apply(cache, shown);
        if !applies || !self.spans.iter().any(|span| span.underline || !span.link.is_empty()) {
            return Vec::new();
        }
        let breaks = if wrapped { cache.wrapping.as_ref().map(|wrapping| wrapping.breaks.clone()) } else { None };
        let breaks = breaks.unwrap_or_default();
        // The paragraph's text: a newline before each break.
        let mut shown_text = self.text.clone();
        for &at in breaks.iter().rev() {
            shown_text.insert(at, '\n');
        }
        let to_shown = |offset: usize| offset + breaks.iter().take_while(|&&at| at < offset).count();
        let rule = self.advance_rule();
        let geometry: TextGeometry = {
            let paragraph = cache.shown(shown);
            let glyphs = LineGlyphs::new(paragraph, rule);
            text_geometry(paragraph, &glyphs, &shown_text, size.width, self.align())
        };
        let lines = self.line_boxes(cache, shown, scale);
        let offset = self.text_offset(text_height(&lines), size.height);
        let mut boxes = Vec::new();
        let mut start = 0;
        for (index, span) in self.spans.iter().enumerate() {
            let end = start + span.text.len();
            if (span.underline || !span.link.is_empty()) && end > start {
                let (from, to) = (to_shown(start), to_shown(end));
                for (line, line_box) in geometry.lines.iter().zip(&lines) {
                    let (a, b) = (from.max(line.start), to.min(line.end));
                    if a >= b {
                        continue;
                    }
                    let top = offset + line_box.top;
                    boxes.push(SpanBox {
                        span: index,
                        left: geometry.x(a),
                        right: geometry.x(b),
                        top,
                        baseline: top + line_box.ascent,
                        height: line_box.height,
                    });
                }
            }
            start = end;
        }
        boxes
    }

    /// The link of the span under a point in the block's coordinates; empty
    /// for none. Text elided in the middle has none.
    pub fn link_at(&self, point: PointF, size: SizeF) -> String {
        if self.spans.is_empty() {
            return String::new();
        }
        let cache = &mut *self.cache.borrow_mut();
        let (shown, _) = self.shown_at(cache, size.width);
        for found in self.span_boxes(cache, shown, size, self.scale()) {
            let link = &self.spans[found.span].link;
            if !link.is_empty()
                && point.x >= found.left
                && point.x < found.right
                && point.y >= found.top
                && point.y < found.top + found.height
            {
                return link.clone();
            }
        }
        String::new()
    }

    /// Paints the text in `rect`, in the painter's logical coordinates.
    pub fn paint(&self, painter: &mut Painter, rect: RectF) {
        if let TextRelief::Raised(color) | TextRelief::Sunken(color) = self.relief {
            let shift = if matches!(self.relief, TextRelief::Raised(_)) { 1.0 } else { -1.0 };
            self.paint_text(painter, rect, PointF::new(0.0, shift), Some(color));
        }
        self.paint_text(painter, rect, PointF::default(), None);
    }

    /// The text moved by a logical shift, all of it in `color` when given.
    pub fn paint_text(&self, painter: &mut Painter, rect: RectF, shift: PointF, color: Option<Color>) {
        if self.text.is_empty() {
            return;
        }
        let cache = &mut *self.cache.borrow_mut();
        let scale = painter.scale();
        let origin = painter.offset() + rect.top_left();
        let (shown, width) = self.shown_at(cache, rect.width);
        let lines = self.line_boxes(cache, shown, scale);
        let offset = self.text_offset(text_height(&lines), rect.height);

        let text_color = color.unwrap_or_else(|| self.text_color());
        let (spans_apply, wrapped) = self.spans_apply(cache, shown);
        let spans = color.is_none() && spans_apply;
        let breaks: Vec<usize> =
            cache.wrapping.as_ref().filter(|_| wrapped).map(|wrapping| wrapping.breaks.clone()).unwrap_or_default();
        let provider = ColorProvider::current();
        let span_color = |span: &Span| span.color.map_or(text_color, |recipe| provider.make(recipe));
        let color_at = |offset: usize| -> SkColor {
            let mut offset = offset;
            if wrapped {
                // Back from the text with the newlines put in.
                let inserted = breaks.iter().enumerate().take_while(|&(i, &at)| at + i < offset).count();
                offset -= inserted;
            }
            if spans {
                let mut start = 0;
                for span in &self.spans {
                    if offset < start + span.text.len() {
                        return SkColor::new(span_color(span).argb());
                    }
                    start += span.text.len();
                }
            }
            SkColor::new(text_color.argb())
        };

        let canvas = painter.canvas();
        // Faded when disabled; a layer only then, as glyphs blend themselves
        // otherwise.
        let fade = if self.enabled || !self.fades_when_disabled { 1.0 } else { DISABLED_OPACITY };
        let opacity = painter.opacity() * fade;
        let faded = opacity < 1.0;
        let pixel_size = self.pixel_size();
        let device_bounds = |extra_bottom: f64| {
            // Bounded by the text, with room for overhangs.
            let margin = pixel_size;
            let right = width.max(rect.width);
            let bottom = rect.height.max(offset + text_height(&lines)) + extra_bottom;
            Rect::from_ltrb(
                ((origin.x - margin) * scale) as f32,
                ((origin.y - margin) * scale) as f32,
                ((origin.x + right + margin) * scale) as f32,
                ((origin.y + bottom + margin) * scale) as f32,
            )
        };
        if faded {
            canvas.save_layer_alpha_f(device_bounds(0.0), opacity as f32);
        }
        let rule = self.advance_rule();
        let glyphs = LineGlyphs::new(cache.shown(shown), rule);
        let subpixel = self.uses_subpixel();
        let align = self.align();
        // Glyphs go at the truncated advances, in logical pixels from the
        // block's unsnapped origin; their baselines land on device rows.
        let paint_glyphs = |target: &skia_safe::Canvas| {
            target.save();
            target.translate(((origin.x * scale) as f32, (origin.y * scale) as f32));
            target.scale((scale as f32, scale as f32));
            paint_text_lines(
                target,
                &glyphs,
                &lines,
                PointF::new(shift.x, offset + shift.y),
                rect.width,
                align,
                &color_at,
                subpixel,
            );
            target.restore();
        };
        if canvas.recording_context().is_some() && pixel_size * scale >= DISTANCE_FIELD_TEXT_SIZE {
            // The GPU would draw glyphs this large as unhinted distance fields;
            // the raster backend's hinted masks, drawn aside, keep GPU frames
            // like CPU ones.
            let area: IRect = device_bounds(shift.y.abs()).round_out();
            let properties = canvas.base_props();
            let info = ImageInfo::new_n32_premul((area.width(), area.height()), None);
            if let Some(mut raster) = surfaces::raster(&info, None, Some(&properties)) {
                let aside = raster.canvas();
                aside.clear(SkColor::TRANSPARENT);
                aside.translate((-area.left as f32, -area.top as f32));
                paint_glyphs(aside);
                let image = raster.image_snapshot();
                canvas.draw_image(&image, (area.left as f32, area.top as f32), None);
            }
        } else {
            paint_glyphs(canvas);
        }
        if spans {
            self.paint_underlines(cache, shown, painter.canvas(), origin, rect.size(), shift, scale, text_color);
        }
        if faded {
            canvas.restore();
        }
    }

    /// Underlines at the font's underline position under each underlined or
    /// linked span.
    #[allow(clippy::too_many_arguments)]
    fn paint_underlines(
        &self,
        cache: &mut Cache,
        shown: Shown,
        canvas: &skia_safe::Canvas,
        origin: PointF,
        size: SizeF,
        shift: PointF,
        scale: f64,
        text_color: Color,
    ) {
        let boxes = self.span_boxes(cache, shown, size, scale);
        if boxes.is_empty() {
            return;
        }
        let context = TextContext::current();
        let pixel_size = self.pixel_size();
        let (mut position, mut thickness) = (pixel_size / 10.0, pixel_size / 20.0);
        if let Some(typeface) = context.typeface(self.weight, &self.family_name()) {
            let font = skia_safe::Font::new(typeface, pixel_size as f32);
            let (_, metrics) = font.metrics();
            if let (Some(p), Some(t)) = (metrics.underline_position(), metrics.underline_thickness()) {
                position = f64::from(p);
                thickness = f64::from(t);
            }
        }
        let position = (position * scale).ceil() / scale;
        let thickness = (thickness * scale).round().max(1.0) / scale;
        let provider = ColorProvider::current();
        for found in boxes {
            let span = &self.spans[found.span];
            if !span.underline && span.link.is_empty() {
                continue;
            }
            let mut paint = Paint::default();
            let color = span.color.map_or(text_color, |recipe| provider.make(recipe));
            paint.set_color(SkColor::new(color.argb()));
            let y = ((origin.y + found.baseline + shift.y + position) * scale).round();
            canvas.draw_rect(
                Rect::from_ltrb(
                    ((origin.x + found.left + shift.x) * scale) as f32,
                    y as f32,
                    ((origin.x + found.right + shift.x) * scale) as f32,
                    (y + thickness * scale) as f32,
                ),
                &paint,
            );
        }
    }
}

/// Where an underlined or linked span lies: its index, its line's top,
/// baseline and height, and its x range, in the block's coordinates.
struct SpanBox {
    span: usize,
    left: f64,
    right: f64,
    top: f64,
    baseline: f64,
    height: f64,
}
