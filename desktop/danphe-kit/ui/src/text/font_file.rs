// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Font files as a font viewer shows them: the faces a file holds, whether
//! they are installed, and text set in one face alone.

use std::cell::RefCell;

use skia_safe::textlayout::{FontCollection, Paragraph, ParagraphBuilder, ParagraphStyle, TextStyle, TypefaceFontProvider};
use skia_safe::{self as sk, Font, FontHinting, RoundOut, Typeface};

use super::context::TextContext;
use super::fontconfig::{self as fc, FontSet, Pattern};
use super::lines::paint_paragraph;
use crate::geometry::{Color, PointF, SizeF};
use crate::painter::Painter;

const UNBOUNDED_WIDTH: f32 = 1e6;
const SAMPLE_FAMILY: &str = "sample";
const CACHED_LINES: usize = 32;

/// One face of a font file: a face of a collection, or a named instance of
/// a variable font.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontFace {
    /// What [`FontSample`] loads: the face in the low 16 bits, the named
    /// instance above them.
    pub index: i32,
    /// In English where the file names them so.
    pub family: String,
    pub style: String,
    pub post_script_name: String,
    /// The head table's revision in 16.16 fixed point.
    pub revision: i32,
    /// 100 to 900.
    pub weight: i32,
    pub italic: bool,
    /// The characters with a glyph: inclusive ranges, ascending.
    pub coverage: Vec<(u32, u32)>,
}

impl Default for FontFace {
    fn default() -> Self {
        FontFace {
            index: 0,
            family: String::new(),
            style: String::new(),
            post_script_name: String::new(),
            revision: 0,
            weight: 400,
            italic: false,
            coverage: Vec::new(),
        }
    }
}

impl FontFace {
    pub fn covers(&self, character: char) -> bool {
        let c = u32::from(character);
        let after = self.coverage.partition_point(|range| range.0 <= c);
        after > 0 && c <= self.coverage[after - 1].1
    }

    /// Every character of the text.
    pub fn covers_text(&self, text: &str) -> bool {
        text.chars().all(|c| self.covers(c))
    }

    /// The first `count` characters with a glyph from `first` to `last`.
    pub fn characters(&self, first: u32, last: u32, count: usize) -> String {
        let mut result = String::new();
        let mut count = count;
        for &(start, end) in &self.coverage {
            if end < first {
                continue;
            }
            let mut c = start.max(first);
            while c <= end.min(last) && count > 0 {
                if let Some(character) = char::from_u32(c) {
                    result.push(character);
                }
                count -= 1;
                c += 1;
            }
            if start > last || count == 0 {
                break;
            }
        }
        result
    }
}

/// A name comes once for each language the file gives it in: the English
/// one, else the first.
fn english_string(pattern: &fc::PatternRef, object: &std::ffi::CStr, language_object: &std::ffi::CStr) -> String {
    let mut first = String::new();
    for i in 0.. {
        let Some(value) = pattern.string(object, i) else { break };
        if pattern.string(language_object, i).as_deref() == Some("en") {
            return value;
        }
        if i == 0 {
            first = value;
        }
    }
    first
}

/// The faces of a TrueType or OpenType font or collection, in the file's
/// order; a variable font gives its named instances. Empty for any other
/// file. Any thread.
pub fn read_font_faces(path: &str) -> Vec<FontFace> {
    let Some(set) = FontSet::query_file(path) else { return Vec::new() };
    let mut faces = Vec::new();
    let mut variable = Vec::new();
    for pattern in set.patterns() {
        let Some(format) = pattern.string(fc::FONT_FORMAT, 0) else { continue };
        if format != "TrueType" && format != "CFF" {
            continue;
        }
        let weight = pattern.double(fc::WEIGHT, 0).unwrap_or(f64::from(fc::WEIGHT_REGULAR));
        faces.push(FontFace {
            index: pattern.integer(fc::INDEX, 0).unwrap_or(0),
            family: english_string(&pattern, fc::FAMILY, fc::FAMILY_LANG),
            style: english_string(&pattern, fc::STYLE, fc::STYLE_LANG),
            post_script_name: pattern.string(fc::POSTSCRIPT_NAME, 0).unwrap_or_default(),
            revision: pattern.integer(fc::FONT_VERSION, 0).unwrap_or(0),
            weight: fc::weight_to_open_type(weight).round() as i32,
            italic: pattern.integer(fc::SLANT, 0).unwrap_or(fc::SLANT_ROMAN) != fc::SLANT_ROMAN,
            coverage: pattern.character_ranges(fc::CHARSET, 0).unwrap_or_default(),
        });
        // The pattern for a variable font as a whole, with ranges for its
        // axes.
        variable.push(pattern.boolean(fc::VARIABLE, 0).unwrap_or(false));
    }
    // Named instances stand for a variable font; one without any keeps its
    // whole pattern.
    if variable.contains(&false) {
        faces = faces.into_iter().zip(variable).filter(|(_, whole)| !whole).map(|(face, _)| face).collect();
    }
    faces
}

/// The face a viewer shows first: the upright one nearest to the regular
/// weight.
pub fn default_font_face(faces: &[FontFace]) -> usize {
    let mut best = 0;
    let mut best_distance = -1;
    for (i, face) in faces.iter().enumerate() {
        let distance = (face.weight - 400).abs() + if face.italic { 1000 } else { 0 };
        if best_distance < 0 || distance < best_distance {
            best = i;
            best_distance = distance;
        }
    }
    best
}

/// The installed files that hold the face, by its PostScript name and
/// revision. The font directories are read anew, so a file copied or
/// removed a moment ago counts. Any thread.
pub fn installed_font_files(face: &FontFace) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    if face.post_script_name.is_empty() {
        return files;
    }
    let mut pattern = Pattern::new();
    pattern.add_string(fc::POSTSCRIPT_NAME, &face.post_script_name);
    let Some(fonts) = FontSet::list_fresh(&mut pattern, &[fc::FILE, fc::FONT_VERSION]) else { return files };
    for font in fonts.patterns() {
        let revision = font.integer(fc::FONT_VERSION, 0).unwrap_or(0);
        if revision != face.revision {
            continue;
        }
        let Some(path) = font.string(fc::FILE, 0) else { continue };
        if !files.contains(&path) {
            files.push(path);
        }
    }
    files
}

/// A few characters in one face of a font file, alone on a transparent
/// bitmap cut to their ink: each character's own glyph at its advance,
/// unshaped, at the size in device pixels, premultiplied BGRA. `index` is a
/// [`FontFace`]'s. None when the file is no font or the face draws nothing
/// for the text.
pub fn render_font_glyphs(path: &str, index: i32, text: &str, pixel_size: f64, color: Color) -> Option<sk::Bitmap> {
    let typeface = TextContext::current().typeface_from_file(path, index as u32)?;
    let mut font = Font::new(typeface, pixel_size as f32);
    font.set_edging(sk::font::Edging::AntiAlias);
    font.set_hinting(FontHinting::None);
    font.set_subpixel(true);
    let mut paint = sk::Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(sk::Color::new(color.argb()));

    let (_, ink) = font.measure_str(text, Some(&paint));
    if ink.is_empty() {
        return None;
    }
    let bounds: sk::IRect = ink.round_out();
    let mut bitmap = sk::Bitmap::new();
    let info = sk::ImageInfo::new(
        (bounds.width(), bounds.height()),
        sk::ColorType::BGRA8888,
        sk::AlphaType::Premul,
        None,
    );
    if !bitmap.try_alloc_pixels_info(&info, None) {
        return None;
    }
    bitmap.erase_color(sk::Color::TRANSPARENT);
    let canvas = sk::Canvas::from_bitmap(&bitmap, None)?;
    canvas.draw_str(text, (-bounds.left as f32, -bounds.top as f32), &font, &paint);
    drop(canvas);
    Some(bitmap)
}

/// One line laid out, kept for drawing again.
struct Line {
    text: String,
    size: f64,
    color: u32,
    paragraph: Paragraph,
}

/// Text set in one face of a font file, in that face's glyphs alone: what
/// the face lacks shows as its missing glyph, never in another font.
pub struct FontSample {
    typeface: Option<Typeface>,
    collection: Option<FontCollection>,
    lines: RefCell<Vec<Line>>,
}

impl FontSample {
    /// `index` is a [`FontFace`]'s.
    pub fn new(path: &str, index: i32) -> FontSample {
        let typeface = TextContext::current().typeface_from_file(path, index as u32);
        let collection = typeface.as_ref().map(|typeface| {
            let mut provider = TypefaceFontProvider::new();
            provider.register_typeface(typeface.clone(), Some(SAMPLE_FAMILY));
            let mut collection = FontCollection::new();
            collection.set_asset_font_manager(Some(provider.into()));
            collection.disable_font_fallback();
            collection
        });
        FontSample { typeface, collection, lines: RefCell::new(Vec::new()) }
    }

    pub fn is_valid(&self) -> bool {
        self.typeface.is_some()
    }

    /// The line's index in the cache, laid out on first use; any colour when
    /// none is given, as for measuring.
    fn line(&self, text: &str, size: f64, color: Option<Color>) -> Option<usize> {
        let typeface = self.typeface.as_ref()?;
        let collection = self.collection.clone()?;
        let argb = color.unwrap_or_default().argb();
        let mut lines = self.lines.borrow_mut();
        if let Some(found) =
            lines.iter().position(|line| line.text == text && line.size == size && (color.is_none() || line.color == argb))
        {
            return Some(found);
        }
        let context = TextContext::current();
        let mut style = TextStyle::new();
        style.set_font_families(&[SAMPLE_FAMILY]);
        style.set_font_style(typeface.font_style());
        style.set_font_size(TextContext::pixel_size(size) as f32);
        style.set_color(sk::Color::new(argb));
        style.set_font_edging(context.edging());
        style.set_font_hinting(context.hinting());
        style.set_subpixel(true);
        let mut paragraph_style = ParagraphStyle::new();
        paragraph_style.set_text_style(&style);
        let mut builder = ParagraphBuilder::new(&paragraph_style, collection);
        builder.push_style(&style);
        builder.add_text(text);
        builder.pop();
        let mut paragraph = builder.build();
        paragraph.layout(UNBOUNDED_WIDTH);
        if lines.len() >= CACHED_LINES {
            lines.clear();
        }
        lines.push(Line { text: text.to_owned(), size, color: argb, paragraph });
        Some(lines.len() - 1)
    }

    /// One line of the text at the logical pixel size: its advance and the
    /// face's line height.
    pub fn measure(&self, text: &str, size: f64) -> SizeF {
        if !self.is_valid() || text.is_empty() {
            return SizeF::default();
        }
        let Some(index) = self.line(text, size, None) else { return SizeF::default() };
        let lines = self.lines.borrow();
        let paragraph = &lines[index].paragraph;
        SizeF::new(f64::from(paragraph.max_intrinsic_width()).ceil(), f64::from(paragraph.height()).ceil())
    }

    /// The line's top left at the position.
    pub fn draw(&self, painter: &mut Painter, text: &str, size: f64, position: PointF, color: Color) {
        if !self.is_valid() || text.is_empty() {
            return;
        }
        let Some(index) = self.line(text, size, Some(color)) else { return };
        let scale = painter.scale();
        let offset = painter.offset();
        let canvas = painter.canvas();
        canvas.save();
        canvas.translate((
            ((offset.x + position.x) * scale).round() as f32,
            ((offset.y + position.y) * scale).round() as f32,
        ));
        canvas.scale((scale as f32, scale as f32));
        let mut lines = self.lines.borrow_mut();
        let argb = sk::Color::new(color.argb());
        paint_paragraph(canvas, &mut lines[index].paragraph, 0.0, 0.0, &|_| argb, None);
        canvas.restore();
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::text::skip_test;

    const REGULAR: &str = "/usr/share/fonts/opentype/inter/Inter-Regular.otf";
    const BOLD: &str = "/usr/share/fonts/opentype/inter/Inter-Bold.otf";
    const BOLD_ITALIC: &str = "/usr/share/fonts/opentype/inter/Inter-BoldItalic.otf";
    const COLLECTION: &str = "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc";

    fn installed(paths: &[&str]) -> bool {
        let missing: Vec<&&str> = paths.iter().filter(|path| !Path::new(path).exists()).collect();
        if missing.is_empty() {
            return true;
        }
        skip_test(&format!("{missing:?}"));
        false
    }

    /// One per test: the tests run side by side.
    fn directory(test: &str) -> PathBuf {
        std::env::temp_dir().join(format!("danphe-font-file-{test}-{}", std::process::id()))
    }

    /// What `draw` paints on white in 200 x 100 at scale 1, as RGBA.
    fn render(draw: impl FnOnce(&mut Painter)) -> Vec<[u8; 4]> {
        let info = sk::ImageInfo::new((200, 100), sk::ColorType::RGBA8888, sk::AlphaType::Premul, None);
        let properties = TextContext::current().surface_props(true);
        let mut surface = sk::surfaces::raster(&info, None, Some(&properties)).unwrap();
        surface.canvas().clear(sk::Color::WHITE);
        {
            let mut painter = Painter::new(surface.canvas(), 1.0);
            draw(&mut painter);
        }
        let mut bytes = vec![0u8; 200 * 100 * 4];
        assert!(surface.read_pixels(&info, &mut bytes, 800, (0, 0)));
        bytes.chunks(4).map(|p| [p[0], p[1], p[2], p[3]]).collect()
    }

    fn inked(pixels: &[[u8; 4]]) -> usize {
        pixels.iter().filter(|pixel| pixel[1] < 128).count()
    }

    #[test]
    fn reads_the_face_of_a_font() {
        if !installed(&[REGULAR]) {
            return;
        }
        let faces = read_font_faces(REGULAR);
        assert_eq!(faces.len(), 1);
        let face = &faces[0];
        assert_eq!(face.index, 0);
        assert_eq!(face.family, "Inter");
        assert_eq!(face.style, "Regular");
        assert_eq!(face.post_script_name, "Inter-Regular");
        assert!(face.revision > 0);
        assert_eq!(face.weight, 400);
        assert!(!face.italic);
        assert!(face.covers('A'));
        assert!(face.covers_text("Ag 0"));
        assert!(!face.covers('\u{4E00}'));
        assert!(!face.covers_text("A\u{4E00}"));
        assert_eq!(face.characters('A' as u32, 'Z' as u32, 3), "ABC");
        assert_eq!(face.characters('X' as u32, 'Z' as u32, 10), "XYZ");
        assert!(face.characters(0x4E00, 0x9FFF, 4).is_empty());
    }

    #[test]
    fn reads_weight_and_slant() {
        if !installed(&[BOLD_ITALIC]) {
            return;
        }
        let faces = read_font_faces(BOLD_ITALIC);
        assert_eq!(faces.len(), 1);
        assert_eq!(faces[0].weight, 700);
        assert!(faces[0].italic);
    }

    #[test]
    fn reads_every_face_of_a_collection() {
        if !installed(&[COLLECTION]) {
            return;
        }
        let faces = read_font_faces(COLLECTION);
        assert!(faces.len() > 1);
        let mut indexes: Vec<i32> = faces.iter().map(|face| face.index).collect();
        let mut names: Vec<&str> = faces.iter().map(|face| face.post_script_name.as_str()).collect();
        for face in &faces {
            assert!(!face.family.is_empty());
            assert!(face.covers('\u{4E00}'));
        }
        indexes.sort();
        indexes.dedup();
        names.sort();
        names.dedup();
        assert_eq!(indexes.len(), faces.len());
        assert_eq!(names.len(), faces.len());
        assert_eq!(indexes[0], 0);
        assert_eq!(*indexes.last().unwrap(), faces.len() as i32 - 1);
        // Two characters of three bytes each.
        assert_eq!(faces[0].characters(0x4E00, 0x9FFF, 2).len(), 6);
    }

    #[test]
    fn other_files_have_no_faces() {
        let dir = directory("other");
        std::fs::create_dir_all(&dir).unwrap();
        let text = dir.join("notes.ttf");
        std::fs::write(&text, "Not a font.\n").unwrap();
        assert!(read_font_faces(text.to_str().unwrap()).is_empty());
        assert!(read_font_faces(dir.join("gone.ttf").to_str().unwrap()).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_default_face_is_the_regular_upright_one() {
        let face = |weight: i32, italic: bool| FontFace { weight, italic, ..FontFace::default() };
        assert_eq!(default_font_face(&[]), 0);
        assert_eq!(
            default_font_face(&[face(700, false), face(400, true), face(400, false), face(300, false)]),
            2
        );
        assert_eq!(default_font_face(&[face(900, false), face(400, true), face(600, false)]), 2);
        assert_eq!(default_font_face(&[face(700, true), face(300, true)]), 1);
    }

    #[test]
    fn finds_the_installed_files_of_a_face() {
        if !installed(&[REGULAR]) {
            return;
        }
        let face = read_font_faces(REGULAR).remove(0);
        let files = installed_font_files(&face);
        assert!(files.iter().any(|file| file == REGULAR));

        // A copy elsewhere is the same font, and is not installed itself.
        let dir = directory("installed");
        std::fs::create_dir_all(&dir).unwrap();
        let copy = dir.join("copy.otf");
        std::fs::copy(REGULAR, &copy).unwrap();
        let copied = read_font_faces(copy.to_str().unwrap());
        assert_eq!(copied.len(), 1);
        assert_eq!(installed_font_files(&copied[0]), files);
        let _ = std::fs::remove_dir_all(&dir);

        let mut other = face.clone();
        other.revision += 1;
        assert!(installed_font_files(&other).is_empty());
        let mut other = face;
        other.post_script_name = "NoSuchFont-Regular".into();
        assert!(installed_font_files(&other).is_empty());
    }

    #[test]
    fn samples_measure_and_draw_in_the_face() {
        if !installed(&[REGULAR, BOLD]) {
            return;
        }
        let regular = FontSample::new(REGULAR, 0);
        let bold = FontSample::new(BOLD, 0);
        assert!(regular.is_valid());
        assert!(bold.is_valid());
        let small = regular.measure("Sample", 20.0);
        let large = regular.measure("Sample", 40.0);
        assert!(small.width > 0.0);
        assert!(small.height > 20.0);
        assert!(large.width > small.width * 1.8);
        assert!(regular.measure("Sample text", 20.0).width > small.width);
        assert!(bold.measure("Sample", 40.0).width > large.width);
        assert_eq!(regular.measure("", 20.0).width, 0.0);

        let black = Color::rgb(0);
        let light = render(|painter| regular.draw(painter, "HHH", 40.0, PointF::new(10.0, 10.0), black));
        let heavy = render(|painter| bold.draw(painter, "HHH", 40.0, PointF::new(10.0, 10.0), black));
        assert!(inked(&light) > 100);
        assert!(inked(&heavy) > inked(&light));
    }

    #[test]
    fn samples_never_fall_back_to_another_font() {
        if !installed(&[REGULAR, COLLECTION]) {
            return;
        }
        let sample = FontSample::new(REGULAR, 0);
        assert!(sample.is_valid());
        // Two characters the face lacks and an installed font has: both show
        // the face's one missing glyph.
        let (first, second) = ("\u{4E00}", "\u{9F8D}");
        assert_eq!(sample.measure(first, 40.0).width, sample.measure(second, 40.0).width);
        let black = Color::rgb(0);
        let a = render(|painter| sample.draw(painter, first, 40.0, PointF::new(10.0, 10.0), black));
        let b = render(|painter| sample.draw(painter, second, 40.0, PointF::new(10.0, 10.0), black));
        assert!(a == b);
    }

    #[test]
    fn samples_load_a_face_of_a_collection() {
        if !installed(&[COLLECTION]) {
            return;
        }
        let faces = read_font_faces(COLLECTION);
        let last = faces.last().unwrap();
        let sample = FontSample::new(COLLECTION, last.index);
        assert!(sample.is_valid());
        let text = last.characters(0x4E00, 0x9FFF, 2);
        let image = render(|painter| sample.draw(painter, &text, 40.0, PointF::new(10.0, 10.0), Color::rgb(0)));
        assert!(inked(&image) > 50);
    }

    #[test]
    fn a_file_that_is_no_font_gives_no_sample() {
        let sample = FontSample::new("/nonexistent/font.ttf", 0);
        assert!(!sample.is_valid());
        assert_eq!(sample.measure("Sample", 20.0).width, 0.0);
        let image = render(|painter| sample.draw(painter, "Sample", 20.0, PointF::new(10.0, 10.0), Color::rgb(0)));
        assert_eq!(inked(&image), 0);
    }

    /// The pixel's alpha and its premultiplied ARGB, from BGRA.
    fn argb(bitmap: &sk::Bitmap, x: i32, y: i32) -> u32 {
        let pixmap = bitmap.pixmap();
        let bytes = pixmap.bytes().unwrap();
        let at = y as usize * pixmap.row_bytes() + x as usize * 4;
        u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
    }

    #[test]
    fn glyphs_render_on_a_bitmap_cut_to_their_ink() {
        if !installed(&[REGULAR]) {
            return;
        }
        let colour = Color::rgb(0x102030);
        let small = render_font_glyphs(REGULAR, 0, "Ag", 50.0, colour).unwrap();
        let large = render_font_glyphs(REGULAR, 0, "Ag", 100.0, colour).unwrap();
        assert!((large.width() - small.width() * 2).abs() <= 3);
        assert!((large.height() - small.height() * 2).abs() <= 3);
        // Cap height and the descender of the g: about the size.
        assert!(large.height() > 80 && large.height() < 110);

        // The ink reaches every edge.
        let mut ink = [large.width(), large.height(), -1, -1];
        for y in 0..large.height() {
            for x in 0..large.width() {
                if argb(&large, x, y) >> 24 < 128 {
                    continue;
                }
                ink = [ink[0].min(x), ink[1].min(y), ink[2].max(x), ink[3].max(y)];
            }
        }
        assert!(ink[0] <= 1 && ink[1] <= 1);
        assert!(ink[2] >= large.width() - 2 && ink[3] >= large.height() - 2);

        // The stem of the g, in the colour.
        let solid = (large.width() / 2..large.width()).any(|x| argb(&large, x, large.height() / 2) == 0xFF102030);
        assert!(solid);
    }

    #[test]
    fn glyphs_of_no_font_render_nothing() {
        assert!(render_font_glyphs("/nonexistent/font.ttf", 0, "Ag", 50.0, Color::rgb(0)).is_none());
        if !installed(&[REGULAR]) {
            return;
        }
        assert!(render_font_glyphs(REGULAR, 0, "", 50.0, Color::rgb(0)).is_none());
        assert!(render_font_glyphs(REGULAR, 0, " ", 50.0, Color::rgb(0)).is_none());
    }

    #[test]
    fn glyphs_render_from_a_face_of_a_collection() {
        if !installed(&[COLLECTION]) {
            return;
        }
        let faces = read_font_faces(COLLECTION);
        let last = faces.last().unwrap();
        let bitmap =
            render_font_glyphs(COLLECTION, last.index, &last.characters(0x4E00, 0x9FFF, 2), 60.0, Color::rgb(0)).unwrap();
        assert!(bitmap.width() > 60);
    }
}
