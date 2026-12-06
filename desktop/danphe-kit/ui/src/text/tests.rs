// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Text blocks measured and painted without a window. Cases that carry
//! numbers measured on the test laptop's fonts skip where those fonts are
//! missing.

use skia_safe::{AlphaType, ColorType, ImageInfo, surfaces};

use super::*;
use crate::geometry::{Color, PointF, Rect, RectF, SizeF};
use crate::painter::Painter;
use crate::theme::Theme;

fn installed(family: &str) -> bool {
    TextContext::current().typeface(400, family).is_some_and(|typeface| typeface.family_name() == family)
}

fn with_theme_family(family: &str) {
    let mut theme = Theme::current();
    theme.font_family = family.into();
    Theme::set_current(theme);
}

fn block(text: &str, scale: f64) -> TextBlock {
    let mut block = TextBlock::new(text);
    block.set_layout_mode(TextLayoutMode { scale, hinted: true });
    block
}

/// Device pixels of a block painted alone at its size, in a margin.
struct Painted {
    width: i32,
    height: i32,
    pixels: Vec<u8>,
}

const MARGIN: i32 = 64;

impl Painted {
    /// On a transparent canvas without a pixel geometry, as drag images are.
    fn new(block: &TextBlock, size: SizeF, scale: f64) -> Painted {
        Painted::on(block, size, scale, None)
    }

    /// On an opaque background, with fontconfig's subpixel order.
    fn on(block: &TextBlock, size: SizeF, scale: f64, background: Option<Color>) -> Painted {
        let context = TextContext::current();
        let width = (size.width * scale).ceil() as i32 + 2 * MARGIN;
        let height = (size.height * scale).ceil() as i32 + 2 * MARGIN;
        let info = ImageInfo::new((width, height), ColorType::BGRA8888, AlphaType::Premul, None);
        let props = context.surface_props(background.is_some());
        let mut surface = surfaces::raster(&info, None, Some(&props)).expect("a raster surface");
        let canvas = surface.canvas();
        canvas.clear(skia_safe::Color::new(background.unwrap_or(Color::TRANSPARENT).argb()));
        {
            let mut painter = Painter::new(canvas, scale);
            painter.translate(PointF::new(f64::from(MARGIN) / scale, f64::from(MARGIN) / scale));
            block.paint(&mut painter, RectF::from_size(size));
        }
        let mut pixels = vec![0; (width * height * 4) as usize];
        assert!(surface.read_pixels(&info, &mut pixels, (width * 4) as usize, (0, 0)));
        Painted { width, height, pixels }
    }

    /// Blue, green, red, alpha.
    fn pixel(&self, x: i32, y: i32) -> [u8; 4] {
        let at = ((y * self.width + x) * 4) as usize;
        self.pixels[at..at + 4].try_into().expect("four bytes")
    }

    /// The ink in device pixels from the block's top left.
    fn ink(&self) -> Rect {
        let (mut left, mut top, mut right, mut bottom) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for y in 0..self.height {
            for x in 0..self.width {
                if self.pixel(x, y)[3] != 0 {
                    left = left.min(x);
                    top = top.min(y);
                    right = right.max(x + 1);
                    bottom = bottom.max(y + 1);
                }
            }
        }
        if left > right {
            return Rect::new(0, 0, 0, 0);
        }
        Rect::new(left - MARGIN, top - MARGIN, right - left, bottom - top)
    }
}

#[test]
fn elides_the_middle_of_a_long_line() {
    let mut block = block("/media/user/A Very Long Volume Name/Projects", 1.0);
    block.set_elide(Elide::Middle);
    let size = SizeF::new(120.0, 40.0);
    let painted = Painted::new(&block, size, 1.0);
    assert!(block.is_elided());
    assert!(block.shown_text().contains('\u{2026}'));
    let ink = painted.ink();
    assert!(ink.x + ink.width <= 120, "{ink:?}");

    block.set_text("/short");
    Painted::new(&block, size, 1.0);
    assert!(!block.is_elided());
    assert_eq!(block.shown_text(), "/short");
}

#[test]
fn middle_and_right_elision_differ() {
    let text = "/media/user/A Very Long Volume Name/Projects";
    let size = SizeF::new(120.0, 40.0);
    let mut middle = block(text, 1.0);
    middle.set_elide(Elide::Middle);
    let right = block(text, 1.0);
    let a = Painted::new(&middle, size, 1.0);
    let b = Painted::new(&right, size, 1.0);
    assert!(right.is_elided());
    assert!(right.shown_text().ends_with('\u{2026}'));
    assert!(middle.shown_text().ends_with("Projects"));
    assert_ne!(a.pixels, b.pixels);
}

#[test]
fn wraps_to_a_maximum_of_lines() {
    let text = "one two three four five six seven eight nine ten eleven twelve";
    let mut block = block(text, 1.0);
    block.set_wrap(true);
    let unlimited = block.height_for_width(80.0);
    block.set_maximum_line_count(2);
    let limited = block.height_for_width(80.0);
    block.set_text("one");
    let single = block.height_for_width(80.0);
    assert!(unlimited > limited);
    assert!((limited - 2.0 * single).abs() <= 1.0, "{limited} {single}");
    block.set_text(text);
    Painted::new(&block, SizeF::new(80.0, 200.0), 1.0);
    assert!(block.is_elided());
    assert_eq!(block.line_count(80.0), 2);
}

#[test]
fn spans_carry_their_own_weight() {
    let mut block = block("October 2026", 1.0);
    let regular = block.size_hint().width;
    block.set_spans(vec![Span::new("October").weight(700), Span::new(" 2026")]);
    assert_eq!(block.text(), "October 2026");
    assert!(block.size_hint().width > regular);
}

#[test]
fn places_its_baseline_on_the_device_grid() {
    for scale in [1.0, 1.25, 1.5, 2.0] {
        let mut block = block("Baseline", scale);
        let size = SizeF::new(200.0, 60.0);
        // The baseline offset is the ascent, unsnapped.
        assert_eq!(block.baseline_offset(size), block.ascent());

        block.set_baseline(30.0);
        // The top margin is snapped; the baseline follows it.
        let margin = ((30.0 - block.ascent()) * scale).round() / scale;
        assert!((block.baseline_offset(size) - (margin + block.ascent())).abs() < 1e-9, "{scale}");
        assert!(block.size_hint().height > 30.0);
        let cap = block.cap_height();
        assert_eq!(cap, cap.round());
        assert!((block.cap_center(size) - (30.0 - cap / 2.0)).abs() <= 1.0 / scale, "{scale}");
    }
}

#[test]
fn paints_every_wrapped_line_inside() {
    let text = "Shortcuts that use the Command key work in every application, and the key can be changed";
    for scale in [1.0, 1.5] {
        for alignment in [TextAlignment::Left, TextAlignment::Center, TextAlignment::Right] {
            let mut block = block(text, scale);
            block.set_wrap(true);
            block.set_text_alignment(alignment);
            let height = block.height_for_width(160.0);
            let size = SizeF::new(160.0, height);
            let lines = block.line_count(160.0);
            assert!(lines >= 3, "{lines}");
            let painted = Painted::new(&block, size, scale);
            let line_height = height / lines as f64;
            for line in 0..lines {
                let top = (line as f64 * line_height * scale) as i32 + MARGIN;
                let bottom = ((line + 1) as f64 * line_height * scale) as i32 + MARGIN;
                let inked = (top..bottom).any(|y| (0..painted.width).any(|x| painted.pixel(x, y)[3] > 60));
                assert!(inked, "line {line} at scale {scale}");
            }
            let ink = painted.ink();
            assert!(ink.x + ink.width <= (160.0 * scale).ceil() as i32 + 1, "{ink:?} at {scale}");
        }
    }
}

#[test]
fn fits_its_own_size_hint_in_every_mode() {
    for scale in [1.0, 1.25, 1.5, 2.0] {
        for alignment in [TextAlignment::Left, TextAlignment::Center, TextAlignment::Right] {
            for elide in [Elide::None, Elide::Right, Elide::Middle] {
                for lines in [0, 2] {
                    for text in ["Left", "Right", "Less warm", "2160 \u{D7} 1440", "Built-in", "Today"] {
                        let mut block = block(text, scale);
                        block.set_text_alignment(alignment);
                        block.set_elide(elide);
                        block.set_wrap(lines > 0);
                        block.set_maximum_line_count(lines);
                        let hint = block.size_hint();
                        let what = format!("{text} at {scale}");
                        assert!(hint.width > 10.0 && hint.width < 200.0, "{what}");
                        let painted = Painted::new(&block, hint, scale);
                        assert!(!block.is_elided(), "{what}");
                        let ink = painted.ink();
                        assert!(ink.x >= -1, "{what} {ink:?}");
                        assert!(ink.x + ink.width <= (hint.width * scale).ceil() as i32 + 1, "{what} {ink:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_fixed_pitch_family_sets_every_glyph_as_wide() {
    let mut narrow = block("iiiiiiii", 1.0);
    let mut wide = block("MMMMMMMM", 1.0);
    narrow.set_font_family(FontFamily::Named("monospace".into()));
    wide.set_font_family(FontFamily::Named("monospace".into()));
    assert!((narrow.size_hint().width - wide.size_hint().width).abs() <= 0.5);
    let proportional = block("iiiiiiii", 1.0).size_hint().width;
    assert!(proportional < narrow.size_hint().width);
}

// Rounded advances make a wrapped line wider than the paragraph's run at
// scale 1; the line must not be cut at the run's width.
#[test]
fn wrapped_lines_draw_whole() {
    for scale in [1.0, 1.5] {
        let mut block = block(
            "Your changes will be lost if you don't save them. Your changes will be lost if you don't save them.",
            scale,
        );
        block.set_font_size(14.0);
        block.set_wrap(true);
        let size = SizeF::new(332.0, 80.0);
        assert!(block.line_count(332.0) > 1);
        let line = block.line_geometry(0, size).expect("a first line");
        let ink = Painted::new(&block, size, scale).ink();
        assert!(ink.x + ink.width >= (line.width * scale) as i32 - 3, "{scale}");
    }
}

#[test]
fn hard_line_breaks_start_lines() {
    let mut block = block("first\nsecond\n", 1.0);
    block.set_wrap(true);
    assert_eq!(block.line_count(300.0), 3);
    let single = block_height("first");
    assert_eq!(block.height_for_width(300.0), 3.0 * single);
}

fn block_height(text: &str) -> f64 {
    block(text, 1.0).size_hint().height
}

#[test]
fn letter_spacing_widens_by_each_glyph() {
    let mut block = block("abcd", 1.5);
    let plain = block.size_hint().width;
    block.set_letter_spacing(2.0);
    assert!((block.size_hint().width - plain - 8.0).abs() < 1e-9);
}

#[test]
fn fixed_line_heights_stack_lines() {
    let mut block = block("one two three four five six seven eight", 1.0);
    block.set_wrap(true);
    block.set_fixed_line_height(30.0);
    let lines = block.line_count(60.0);
    assert!(lines > 1);
    assert_eq!(block.height_for_width(60.0), 30.0 * lines as f64);
    let second = block.line_geometry(1, SizeF::new(60.0, 200.0)).expect("a second line");
    assert_eq!(second.top, 30.0);
}

#[test]
fn links_are_found_under_the_pointer() {
    let mut block = block("", 1.0);
    let mut link = Span::new("here");
    link.link = "https://example.org/".into();
    block.set_spans(vec![Span::new("Read more "), link, Span::new(".")]);
    let size = block.size_hint();
    let hit = block.line_geometry(0, size).expect("a line");
    assert_eq!(block.link_at(PointF::new(size.width - 10.0, hit.baseline - 2.0), size), "https://example.org/");
    assert_eq!(block.link_at(PointF::new(2.0, hit.baseline - 2.0), size), "");
}

#[test]
fn disabled_text_fades() {
    let mut block = block("Faded", 1.0);
    let size = block.size_hint();
    let full = Painted::new(&block, size, 1.0);
    block.set_enabled(false);
    let faded = Painted::new(&block, size, 1.0);
    let alpha = |painted: &Painted| painted.pixels.chunks(4).map(|p| p[3]).max().unwrap_or(0);
    assert!(alpha(&faded) < alpha(&full));
    block.set_fades_when_disabled(false);
    assert_eq!(Painted::new(&block, size, 1.0).pixels, full.pixels);
}

#[test]
fn raised_text_draws_a_second_time_below() {
    let mut block = block("Raised", 1.0);
    let size = block.size_hint();
    let flat = Painted::new(&block, size, 1.0).ink();
    block.set_relief(TextRelief::Raised(Color::WHITE));
    let raised = Painted::new(&block, size, 1.0).ink();
    assert_eq!(raised.y, flat.y);
    assert_eq!(raised.height, flat.height + 1);
}

#[test]
fn text_targets_change_how_subpixel_text_blends() {
    let context = TextContext::current();
    if context.pixel_geometry() == skia_safe::PixelGeometry::Unknown {
        return;
    }
    let block = block("Subpixel", 1.0);
    let size = block.size_hint();
    let background = Some(Theme::with(|theme| theme.background));
    let opaque = Painted::on(&block, size, 1.0, background);
    context.set_target(TextTarget { transparent_window: true, translucent_subpixel: true });
    let blended = Painted::on(&block, size, 1.0, background);
    context.set_target(TextTarget { transparent_window: true, translucent_subpixel: false });
    let grey = Painted::on(&block, size, 1.0, background);
    context.set_target(TextTarget::default());
    let fringed = |painted: &Painted| painted.pixels.chunks(4).any(|p| p[0].abs_diff(p[2]) > 20);
    assert!(fringed(&opaque));
    assert!(fringed(&blended));
    assert!(!fringed(&grey));
}

// Reference elided text (and the last wrapped line) measured on the test
// laptop: Noto Sans at 12 px, scale 1, hinted.
#[test]
fn elides_by_whole_graphemes() {
    if !installed("Noto Sans") {
        return;
    }
    let cases = [
        ("A file whose name is long enough to need two lines.txt", 60.0, "A fil\u{2026}s.txt", "A file wh\u{2026}", "A file whose n\u{2026}"),
        (
            "A file whose name is long enough to need two lines.txt",
            97.0,
            "A file w\u{2026}ines.txt",
            "A file whose na\u{2026}",
            "A file whose name is long e\u{2026}",
        ),
        (
            "A file whose name is long enough to need two lines.txt",
            150.0,
            "A file whose \u{2026}two lines.txt",
            "A file whose name is lon\u{2026}",
            "A file whose name is long enough to need two lines\u{2026}",
        ),
        (
            "Screenshot from 2026-10-16 12-34-56.png",
            120.0,
            "Screensh\u{2026}4-56.png",
            "Screenshot from 20\u{2026}",
            "Screenshot from 2026-10-16 12-34-5\u{2026}",
        ),
        (
            "very_long_file_name_without_any_spaces_at_all.tar.gz",
            97.0,
            "very_lon\u{2026}l.tar.gz",
            "very_long_file_n\u{2026}",
            "very_long_file_name_without_an\u{2026}",
        ),
        (
            "Quarterly report final (2).pdf",
            150.0,
            "Quarterly rep\u{2026}final (2).pdf",
            "Quarterly report final (2).\u{2026}",
            "Quarterly report final (2).pdf",
        ),
    ];
    for (text, width, middle, right, two_lines) in cases {
        for (elide, expected) in [(Elide::Middle, middle), (Elide::Right, right)] {
            let mut block = block(text, 1.0);
            block.set_font_family(FontFamily::Named("Noto Sans".into()));
            block.set_font_size(12.0);
            block.set_elide(elide);
            Painted::new(&block, SizeF::new(width, 40.0), 1.0);
            assert_eq!(block.shown_text(), expected, "{width}");
        }
        let mut wrapped = block(text, 1.0);
        wrapped.set_font_family(FontFamily::Named("Noto Sans".into()));
        wrapped.set_font_size(12.0);
        wrapped.set_wrap(true);
        wrapped.set_maximum_line_count(2);
        Painted::new(&wrapped, SizeF::new(width, 60.0), 1.0);
        assert_eq!(wrapped.shown_text(), two_lines, "{width}");
    }
}

// At scale 1 glyphs take fontconfig's hinting and subpixel order: the
// cross-section of the "l" stem in Noto Sans 10 pt, white on black.
#[test]
fn stem_matches_the_reference_at_scale_one() {
    if !installed("Noto Sans") || TextContext::current().pixel_geometry() == skia_safe::PixelGeometry::Unknown {
        return;
    }
    let mut block = block("l H l", 1.0);
    block.set_font_family(FontFamily::Named("Noto Sans".into()));
    block.set_font_size(10.0 * 4.0 / 3.0);
    block.set_color(Some(Color::WHITE.into()));
    let painted = Painted::on(&block, SizeF::new(100.0, 30.0), 1.0, Some(Color::BLACK));
    let (mut left, mut top, mut bottom) = (i32::MAX, -1, -1);
    for y in 0..painted.height {
        for x in 0..painted.width {
            let [b, g, r, _] = painted.pixel(x, y);
            if r.max(g).max(b) > 60 {
                left = left.min(x);
                if top < 0 {
                    top = y;
                }
                bottom = y;
            }
        }
    }
    let y = (top + bottom) / 2;
    let expected = [[0, 5, 59], [142, 220, 225], [149, 65, 6]];
    for (i, [r, g, b]) in expected.into_iter().enumerate() {
        let [pb, pg, pr, _] = painted.pixel(left - 1 + i as i32, y);
        assert!(i32::from(pr).abs_diff(r) <= 8 && i32::from(pg).abs_diff(g) <= 8 && i32::from(pb).abs_diff(b) <= 8, "{i}");
    }
}

/// Reference metrics for Noto Sans measured on the test laptop at a scale
/// of 1.5 and of 1.
#[test]
fn noto_sans_keeps_reference_metrics() {
    if !installed("Noto Sans") {
        return;
    }
    with_theme_family("Noto Sans");
    let measured = |pixel_size: f64, scale: f64, text: &str, weight: i32| {
        let mut block = block(text, scale);
        block.set_font_size(pixel_size);
        block.set_weight(weight);
        block
    };
    for (size, ascent, descent, line_height, x_height, width) in [
        (11.0, 11.765625, 3.21875, 15.0, 5.890625, 81.5938),
        (12.0, 12.828125, 3.515625, 17.0, 6.4375, 89.0),
        (15.0, 16.03125, 4.390625, 21.0, 8.046875, 111.25),
        (24.0, 25.65625, 7.03125, 33.0, 12.859375, 178.125),
    ] {
        let block = measured(size, 1.5, "System Monitor", 400);
        assert_eq!(block.ascent(), ascent, "{size}");
        assert_eq!(block.descent(), descent, "{size}");
        assert_eq!(block.x_height(), x_height, "{size}");
        assert_eq!(block.size_hint().height, line_height, "{size}");
        assert!((block.size_hint().width - width).abs() < 0.02, "{size}");
    }
    // 8 pt is 10.67 logical pixels, laid out at 11.
    assert_eq!(measured(8.0 * 4.0 / 3.0, 1.5, "System Monitor", 400).ascent(), 11.765625);
    assert!((measured(11.0, 1.5, "System Monitor", 700).size_hint().width - 86.9375).abs() < 0.02);
    // Weight 500 takes Noto Sans Medium where it is installed.
    let medium = TextContext::current().typeface(500, "Noto Sans").is_some_and(|face| *face.font_style().weight() == 500);
    if medium {
        assert!((measured(11.0, 1.5, "Name", 500).size_hint().width - 31.5625).abs() < 0.02);
        assert!((measured(12.0, 1.5, "Today", 500).size_hint().width - 34.8281).abs() < 0.02);
    }

    let tight = |size, text| measured(size, 1.5, text, 400).tight_bounding_rect();
    assert_eq!(tight(11.0, "System Monitor"), RectF::new(0.0, -9.0, 83.0, 12.0));
    assert_eq!(tight(11.0, "Name"), RectF::new(1.0, -8.0, 30.0, 9.0));
    assert_eq!(tight(11.0, "H"), RectF::new(1.0, -8.0, 7.0, 8.0));
    assert_eq!(tight(12.0, "Name"), RectF::new(1.0, -9.0, 34.0, 10.0));
    assert_eq!(tight(12.0, "Applications"), RectF::new(0.0, -10.0, 70.0, 13.0));
    assert_eq!(tight(15.0, "16 logical processors"), RectF::new(1.0, -12.0, 146.0, 16.0));
    assert_eq!(tight(24.0, "Name"), RectF::new(2.0, -18.0, 66.0, 19.0));
    assert_eq!(measured(11.0, 1.5, "Text", 400).cap_height(), 8.0);

    // Unscaled, fontconfig's full hinting rounds the metrics.
    if TextContext::current().rounds_metrics(1.0, true) {
        for (size, ascent, descent, line_height) in [(11.0, 12.0, 3.0, 15.0), (12.0, 13.0, 4.0, 17.0), (15.0, 16.0, 4.0, 20.0)] {
            let block = measured(size, 1.0, "System Monitor", 400);
            assert_eq!(block.ascent(), ascent, "{size}");
            assert_eq!(block.descent(), descent, "{size}");
            assert_eq!(block.size_hint().height, line_height, "{size}");
        }
    }

    // Styled text "<b>October</b> 2026".
    let mut spans = measured(24.0, 1.5, "", 400);
    spans.set_spans(vec![Span::new("October").weight(700), Span::new(" 2026")]);
    assert!((spans.size_hint().width - 158.03).abs() < 0.05);

    // Han text set from the fallback face keeps Noto Sans's line.
    for (text, width) in [
        ("Settings \u{8bbe}\u{7f6e}", 72.7188),
        ("\u{6587}\u{4ef6}\u{7ba1}\u{7406}\u{5668} Files", 88.0156),
        ("\u{7cfb}\u{7edf}\u{8bbe}\u{7f6e}\u{4e2d}\u{5fc3}", 72.0),
    ] {
        let block = measured(12.0, 1.5, text, 400);
        assert!((block.size_hint().width - width).abs() < 0.05, "{text}");
        assert_eq!(block.size_hint().height, 18.0, "{text}");
        assert!((block.baseline_offset(block.size_hint()) - 13.9219).abs() < 1e-4, "{text}");
    }

    for scale in [1.0, 1.5, 2.0] {
        for text in ["H", "42", "99+"] {
            let block = measured(13.0, scale, text, 600);
            let ink = block.ink_bounding_rect();
            let tight = block.tight_bounding_rect();
            assert!(ink.width > 0.0, "{text} @{scale}");
            assert!(ink.x >= tight.x - 0.5 && ink.right() <= tight.right() + 0.5, "{text} @{scale}");
            assert!(ink.y >= tight.y - 0.5 && ink.bottom() <= tight.bottom() + 0.5, "{text} @{scale}");
        }
    }
    // A capital sits on the baseline: its ink ends there.
    assert!(measured(24.0, 2.0, "H", 400).ink_bounding_rect().bottom().abs() < 0.01);
}

/// Reference lines of sentences in Noto Sans at 14 px, wrapped at word
/// boundaries or anywhere, at several widths and scales 1 and 1.5: the
/// UTF-16 position each line starts at.
#[test]
fn wraps_at_reference_widths() {
    if !installed("Noto Sans") {
        return;
    }
    with_theme_family("Noto Sans");
    type Wraps = &'static [(f64, &'static [usize])];
    let cases: [(&str, Wraps, Wraps); 4] = [
        (
            "Files in /usr/share/icons/hicolor/48x48/apps/ and ~/.local/share/icons stay.",
            &[(60.0, &[0, 10, 14, 20, 26, 34, 40, 46, 50, 59, 65, 71]), (100.0, &[0, 14, 26, 40, 50, 65]), (160.0, &[0, 20, 40, 59]), (240.0, &[0, 34, 65]), (590.0, &[0])],
            &[(60.0, &[0, 10, 14, 20, 26, 34, 40, 46, 50, 59, 65, 71]), (100.0, &[0, 14, 26, 40, 50, 65]), (160.0, &[0, 20, 40, 59]), (240.0, &[0, 34, 65]), (590.0, &[0])],
        ),
        (
            "Prices: $1,234.56, (USD) 12%, -5.5, +3; ranges 10-20 and 3/4.",
            &[(60.0, &[0, 8, 16, 25, 30, 40, 47, 53]), (100.0, &[0, 8, 19, 30, 40, 53]), (160.0, &[0, 25, 47]), (240.0, &[0, 36]), (590.0, &[0])],
            &[(60.0, &[0, 8, 16, 25, 30, 40, 47, 53]), (100.0, &[0, 8, 19, 30, 40, 53]), (160.0, &[0, 25, 47]), (240.0, &[0, 36]), (590.0, &[0])],
        ),
        (
            "中文的换行规则：标点符号「不能」出现在行首，例如，句号。逗号、顿号！",
            &[(60.0, &[0, 4, 8, 12, 16, 20, 23, 26, 29, 32]), (100.0, &[0, 6, 12, 19, 26, 32]), (160.0, &[0, 11, 22, 32]), (240.0, &[0, 17]), (590.0, &[0])],
            &[(60.0, &[0, 4, 8, 12, 16, 20, 23, 26, 29, 32]), (100.0, &[0, 6, 12, 19, 26, 32]), (160.0, &[0, 11, 22, 32]), (240.0, &[0, 17]), (590.0, &[0])],
        ),
        (
            "key=value;another_key=some/long/path.conf,third-item",
            &[(60.0, &[0, 8, 16, 24, 27, 32, 40, 48]), (100.0, &[0, 14, 26, 32, 46]), (160.0, &[0, 22, 32]), (240.0, &[0, 32]), (590.0, &[0])],
            &[(60.0, &[0, 8, 16, 24, 27, 32, 40, 48]), (100.0, &[0, 14, 26, 32, 47]), (160.0, &[0, 22, 32]), (240.0, &[0, 32]), (590.0, &[0])],
        ),
    ];
    for (text, at_one, at_one_and_a_half) in cases {
        for (scale, wraps) in [(1.0, at_one), (1.5, at_one_and_a_half)] {
            for &(width, expected) in wraps {
                let context = TextContext::current();
                let style = context.style(14.0, 400, false, Color::BLACK, "");
                let mut paragraph_style = skia_safe::textlayout::ParagraphStyle::new();
                paragraph_style.set_text_style(&style);
                paragraph_style.set_apply_rounding_hack(false);
                let mut builder =
                    skia_safe::textlayout::ParagraphBuilder::new(&paragraph_style, context.font_collection());
                builder.push_style(&style);
                builder.add_text(text);
                let mut paragraph = builder.build();
                paragraph.layout(1e6);
                let round = TextContext::current().rounds_metrics(scale, true);
                let starts = lines::line_starts(&mut paragraph, text, width, LineWrap::WordOrAnywhere, round.into());
                let utf16: Vec<usize> = starts.iter().map(|&start| text[..start].encode_utf16().count()).collect();
                assert_eq!(utf16, expected, "{text} at {width}, scale {scale}");
            }
        }
    }
}
