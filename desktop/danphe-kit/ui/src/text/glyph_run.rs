// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Glyphs placed on a cell grid, as a terminal draws them: each cluster
//! shaped on its own (HarfBuzz, left to right, kerning off) with
//! fontconfig's fallback for what the family lacks, its origin and baseline
//! on whole device pixels, greyscale antialiased and hinted as labels are.
//! Outline glyphs are rasterised by FreeType into a white atlas and drawn
//! tinted; colour glyphs, such as emoji, go through Skia and keep their
//! colours. Bold and italic take the family's faces, else synthetic ones,
//! as the face's own file says it is: an oblique shear, and emboldening
//! under 64 px.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use skia_safe::font_style::{Slant, Weight, Width};
use skia_safe::shaper::run_handler::{Buffer, RunInfo};
use skia_safe::shaper::{Feature, RunHandler, Shaper};
use skia_safe::{
    self as sk, BlendMode, Font, FontStyle, GlyphId, IPoint, IRect, Paint, Point, RSXform, SamplingOptions,
    TextBlobBuilder, Typeface,
};

use super::context::TextContext;
use super::freetype as ft;
use super::layout::{OBLIQUE_SKEW, has_color_glyphs};
use super::metrics::{FontFallback, FontSpec, match_typeface, pixel_size_for_points, presents_as_emoji};
use crate::geometry::{Color, PointF, Rect, SizeF};
use crate::painter::Painter;

/// Shaped clusters and character faces kept before each cache starts over:
/// a terminal's output can make new clusters without end.
const MAXIMUM_CACHED_SINGLES: usize = 65536;
const MAXIMUM_CACHED_CLUSTERS: usize = 8192;
const ATLAS_WIDTH: i32 = 1024;
const ATLAS_MAXIMUM_HEIGHT: i32 = 4096;

/// One cluster of a cell grid: its text and the device x of its origin.
#[derive(Copy, Clone, Debug)]
pub struct GlyphCluster<'a> {
    pub text: &'a [char],
    pub x: f64,
}

/// Whether the face in the file is bold and italic, from its OS/2 table
/// (the head table's macStyle without one): fontconfig reports the style it
/// was asked for when it synthesises one, and the file's bytes carry none
/// of that.
fn file_style(typeface: &Typeface) -> (bool, bool) {
    let os2 = super::context::table_data(typeface, b"OS/2");
    let read_u16 = |table: &[u8], at: usize| u16::from_be_bytes([table[at], table[at + 1]]);
    if os2.len() >= 64 {
        let selection = read_u16(&os2, 62);
        return (read_u16(&os2, 4) >= 600, selection & 0x0001 != 0 || selection & 0x0200 != 0);
    }
    let head = super::context::table_data(typeface, b"head");
    let mac_style = if head.len() >= 46 { read_u16(&head, 44) } else { 0 };
    (mac_style & 0x0001 != 0, mac_style & 0x0002 != 0)
}

/// A face at the device size, with the synthetic styles it needs.
struct Face {
    typeface: Typeface,
    font: Font,
    /// Colour glyphs (emoji) go through Skia; the rest through FreeType into
    /// the atlas.
    color: bool,
    embolden: bool,
    oblique: bool,
    /// Opened on first use over `data`, which FreeType reads from for as
    /// long as the face lives.
    ft: ft::Face,
    ft_failed: bool,
    data: Option<sk::Data>,
}

/// A rasterised glyph in the atlas: its rect there and its offset from the
/// pen, both device pixels; an empty rect draws nothing.
#[derive(Copy, Clone, Default)]
struct AtlasGlyph {
    rect: IRect,
    left: i32,
    top: i32,
}

#[derive(Copy, Clone)]
struct Placement {
    face: usize,
    glyph: GlyphId,
    dx: f32,
    dy: f32,
}

#[derive(Clone, Default)]
struct Shaped {
    glyphs: Vec<Placement>,
    advance: f32,
}

struct Renderer {
    spec: FontSpec,
    scale: f64,
    device_pixel_size: f64,
    style: FontStyle,
    emoji_typeface: Option<Option<Typeface>>,
    fallback: Option<FontFallback>,
    faces: Vec<Face>,
    face_index: HashMap<u32, usize>,
    character_faces: HashMap<char, usize>,
    singles: HashMap<char, Rc<Shaped>>,
    clusters: HashMap<Vec<char>, Rc<Shaped>>,
    shaper: Option<Shaper>,
    library: ft::Library,
    atlas_glyphs: HashMap<u64, AtlasGlyph>,
    /// White glyphs with coverage as alpha, premultiplied, tinted when
    /// drawn.
    atlas: Option<sk::Bitmap>,
    atlas_image: Option<sk::Image>,
    shelf_x: i32,
    shelf_y: i32,
    shelf_height: i32,
}

impl Drop for Renderer {
    fn drop(&mut self) {
        for face in &self.faces {
            if !face.ft.is_null() {
                // SAFETY: the face was opened by FT_New_Memory_Face on our
                // library and is done once.
                unsafe { ft::FT_Done_Face(face.ft) };
            }
        }
        if !self.library.is_null() {
            // SAFETY: our library, done once, after its faces.
            unsafe { ft::FT_Done_FreeType(self.library) };
        }
    }
}

impl Renderer {
    fn new(spec: &FontSpec, scale: f64) -> Renderer {
        let pixel_size = pixel_size_for_points(spec.point_size);
        let style = FontStyle::new(
            if spec.bold { Weight::BOLD } else { Weight::NORMAL },
            Width::NORMAL,
            if spec.italic { Slant::Italic } else { Slant::Upright },
        );
        let mut renderer = Renderer {
            spec: spec.clone(),
            scale,
            device_pixel_size: pixel_size * scale,
            style,
            emoji_typeface: None,
            fallback: None,
            faces: Vec::new(),
            face_index: HashMap::new(),
            character_faces: HashMap::new(),
            singles: HashMap::new(),
            clusters: HashMap::new(),
            shaper: None,
            library: std::ptr::null_mut(),
            atlas_glyphs: HashMap::new(),
            atlas: None,
            atlas_image: None,
            shelf_x: 0,
            shelf_y: 0,
            shelf_height: 0,
        };
        if let Some(primary) = match_typeface(&spec.family, style) {
            renderer.face_for(primary);
        }
        renderer
    }

    /// Glyphs are hinted only at scale 1; scaled text draws unhinted.
    fn hinted(&self) -> bool {
        self.scale == 1.0
    }

    fn face_for(&mut self, typeface: Typeface) -> usize {
        let id = typeface.unique_id();
        if let Some(&index) = self.face_index.get(&id) {
            return index;
        }
        let context = TextContext::current();
        let mut font = Font::new(typeface.clone(), self.device_pixel_size as f32);
        // Greyscale, whatever fontconfig's rgba says: the cells sit on
        // translucent backgrounds.
        font.set_edging(sk::font::Edging::AntiAlias);
        font.set_hinting(context.hinting());
        font.set_subpixel(false);
        font.set_baseline_snap(true);
        let (bold_face, italic_face) = file_style(&typeface);
        let oblique = self.spec.italic && !italic_face;
        if oblique {
            font.set_skew_x(OBLIQUE_SKEW);
        }
        // Sizes of 64 px or more are never emboldened. Clusters are placed
        // one by one, so the wider advance of an emboldened glyph moves
        // nothing.
        let embolden = self.spec.bold && !bold_face && self.device_pixel_size < 64.0;
        if embolden {
            font.set_embolden(true);
        }
        let color = has_color_glyphs(&typeface);
        let index = self.faces.len();
        self.faces.push(Face {
            typeface,
            font,
            color,
            embolden,
            oblique,
            ft: std::ptr::null_mut(),
            ft_failed: false,
            data: None,
        });
        self.face_index.insert(id, index);
        index
    }

    fn ft_face(&mut self, index: usize) -> ft::Face {
        {
            let face = &self.faces[index];
            if !face.ft.is_null() || face.ft_failed {
                return face.ft;
            }
        }
        self.faces[index].ft_failed = true;
        if self.library.is_null() {
            let mut library = std::ptr::null_mut();
            // SAFETY: FreeType writes the new library into our pointer.
            if unsafe { ft::FT_Init_FreeType(&mut library) } != 0 {
                return std::ptr::null_mut();
            }
            self.library = library;
            // CFF stems are darkened (Noto Sans CJK, the usual fallback),
            // which also moves their hinted edges: block elements sit a row
            // higher.
            let no_stem_darkening: u8 = 0;
            // SAFETY: a valid library; the property takes an FT_Bool.
            unsafe {
                ft::FT_Property_Set(
                    library,
                    c"cff".as_ptr(),
                    c"no-stem-darkening".as_ptr(),
                    (&no_stem_darkening as *const u8).cast(),
                )
            };
        }
        // The font's own bytes: fontconfig's match flags (embolden, a
        // matrix) stay behind, and the synthetic styles are decided here.
        let Some((data, ttc_index)) = self.faces[index].typeface.to_existing_font_data() else {
            return std::ptr::null_mut();
        };
        let face = &mut self.faces[index];
        let (bytes, size) = (data.as_bytes().as_ptr(), data.size());
        face.data = Some(data);
        let mut handle = std::ptr::null_mut();
        // SAFETY: the bytes are Skia's data, kept in the face and unmoved
        // until FT_Done_Face.
        let error = unsafe {
            ft::FT_New_Memory_Face(
                self.library,
                bytes,
                size as std::ffi::c_long,
                ttc_index as std::ffi::c_long,
                &mut handle,
            )
        };
        if error != 0 || handle.is_null() {
            return std::ptr::null_mut();
        }
        face.ft = handle;
        // At the device pixel size; hinted only at scale 1.
        // SAFETY: a face just opened.
        unsafe {
            ft::FT_Set_Char_Size(handle, 0, (self.device_pixel_size * 64.0).round() as std::ffi::c_long, 0, 0);
            if face.oblique {
                let matrix = ft::Matrix { xx: 0x10000, xy: 0x0366A, yx: 0, yy: 0x10000 };
                ft::FT_Set_Transform(handle, &matrix, std::ptr::null());
            }
        }
        face.ft_failed = false;
        handle
    }

    /// Space for a glyph in the atlas, growing or emptying it when full.
    fn allocate(&mut self, width: i32, height: i32) -> Option<IPoint> {
        if width > ATLAS_WIDTH {
            return None;
        }
        if self.atlas.is_none() {
            let mut atlas = sk::Bitmap::new();
            atlas.alloc_n32_pixels((ATLAS_WIDTH, 256), None);
            atlas.erase_color(sk::Color::TRANSPARENT);
            self.atlas = Some(atlas);
        }
        if self.shelf_x + width > ATLAS_WIDTH {
            self.shelf_y += self.shelf_height + 1;
            self.shelf_x = 0;
            self.shelf_height = 0;
        }
        let atlas_height = self.atlas.as_ref().map_or(0, |atlas| atlas.height());
        if self.shelf_y + height > atlas_height {
            let grown = (atlas_height * 2).max(self.shelf_y + height);
            if grown > ATLAS_MAXIMUM_HEIGHT {
                // Full: start over; what is drawn next fills it again.
                self.atlas_glyphs.clear();
                if let Some(atlas) = &self.atlas {
                    atlas.erase_color(sk::Color::TRANSPARENT);
                }
                self.shelf_x = 0;
                self.shelf_y = 0;
                self.shelf_height = 0;
            } else {
                let mut larger = sk::Bitmap::new();
                larger.alloc_n32_pixels((ATLAS_WIDTH, grown), None);
                larger.erase_color(sk::Color::TRANSPARENT);
                if let Some(atlas) = &self.atlas {
                    let rows = atlas.height() as usize;
                    let row_bytes = atlas.row_bytes().min(larger.row_bytes());
                    let from = atlas.get_addr((0, 0)) as *const u8;
                    let to = larger.pixels() as *mut u8;
                    for y in 0..rows {
                        // SAFETY: both bitmaps are ATLAS_WIDTH wide; the
                        // larger has at least the rows of the smaller.
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                from.add(y * atlas.row_bytes()),
                                to.add(y * larger.row_bytes()),
                                row_bytes,
                            )
                        };
                    }
                }
                self.atlas = Some(larger);
            }
        }
        let position = IPoint::new(self.shelf_x, self.shelf_y);
        self.shelf_x += width + 1;
        self.shelf_height = self.shelf_height.max(height);
        Some(position)
    }

    fn atlas_glyph(&mut self, face: usize, glyph: GlyphId) -> AtlasGlyph {
        let key = (face as u64) << 32 | u64::from(glyph);
        if let Some(found) = self.atlas_glyphs.get(&key) {
            return *found;
        }
        let mut result = AtlasGlyph::default();
        let handle = self.ft_face(face);
        // Full hinting, without embedded bitmaps.
        let hinting = if self.hinted() { ft::LOAD_TARGET_NORMAL } else { ft::LOAD_NO_HINTING };
        let embolden = self.faces[face].embolden;
        // SAFETY: a live face; the slot it owns stays valid until the next
        // load, and its bitmap is read before then.
        unsafe {
            if !handle.is_null()
                && ft::FT_Load_Glyph(handle, u32::from(glyph), ft::LOAD_DEFAULT | hinting | ft::LOAD_NO_BITMAP) == 0
            {
                let slot = (*handle).glyph;
                if embolden {
                    ft::FT_GlyphSlot_Embolden(slot);
                }
                let bitmap = &(*slot).bitmap;
                if ft::FT_Render_Glyph(slot, ft::RENDER_MODE_NORMAL) == 0
                    && bitmap.width > 0
                    && bitmap.rows > 0
                    && bitmap.pixel_mode == ft::PIXEL_MODE_GRAY
                {
                    let width = bitmap.width as i32;
                    let height = bitmap.rows as i32;
                    let (left, top) = ((*slot).bitmap_left, (*slot).bitmap_top);
                    let (buffer, pitch) = (bitmap.buffer, bitmap.pitch as isize);
                    if let Some(position) = self.allocate(width, height) {
                        let atlas = self.atlas.as_mut().unwrap();
                        let row_bytes = atlas.row_bytes();
                        let pixels = atlas.pixels() as *mut u8;
                        for y in 0..height {
                            let source = buffer.offset(y as isize * pitch);
                            let target = pixels.add((position.y + y) as usize * row_bytes + position.x as usize * 4)
                                as *mut u32;
                            for x in 0..width as usize {
                                let a = u32::from(*source.add(x));
                                target.add(x).write_unaligned(a << 24 | a << 16 | a << 8 | a);
                            }
                        }
                        atlas.notify_pixels_changed();
                        result.rect = IRect::from_xywh(position.x, position.y, width, height);
                        result.left = left;
                        result.top = top;
                        self.atlas_image = None;
                    }
                }
            }
        }
        self.atlas_glyphs.insert(key, result);
        result
    }

    /// The colour emoji font's face when it has the character.
    fn emoji_face(&mut self, c: char) -> Option<usize> {
        let emoji = self
            .emoji_typeface
            .get_or_insert_with(|| {
                let context = TextContext::current();
                let fonts = context.font_manager();
                fonts
                    .match_family_style("emoji", FontStyle::default())
                    .or_else(|| fonts.match_family_style("Noto Color Emoji", FontStyle::default()))
            })
            .clone();
        let emoji = emoji.filter(|emoji| emoji.unichar_to_glyph(c as i32) != 0)?;
        Some(self.face_for(emoji))
    }

    /// The face drawing the character: the font's own when it has it, else
    /// fontconfig's fallback; the font's own when nothing has it.
    fn face_for_character(&mut self, c: char) -> Option<usize> {
        if self.faces.is_empty() {
            return None;
        }
        if let Some(&face) = self.character_faces.get(&c) {
            return Some(face);
        }
        if self.character_faces.len() >= MAXIMUM_CACHED_SINGLES {
            self.character_faces.clear();
        }
        if presents_as_emoji(c) {
            if let Some(emoji) = self.emoji_face(c) {
                self.character_faces.insert(c, emoji);
                return Some(emoji);
            }
        }
        if self.faces[0].typeface.unichar_to_glyph(c as i32) != 0 {
            return Some(0);
        }
        let mut index = 0;
        let (family, style) = (self.spec.family.clone(), self.style);
        let fallback = self.fallback.get_or_insert_with(|| FontFallback::new(family, style));
        if let Some(typeface) = fallback.typeface_for(c) {
            index = self.face_for(typeface);
        }
        self.character_faces.insert(c, index);
        Some(index)
    }

    fn shape_cluster(&mut self, cluster: &[char]) -> Shaped {
        let mut shaped = Shaped::default();
        if self.faces.is_empty() || cluster.is_empty() {
            return shaped;
        }
        if cluster.len() == 1 {
            let Some(face) = self.face_for_character(cluster[0]) else { return shaped };
            let glyph = self.faces[face].typeface.unichar_to_glyph(cluster[0] as i32);
            let mut advance = [0.0f32];
            self.faces[face].font.get_widths(&[glyph], &mut advance);
            shaped.glyphs.push(Placement { face, glyph, dx: 0.0, dy: 0.0 });
            shaped.advance = advance[0];
            return shaped;
        }

        // An emoji sequence takes the emoji font; anything else the face
        // covering the whole cluster, else the first character's.
        let mut face = 0;
        let emoji = presents_as_emoji(cluster[0]) || cluster.contains(&'\u{FE0F}') || cluster.contains(&'\u{200D}');
        if emoji {
            face = self.emoji_face(cluster[0]).unwrap_or(0);
        }
        for &c in cluster {
            if face == 0 && self.faces[0].typeface.unichar_to_glyph(c as i32) == 0 {
                face = self.face_for_character(cluster[0]).unwrap_or(0);
                break;
            }
        }
        if self.shaper.is_none() {
            self.shaper = skia_safe::shapers::hb::shape_dont_wrap_or_reorder(None);
        }
        let utf8: String = cluster.iter().collect();
        let font = self.faces[face].font.clone();
        let locale = TextContext::current().locale();
        let language = if locale.is_empty() { "en".to_owned() } else { locale };
        let length = utf8.len();
        // Kerning off, so terminal cells keep their width.
        let features = [Feature { tag: u32::from_be_bytes(*b"kern"), value: 0, start: 0, end: length }];
        let mut handler =
            ClusterHandler { renderer: self, shaped: Shaped::default(), x: 0.0, glyphs: Vec::new(), positions: Vec::new() };
        let shaper = handler.renderer.shaper.take();
        if let Some(shaper) = &shaper {
            let mut font_runs = Shaper::new_trivial_font_run_iterator(&font, length);
            let mut bidi = skia_safe::shapers::primitive::trivial_bidi_run_iterator(0, length);
            let mut script = Shaper::new_hb_icu_script_run_iterator(&utf8);
            let mut languages = Shaper::new_trivial_language_run_iterator(&language, length);
            shaper.shape_with_iterators_and_features(
                &utf8,
                &mut font_runs,
                &mut bidi,
                &mut script,
                &mut languages,
                &features,
                f32::MAX,
                &mut handler,
            );
        }
        let shaped = std::mem::take(&mut handler.shaped);
        self.shaper = shaper;
        shaped
    }

    fn shape(&mut self, cluster: &[char]) -> Rc<Shaped> {
        if cluster.len() == 1 {
            if let Some(found) = self.singles.get(&cluster[0]) {
                return found.clone();
            }
            if self.singles.len() >= MAXIMUM_CACHED_SINGLES {
                self.singles.clear();
            }
            let shaped = Rc::new(self.shape_cluster(cluster));
            self.singles.insert(cluster[0], shaped.clone());
            return shaped;
        }
        if let Some(found) = self.clusters.get(cluster) {
            return found.clone();
        }
        if self.clusters.len() >= MAXIMUM_CACHED_CLUSTERS {
            self.clusters.clear();
        }
        let shaped = Rc::new(self.shape_cluster(cluster));
        self.clusters.insert(cluster.to_vec(), shaped.clone());
        shaped
    }
}

/// Collects the glyphs of a shaped cluster relative to its origin.
struct ClusterHandler<'a> {
    renderer: &'a mut Renderer,
    shaped: Shaped,
    x: f32,
    glyphs: Vec<GlyphId>,
    positions: Vec<Point>,
}

impl RunHandler for ClusterHandler<'_> {
    fn begin_line(&mut self) {}
    fn run_info(&mut self, _info: &RunInfo) {}
    fn commit_run_info(&mut self) {}

    fn run_buffer(&mut self, info: &RunInfo) -> Buffer {
        self.glyphs.clear();
        self.glyphs.resize(info.glyph_count, 0);
        self.positions.clear();
        self.positions.resize(info.glyph_count, Point::default());
        Buffer::new(&mut self.glyphs, &mut self.positions, Point::new(self.x, 0.0))
    }

    fn commit_run_buffer(&mut self, info: &RunInfo) {
        let face = self.renderer.face_for(info.font.typeface());
        for (glyph, position) in self.glyphs.iter().zip(&self.positions) {
            self.shaped.glyphs.push(Placement { face, glyph: *glyph, dx: position.x, dy: position.y });
        }
        self.x += info.advance.x;
        self.shaped.advance = self.x;
    }

    fn commit_line(&mut self) {}
}

fn sk_color(color: Color, opacity: f64) -> sk::Color {
    let alpha = (f64::from(color.a) * opacity.clamp(0.0, 1.0)).round() as u8;
    sk::Color::from_argb(alpha, color.r, color.g, color.b)
}

/// Draws clusters of a font at given device positions, as a terminal's
/// glyph atlas does; see the module's notes. Shaped clusters are cached for
/// the renderer's life, so a frame only places glyphs.
pub struct GlyphRenderer {
    d: Rc<RefCell<Renderer>>,
}

impl GlyphRenderer {
    pub fn new(font: &FontSpec, scale: f64) -> GlyphRenderer {
        GlyphRenderer { d: Rc::new(RefCell::new(Renderer::new(font, scale))) }
    }

    pub fn font(&self) -> FontSpec {
        self.d.borrow().spec.clone()
    }

    pub fn scale(&self) -> f64 {
        self.d.borrow().scale
    }

    /// The natural advance of a cluster in device pixels, for wide glyphs.
    pub fn advance(&self, cluster: &[char]) -> f64 {
        f64::from(self.d.borrow_mut().shape(cluster).advance)
    }

    pub fn cached_clusters(&self) -> usize {
        let d = self.d.borrow();
        d.singles.len() + d.clusters.len()
    }

    pub fn clear_cache(&self) {
        let mut d = self.d.borrow_mut();
        d.singles.clear();
        d.clusters.clear();
        d.character_faces.clear();
        d.atlas_glyphs.clear();
        d.atlas = None;
        d.atlas_image = None;
        d.shelf_x = 0;
        d.shelf_y = 0;
        d.shelf_height = 0;
    }

    /// Every cluster in the colour, on the baseline (device pixels from the
    /// painter's origin, as are the x positions). `stretch` scales what is
    /// drawn about `stretch_origin` (device pixels), as for double-width and
    /// double-height lines.
    pub fn draw(
        &self,
        painter: &mut Painter,
        color: Color,
        baseline: f64,
        clusters: &[GlyphCluster],
        stretch: SizeF,
        stretch_origin: PointF,
    ) {
        let mut d = self.d.borrow_mut();
        if clusters.is_empty() || d.faces.is_empty() {
            return;
        }
        let offset = painter.offset();
        let origin_x = f64::from(painter.to_device(offset.x));
        let origin_y = f64::from(painter.to_device(offset.y));
        let y = (origin_y + baseline.round()) as f32;

        // Atlas sprites for outline glyphs; colour glyphs per face for Skia.
        let mut transforms: Vec<RSXform> = Vec::new();
        let mut sources: Vec<sk::Rect> = Vec::new();
        let mut color_glyphs: Vec<Vec<(GlyphId, Point)>> = Vec::new();
        let mut any_color = false;
        for cluster in clusters {
            if cluster.text.is_empty() {
                continue;
            }
            let shaped = d.shape(cluster.text);
            if color_glyphs.len() < d.faces.len() {
                color_glyphs.resize(d.faces.len(), Vec::new());
            }
            let x = (origin_x + cluster.x.round()) as f32;
            for placement in &shaped.glyphs {
                if d.faces[placement.face].color {
                    color_glyphs[placement.face]
                        .push((placement.glyph, Point::new(x + placement.dx, y + placement.dy)));
                    any_color = true;
                    continue;
                }
                let glyph = d.atlas_glyph(placement.face, placement.glyph);
                if glyph.rect.is_empty() {
                    continue;
                }
                transforms.push(RSXform::new(
                    1.0,
                    0.0,
                    ((x + placement.dx).round() + glyph.left as f32, (y + placement.dy).round() - glyph.top as f32),
                ));
                sources.push(sk::Rect::from(glyph.rect));
            }
        }

        let canvas = painter.canvas();
        let stretched = stretch.width != 1.0 || stretch.height != 1.0;
        if stretched {
            canvas.save();
            let pivot = Point::new((origin_x + stretch_origin.x) as f32, (origin_y + stretch_origin.y) as f32);
            canvas.translate(pivot);
            canvas.scale((stretch.width as f32, stretch.height as f32));
            canvas.translate(-pivot);
        }
        let tint = sk_color(color, painter.opacity());
        if !transforms.is_empty() {
            if d.atlas_image.is_none() {
                d.atlas_image = d.atlas.as_ref().map(|atlas| atlas.as_image());
            }
            if let Some(atlas) = &d.atlas_image {
                let colors = vec![tint; transforms.len()];
                // The white coverage times the colour, as tinted atlas quads.
                canvas.draw_atlas(
                    atlas,
                    &transforms,
                    &sources,
                    Some(colors.as_slice()),
                    BlendMode::Modulate,
                    SamplingOptions::default(),
                    None,
                    None,
                );
            }
        }
        if any_color {
            let mut builder = TextBlobBuilder::new();
            for (face, glyphs) in color_glyphs.iter().enumerate() {
                if glyphs.is_empty() {
                    continue;
                }
                let (ids, points) = builder.alloc_run_pos(&d.faces[face].font, glyphs.len(), None);
                for (i, (glyph, point)) in glyphs.iter().enumerate() {
                    ids[i] = *glyph;
                    points[i] = *point;
                }
            }
            if let Some(blob) = builder.make() {
                let mut paint = Paint::default();
                paint.set_color(tint);
                paint.set_anti_alias(true);
                canvas.draw_text_blob(&blob, (0.0, 0.0), &paint);
            }
        }
        if stretched {
            canvas.restore();
        }
    }
}

/// A rect of whole device pixels from the painter's origin (its offset
/// rounded to device pixels), filled without antialiasing. Cheap enough
/// for thousands a frame: the GPU batches them.
pub fn fill_device_rect(painter: &mut Painter, rect: Rect, color: Color) {
    if rect.width <= 0 || rect.height <= 0 || color.a == 0 {
        return;
    }
    let mut paint = Paint::default();
    paint.set_color(sk_color(color, painter.opacity()));
    paint.set_anti_alias(false);
    let offset = painter.offset();
    let x = painter.to_device(offset.x) + rect.x;
    let y = painter.to_device(offset.y) + rect.y;
    painter.canvas().draw_irect(IRect::from_xywh(x, y, rect.width, rect.height), &paint);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::metrics::FontMetrics;
    use crate::text::font_families;

    struct Image {
        width: i32,
        height: i32,
        pixels: Vec<[u8; 4]>,
    }

    impl Image {
        fn pixel(&self, x: i32, y: i32) -> [u8; 4] {
            self.pixels[(y * self.width + x) as usize]
        }

        // The ink's bounds: pixels that are not white.
        fn ink_bounds(&self) -> Rect {
            let (mut left, mut top, mut right, mut bottom) = (self.width, self.height, -1, -1);
            for y in 0..self.height {
                for x in 0..self.width {
                    let pixel = self.pixel(x, y);
                    if pixel[0] < 250 || pixel[1] < 250 || pixel[2] < 250 {
                        left = left.min(x);
                        top = top.min(y);
                        right = right.max(x);
                        bottom = bottom.max(y);
                    }
                }
            }
            if right < 0 { Rect::default() } else { Rect::new(left, top, right - left + 1, bottom - top + 1) }
        }
    }

    /// What `draw` paints on white in a window of the size at the scale,
    /// as RGBA.
    fn render(draw: impl FnOnce(&mut Painter), scale: f64, size: SizeF) -> Image {
        let (width, height) = ((size.width * scale).round() as i32, (size.height * scale).round() as i32);
        let info = sk::ImageInfo::new((width, height), sk::ColorType::RGBA8888, sk::AlphaType::Premul, None);
        let properties = TextContext::current().surface_props(true);
        let mut surface = sk::surfaces::raster(&info, None, Some(&properties)).unwrap();
        surface.canvas().clear(sk::Color::WHITE);
        {
            let mut painter = Painter::new(surface.canvas(), scale);
            draw(&mut painter);
        }
        let mut bytes = vec![0u8; (width * height * 4) as usize];
        assert!(surface.read_pixels(&info, &mut bytes, width as usize * 4, (0, 0)));
        Image { width, height, pixels: bytes.chunks(4).map(|p| [p[0], p[1], p[2], p[3]]).collect() }
    }

    fn small() -> SizeF {
        SizeF::new(100.0, 60.0)
    }

    fn installed(font: &FontSpec) -> bool {
        FontMetrics::new(font, 1.0, true).family() == font.family
    }

    fn dejavu(points: f64) -> FontSpec {
        FontSpec::new("DejaVu Sans Mono", points)
    }

    /// Whether some installed font draws the character, as fallback finds
    /// fonts.
    fn some_font_has(c: char) -> bool {
        FontFallback::new("DejaVu Sans Mono", FontStyle::default()).typeface_for(c).is_some()
    }

    /// Whether a colour emoji font draws the character, as the renderer
    /// finds it.
    fn colour_emoji_has(c: char) -> bool {
        let context = TextContext::current();
        let fonts = context.font_manager();
        fonts
            .match_family_style("emoji", FontStyle::default())
            .or_else(|| fonts.match_family_style("Noto Color Emoji", FontStyle::default()))
            .is_some_and(|emoji| has_color_glyphs(&emoji) && emoji.unichar_to_glyph(c as i32) != 0)
    }

    fn one(renderer: &GlyphRenderer, painter: &mut Painter, text: &[char], x: f64, baseline: f64) {
        let cluster = GlyphCluster { text, x };
        renderer.draw(painter, Color::rgb(0x000000), baseline, &[cluster], SizeF::new(1.0, 1.0), PointF::default());
    }

    #[test]
    fn draws_clusters_at_whole_device_pixels() {
        let font = dejavu(11.0);
        if !installed(&font) {
            crate::text::skip_test("the font");
            return;
        }
        for scale in [1.0, 1.5, 2.0] {
            let renderer = GlyphRenderer::new(&font, scale);
            let a = render(|painter| one(&renderer, painter, &['I'], 10.0, 30.0), scale, small()).ink_bounds();
            let b = render(|painter| one(&renderer, painter, &['I'], 17.0, 30.0), scale, small()).ink_bounds();
            assert!(a.width > 0);
            // Moving the origin by whole device pixels moves the same ink.
            assert_eq!(b.x - a.x, 7);
            assert_eq!(a.width, b.width);
            // The baseline is in device pixels: the stem ends on it.
            assert_eq!(a.y + a.height, 30);
            assert_eq!(renderer.cached_clusters(), 1);
        }
    }

    #[test]
    fn falls_back_for_what_the_font_lacks() {
        let font = dejavu(11.0);
        if !installed(&font) {
            crate::text::skip_test("the font");
            return;
        }
        if !some_font_has('\u{4E2D}') {
            crate::text::skip_test("a font with Han characters, such as Noto Sans CJK");
            return;
        }
        let renderer = GlyphRenderer::new(&font, 1.0);
        let han = ['\u{4E2D}'];
        let ink = render(|painter| one(&renderer, painter, &han, 10.0, 40.0), 1.0, small()).ink_bounds();
        // A full-width ideograph, about twice a cell wide.
        assert!(ink.width > 10);
        assert!(renderer.advance(&han) > 12.0);
    }

    // Block elements through the CFF fallback (Noto Sans CJK under Noto
    // Mono) where the reference draws them: CFF stems darkened, which also
    // moves their hinted edges. Reference ink rows on the laptop at scale 1,
    // baseline 20.
    #[test]
    fn fallback_block_elements_sit_on_darkened_stems() {
        let font = FontSpec::new("Noto Mono", 10.0);
        if !installed(&font) || !TextContext::current().rounds_metrics(1.0, true) {
            crate::text::skip_test("Noto Mono with full hinting");
            return;
        }
        for (character, top, bottom) in [('\u{2581}', 20, 21), ('\u{2585}', 13, 21), ('\u{2591}', 7, 22)] {
            let renderer = GlyphRenderer::new(&font, 1.0);
            let ink = render(|painter| one(&renderer, painter, &[character], 10.0, 20.0), 1.0, small()).ink_bounds();
            if ink.height == 0 {
                crate::text::skip_test("a fallback for block elements");
                return;
            }
            assert_eq!(ink.y, top, "{:X}", u32::from(character));
            assert!(ink.y + ink.height - 1 <= bottom, "{:X}", u32::from(character));
        }
    }

    // Scaled text draws unhinted at the device size: the reference ink for
    // "find xenon mux 0123" in Noto Mono 10, a cell every 8 px from x 4,
    // baseline 20, on white (bounds in device pixels, then the summed ink).
    #[test]
    fn scaled_text_is_unhinted_at_the_device_size() {
        let font = FontSpec::new("Noto Mono", 10.0);
        if !installed(&font) || !TextContext::current().rounds_metrics(1.0, true) {
            crate::text::skip_test("Noto Mono with full hinting");
            return;
        }
        for (scale, bounds, expected_ink) in [
            (1.0, Rect::new(4, 10, 151, 10), 77258i64),
            (1.5, Rect::new(7, 15, 226, 16), 177153),
            (2.0, Rect::new(9, 20, 301, 21), 314420),
        ] {
            let renderer = GlyphRenderer::new(&font, scale);
            let text: Vec<char> = "find xenon mux 0123".chars().collect();
            let image = render(
                |painter| {
                    let clusters: Vec<GlyphCluster> = (0..text.len())
                        .map(|i| GlyphCluster { text: &text[i..i + 1], x: (4.0 + i as f64 * 8.0) * scale })
                        .collect();
                    renderer.draw(
                        painter,
                        Color::rgb(0x000000),
                        20.0 * scale,
                        &clusters,
                        SizeF::new(1.0, 1.0),
                        PointF::default(),
                    );
                },
                scale,
                SizeF::new(300.0, 30.0),
            );
            let ink = image.ink_bounds();
            let sum: i64 = image.pixels.iter().map(|pixel| 255 - i64::from(pixel[0])).sum();
            assert_eq!(ink.y, bounds.y, "{scale}");
            assert_eq!(ink.height, bounds.height, "{scale}");
            assert!((sum - expected_ink).abs() as f64 <= expected_ink as f64 * 0.005, "{scale}: {sum}");
        }
    }

    #[test]
    fn colour_glyphs_keep_their_colours() {
        if !colour_emoji_has('\u{1F600}') {
            crate::text::skip_test("a colour emoji font, such as Noto Color Emoji");
            return;
        }
        let renderer = GlyphRenderer::new(&dejavu(14.0), 1.0);
        let image = render(|painter| one(&renderer, painter, &['\u{1F600}'], 10.0, 40.0), 1.0, small());
        let ink = image.ink_bounds();
        assert!(ink.width > 0);
        let mut coloured = false;
        for y in ink.y..ink.y + ink.height {
            for x in ink.x..ink.x + ink.width {
                let pixel = image.pixel(x, y);
                coloured |= i32::from(pixel[0]) > i32::from(pixel[2]) + 60;
            }
        }
        assert!(coloured);
    }

    #[test]
    fn shapes_combining_sequences_as_one_cluster() {
        if !installed(&dejavu(11.0)) {
            crate::text::skip_test("DejaVu Sans Mono");
            return;
        }
        let renderer = GlyphRenderer::new(&dejavu(11.0), 1.0);
        let plain = render(|painter| one(&renderer, painter, &['e'], 10.0, 40.0), 1.0, small()).ink_bounds();
        let accented =
            render(|painter| one(&renderer, painter, &['e', '\u{301}'], 10.0, 40.0), 1.0, small()).ink_bounds();
        // The accent sits above the letter, within its cell.
        assert!(accented.y < plain.y);
        assert!(accented.width <= plain.width + 2);
    }

    #[test]
    fn stretches_about_an_origin() {
        if !installed(&dejavu(11.0)) {
            crate::text::skip_test("DejaVu Sans Mono");
            return;
        }
        let renderer = GlyphRenderer::new(&dejavu(11.0), 1.0);
        let a = render(|painter| one(&renderer, painter, &['H'], 10.0, 30.0), 1.0, small()).ink_bounds();
        let b = render(
            |painter| {
                let cluster = GlyphCluster { text: &['H'], x: 10.0 };
                renderer.draw(
                    painter,
                    Color::rgb(0x000000),
                    30.0,
                    &[cluster],
                    SizeF::new(2.0, 2.0),
                    PointF::new(10.0, 12.0),
                );
            },
            1.0,
            small(),
        )
        .ink_bounds();
        assert!((b.width - 2 * a.width).abs() <= 2);
        assert!((b.height - 2 * a.height).abs() <= 2);
        assert!(((b.x - 10) - 2 * (a.x - 10)).abs() <= 2);
    }

    #[test]
    fn fills_device_rects_without_antialiasing() {
        let image = render(
            |painter| {
                painter.translate(PointF::new(3.4, 2.0));
                fill_device_rect(painter, Rect::new(1, 1, 5, 3), Color::rgb(0xFF0000));
            },
            1.5,
            small(),
        );
        // The offset rounds to device pixels (5, 3), then the rect is exact.
        let ink = image.ink_bounds();
        assert_eq!((ink.x, ink.y, ink.width, ink.height), (6, 4, 5, 3));
        assert_eq!(image.pixel(6, 4), [255, 0, 0, 255]);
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
    }

    #[test]
    fn cached_full_screen_frame() {
        if !installed(&dejavu(11.0)) {
            crate::text::skip_test("DejaVu Sans Mono");
            return;
        }
        let renderer = GlyphRenderer::new(&dejavu(11.0), 1.5);
        let (columns, rows) = (175usize, 52usize);
        let cells: Vec<[char; 1]> =
            (0..columns).map(|i| [char::from_u32('!' as u32 + (i % 94) as u32).unwrap()]).collect();
        let draw_frame = |painter: &mut Painter| {
            for row in 0..rows {
                let mut clusters = Vec::with_capacity(columns);
                for column in 0..columns {
                    fill_device_rect(
                        painter,
                        Rect::new(column as i32 * 11, row as i32 * 27, 11, 27),
                        Color::rgb(0x101010 * (column as u32 % 8)),
                    );
                    clusters.push(GlyphCluster { text: &cells[column], x: (column * 11) as f64 });
                }
                renderer.draw(
                    painter,
                    Color::rgb(0xE0E0E0),
                    (row * 27 + 21) as f64,
                    &clusters,
                    SizeF::new(1.0, 1.0),
                    PointF::default(),
                );
            }
        };
        render(draw_frame, 1.5, SizeF::new(1300.0, 950.0));
        let start = std::time::Instant::now();
        render(draw_frame, 1.5, SizeF::new(1300.0, 950.0));
        // Software rendering, so only reported; the GPU path is measured
        // live.
        println!("175x52 cached frame, raster: {:.1} ms", start.elapsed().as_secs_f64() * 1e3);
        assert_eq!(renderer.cached_clusters(), 94);
    }

    // Output that makes a new cluster every time, such as random combining
    // sequences, keeps the cache bounded, and what is drawn stays the same.
    #[test]
    fn cluster_cache_stays_bounded() {
        let renderer = GlyphRenderer::new(&dejavu(11.0), 1.0);
        let accented = ['e', '\u{301}'];
        let advance = renderer.advance(&accented);
        for base in 0x4E00u32..0x4E00 + 20000 {
            renderer.advance(&[char::from_u32(base).unwrap(), '\u{301}']);
        }
        assert!(renderer.cached_clusters() <= 8192);
        assert_eq!(renderer.advance(&accented), advance);
    }

    // Faces opened before fallback faces are added keep their font bytes:
    // each new fallback face grows the face list, and the first face's
    // FreeType face reads its font from memory that must not move.
    #[test]
    fn open_faces_survive_many_fallback_faces() {
        let font = dejavu(11.0);
        if !installed(&font) {
            crate::text::skip_test("the font");
            return;
        }
        let renderer = GlyphRenderer::new(&font, 1.5);
        let draw = |with: &GlyphRenderer, text: &[char]| {
            render(|painter| one(with, painter, text, 10.0, 40.0), 1.5, small()).ink_bounds()
        };
        // The first face opened and used.
        assert!(draw(&renderer, &['A']).width > 0);
        // Characters from many scripts, each likely to bring a fallback
        // face, with a glyph of the first face rasterised for the first
        // time after each.
        let fallbacks = "\u{4E2D}\u{3042}\u{D55C}بאกअকதಕქԱᐁᚠሀꦄᠠⴰ𐌰∮⡿♞✈𝄞";
        let own: Vec<char> = "BCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz".chars().collect();
        let mut next = 0;
        for fallback in fallbacks.chars() {
            draw(&renderer, &[fallback]);
            for _ in 0..2 {
                if next >= own.len() {
                    break;
                }
                let fresh = GlyphRenderer::new(&font, 1.5);
                let expected = draw(&fresh, &own[next..next + 1]);
                let actual = draw(&renderer, &own[next..next + 1]);
                assert_eq!(actual, expected, "{}", own[next]);
                next += 1;
            }
        }
    }
}
