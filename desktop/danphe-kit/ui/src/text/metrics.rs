// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Fonts by family and point size, as terminals and code views use them:
//! their metrics in whole and fractional pixels, the faces that draw what a
//! family lacks, and the installed families.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

use skia_safe::font_style::{Slant, Weight, Width};
use skia_safe::{Font, FontHinting, FontStyle, Typeface};

use super::context::{TextContext, div_fix, mul_fix, table_data};
use super::fontconfig::{self as fc, Pattern};
use super::icu;
use crate::theme::Theme;

/// A font: a family and a size in points at 96 logical DPI.
#[derive(Clone, Debug, PartialEq)]
pub struct FontSpec {
    pub family: String,
    pub point_size: f64,
    pub bold: bool,
    pub italic: bool,
}

impl Default for FontSpec {
    fn default() -> Self {
        FontSpec { family: String::new(), point_size: 10.0, bold: false, italic: false }
    }
}

impl FontSpec {
    pub fn new(family: impl Into<String>, point_size: f64) -> FontSpec {
        FontSpec { family: family.into(), point_size, ..FontSpec::default() }
    }

    fn style(&self) -> FontStyle {
        FontStyle::new(
            if self.bold { Weight::BOLD } else { Weight::NORMAL },
            Width::NORMAL,
            if self.italic { Slant::Italic } else { Slant::Upright },
        )
    }

    /// The system's fixed-pitch font: the theme's fixed family ("Noto Mono"
    /// unless set) at the theme's point size.
    pub fn system_fixed() -> FontSpec {
        Theme::with(|theme| FontSpec {
            family: match theme.fixed_font_family.as_str() {
                "" => "Noto Mono".into(),
                family => family.into(),
            },
            point_size: theme.font_point_size,
            bold: false,
            italic: false,
        })
    }
}

/// The pixel size for a point size at 96 logical DPI: rounded to two
/// decimals, then to whole pixels.
pub fn pixel_size_for_points(points: f64) -> f64 {
    let size = (points * 96.0 / 72.0 * 100.0 + 0.5).floor() / 100.0;
    (size + 0.5).floor().max(1.0)
}

/// A value in 26.6 fixed point, rounded.
fn fixed_real(value: f64) -> f64 {
    (value * 64.0).round() / 64.0
}

/// Rounded half away from zero.
fn rounded(value: f64) -> i32 {
    if value >= 0.0 { (value + 0.5) as i32 } else { (value - 0.5) as i32 }
}

/// The face a family is drawn in, else fontconfig's sans-serif, else any.
pub fn match_typeface(family: &str, style: FontStyle) -> Option<Typeface> {
    let context = TextContext::current();
    let fonts = context.font_manager();
    if !family.is_empty() {
        if let Some(typeface) = fonts.match_family_style(family, style) {
            return Some(typeface);
        }
    }
    fonts.match_family_style(context.family(), style).or_else(|| fonts.legacy_make_typeface(None::<&str>, style))
}

/// Whether the character asks for emoji presentation, which goes to the
/// colour emoji font first.
pub fn presents_as_emoji(c: char) -> bool {
    icu::has_binary_property(u32::from(c), icu::PROPERTY_EMOJI_PRESENTATION)
}

/// The fonts a character the family lacks is drawn in: every family in
/// fontconfig's sorted order for the family's pattern (its slant and the
/// session's language), the first with a glyph for the character.
pub struct FontFallback {
    family: String,
    style: FontStyle,
    families: Option<Vec<String>>,
    typefaces: Vec<Option<Option<Typeface>>>,
    found: HashMap<char, Option<Typeface>>,
}

/// Characters remembered before the cache starts over.
const MAXIMUM_FOUND: usize = 65536;

impl FontFallback {
    pub fn new(family: impl Into<String>, style: FontStyle) -> FontFallback {
        FontFallback { family: family.into(), style, families: None, typefaces: Vec::new(), found: HashMap::new() }
    }

    fn sort(&self) -> Vec<String> {
        let mut pattern = Pattern::new();
        pattern.add_string(fc::FAMILY, &self.family);
        let slant = match self.style.slant() {
            Slant::Italic => fc::SLANT_ITALIC,
            Slant::Oblique => fc::SLANT_OBLIQUE,
            _ => fc::SLANT_ROMAN,
        };
        pattern.add_integer(fc::SLANT, slant);
        // The session's language, so CJK takes the locale's variant.
        let mut defaults = Pattern::new();
        defaults.default_substitute();
        if let Some(language) = defaults.view().string(fc::LANG, 0) {
            pattern.add_string(fc::LANG, &language);
        }
        pattern.substitute();
        let Some(fonts) = pattern.font_sort() else { return Vec::new() };
        let mut seen = vec![self.family.to_ascii_lowercase()];
        let mut families = Vec::new();
        for font in fonts.patterns() {
            let Some(name) = font.string(fc::FAMILY, 0) else { continue };
            let key = name.to_ascii_lowercase();
            if !seen.contains(&key) {
                seen.push(key);
                families.push(name);
            }
        }
        families
    }

    /// None when no installed family has the character.
    pub fn typeface_for(&mut self, c: char) -> Option<Typeface> {
        if let Some(found) = self.found.get(&c) {
            return found.clone();
        }
        if self.families.is_none() {
            let families = self.sort();
            self.typefaces = vec![None; families.len()];
            self.families = Some(families);
        }
        if self.found.len() >= MAXIMUM_FOUND {
            self.found.clear();
        }
        let context = TextContext::current();
        let families = self.families.as_deref().unwrap_or_default();
        let mut found = None;
        for (family, slot) in families.iter().zip(&mut self.typefaces) {
            let typeface = slot.get_or_insert_with(|| context.font_manager().match_family_style(family, self.style));
            if let Some(typeface) = typeface {
                if typeface.unichar_to_glyph(c as i32) != 0 {
                    found = Some(typeface.clone());
                    break;
                }
            }
        }
        self.found.insert(c, found.clone());
        found
    }
}

/// A font's faces: its own, the colour emoji font and fallbacks, found by
/// character.
pub struct FontFaces {
    spec: FontSpec,
    primary: Option<Typeface>,
    emoji: Option<Option<Typeface>>,
    fallback: Option<FontFallback>,
    by_character: HashMap<char, Option<Typeface>>,
}

impl FontFaces {
    pub fn new(spec: FontSpec) -> FontFaces {
        let primary = match_typeface(&spec.family, spec.style());
        FontFaces { spec, primary, emoji: None, fallback: None, by_character: HashMap::new() }
    }

    pub fn primary(&self) -> Option<&Typeface> {
        self.primary.as_ref()
    }

    /// The colour emoji font when it has the character.
    pub fn emoji_face(&mut self, c: char) -> Option<Typeface> {
        let emoji = self.emoji.get_or_insert_with(|| {
            let fonts = TextContext::current();
            let fonts = fonts.font_manager();
            fonts
                .match_family_style("emoji", FontStyle::default())
                .or_else(|| fonts.match_family_style("Noto Color Emoji", FontStyle::default()))
        });
        emoji.as_ref().filter(|emoji| emoji.unichar_to_glyph(c as i32) != 0).cloned()
    }

    /// The face drawing the character: the colour emoji font for emoji
    /// presentation, else the font's own when it has it, else fontconfig's
    /// fallback; the font's own when nothing has it.
    pub fn face_for(&mut self, c: char) -> Option<Typeface> {
        let primary = self.primary.clone()?;
        if let Some(found) = self.by_character.get(&c) {
            return found.clone();
        }
        if self.by_character.len() >= MAXIMUM_FOUND {
            self.by_character.clear();
        }
        let face = if let Some(emoji) = presents_as_emoji(c).then(|| self.emoji_face(c)).flatten() {
            emoji
        } else if primary.unichar_to_glyph(c as i32) != 0 {
            primary
        } else {
            let spec = &self.spec;
            let fallback = self.fallback.get_or_insert_with(|| FontFallback::new(spec.family.clone(), spec.style()));
            fallback.typeface_for(c).unwrap_or(primary)
        };
        self.by_character.insert(c, Some(face.clone()));
        Some(face)
    }
}

/// A font's metrics in a window of the scale, in logical pixels: the whole
/// pixel size of the point size, the line metrics of the hhea table
/// overridden by OS/2, rounded to whole pixels only where metrics are
/// hinted (scale 1 with full or medium hinting and a hinted layout).
pub struct FontMetrics {
    pixel_size: f64,
    ascent: f64,
    descent: f64,
    leading: f64,
    underline_position: f64,
    line_thickness: f64,
    round_advances: bool,
    family: String,
    fixed_pitch: bool,
    faces: RefCell<FontFaces>,
}

impl FontMetrics {
    pub fn new(spec: &FontSpec, scale: f64, hinted_layout: bool) -> FontMetrics {
        let faces = FontFaces::new(spec.clone());
        let mut metrics = FontMetrics {
            pixel_size: pixel_size_for_points(spec.point_size),
            ascent: 0.0,
            descent: 0.0,
            leading: 0.0,
            underline_position: 0.0,
            line_thickness: 1.0,
            round_advances: false,
            family: String::new(),
            fixed_pitch: false,
            faces: RefCell::new(faces),
        };
        let Some(typeface) = metrics.faces.borrow().primary().cloned() else {
            return metrics;
        };
        metrics.family = typeface.family_name();
        metrics.fixed_pitch = family_is_fixed_pitch(&metrics.family);
        metrics.round_advances = TextContext::current().rounds_metrics(scale, hinted_layout);
        let units_per_em = typeface.units_per_em().unwrap_or(1000).max(1);
        let per_unit = metrics.pixel_size / f64::from(units_per_em);

        // FreeType's size metrics first.
        let mut unscaled = Font::new(typeface.clone(), metrics.pixel_size as f32);
        unscaled.set_hinting(FontHinting::None);
        let (_, font_metrics) = unscaled.metrics();
        metrics.ascent = fixed_real(-f64::from(font_metrics.ascent));
        metrics.descent = fixed_real(f64::from(font_metrics.descent));
        metrics.leading = fixed_real(f64::from(font_metrics.leading));

        // Then hhea, overridden by OS/2: its typo metrics with
        // USE_TYPO_METRICS, else its usWinAscent and usWinDescent.
        let read_i16 = |table: &[u8], at: usize| f64::from(i16::from_be_bytes([table[at], table[at + 1]]));
        let read_u16 = |table: &[u8], at: usize| u16::from_be_bytes([table[at], table[at + 1]]);
        let hhea = table_data(&typeface, b"hhea");
        if hhea.len() >= 10 && (read_i16(&hhea, 4) != 0.0 || read_i16(&hhea, 6) != 0.0) {
            metrics.ascent = fixed_real(read_i16(&hhea, 4) * per_unit);
            metrics.descent = -fixed_real(read_i16(&hhea, 6) * per_unit);
            metrics.leading = fixed_real(read_i16(&hhea, 8) * per_unit);
        }
        let os2 = table_data(&typeface, b"OS/2");
        if os2.len() >= 78 {
            if read_u16(&os2, 62) & 0x80 != 0 {
                if read_i16(&os2, 68) != 0.0 || read_i16(&os2, 70) != 0.0 {
                    metrics.ascent = fixed_real(read_i16(&os2, 68) * per_unit);
                    metrics.descent = -fixed_real(read_i16(&os2, 70) * per_unit);
                    metrics.leading = fixed_real(read_i16(&os2, 72) * per_unit);
                }
            } else if read_u16(&os2, 74) != 0 || read_u16(&os2, 76) != 0 {
                metrics.ascent = fixed_real(f64::from(read_u16(&os2, 74)) * per_unit);
                metrics.descent = fixed_real(f64::from(read_u16(&os2, 76)) * per_unit);
                metrics.leading = 0.0;
            }
        }
        // Each rounded on its own.
        if metrics.round_advances {
            metrics.ascent = (metrics.ascent + 0.5).floor();
            metrics.descent = (metrics.descent + 0.5).floor();
            metrics.leading = (metrics.leading + 0.5).floor();
        }

        // The underline from the post table, through FreeType's fixed point.
        let post = table_data(&typeface, b"post");
        if post.len() >= 12 {
            let y_scale = div_fix(metrics.pixel_size as i64 * 64, i64::from(units_per_em));
            let post_thickness = i16::from_be_bytes([post[10], post[11]]);
            // FreeType moves the table's top edge to the stem's centre.
            let face_position = i16::from_be_bytes([post[8], post[9]]).wrapping_sub(post_thickness / 2);
            let thickness = mul_fix(i64::from(post_thickness), y_scale);
            let center = -mul_fix(i64::from(face_position), y_scale);
            metrics.line_thickness = thickness as f64 / 64.0;
            metrics.underline_position = (center - thickness / 2) as f64 / 64.0;
        } else {
            let score = if spec.bold { 700.0 } else { 400.0 } * metrics.pixel_size;
            metrics.line_thickness = (score / 7000.0).floor();
            if metrics.line_thickness < 2.0 && score >= 1050.0 {
                metrics.line_thickness = 2.0;
            }
            metrics.underline_position = ((metrics.line_thickness * 2.0 + 3.0) / 6.0).floor();
        }
        if metrics.line_thickness < 1.0 {
            metrics.line_thickness = 1.0;
        }
        metrics
    }

    /// Whole pixels.
    pub fn pixel_size(&self) -> f64 {
        self.pixel_size
    }

    pub fn ascent_f(&self) -> f64 {
        self.ascent
    }

    pub fn descent_f(&self) -> f64 {
        self.descent
    }

    pub fn leading_f(&self) -> f64 {
        self.leading
    }

    pub fn height_f(&self) -> f64 {
        self.ascent + self.descent
    }

    pub fn line_spacing_f(&self) -> f64 {
        self.leading + self.ascent + self.descent
    }

    pub fn underline_position_f(&self) -> f64 {
        self.underline_position
    }

    pub fn line_width_f(&self) -> f64 {
        self.line_thickness
    }

    pub fn strike_out_position_f(&self) -> f64 {
        self.ascent / 3.0
    }

    pub fn overline_position_f(&self) -> f64 {
        self.ascent + 1.0
    }

    pub fn ascent(&self) -> i32 {
        rounded(self.ascent)
    }

    pub fn descent(&self) -> i32 {
        rounded(self.descent)
    }

    pub fn leading(&self) -> i32 {
        rounded(self.leading)
    }

    /// The ascent and descent, each rounded first.
    pub fn height(&self) -> i32 {
        self.ascent() + self.descent()
    }

    pub fn line_spacing(&self) -> i32 {
        self.leading() + self.ascent() + self.descent()
    }

    pub fn underline_position(&self) -> i32 {
        rounded(self.underline_position)
    }

    pub fn strike_out_position(&self) -> i32 {
        (self.ascent() / 3).max(1)
    }

    pub fn overline_position(&self) -> i32 {
        self.ascent() + 1
    }

    pub fn line_width(&self) -> i32 {
        rounded(self.line_thickness)
    }

    /// The family matched.
    pub fn family(&self) -> &str {
        &self.family
    }

    /// Whether the family's glyphs share one width.
    pub fn fixed_pitch(&self) -> bool {
        self.fixed_pitch
    }

    /// The characters' advances, unshaped, each from the face that draws
    /// it: whole pixels where metrics are hinted, else 26.6 truncated.
    pub fn horizontal_advance_f(&self, text: &str) -> f64 {
        let mut faces = self.faces.borrow_mut();
        let mut total = 0.0;
        for c in text.chars() {
            let Some(typeface) = faces.face_for(c) else { return 0.0 };
            let glyph = typeface.unichar_to_glyph(c as i32);
            let mut font = Font::new(typeface, self.pixel_size as f32);
            font.set_hinting(FontHinting::None);
            font.set_linear_metrics(true);
            font.set_subpixel(true);
            let mut advance = [0.0f32];
            font.get_widths(&[glyph], &mut advance);
            let advance = f64::from(advance[0]);
            total += if self.round_advances { advance.round() } else { (advance * 64.0).floor() / 64.0 };
        }
        total
    }

    pub fn horizontal_advance(&self, text: &str) -> i32 {
        rounded(self.horizontal_advance_f(text))
    }
}

/// An installed family, and whether its glyphs share one width.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontFamilyInfo {
    pub name: String,
    pub fixed_pitch: bool,
}

/// Families as fontconfig lists them: each font's first family, and a
/// further family of the same language naming another style; the rest are
/// aliases. A family's pitch is that of the font listed last, then the
/// generic families. Families are kept once without regard to case.
fn list_families(only: Option<&str>) -> Vec<FontFamilyInfo> {
    let mut families: BTreeMap<String, FontFamilyInfo> = BTreeMap::new();
    let mut register = |name: &str, fixed_pitch: bool| {
        families
            .entry(name.to_ascii_lowercase())
            .or_insert_with(|| FontFamilyInfo { name: name.to_owned(), fixed_pitch })
            .fixed_pitch = fixed_pitch;
    };
    let mut pattern = Pattern::new();
    pattern.add_bool(fc::VARIABLE, false);
    if let Some(only) = only {
        pattern.add_string(fc::FAMILY, only);
    }
    if let Some(fonts) = pattern.font_list(&[fc::FAMILY, fc::STYLE, fc::SPACING, fc::FAMILY_LANG]) {
        for font in fonts.patterns() {
            let Some(family) = font.string(fc::FAMILY, 0) else { continue };
            let fixed = font.integer(fc::SPACING, 0).unwrap_or(0) >= fc::MONO;
            register(&family, fixed);
            let language = font.string(fc::FAMILY_LANG, 0).unwrap_or_default();
            let style = font.string(fc::STYLE, 0).unwrap_or_default();
            for k in 1.. {
                let Some(alternative) = font.string(fc::FAMILY, k) else { break };
                let alternative_style = font.string(fc::STYLE, k).unwrap_or_else(|| style.clone());
                let alternative_language = font.string(fc::FAMILY_LANG, k).unwrap_or_else(|| language.clone());
                if alternative_language == language && alternative_style != style {
                    register(&alternative, fixed);
                }
            }
        }
    }
    register("Serif", false);
    register("Sans Serif", false);
    register("Monospace", true);
    families.into_values().collect()
}

/// The installed families, sorted without regard to case, each with
/// whether it is fixed pitch.
pub fn font_families() -> Vec<FontFamilyInfo> {
    list_families(None)
}

fn family_is_fixed_pitch(family: &str) -> bool {
    thread_local! {
        static KNOWN: RefCell<HashMap<String, bool>> = RefCell::default();
    }
    if let Some(fixed) = KNOWN.with(|known| known.borrow().get(family).copied()) {
        return fixed;
    }
    let fixed = list_families(Some(family)).iter().any(|candidate| candidate.name == family && candidate.fixed_pitch);
    KNOWN.with(|known| known.borrow_mut().insert(family.to_owned(), fixed));
    fixed
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRINTABLE: &str =
        " !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~";

    // Reference metrics measured on the laptop (fontconfig hintfull) for the
    // 95 printable ASCII characters: ascent, descent, height, leading,
    // underline, strike-out, overline, line width, advance, underline in
    // fractions, fixed pitch.
    #[allow(clippy::type_complexity)]
    const REFERENCE: [(&str, f64, [i32; 9], f64, bool); 10] = [
        ("DejaVu Sans Mono", 9.0, [11, 3, 14, 0, 0, 3, 12, 1, 665], 0.234375, true),
        ("DejaVu Sans Mono", 10.0, [12, 3, 15, 0, 0, 4, 13, 1, 760], 0.265625, true),
        ("DejaVu Sans Mono", 11.0, [14, 4, 18, 0, 0, 4, 15, 1, 855], 0.296875, true),
        ("DejaVu Sans Mono", 12.5, [16, 4, 20, 0, 0, 5, 17, 1, 950], 0.328125, true),
        ("Noto Sans Mono", 9.0, [13, 4, 17, 0, 1, 4, 14, 1, 665], 1.203125, false),
        ("Noto Sans Mono", 10.0, [14, 4, 18, 0, 1, 4, 15, 1, 760], 1.296875, false),
        ("Noto Sans Mono", 11.0, [16, 4, 20, 0, 2, 5, 17, 1, 855], 1.5, false),
        ("Noto Sans Mono", 12.5, [18, 5, 23, 0, 2, 6, 19, 1, 950], 1.703125, false),
        ("Noto Mono", 9.0, [11, 3, 14, 0, 1, 3, 12, 1, 665], 0.90625, true),
        ("Noto Mono", 11.0, [14, 4, 18, 0, 1, 4, 15, 1, 855], 1.125, true),
    ];

    #[test]
    fn metrics_match_reference() {
        let rounds = TextContext::current().rounds_metrics(1.0, true);
        for (family, points, expected, underline_f, fixed_pitch) in REFERENCE {
            for bold in [false, true] {
                let spec = FontSpec { family: family.into(), point_size: points, bold, italic: false };
                let metrics = FontMetrics::new(&spec, 1.0, true);
                if metrics.family() != family || !rounds {
                    continue;
                }
                let what = format!("{family} {points}{}", if bold { " bold" } else { "" });
                let found = [
                    metrics.ascent(),
                    metrics.descent(),
                    metrics.height(),
                    metrics.leading(),
                    metrics.underline_position(),
                    metrics.strike_out_position(),
                    metrics.overline_position(),
                    metrics.line_width(),
                    metrics.horizontal_advance(PRINTABLE),
                ];
                assert_eq!(found, expected, "{what}");
                assert_eq!(metrics.underline_position_f(), underline_f, "{what}");
                assert_eq!(metrics.fixed_pitch(), fixed_pitch, "{what}");
            }
        }
    }

    #[test]
    fn point_sizes_take_whole_pixels() {
        assert_eq!(pixel_size_for_points(9.0), 12.0);
        assert_eq!(pixel_size_for_points(10.0), 13.0);
        assert_eq!(pixel_size_for_points(12.5), 17.0);
        assert_eq!(pixel_size_for_points(0.1), 1.0);
    }

    #[test]
    fn lists_families_sorted_with_pitch() {
        let families = font_families();
        assert!(!families.is_empty());
        for pair in families.windows(2) {
            assert!(pair[0].name.to_ascii_lowercase() <= pair[1].name.to_ascii_lowercase());
        }
        for family in &families {
            if family.name == "DejaVu Sans Mono" {
                assert!(family.fixed_pitch);
            }
            if family.name == "DejaVu Sans" {
                assert!(!family.fixed_pitch);
            }
        }
        assert!(families.iter().any(|family| family.name == "Monospace" && family.fixed_pitch));
    }

    #[test]
    fn the_system_fixed_font_follows_the_theme() {
        let font = FontSpec::system_fixed();
        assert!(!font.family.is_empty());
        assert!(font.point_size > 0.0);
    }

    #[test]
    fn fallback_finds_a_face_with_the_character() {
        let mut fallback = FontFallback::new("DejaVu Sans Mono", FontStyle::default());
        if let Some(face) = fallback.typeface_for('\u{4E2D}') {
            assert_ne!(face.unichar_to_glyph(0x4E2D), 0);
        }
        // A private-use character nothing draws.
        assert!(fallback.typeface_for('\u{F8FF}').is_none_or(|face| face.unichar_to_glyph(0xF8FF) != 0));
    }
}
