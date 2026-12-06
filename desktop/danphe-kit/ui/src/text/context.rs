// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The fonts and rendering settings every text on a thread shares: the
//! system font manager with fontconfig's fallback, the families matched the
//! way Danphe has always matched them, the vertical metrics of each face,
//! and what fontconfig asks for (antialiasing, subpixel order, hinting).
//!
//! Text lays out at a whole logical pixel size with unhinted advances, each
//! line as tall as its ascent and descent rounded up, and is drawn at the
//! device size.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use skia_safe::font::Edging;
use skia_safe::font_style::{Slant, Weight, Width};
use skia_safe::textlayout::{FontCollection, TextStyle, TypefaceFontProvider};
use skia_safe::{
    Data, Font, FontHinting, FontMgr, FontStyle, PixelGeometry, SurfaceProps, SurfacePropsFlags, Typeface,
};

use super::fontconfig::{self as fc, Pattern};
use crate::geometry::Color;
use crate::theme::Theme;

/// Inter ships its large-size cut as a separate family, taken from this
/// pixel size up.
const INTER_DISPLAY_PIXEL_SIZE: f64 = 20.0;

/// Inter's published tracking curve: letter spacing in ems for a size in
/// pixels, looser below 12 px and tighter above.
fn inter_tracking(pixel_size: f64) -> f64 {
    -0.0223 + 0.185 * (-0.1745 * pixel_size).exp()
}

/// A font's vertical metrics, in logical pixels.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct VerticalMetrics {
    pub ascent: f64,
    pub descent: f64,
    pub x_height: f64,
    pub cap_height: f64,
}

/// How a window lays its text out: its scale, and whether advances and line
/// metrics are hinted onto whole pixels (off for surfaces that scale their
/// content, such as the compositor's lock screen and switcher).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TextLayoutMode {
    pub scale: f64,
    pub hinted: bool,
}

impl Default for TextLayoutMode {
    fn default() -> Self {
        TextLayoutMode { scale: 1.0, hinted: true }
    }
}

/// What the window being painted is, for how its text is blended. The
/// window sets it before each frame with [`TextContext::set_target`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TextTarget {
    /// The window's background is transparent, so its own canvas counts as
    /// translucent: Skia's subpixel masks assume an opaque target and would
    /// leave every glyph edge opaque there.
    pub transparent_window: bool,
    /// Subpixel text over translucent targets blends per channel; when off
    /// it stays greyscale there.
    pub translucent_subpixel: bool,
}

impl Default for TextTarget {
    fn default() -> Self {
        TextTarget { transparent_window: false, translucent_subpixel: true }
    }
}

/// One font of a family as fontconfig lists it.
#[derive(Clone, Debug)]
struct ListedFont {
    style: FontStyle,
    family: String,
    file: String,
    index: i32,
}

/// A family's fonts: fontconfig's listing, made into typefaces one at a time
/// as styles are asked for, or, for a family fontconfig lists nothing under,
/// the typefaces Skia's own match found.
enum FamilyFaces {
    Listed(Vec<ListedFont>),
    Typefaces(Vec<Typeface>),
}

/// The line metrics of a face, in font units.
#[derive(Copy, Clone, Debug, Default)]
struct Tables {
    units_per_em: i32,
    ascent: f64,
    descent: f64,
    x_height: i32,
    cap_height: i32,
    has_cap_height: bool,
}

/// What fontconfig asks text to look like.
#[derive(Copy, Clone, Debug)]
struct Rendering {
    edging: Edging,
    fontconfig_hinting: FontHinting,
    hinting: FontHinting,
    pixel_geometry: PixelGeometry,
}

pub struct TextContext {
    fonts: FontMgr,
    collection: RefCell<FontCollection>,
    provider: RefCell<TypefaceFontProvider>,
    family: String,
    locale: RefCell<String>,
    rendering: Rendering,
    target: Cell<TextTarget>,
    tables: RefCell<HashMap<u32, Tables>>,
    families: RefCell<HashMap<String, Rc<FamilyFaces>>>,
    file_typefaces: RefCell<HashMap<(String, i32), Option<Typeface>>>,
    /// Family and style asked for, with whether a face answered.
    prepared: RefCell<HashMap<(String, i32, i32, i32), bool>>,
    /// Faces registered under a family name, so none is registered twice.
    registered: RefCell<HashSet<(String, u32)>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Rc<TextContext>>> = const { RefCell::new(None) };
}

/// The LC_CTYPE locale the environment names, as the C library would pick
/// it: LC_ALL, then LC_CTYPE, then LANG.
fn environment_ctype() -> String {
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.is_empty())
        .unwrap_or_default()
}

/// "zh_CN.UTF-8" becomes "zh-CN"; "C" and "POSIX" name no language.
fn locale_name(ctype: &str) -> String {
    let end = ctype.find(['.', '@']).unwrap_or(ctype.len());
    let locale = &ctype[..end];
    if locale == "C" || locale == "POSIX" {
        return String::new();
    }
    locale.replace('_', "-")
}

/// Piecewise linear, as Skia maps fontconfig's weights and widths.
fn map_ranges(value: f32, ranges: &[(i32, i32)]) -> i32 {
    let (first_fc, first_css) = ranges[0];
    if value < first_fc as f32 {
        return first_css;
    }
    for pair in ranges.windows(2) {
        let ((fc0, css0), (fc1, css1)) = (pair[0], pair[1]);
        if value < fc1 as f32 {
            let result = (value - fc0 as f32) * (css1 - css0) as f32 / (fc1 - fc0) as f32 + css0 as f32;
            return result.round() as i32;
        }
    }
    ranges[ranges.len() - 1].1
}

/// The style Skia's fontconfig typefaces report for a listed font.
fn style_from_pattern(pattern: &fc::PatternRef<'_>) -> FontStyle {
    const WEIGHTS: [(i32, i32); 12] = [
        (fc::WEIGHT_THIN, 100),
        (fc::WEIGHT_EXTRALIGHT, 200),
        (fc::WEIGHT_LIGHT, 300),
        (fc::WEIGHT_DEMILIGHT, 350),
        (fc::WEIGHT_BOOK, 380),
        (fc::WEIGHT_REGULAR, 400),
        (fc::WEIGHT_MEDIUM, 500),
        (fc::WEIGHT_DEMIBOLD, 600),
        (fc::WEIGHT_BOLD, 700),
        (fc::WEIGHT_EXTRABOLD, 800),
        (fc::WEIGHT_BLACK, 900),
        (fc::WEIGHT_EXTRABLACK, 1000),
    ];
    const WIDTHS: [(i32, i32); 9] = [
        (fc::WIDTH_ULTRACONDENSED, 1),
        (fc::WIDTH_EXTRACONDENSED, 2),
        (fc::WIDTH_CONDENSED, 3),
        (fc::WIDTH_SEMICONDENSED, 4),
        (fc::WIDTH_NORMAL, 5),
        (fc::WIDTH_SEMIEXPANDED, 6),
        (fc::WIDTH_EXPANDED, 7),
        (fc::WIDTH_EXTRAEXPANDED, 8),
        (fc::WIDTH_ULTRAEXPANDED, 9),
    ];
    let weight = map_ranges(pattern.integer(fc::WEIGHT, 0).unwrap_or(fc::WEIGHT_REGULAR) as f32, &WEIGHTS);
    let width = map_ranges(pattern.integer(fc::WIDTH, 0).unwrap_or(fc::WIDTH_NORMAL) as f32, &WIDTHS);
    let slant = match pattern.integer(fc::SLANT, 0).unwrap_or(fc::SLANT_ROMAN) {
        fc::SLANT_ITALIC => Slant::Italic,
        fc::SLANT_OBLIQUE => Slant::Oblique,
        _ => Slant::Upright,
    };
    FontStyle::new(Weight::from(weight), Width::from(width), slant)
}

/// The static fonts whose first family is the one named.
fn list_family(family: &str) -> Vec<ListedFont> {
    let mut pattern = Pattern::new();
    pattern.add_string(fc::FAMILY, family);
    pattern.add_bool(fc::VARIABLE, false);
    let Some(fonts) = pattern.font_list(&[fc::FAMILY, fc::FILE, fc::INDEX, fc::WEIGHT, fc::WIDTH, fc::SLANT]) else {
        return Vec::new();
    };
    fonts
        .patterns()
        .filter_map(|font| {
            let first = font.string(fc::FAMILY, 0)?;
            if !first.eq_ignore_ascii_case(family) {
                return None;
            }
            let file = font.string(fc::FILE, 0)?;
            Some(ListedFont {
                style: style_from_pattern(&font),
                family: first,
                file,
                index: font.integer(fc::INDEX, 0).unwrap_or(0),
            })
        })
        .collect()
}

/// The family fontconfig answers with, for an alias or a family that is
/// not installed.
fn matched_family(family: &str) -> Option<String> {
    let mut pattern = Pattern::new();
    pattern.add_string(fc::FAMILY, family);
    pattern.substitute();
    pattern.font_match()?.view().string(fc::FAMILY, 0)
}

/// The index of the style closest to the one asked for, by the CSS font
/// matching rules: width first, then slant, then weight. Ties go to the
/// first.
pub(crate) fn closest_style(styles: &[FontStyle], wanted: FontStyle) -> Option<usize> {
    let wanted_width = *wanted.width();
    let wanted_weight = *wanted.weight();
    let wanted_slant = wanted.slant() as usize;
    let mut best: Option<(i32, usize)> = None;
    for (index, style) in styles.iter().enumerate() {
        let width = *style.width();
        let weight = *style.weight();
        let mut score = if wanted_width <= *Width::NORMAL {
            if width <= wanted_width { 10 - wanted_width + width } else { 10 - width }
        } else if width > wanted_width {
            10 + wanted_width - width
        } else {
            width
        };
        score <<= 8;
        const SLANTS: [[i32; 3]; 3] = [[3, 1, 2], [1, 3, 2], [1, 2, 3]];
        score += SLANTS[wanted_slant.min(2)][(style.slant() as usize).min(2)];
        score <<= 8;
        score += if wanted_weight == weight {
            1000
        } else if wanted_weight < 400 {
            if weight <= wanted_weight { 1000 - wanted_weight + weight } else { 1000 - weight }
        } else if wanted_weight <= 500 {
            if weight >= wanted_weight && weight <= 500 {
                1000 + wanted_weight - weight
            } else if weight <= wanted_weight {
                500 + weight
            } else {
                1000 - weight
            }
        } else if weight > wanted_weight {
            1000 + wanted_weight - weight
        } else {
            weight
        };
        if best.is_none_or(|(top, _)| top < score) {
            best = Some((score, index));
        }
    }
    best.map(|(_, index)| index)
}

fn read_i16(table: &[u8], offset: usize) -> i16 {
    i16::from_be_bytes([table[offset], table[offset + 1]])
}

fn read_u16(table: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([table[offset], table[offset + 1]])
}

pub(crate) fn table_data(typeface: &Typeface, tag: &[u8; 4]) -> Vec<u8> {
    let tag = u32::from_be_bytes(*tag);
    let size = typeface.get_table_size(tag).unwrap_or(0);
    let mut data = vec![0; size];
    if size > 0 {
        let read = typeface.get_table_data(tag, &mut data);
        data.truncate(read);
    }
    data
}

/// 26.6 fixed point from a real, truncated.
fn fixed_from_real(value: f64) -> i64 {
    (value * 64.0) as i64
}

/// 26.6 division, rounded.
fn fixed_divide(a: i64, b: i64) -> i64 {
    let result = ((a.abs() << 6) + b.abs() / 2) / b.abs();
    if (a < 0) != (b < 0) { -result } else { result }
}

fn fixed_round(value: i64) -> i64 {
    (value + 32) & -64
}

/// FreeType's 16.16 multiply and divide.
pub(crate) fn mul_fix(a: i64, b: i64) -> i64 {
    let result = (a.abs() * b.abs() + 0x8000) >> 16;
    if (a < 0) != (b < 0) { -result } else { result }
}

pub(crate) fn div_fix(a: i64, b: i64) -> i64 {
    if b == 0 {
        return 0;
    }
    let result = ((a.abs() << 16) + b.abs() / 2) / b.abs();
    if (a < 0) != (b < 0) { -result } else { result }
}

fn read_rendering(locale: &str) -> (String, Rendering) {
    let mut rendering = Rendering {
        edging: Edging::AntiAlias,
        fontconfig_hinting: FontHinting::Slight,
        hinting: FontHinting::Slight,
        pixel_geometry: PixelGeometry::Unknown,
    };
    let mut family = String::from("sans-serif");
    let Some(mut pattern) = Pattern::parse("sans-serif") else {
        return (family, rendering);
    };
    if !locale.is_empty() {
        pattern.add_string(fc::LANG, locale);
    }
    pattern.substitute();
    let Some(matched) = pattern.font_match() else {
        return (family, rendering);
    };
    let matched = matched.view();
    if let Some(name) = matched.string(fc::FAMILY, 0) {
        family = name;
    }
    let antialias = matched.boolean(fc::ANTIALIAS, 0).unwrap_or(true);
    let rgba = matched.integer(fc::RGBA, 0).unwrap_or(0);
    let hinting = matched.boolean(fc::HINTING, 0).unwrap_or(true);
    let hint_style = matched.integer(fc::HINT_STYLE, 0).unwrap_or(fc::HINT_SLIGHT);

    rendering.pixel_geometry = match rgba {
        fc::RGBA_RGB => PixelGeometry::RGBH,
        fc::RGBA_BGR => PixelGeometry::BGRH,
        fc::RGBA_VRGB => PixelGeometry::RGBV,
        fc::RGBA_VBGR => PixelGeometry::BGRV,
        _ => PixelGeometry::Unknown,
    };
    rendering.edging = if !antialias {
        Edging::Alias
    } else if rendering.pixel_geometry != PixelGeometry::Unknown {
        Edging::SubpixelAntiAlias
    } else {
        Edging::AntiAlias
    };
    rendering.fontconfig_hinting = if !hinting {
        FontHinting::None
    } else {
        match hint_style {
            fc::HINT_NONE => FontHinting::None,
            fc::HINT_SLIGHT => FontHinting::Slight,
            fc::HINT_MEDIUM => FontHinting::Normal,
            _ => FontHinting::Full,
        }
    };
    // Glyphs keep vertical hinting only: horizontal hinting would round the
    // advances, which stay unhinted.
    rendering.hinting =
        if rendering.fontconfig_hinting == FontHinting::None { FontHinting::None } else { FontHinting::Slight };
    (family, rendering)
}

impl TextContext {
    /// For text in the LC_CTYPE locale named, such as "en_US.UTF-8".
    pub fn new(ctype_locale: &str) -> TextContext {
        let locale = locale_name(ctype_locale);
        let fonts = FontMgr::new();
        let provider = TypefaceFontProvider::new();
        let mut collection = FontCollection::new();
        collection.set_default_font_manager(fonts.clone(), None::<&str>);
        collection.set_asset_font_manager(Some(FontMgr::from(provider.clone())));
        collection.enable_font_fallback();
        let (family, rendering) = read_rendering(&locale);
        TextContext {
            fonts,
            collection: RefCell::new(collection),
            provider: RefCell::new(provider),
            family,
            locale: RefCell::new(locale),
            rendering,
            target: Cell::new(TextTarget::default()),
            tables: RefCell::default(),
            families: RefCell::default(),
            file_typefaces: RefCell::default(),
            prepared: RefCell::default(),
            registered: RefCell::default(),
        }
    }

    /// The thread's context, made on first use for the environment's
    /// locale.
    pub fn current() -> Rc<TextContext> {
        CURRENT.with(|current| {
            current.borrow_mut().get_or_insert_with(|| Rc::new(TextContext::new(&environment_ctype()))).clone()
        })
    }

    /// The font collection paragraphs are built with.
    pub fn font_collection(&self) -> FontCollection {
        self.collection.borrow().clone()
    }

    /// The system font manager, for fallback and direct matches.
    pub fn font_manager(&self) -> &FontMgr {
        &self.fonts
    }

    /// Forgets matched families and fallback fonts, after fonts or the
    /// theme's font changed.
    pub fn clear_font_caches(&self) {
        let provider = TypefaceFontProvider::new();
        {
            let mut collection = self.collection.borrow_mut();
            collection.set_asset_font_manager(Some(FontMgr::from(provider.clone())));
            collection.clear_caches();
        }
        *self.provider.borrow_mut() = provider;
        self.families.borrow_mut().clear();
        self.file_typefaces.borrow_mut().clear();
        self.prepared.borrow_mut().clear();
        self.registered.borrow_mut().clear();
    }

    /// fontconfig's sans-serif family for the locale.
    pub fn family(&self) -> &str {
        &self.family
    }

    /// BCP 47, for picking the Han variant among fallback fonts.
    pub fn locale(&self) -> String {
        self.locale.borrow().clone()
    }

    /// After the session language changed; forgets the font caches.
    pub fn set_locale(&self, ctype_locale: &str) {
        let locale = locale_name(ctype_locale);
        if *self.locale.borrow() == locale {
            return;
        }
        *self.locale.borrow_mut() = locale;
        self.clear_font_caches();
    }

    /// The pixel size for a logical size: rounded to two decimals, then to
    /// whole pixels.
    pub fn pixel_size(logical_size: f64) -> f64 {
        ((logical_size * 100.0 + 0.5).floor() / 100.0).round()
    }

    /// The theme's family, or fontconfig's sans-serif without one.
    pub fn theme_family(&self) -> String {
        let family = Theme::with(|theme| theme.font_family.clone());
        if family.is_empty() { self.family.clone() } else { family }
    }

    /// The text style for a size in logical pixels (0 for the theme's),
    /// rounded as [`pixel_size`](Self::pixel_size) rounds it. A family given
    /// comes first, the theme's standing in where it lacks a character.
    pub fn style(&self, font_size: f64, weight: i32, italic: bool, color: Color, family: &str) -> TextStyle {
        let theme_family = self.theme_family();
        let primary = if family.is_empty() { theme_family.as_str() } else { family };
        let size = Self::pixel_size(if font_size > 0.0 { font_size } else { Theme::with(Theme::font_size) });
        let inter = primary == "Inter";
        let display = inter && size >= INTER_DISPLAY_PIXEL_SIZE;

        let mut families: Vec<&str> = Vec::with_capacity(3);
        if display {
            families.push("Inter Display");
        }
        families.push(primary);
        if !family.is_empty() {
            families.push(&theme_family);
        }

        let font_style = FontStyle::new(
            Weight::from(weight),
            Width::NORMAL,
            if italic { Slant::Italic } else { Slant::Upright },
        );
        self.prepare(&families, font_style);

        let mut style = TextStyle::new();
        style.set_font_families(&families);
        style.set_font_size(size as f32);
        // Inter Display already carries tighter display spacing.
        if inter && !display {
            style.set_letter_spacing((size * inter_tracking(size)) as f32);
        }
        style.set_font_style(font_style);
        style.set_color(skia_safe::Color::new(color.argb()));
        style.set_font_edging(self.rendering.edging);
        style.set_font_hinting(self.rendering.hinting);
        style.set_subpixel(true);
        let locale = self.locale.borrow();
        if !locale.is_empty() {
            style.set_locale(locale.as_str());
        }
        style
    }

    /// The face a family's text starts in: the family's, else the theme's,
    /// else fontconfig's sans-serif.
    pub fn typeface(&self, weight: i32, family: &str) -> Option<Typeface> {
        let style = FontStyle::new(Weight::from(weight), Width::NORMAL, Slant::Upright);
        let mut found = Vec::new();
        if !family.is_empty() {
            found = self.find_typefaces(&[family], style);
        }
        if found.is_empty() {
            found = self.find_typefaces(&[self.theme_family().as_str()], style);
        }
        if found.is_empty() {
            found = self.find_typefaces(&[self.family.as_str()], FontStyle::default());
        }
        found.into_iter().next()
    }

    fn find_typefaces(&self, families: &[&str], style: FontStyle) -> Vec<Typeface> {
        self.prepare(families, style);
        self.collection.borrow_mut().find_typefaces(families, style)
    }

    /// A face of a font file, installed or not: the face in the index's low
    /// 16 bits, a variable font's named instance above them.
    pub fn typeface_from_file(&self, path: &str, index: u32) -> Option<Typeface> {
        self.fonts.new_from_data(Data::from_filename(path)?, index)
    }

    /// Puts the faces answering each family for the style where the font
    /// collection finds them, as Danphe matches families: the family's own
    /// static fonts, else those of the family fontconfig answers with, else
    /// Skia's match kept to the family's own fonts.
    fn prepare(&self, families: &[&str], style: FontStyle) {
        let mut any = false;
        for family in families {
            any |= self.prepare_family(family, style);
        }
        // Nothing matched: the collection falls back to its default family.
        if !any {
            self.prepare_family("sans-serif", style);
        }
    }

    fn prepare_family(&self, family: &str, style: FontStyle) -> bool {
        let key = (family.to_owned(), *style.weight(), *style.width(), style.slant() as i32);
        if let Some(&found) = self.prepared.borrow().get(&key) {
            return found;
        }
        let faces = self.family_faces(family);
        let found = match &*faces {
            FamilyFaces::Typefaces(typefaces) => {
                for typeface in typefaces {
                    self.register(family, typeface);
                }
                !typefaces.is_empty()
            }
            FamilyFaces::Listed(fonts) => {
                let styles: Vec<FontStyle> = fonts.iter().map(|font| font.style).collect();
                match closest_style(&styles, style).and_then(|index| self.typeface_for(&fonts[index])) {
                    Some(typeface) => {
                        self.register(family, &typeface);
                        true
                    }
                    None => false,
                }
            }
        };
        self.prepared.borrow_mut().insert(key, found);
        found
    }

    fn register(&self, family: &str, typeface: &Typeface) {
        if self.registered.borrow_mut().insert((family.to_owned(), typeface.unique_id())) {
            self.provider.borrow_mut().register_typeface(typeface.clone(), Some(family));
        }
    }

    fn family_faces(&self, family: &str) -> Rc<FamilyFaces> {
        if let Some(faces) = self.families.borrow().get(family) {
            return faces.clone();
        }
        let mut fonts = list_family(family);
        if fonts.is_empty() {
            if let Some(name) = matched_family(family) {
                fonts = list_family(&name);
            }
        }
        let faces = if fonts.is_empty() {
            FamilyFaces::Typefaces(self.match_family_from_all_fonts(family))
        } else {
            FamilyFaces::Listed(fonts)
        };
        let faces = Rc::new(faces);
        self.families.borrow_mut().insert(family.to_owned(), faces.clone());
        faces
    }

    /// Skia's own match, kept to the family's fonts, else to the first
    /// family it found.
    fn match_family_from_all_fonts(&self, family: &str) -> Vec<Typeface> {
        let mut set = self.fonts.match_family(family);
        let mut own = Vec::new();
        let mut first_name: Option<String> = None;
        let mut first_family = Vec::new();
        for index in 0..set.count() {
            let Some(typeface) = set.new_typeface(index) else {
                continue;
            };
            let name = typeface.family_name();
            if name.eq_ignore_ascii_case(family) {
                own.push(typeface.clone());
            }
            let first = first_name.get_or_insert_with(|| name.clone());
            if *first == name {
                first_family.push(typeface);
            }
        }
        if own.is_empty() { first_family } else { own }
    }

    /// The listed font's face, from its file when the file reports what
    /// fontconfig's own typeface would (the shaper fakes bold and italic by
    /// the style); named instances of variable fonts take fontconfig's.
    fn typeface_for(&self, font: &ListedFont) -> Option<Typeface> {
        let key = (font.file.clone(), font.index);
        if let Some(found) = self.file_typefaces.borrow().get(&key) {
            return found.clone();
        }
        let from_file = (font.index <= 0xffff)
            .then(|| self.typeface_from_file(&font.file, font.index as u32))
            .flatten();
        let typeface = from_file
            .filter(|typeface| typeface.font_style() == font.style && typeface.family_name() == font.family)
            .or_else(|| self.fonts.match_family_style(&font.family, font.style));
        self.file_typefaces.borrow_mut().insert(key, typeface.clone());
        typeface
    }

    fn tables(&self, typeface: &Typeface) -> Tables {
        if let Some(tables) = self.tables.borrow().get(&typeface.unique_id()) {
            return *tables;
        }
        let mut tables = Tables { units_per_em: typeface.units_per_em().unwrap_or(1000).max(1), ..Tables::default() };
        let hhea = table_data(typeface, b"hhea");
        if hhea.len() >= 10 && (read_i16(&hhea, 4) != 0 || read_i16(&hhea, 6) != 0) {
            tables.ascent = f64::from(read_i16(&hhea, 4));
            tables.descent = -f64::from(read_i16(&hhea, 6));
        }
        let os2 = table_data(typeface, b"OS/2");
        if os2.len() >= 78 {
            let selection = read_u16(&os2, 62);
            // USE_TYPO_METRICS.
            if selection & 0x80 != 0 {
                if read_i16(&os2, 68) != 0 || read_i16(&os2, 70) != 0 {
                    tables.ascent = f64::from(read_i16(&os2, 68));
                    tables.descent = -f64::from(read_i16(&os2, 70));
                }
            } else if read_u16(&os2, 74) != 0 || read_u16(&os2, 76) != 0 {
                tables.ascent = f64::from(read_u16(&os2, 74));
                tables.descent = f64::from(read_u16(&os2, 76));
            }
            if os2.len() >= 90 {
                tables.x_height = i32::from(read_i16(&os2, 86));
                tables.cap_height = i32::from(read_i16(&os2, 88));
                tables.has_cap_height = read_u16(&os2, 0) >= 2;
            }
        }
        if tables.ascent == 0.0 && tables.descent == 0.0 {
            let font = Font::new(typeface.clone(), tables.units_per_em as f32);
            let (_, metrics) = font.metrics();
            tables.ascent = -f64::from(metrics.ascent);
            tables.descent = f64::from(metrics.descent);
        }
        self.tables.borrow_mut().insert(typeface.unique_id(), tables);
        tables
    }

    /// Whether line metrics and advances are rounded to whole pixels: only
    /// unscaled, with a hinted layout, where fontconfig asks for full or
    /// medium hinting.
    pub fn rounds_metrics(&self, scale: f64, hinted_layout: bool) -> bool {
        scale == 1.0
            && hinted_layout
            && matches!(self.rendering.fontconfig_hinting, FontHinting::Normal | FontHinting::Full)
    }

    /// Whether glyph bounds and advances for ink bounds are hinted, as the
    /// metrics are.
    pub fn hints_glyph_metrics(&self, scale: f64, hinted_layout: bool) -> bool {
        self.rounds_metrics(scale, hinted_layout)
    }

    /// At a fractional device scale glyphs draw unhinted at quarter-pixel
    /// positions, baselines on whole rows; at whole scales as fontconfig
    /// asks.
    pub fn draws_unhinted(device_scale: f64) -> bool {
        (device_scale - device_scale.round()).abs() > 1e-3
    }

    /// The face's height metrics from OS/2 or hhea, in 26.6 fixed point;
    /// ascent and descent rounded to whole pixels where metrics are hinted.
    pub fn metrics(
        &self,
        typeface: Option<&Typeface>,
        pixel_size: f64,
        scale: f64,
        hinted_layout: bool,
    ) -> VerticalMetrics {
        let mut result = VerticalMetrics::default();
        let Some(typeface) = typeface else {
            return result;
        };
        let tables = self.tables(typeface);
        let units = i64::from(tables.units_per_em) * 64;
        let mut ascent = fixed_divide(fixed_from_real(tables.ascent * pixel_size), units);
        let mut descent = fixed_divide(fixed_from_real(tables.descent * pixel_size), units);
        if self.rounds_metrics(scale, hinted_layout) {
            ascent = fixed_round(ascent);
            descent = fixed_round(descent);
        }
        result.ascent = ascent as f64 / 64.0;
        result.descent = descent as f64 / 64.0;
        let ppem = pixel_size.round() as i64;
        if tables.x_height > 0 {
            result.x_height = fixed_divide(i64::from(tables.x_height) * ppem * 64, units) as f64 / 64.0;
        }
        if tables.has_cap_height {
            let y_scale = div_fix(ppem * 64, i64::from(tables.units_per_em));
            result.cap_height = mul_fix(i64::from(tables.cap_height), y_scale) as f64 / 64.0;
        }
        result
    }

    /// Surface properties for windows and layers: coverage blended linearly,
    /// without Skia's contrast and gamma that embolden light text on dark
    /// backgrounds. Without `subpixel` (or a subpixel order from fontconfig)
    /// text on the surface is greyscale.
    pub fn surface_props(&self, subpixel: bool) -> SurfaceProps {
        let geometry = if subpixel { self.rendering.pixel_geometry } else { PixelGeometry::Unknown };
        SurfaceProps::new_with_text_properties(SurfacePropsFlags::empty(), geometry, 0.0, 1.0)
    }

    pub fn edging(&self) -> Edging {
        self.rendering.edging
    }

    /// The hinting text styles carry: fontconfig's, at most slight.
    pub fn hinting(&self) -> FontHinting {
        self.rendering.hinting
    }

    /// What fontconfig asks for, which glyphs take at whole scales.
    pub fn fontconfig_hinting(&self) -> FontHinting {
        self.rendering.fontconfig_hinting
    }

    pub fn pixel_geometry(&self) -> PixelGeometry {
        self.rendering.pixel_geometry
    }

    pub fn target(&self) -> TextTarget {
        self.target.get()
    }

    /// The window being painted; set before each frame.
    pub fn set_target(&self, target: TextTarget) {
        self.target.set(target);
    }

    pub fn transparent_window(&self) -> bool {
        self.target.get().transparent_window
    }

    pub fn translucent_subpixel(&self) -> bool {
        self.target.get().translucent_subpixel
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style(weight: i32, width: i32, slant: Slant) -> FontStyle {
        FontStyle::new(Weight::from(weight), Width::from(width), slant)
    }

    #[test]
    fn locale_names_drop_encoding_and_modifier() {
        assert_eq!(locale_name("zh_CN.UTF-8"), "zh-CN");
        assert_eq!(locale_name("sr_RS@latin"), "sr-RS");
        assert_eq!(locale_name("C"), "");
        assert_eq!(locale_name("POSIX"), "");
        assert_eq!(locale_name("C.UTF-8"), "");
    }

    #[test]
    fn pixel_sizes_round_through_hundredths() {
        assert_eq!(TextContext::pixel_size(12.0), 12.0);
        // 8 pt is 10.67 logical pixels, laid out at 11.
        assert_eq!(TextContext::pixel_size(8.0 * 4.0 / 3.0), 11.0);
        assert_eq!(TextContext::pixel_size(12.494), 12.0);
        assert_eq!(TextContext::pixel_size(12.495), 13.0);
    }

    #[test]
    fn closest_style_follows_the_css_rules() {
        let styles = [
            style(400, 5, Slant::Upright),
            style(700, 5, Slant::Upright),
            style(400, 5, Slant::Italic),
            style(300, 5, Slant::Upright),
            style(500, 5, Slant::Upright),
        ];
        let pick = |weight, slant| closest_style(&styles, style(weight, 5, slant));
        assert_eq!(pick(400, Slant::Upright), Some(0));
        assert_eq!(pick(700, Slant::Upright), Some(1));
        assert_eq!(pick(600, Slant::Upright), Some(1));
        assert_eq!(pick(450, Slant::Upright), Some(4));
        assert_eq!(pick(350, Slant::Upright), Some(3));
        assert_eq!(pick(200, Slant::Upright), Some(3));
        assert_eq!(pick(400, Slant::Italic), Some(2));
        // Weight outweighs slant here: its score overflows the slant's bits.
        assert_eq!(pick(700, Slant::Italic), Some(1));
        assert_eq!(closest_style(&[], style(400, 5, Slant::Upright)), None);
    }

    #[test]
    fn fontconfig_weights_map_as_skia_maps_them() {
        const WEIGHTS: [(i32, i32); 3] = [(0, 100), (80, 400), (200, 700)];
        assert_eq!(map_ranges(-5.0, &WEIGHTS), 100);
        assert_eq!(map_ranges(40.0, &WEIGHTS), 250);
        assert_eq!(map_ranges(80.0, &WEIGHTS), 400);
        assert_eq!(map_ranges(140.0, &WEIGHTS), 550);
        assert_eq!(map_ranges(300.0, &WEIGHTS), 700);
    }

    #[test]
    fn fixed_point_rounds_as_freetype() {
        assert_eq!(fixed_divide(100 * 64, 3 * 64), 2133);
        assert_eq!(fixed_divide(-100 * 64, 3 * 64), -2133);
        assert_eq!(fixed_round(95), 64);
        assert_eq!(fixed_round(96), 128);
        assert_eq!(mul_fix(1 << 16, 3), 3);
        assert_eq!(div_fix(3, 1 << 16), 3);
    }

    #[test]
    fn the_system_family_has_a_typeface_and_metrics() {
        let context = TextContext::new("en_US.UTF-8");
        assert!(!context.family().is_empty());
        let typeface = context.typeface(400, "").expect("a sans-serif face");
        let metrics = context.metrics(Some(&typeface), 12.0, 1.5, true);
        assert!(metrics.ascent > 6.0 && metrics.ascent < 20.0, "{metrics:?}");
        assert!(metrics.descent > 0.0 && metrics.descent < 10.0, "{metrics:?}");
        // 26.6 fixed point.
        assert_eq!((metrics.ascent * 64.0).fract(), 0.0);
    }

    #[test]
    fn a_missing_family_takes_the_one_fontconfig_answers_with() {
        let context = TextContext::new("en_US.UTF-8");
        let missing = context.typeface(400, "No Such Family Anywhere").expect("a stand-in");
        let system = context.typeface(400, "").expect("a sans-serif face");
        assert!(!missing.family_name().is_empty());
        assert!(!system.family_name().is_empty());
    }

    #[test]
    fn whole_metrics_only_unscaled_and_hinted() {
        let context = TextContext::new("C");
        let full = matches!(context.fontconfig_hinting(), FontHinting::Normal | FontHinting::Full);
        assert_eq!(context.rounds_metrics(1.0, true), full);
        assert!(!context.rounds_metrics(1.5, true));
        assert!(!context.rounds_metrics(1.0, false));
        assert!(TextContext::draws_unhinted(1.25));
        assert!(!TextContext::draws_unhinted(2.0));
    }
}
