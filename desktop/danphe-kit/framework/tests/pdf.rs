// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! PDF loading, page sizes, rendering, text extraction, searching, links,
//! outline, rotated/cropped coordinate transforms, encrypted PDFs, and
//! cross-thread serialization (requires linking `libpdfium`).

#![cfg(feature = "pdf")]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread;

use danphe_base::geometry::{PointF, Rect, RectF, SizeF};
use danphe_framework::pdf::{Bitmap, Document, DocumentStatus};
use tempfile::TempDir;

fn stream(contents: &str) -> String {
    format!("<< /Length {} >>\nstream\n{contents}\nendstream", contents.len())
}

fn pdf_of(objects: &[String]) -> String {
    let mut out = String::from("%PDF-1.7\n");
    let mut offsets = Vec::with_capacity(objects.len());
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{obj}\nendobj\n", i + 1));
    }
    let xref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in offsets {
        out.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.push_str(&format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1));
    out
}

fn sample_pdf() -> String {
    pdf_of(&[
        "<< /Type /Catalog /Pages 2 0 R /Outlines 9 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 5 0 R \
         /Resources << /Font << /F1 6 0 R >> >> /Annots [7 0 R 8 0 R] >>"
            .into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Rotate 90 /Contents 12 0 R >>".into(),
        stream("1 0 0 rg 0 80 20 20 re f BT /F1 12 Tf 30 50 Td (Hello Danphe) Tj ET"),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        "<< /Type /Annot /Subtype /Link /Rect [100 0 200 30] /Border [0 0 0] \
         /A << /S /URI /URI (https://github.com/c-bibek/chaulagain-os) >> >>"
            .into(),
        "<< /Type /Annot /Subtype /Link /Rect [100 70 200 100] /Border [0 0 0] /Dest [4 0 R /XYZ 0 400 0] >>".into(),
        "<< /Type /Outlines /First 10 0 R /Last 11 0 R /Count 3 >>".into(),
        "<< /Title (First) /Parent 9 0 R /Next 11 0 R /Dest [3 0 R /Fit] >>".into(),
        "<< /Title (Second) /Parent 9 0 R /Prev 10 0 R /Dest [4 0 R /Fit] /First 13 0 R /Last 13 0 R /Count 1 >>"
            .into(),
        stream(""),
        "<< /Title (Child) /Parent 11 0 R /Dest [4 0 R /Fit] >>".into(),
    ])
}

fn write_pdf(dir: &Path, name: &str, contents: &str) -> String {
    let path = dir.join(name);
    fs::write(&path, contents).unwrap();
    path.to_string_lossy().into_owned()
}

fn open_sample(dir: &TempDir) -> Document {
    let opening = Document::open(&write_pdf(dir.path(), "sample.pdf", &sample_pdf()), "");
    assert_eq!(opening.status, DocumentStatus::Opened);
    opening.document.expect("opened sample document")
}

fn pixel(bitmap: &Bitmap, x: i32, y: i32) -> u32 {
    bitmap.pixels[y as usize * bitmap.width as usize + x as usize]
}

#[test]
fn pages_have_their_count_and_shown_size() {
    let dir = tempfile::tempdir().unwrap();
    let doc = open_sample(&dir);
    assert_eq!(doc.page_count(), 2);
    assert_eq!(doc.page_size(0), SizeF::new(200.0, 100.0));
    assert_eq!(doc.page_size(1), SizeF::new(400.0, 300.0));
}

#[test]
fn pages_render_at_a_scale_and_in_parts() {
    let dir = tempfile::tempdir().unwrap();
    let doc = open_sample(&dir);
    let whole = doc.render(0, 1.0, Rect::new(0, 0, 200, 100), None);
    assert_eq!(whole.width, 200);
    assert_eq!(pixel(&whole, 5, 5), 0xffff_0000);
    assert_eq!(pixel(&whole, 190, 90), 0xffff_ffff);

    let twice = doc.render(0, 2.0, Rect::new(0, 0, 400, 200), None);
    assert_eq!(pixel(&twice, 35, 35), 0xffff_0000);
    assert_eq!(pixel(&twice, 45, 45), 0xffff_ffff);

    let part = doc.render(0, 2.0, Rect::new(20, 20, 40, 40), None);
    assert_eq!(part.width, 40);
    assert_eq!(pixel(&part, 15, 15), 0xffff_0000);
    assert_eq!(pixel(&part, 25, 25), 0xffff_ffff);

    let cancelled = AtomicBool::new(true);
    assert!(doc.render(0, 1.0, Rect::new(0, 0, 200, 100), Some(&cancelled)).is_null());
    assert!(doc.render(5, 1.0, Rect::new(0, 0, 10, 10), None).is_null());
}

#[test]
fn text_has_its_characters_and_boxes() {
    let dir = tempfile::tempdir().unwrap();
    let doc = open_sample(&dir);
    let text = doc.text(0);
    assert_eq!(text.text(0, text.characters.len()), "Hello Danphe");
    let h = text.characters[0].bounds;
    assert!((h.left() - 30.0).abs() < 1.5);
    assert!((h.bottom() - 50.0).abs() < 1.5);
    assert!(h.height() > 5.0);

    let matches = doc.find(0, "danphe", false);
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].first, 6);
    assert_eq!(matches[0].count, 6);
    assert_eq!(matches[0].rects.len(), 1);
    assert!(matches[0].rects[0].left() > h.right());
    assert!(doc.find(0, "danphe", true).is_empty());
}

#[test]
fn links_go_to_a_page_or_an_address() {
    let dir = tempfile::tempdir().unwrap();
    let doc = open_sample(&dir);
    let links = doc.links(0);
    assert_eq!(links.len(), 2);
    assert_eq!(links[0].uri, "https://github.com/c-bibek/chaulagain-os");
    assert_eq!(links[0].area, RectF::new(100.0, 70.0, 100.0, 30.0));
    assert_eq!(links[1].destination.page, 1);
    assert_eq!(links[1].area, RectF::new(100.0, 0.0, 100.0, 30.0));
}

#[test]
fn outline_is_a_tree() {
    let dir = tempfile::tempdir().unwrap();
    let doc = open_sample(&dir);
    let outline = doc.outline();
    assert_eq!(outline.len(), 2);
    assert_eq!(outline[0].title, "First");
    assert_eq!(outline[0].destination.page, 0);
    assert_eq!(outline[1].title, "Second");
    assert_eq!(outline[1].destination.page, 1);
    assert_eq!(outline[1].children.len(), 1);
    assert_eq!(outline[1].children[0].title, "Child");
    assert_eq!(doc.page_sizes(), vec![SizeF::new(200.0, 100.0), SizeF::new(400.0, 300.0)]);
}

#[test]
fn standard_fonts_draw_whatever_fonts_system_has() {
    let dir = tempfile::tempdir().unwrap();
    let doc = open_sample(&dir);
    let page = doc.render(0, 2.0, Rect::new(0, 0, 400, 200), None);
    let mut ink = 0;
    for y in 70..105 {
        for x in 60..250 {
            if (pixel(&page, x, y) & 0xff) < 128 {
                ink += 1;
            }
        }
    }
    assert!(ink > 200);
}

fn turned_pdf(rotation: i32) -> String {
    pdf_of(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /CropBox [100 200 300 300] /Rotate {rotation} \
             /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>"
        ),
        stream("BT /F1 12 Tf 130 250 Td (Turn) Tj ET"),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        "<< /Type /Annot /Subtype /Link /Rect [150 220 250 240] /Border [0 0 0] /Dest [3 0 R /XYZ 120 280 0] >>".into(),
    ])
}

#[test]
fn turned_and_cropped_pages_show_their_positions() {
    let dir = tempfile::tempdir().unwrap();
    let cases = [
        (0, SizeF::new(200.0, 100.0), PointF::new(30.0, 50.0), RectF::new(50.0, 60.0, 100.0, 20.0), PointF::new(20.0, 20.0)),
        (90, SizeF::new(100.0, 200.0), PointF::new(50.0, 30.0), RectF::new(20.0, 50.0, 20.0, 100.0), PointF::new(80.0, 20.0)),
        (270, SizeF::new(100.0, 200.0), PointF::new(50.0, 170.0), RectF::new(60.0, 50.0, 20.0, 100.0), PointF::new(20.0, 180.0)),
    ];
    for (rotation, size, baseline, link_area, destination) in cases {
        let opening = Document::open(&write_pdf(dir.path(), "turned.pdf", &turned_pdf(rotation)), "");
        assert_eq!(opening.status, DocumentStatus::Opened);
        let doc = opening.document.unwrap();
        assert_eq!(doc.page_size(0), size);

        let text = doc.text(0);
        assert_eq!(text.text(0, 4), "Turn");
        let t = text.characters[0].bounds;
        let along = match rotation {
            0 => t.left(),
            90 => t.top(),
            _ => t.bottom(),
        };
        let across = match rotation {
            0 => t.bottom(),
            90 => t.left(),
            _ => t.right(),
        };
        assert!((along - if rotation == 0 { baseline.x } else { baseline.y }).abs() < 1.5);
        assert!((across - if rotation == 0 { baseline.y } else { baseline.x }).abs() < 1.5);

        let matches = doc.find(0, "turn", false);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].rects.len(), 1);
        let m = matches[0].rects[0];
        for i in 0..4 {
            let b = text.characters[i].bounds;
            assert!(b.left() >= m.left() - 0.5);
            assert!(b.right() <= m.right() + 0.5);
            assert!(b.top() >= m.top() - 0.5);
            assert!(b.bottom() <= m.bottom() + 0.5);
        }

        let links = doc.links(0);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].area, link_area);
        let point = doc.position(&links[0].destination);
        assert!((point.x - destination.x).abs() < 0.01);
        assert!((point.y - destination.y).abs() < 0.01);
    }
}

#[test]
fn password_is_asked_for_and_checked() {
    let protected: PathBuf = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/protected.pdf");
    assert!(protected.is_file(), "missing test fixture: {}", protected.display());
    let path = protected.to_string_lossy();
    assert_eq!(Document::open(&path, "").status, DocumentStatus::PasswordRequired);
    assert_eq!(Document::open(&path, "wrong").status, DocumentStatus::PasswordWrong);
    let opening = Document::open(&path, "secret");
    assert_eq!(opening.status, DocumentStatus::Opened);
    let doc = opening.document.unwrap();
    let text = doc.text(0);
    assert!(text.text(0, text.characters.len()).contains("Secret page"));
}

#[test]
fn damaged_and_missing_files_are_unreadable() {
    let dir = tempfile::tempdir().unwrap();
    let sample = sample_pdf();
    assert_eq!(Document::open(&write_pdf(dir.path(), "short.pdf", &sample[..40]), "").status, DocumentStatus::Unreadable);
    assert_eq!(Document::open(&write_pdf(dir.path(), "text.pdf", "not a PDF at all"), "").status, DocumentStatus::Unreadable);
    assert_eq!(Document::open(&dir.path().join("missing.pdf").to_string_lossy(), "").status, DocumentStatus::Unreadable);

    if let Some(pos) = sample.find("8 0 obj") {
        let cut = Document::open(&write_pdf(dir.path(), "cut.pdf", &sample[..pos]), "");
        if let Some(doc) = cut.document {
            for page in 0..doc.page_count() {
                doc.render(page, 1.0, Rect::new(0, 0, 50, 50), None);
            }
        }
    }
}

#[test]
fn calls_from_several_threads_take_turns() {
    let dir = tempfile::tempdir().unwrap();
    let doc = Arc::new(open_sample(&dir));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let doc = Arc::clone(&doc);
        handles.push(thread::spawn(move || {
            let mut count = 0;
            for j in 0..10 {
                if !doc.render(j % 2, 1.5, Rect::new(0, 0, 100, 100), None).is_null() {
                    count += 1;
                }
                doc.text(0);
            }
            count
        }));
    }
    let rendered: i32 = handles.into_iter().map(|h| h.join().unwrap()).sum();
    assert_eq!(rendered, 40);
}

#[test]
fn pdfium_header_abi_matches() {
    let include_dir = std::env::var("PDFIUM_INCLUDE_DIR")
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.join("fpdfview.h").is_file());
    let Some(include_dir) = include_dir else {
        eprintln!("skipping pdfium_header_abi_matches: PDFIUM_INCLUDE_DIR not set");
        return;
    };

    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("check.c");
    let obj = dir.path().join("check.o");
    let code = r#"
#include <stddef.h>
#include "fpdfview.h"
#include "fpdf_doc.h"
#include "fpdf_formfill.h"
#include "fpdf_progressive.h"
#include "fpdf_sysfontinfo.h"
#include "fpdf_text.h"

_Static_assert(sizeof(FS_RECTF) == 16, "FS_RECTF size");
_Static_assert(offsetof(FS_RECTF, left) == 0, "FS_RECTF.left");
_Static_assert(offsetof(FS_RECTF, top) == 4, "FS_RECTF.top");
_Static_assert(offsetof(FS_RECTF, right) == 8, "FS_RECTF.right");
_Static_assert(offsetof(FS_RECTF, bottom) == 12, "FS_RECTF.bottom");

_Static_assert(sizeof(FS_SIZEF) == 8, "FS_SIZEF size");
_Static_assert(offsetof(FS_SIZEF, width) == 0, "FS_SIZEF.width");
_Static_assert(offsetof(FS_SIZEF, height) == 4, "FS_SIZEF.height");

_Static_assert(sizeof(FPDF_LIBRARY_CONFIG) == 56, "FPDF_LIBRARY_CONFIG size");
_Static_assert(offsetof(FPDF_LIBRARY_CONFIG, version) == 0, "version");
_Static_assert(offsetof(FPDF_LIBRARY_CONFIG, m_pUserFontPaths) == 8, "m_pUserFontPaths");
_Static_assert(offsetof(FPDF_LIBRARY_CONFIG, m_pIsolate) == 16, "m_pIsolate");
_Static_assert(offsetof(FPDF_LIBRARY_CONFIG, m_v8EmbedderSlot) == 24, "m_v8EmbedderSlot");
_Static_assert(offsetof(FPDF_LIBRARY_CONFIG, m_pPlatform) == 32, "m_pPlatform");
_Static_assert(offsetof(FPDF_LIBRARY_CONFIG, m_RendererType) == 40, "m_RendererType");

_Static_assert(sizeof(FPDF_FORMFILLINFO) == 280, "FPDF_FORMFILLINFO size");
_Static_assert(offsetof(FPDF_FORMFILLINFO, version) == 0, "form.version");
_Static_assert(offsetof(FPDF_FORMFILLINFO, xfa_disabled) == 136, "form.xfa_disabled");
_Static_assert(offsetof(FPDF_FORMFILLINFO, FFI_DoURIActionWithKeyboardModifier) == 272, "form.last");

_Static_assert(sizeof(IFSDK_PAUSE) == 24, "IFSDK_PAUSE size");
_Static_assert(offsetof(IFSDK_PAUSE, version) == 0, "pause.version");
_Static_assert(offsetof(IFSDK_PAUSE, NeedToPauseNow) == 8, "pause.NeedToPauseNow");
_Static_assert(offsetof(IFSDK_PAUSE, user) == 16, "pause.user");

_Static_assert(sizeof(FPDF_SYSFONTINFO) == 72, "FPDF_SYSFONTINFO size");
_Static_assert(offsetof(FPDF_SYSFONTINFO, version) == 0, "sysfont.version");
_Static_assert(offsetof(FPDF_SYSFONTINFO, Release) == 8, "sysfont.Release");
_Static_assert(offsetof(FPDF_SYSFONTINFO, EnumFonts) == 16, "sysfont.EnumFonts");
_Static_assert(offsetof(FPDF_SYSFONTINFO, MapFont) == 24, "sysfont.MapFont");
_Static_assert(offsetof(FPDF_SYSFONTINFO, GetFont) == 32, "sysfont.GetFont");
_Static_assert(offsetof(FPDF_SYSFONTINFO, GetFontData) == 40, "sysfont.GetFontData");
_Static_assert(offsetof(FPDF_SYSFONTINFO, GetFaceName) == 48, "sysfont.GetFaceName");
_Static_assert(offsetof(FPDF_SYSFONTINFO, GetFontCharset) == 56, "sysfont.GetFontCharset");
_Static_assert(offsetof(FPDF_SYSFONTINFO, DeleteFont) == 64, "sysfont.DeleteFont");

_Static_assert(FPDF_ERR_SUCCESS == 0, "FPDF_ERR_SUCCESS");
_Static_assert(FPDF_ERR_PASSWORD == 4, "FPDF_ERR_PASSWORD");
_Static_assert(FPDFBitmap_BGRA == 4, "FPDFBitmap_BGRA");
_Static_assert(FPDF_ANNOT == 0x01, "FPDF_ANNOT");
_Static_assert(FPDF_RENDER_READY == 0, "FPDF_RENDER_READY");
_Static_assert(FPDF_RENDER_TOBECONTINUED == 1, "FPDF_RENDER_TOBECONTINUED");
_Static_assert(FPDF_RENDER_DONE == 2, "FPDF_RENDER_DONE");
_Static_assert(FPDF_MATCHCASE == 0x00000001, "FPDF_MATCHCASE");
_Static_assert(PDFACTION_GOTO == 1, "PDFACTION_GOTO");
_Static_assert(PDFACTION_URI == 3, "PDFACTION_URI");
_Static_assert(FXFONT_ANSI_CHARSET == 0, "FXFONT_ANSI_CHARSET");
_Static_assert(FXFONT_DEFAULT_CHARSET == 1, "FXFONT_DEFAULT_CHARSET");
_Static_assert(FXFONT_SHIFTJIS_CHARSET == 128, "FXFONT_SHIFTJIS_CHARSET");
_Static_assert(FXFONT_HANGEUL_CHARSET == 129, "FXFONT_HANGEUL_CHARSET");
_Static_assert(FXFONT_GB2312_CHARSET == 134, "FXFONT_GB2312_CHARSET");
_Static_assert(FXFONT_CHINESEBIG5_CHARSET == 136, "FXFONT_CHINESEBIG5_CHARSET");
_Static_assert(FXFONT_FF_FIXEDPITCH == 1, "FXFONT_FF_FIXEDPITCH");
_Static_assert(FXFONT_FF_ROMAN == 16, "FXFONT_FF_ROMAN");
_Static_assert(FXFONT_FF_SCRIPT == 64, "FXFONT_FF_SCRIPT");
"#;
    fs::write(&src, code).unwrap();
    let status = std::process::Command::new("cc")
        .arg("-c")
        .arg("-I")
        .arg(&include_dir)
        .arg(&src)
        .arg("-o")
        .arg(&obj)
        .status()
        .expect("invoke cc for PDFium header check");
    assert!(status.success(), "PDFium header ABI check failed to compile");
}
