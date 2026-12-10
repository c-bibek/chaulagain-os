// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The few FreeType calls the glyph atlas makes: a face opened over a
//! font's bytes, glyphs loaded, emboldened and rendered to greyscale
//! coverage. Skia links FreeType already. Only the leading fields of the
//! records read here are spelled out; a test checks their offsets against
//! the system's headers.

use std::ffi::{c_char, c_int, c_long, c_uint, c_void};

pub type Library = *mut c_void;
pub type Face = *mut FaceRec;
pub type GlyphSlot = *mut GlyphSlotRec;
pub type Error = c_int;

/// `FT_Bitmap`.
#[repr(C)]
pub struct Bitmap {
    pub rows: c_uint,
    pub width: c_uint,
    pub pitch: c_int,
    pub buffer: *mut u8,
    pub num_grays: u16,
    pub pixel_mode: u8,
    pub palette_mode: u8,
    pub palette: *mut c_void,
}

/// `FT_Generic`.
#[repr(C)]
pub struct Generic {
    pub data: *mut c_void,
    pub finalizer: *mut c_void,
}

/// `FT_BBox`.
#[repr(C)]
pub struct BBox {
    pub x_min: c_long,
    pub y_min: c_long,
    pub x_max: c_long,
    pub y_max: c_long,
}

/// The public head of `FT_FaceRec`, up to the glyph slot.
#[repr(C)]
pub struct FaceRec {
    pub num_faces: c_long,
    pub face_index: c_long,
    pub face_flags: c_long,
    pub style_flags: c_long,
    pub num_glyphs: c_long,
    pub family_name: *mut c_char,
    pub style_name: *mut c_char,
    pub num_fixed_sizes: c_int,
    pub available_sizes: *mut c_void,
    pub num_charmaps: c_int,
    pub charmaps: *mut c_void,
    pub generic: Generic,
    pub bbox: BBox,
    pub units_per_em: u16,
    pub ascender: i16,
    pub descender: i16,
    pub height: i16,
    pub max_advance_width: i16,
    pub max_advance_height: i16,
    pub underline_position: i16,
    pub underline_thickness: i16,
    pub glyph: GlyphSlot,
}

/// `FT_Glyph_Metrics`.
#[repr(C)]
pub struct GlyphMetrics {
    pub width: c_long,
    pub height: c_long,
    pub hori_bearing_x: c_long,
    pub hori_bearing_y: c_long,
    pub hori_advance: c_long,
    pub vert_bearing_x: c_long,
    pub vert_bearing_y: c_long,
    pub vert_advance: c_long,
}

/// `FT_Vector`.
#[repr(C)]
pub struct Vector {
    pub x: c_long,
    pub y: c_long,
}

/// The public head of `FT_GlyphSlotRec`, up to the bitmap's placement.
#[repr(C)]
pub struct GlyphSlotRec {
    pub library: Library,
    pub face: Face,
    pub next: GlyphSlot,
    pub glyph_index: c_uint,
    pub generic: Generic,
    pub metrics: GlyphMetrics,
    pub linear_hori_advance: c_long,
    pub linear_vert_advance: c_long,
    pub advance: Vector,
    pub format: c_uint,
    pub bitmap: Bitmap,
    pub bitmap_left: c_int,
    pub bitmap_top: c_int,
}

/// `FT_Matrix`, 16.16.
#[repr(C)]
pub struct Matrix {
    pub xx: c_long,
    pub xy: c_long,
    pub yx: c_long,
    pub yy: c_long,
}

pub const LOAD_DEFAULT: i32 = 0;
pub const LOAD_NO_HINTING: i32 = 1 << 1;
pub const LOAD_NO_BITMAP: i32 = 1 << 3;
/// `FT_LOAD_TARGET_NORMAL`: the normal render mode's hinting.
pub const LOAD_TARGET_NORMAL: i32 = 0;
pub const RENDER_MODE_NORMAL: c_uint = 0;
pub const PIXEL_MODE_GRAY: u8 = 2;

#[link(name = "freetype")]
unsafe extern "C" {
    pub fn FT_Init_FreeType(library: *mut Library) -> Error;
    pub fn FT_Done_FreeType(library: Library) -> Error;
    pub fn FT_Property_Set(
        library: Library,
        module_name: *const c_char,
        property_name: *const c_char,
        value: *const c_void,
    ) -> Error;
    pub fn FT_New_Memory_Face(
        library: Library,
        file_base: *const u8,
        file_size: c_long,
        face_index: c_long,
        face: *mut Face,
    ) -> Error;
    pub fn FT_Done_Face(face: Face) -> Error;
    pub fn FT_Set_Char_Size(face: Face, width: c_long, height: c_long, horizontal: c_uint, vertical: c_uint)
    -> Error;
    pub fn FT_Set_Transform(face: Face, matrix: *const Matrix, delta: *const Vector);
    pub fn FT_Load_Glyph(face: Face, glyph_index: c_uint, load_flags: i32) -> Error;
    pub fn FT_GlyphSlot_Embolden(slot: GlyphSlot);
    pub fn FT_Render_Glyph(slot: GlyphSlot, render_mode: c_uint) -> Error;
}

#[cfg(test)]
mod tests {
    use std::mem::offset_of;
    use std::path::Path;
    use std::process::Command;

    use super::*;

    // The offsets and constants above against the system's FreeType
    // headers: a C program prints the headers' own values. Without the
    // headers (no libfreetype-dev) the check is skipped; with them, a
    // program that does not build fails it.
    #[test]
    fn records_match_the_headers() {
        let include = Path::new("/usr/include/freetype2");
        if !include.join("ft2build.h").exists() {
            eprintln!("FreeType's headers are not installed; layout not checked");
            return;
        }
        let dir = std::env::temp_dir().join(format!("danphe-ft-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("check.c");
        std::fs::write(
            &source,
            r#"
#include <stddef.h>
#include <stdio.h>
#include <ft2build.h>
#include FT_FREETYPE_H
#include FT_SYNTHESIS_H
int main(void)
{
    printf("%zu %zu %zu %zu %zu %zu %zu %zu %zu %zu %zu %zu %zu %zu %zu %d %d %d %d %d %d\n",
           offsetof(FT_FaceRec, glyph), offsetof(FT_FaceRec, units_per_EM), offsetof(FT_FaceRec, bbox),
           offsetof(FT_GlyphSlotRec, glyph_index), offsetof(FT_GlyphSlotRec, metrics),
           offsetof(FT_GlyphSlotRec, advance), offsetof(FT_GlyphSlotRec, format), offsetof(FT_GlyphSlotRec, bitmap),
           offsetof(FT_GlyphSlotRec, bitmap_left), offsetof(FT_GlyphSlotRec, bitmap_top),
           offsetof(FT_Bitmap, pitch), offsetof(FT_Bitmap, buffer), offsetof(FT_Bitmap, pixel_mode),
           sizeof(FT_Bitmap), sizeof(FT_Matrix),
           (int)FT_LOAD_DEFAULT, (int)FT_LOAD_NO_HINTING, (int)FT_LOAD_NO_BITMAP, (int)FT_LOAD_TARGET_NORMAL,
           (int)FT_RENDER_MODE_NORMAL, (int)FT_PIXEL_MODE_GRAY);
    return 0;
}
"#,
        )
        .unwrap();
        let program = dir.join("check");
        let built = Command::new("cc")
            .arg(&source)
            .arg("-I")
            .arg(include)
            .arg("-o")
            .arg(&program)
            .status()
            .expect("a C compiler");
        assert!(built.success(), "the FreeType layout check does not build");
        let output = Command::new(&program).output().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let printed = String::from_utf8(output.stdout).unwrap();
        let expected = format!(
            "{} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
            offset_of!(FaceRec, glyph),
            offset_of!(FaceRec, units_per_em),
            offset_of!(FaceRec, bbox),
            offset_of!(GlyphSlotRec, glyph_index),
            offset_of!(GlyphSlotRec, metrics),
            offset_of!(GlyphSlotRec, advance),
            offset_of!(GlyphSlotRec, format),
            offset_of!(GlyphSlotRec, bitmap),
            offset_of!(GlyphSlotRec, bitmap_left),
            offset_of!(GlyphSlotRec, bitmap_top),
            offset_of!(Bitmap, pitch),
            offset_of!(Bitmap, buffer),
            offset_of!(Bitmap, pixel_mode),
            std::mem::size_of::<Bitmap>(),
            std::mem::size_of::<Matrix>(),
            LOAD_DEFAULT,
            LOAD_NO_HINTING,
            LOAD_NO_BITMAP,
            LOAD_TARGET_NORMAL,
            RENDER_MODE_NORMAL,
            PIXEL_MODE_GRAY,
        );
        assert_eq!(printed.trim(), expected);
    }
}
