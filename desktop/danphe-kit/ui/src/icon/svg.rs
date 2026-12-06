// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! SVG drawings for icons: the file's text made ready for Skia's renderer,
//! which leaves some features out, and drawn to fill a size.

use std::cell::RefCell;
use std::collections::HashMap;

use skia_safe::canvas::SaveLayerRec;
use skia_safe::resources::{ImageAsset, ImageDecodeStrategy, NativeResourceProvider, ResourceProvider};
use skia_safe::svg::preserve_aspect_ratio::{Align, Scale};
use skia_safe::svg::{Dom, Length, LengthUnit, PreserveAspectRatio};
use skia_safe::{BlendMode, Data, FontMgr, Image, Paint, Rect, Size, Typeface, color_filters, surfaces};

use crate::geometry::Color;

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// Where `needle` first occurs in `text` at or after `from`.
fn find(text: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from > text.len() || needle.len() > text.len() - from {
        return None;
    }
    if needle.is_empty() {
        return Some(from);
    }
    text[from..].windows(needle.len()).position(|window| window == needle).map(|at| at + from)
}

fn find_byte(text: &[u8], byte: u8, from: usize) -> Option<usize> {
    text.get(from..)?.iter().position(|&b| b == byte).map(|at| at + from)
}

/// Where `byte` last occurs in `text` at or before `before`.
fn rfind_byte(text: &[u8], byte: u8, before: usize) -> Option<usize> {
    let end = (before + 1).min(text.len());
    text[..end].iter().rposition(|&b| b == byte)
}

fn splice(text: &mut Vec<u8>, at: usize, length: usize, with: &[u8]) {
    text.splice(at..at + length, with.iter().copied());
}

/// Where the value of the attribute `name` is in a start tag's text, quotes
/// left out.
pub(super) fn attribute_value(tag: &[u8], name: &str) -> Option<(usize, usize)> {
    let name = name.as_bytes();
    let mut search = 0;
    while let Some(at) = find(tag, name, search) {
        search = at + 1;
        if at > 0 && !is_space(tag[at - 1]) {
            continue;
        }
        let mut i = at + name.len();
        while i < tag.len() && is_space(tag[i]) {
            i += 1;
        }
        if i >= tag.len() || tag[i] != b'=' {
            continue;
        }
        i += 1;
        while i < tag.len() && is_space(tag[i]) {
            i += 1;
        }
        if i >= tag.len() || (tag[i] != b'"' && tag[i] != b'\'') {
            continue;
        }
        let end = find_byte(tag, tag[i], i + 1)?;
        return Some((i + 1, end));
    }
    None
}

/// The number at the start of `text` (after white space), as a C library
/// reads one, and how many bytes it took; nothing without one.
fn leading_number(text: &[u8]) -> Option<(f64, usize)> {
    let mut i = 0;
    while i < text.len() && is_space(text[i]) {
        i += 1;
    }
    let start = i;
    if i < text.len() && (text[i] == b'+' || text[i] == b'-') {
        i += 1;
    }
    let digits = |i: &mut usize| {
        let from = *i;
        while *i < text.len() && text[*i].is_ascii_digit() {
            *i += 1;
        }
        *i - from
    };
    let mut mantissa = digits(&mut i);
    if i < text.len() && text[i] == b'.' {
        i += 1;
        mantissa += digits(&mut i);
    }
    if mantissa == 0 {
        return None;
    }
    if i < text.len() && (text[i] == b'e' || text[i] == b'E') {
        let mut exponent = i + 1;
        if exponent < text.len() && (text[exponent] == b'+' || text[exponent] == b'-') {
            exponent += 1;
        }
        if digits(&mut exponent) > 0 {
            i = exponent;
        }
    }
    let number = std::str::from_utf8(&text[start..i]).ok()?.parse().ok()?;
    Some((number, i))
}

/// The bounds of path data made of straight lines only (M, L, H, V and Z,
/// in either case); nothing for curves or arcs.
pub(super) fn line_bounds(data: &[u8]) -> Option<Rect> {
    let mut bounds: Option<Rect> = None;
    let (mut x, mut y) = (0.0f64, 0.0f64);
    let (mut start_x, mut start_y) = (0.0f64, 0.0f64);
    let mut command = 0u8;
    let mut i = 0;
    let skip = |i: &mut usize| {
        while *i < data.len() && (is_space(data[*i]) || data[*i] == b',') {
            *i += 1;
        }
    };
    let number = |i: &mut usize| {
        skip(i);
        let (value, length) = leading_number(&data[*i..])?;
        *i += length;
        Some(value)
    };
    loop {
        skip(&mut i);
        if i >= data.len() {
            break;
        }
        if data[i].is_ascii_alphabetic() {
            command = data[i];
            i += 1;
        }
        let relative = command.is_ascii_lowercase();
        match command.to_ascii_lowercase() {
            b'm' | b'l' => {
                let a = number(&mut i)?;
                let b = number(&mut i)?;
                x = if relative { x + a } else { a };
                y = if relative { y + b } else { b };
                if command.eq_ignore_ascii_case(&b'm') {
                    (start_x, start_y) = (x, y);
                    // Further pairs are lines.
                    command = if relative { b'l' } else { b'L' };
                }
            }
            b'h' => {
                let a = number(&mut i)?;
                x = if relative { x + a } else { a };
            }
            b'v' => {
                let a = number(&mut i)?;
                y = if relative { y + a } else { a };
            }
            b'z' => (x, y) = (start_x, start_y),
            _ => return None,
        }
        // By hand: joining rects skips the empty one a point is.
        let (px, py) = (x as f32, y as f32);
        bounds = Some(match bounds {
            None => Rect::new(px, py, px, py),
            Some(r) => Rect::new(r.left.min(px), r.top.min(py), r.right.max(px), r.bottom.max(py)),
        });
    }
    bounds
}

/// A number as C's `%g` writes it: six significant digits, the shorter of
/// fixed and exponent notation, trailing zeros dropped.
fn format_g(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    if !value.is_finite() {
        return if value.is_nan() { "nan".into() } else if value > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let scientific = format!("{value:.5e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let strip = |text: &str| -> String {
        if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text.to_owned() }
    };
    if (-4..6).contains(&exponent) {
        strip(&format!("{value:.*}", (5 - exponent) as usize))
    } else {
        format!("{}e{}{:02}", strip(mantissa), if exponent < 0 { '-' } else { '+' }, exponent.abs())
    }
}

/// What Skia's SVG renderer leaves out, put in: `<style>` rules for class
/// selectors, copied into each element's style attribute ahead of its own
/// declarations; base64 data URIs broken over lines, joined; and patterns
/// laid out in the bounding box of the rect they fill.
pub(super) fn prepare_svg(source: &[u8]) -> Vec<u8> {
    let mut svg = source.to_vec();

    let mut search = find(&svg, b"data:", 0);
    while let Some(at) = search {
        let Some(end) = svg[at..].iter().position(|&b| b == b'"' || b == b'\'').map(|end| end + at) else { break };
        let value: Vec<u8> = svg[at..end].iter().copied().filter(|&b| !is_space(b)).collect();
        splice(&mut svg, at, end - at, &value);
        search = find(&svg, b"data:", at + 5);
    }

    // Skia lays a pattern out in user space whatever its units; one in the
    // bounding box units of the rect it fills gets that box as its transform.
    let mut search = find(&svg, b"<pattern", 0);
    while let Some(mut at) = search {
        let Some(mut end) = find_byte(&svg, b'>', at) else { break };
        let next = |at: usize, svg: &[u8]| find(svg, b"<pattern", at + 1);
        let tag = svg[at..end].to_vec();
        let value = |name: &str| {
            attribute_value(&tag, name).map(|(from, to)| tag[from..to].to_vec()).unwrap_or_default()
        };
        let units = value("patternUnits");
        let id = value("id");
        if value("patternContentUnits") != b"objectBoundingBox"
            || (!units.is_empty() && units != b"objectBoundingBox")
            || !value("patternTransform").is_empty()
            || id.is_empty()
        {
            search = next(at, &svg);
            continue;
        }
        let reference = [b"url(#".as_slice(), &id, b")"].concat();
        let element = find(&svg, &reference, 0)
            .and_then(|used| rfind_byte(&svg, b'<', used).map(|element| (element, used)))
            .filter(|&(element, used)| find_byte(&svg, b'>', element).is_none_or(|close| close >= used))
            .map(|(element, _)| element);
        let Some(element) = element else {
            search = next(at, &svg);
            continue;
        };
        let filler_end = find_byte(&svg, b'>', element).unwrap_or(svg.len());
        let filler = svg[element..filler_end].to_vec();
        let mut bounds: Option<Rect> = None;
        if filler.starts_with(b"<rect") {
            let number = |name: &str| {
                attribute_value(&filler, name)
                    .and_then(|(from, to)| leading_number(&filler[from..to]))
                    .map_or(0.0, |(value, _)| value)
            };
            bounds = Some(Rect::from_xywh(
                number("x") as f32,
                number("y") as f32,
                number("width") as f32,
                number("height") as f32,
            ));
        } else if filler.starts_with(b"<path") {
            // A rectangle drawn as a path takes the transform as a rect
            // would (Skia's own box for a path gives a one-pixel tile).
            if let Some((from, to)) = attribute_value(&filler, "d") {
                bounds = line_bounds(&filler[from..to]);
                if let Some(rect) = bounds {
                    let geometry = format!(
                        "x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"",
                        format_g(f64::from(rect.x())),
                        format_g(f64::from(rect.y())),
                        format_g(f64::from(rect.width())),
                        format_g(f64::from(rect.height()))
                    );
                    let mut replacement = filler.clone();
                    // From the attribute's name to its closing quote.
                    let name = find_last(&replacement, b" d=", from).map_or(0, |space| space + 1);
                    splice(&mut replacement, name, to + 1 - name, geometry.as_bytes());
                    splice(&mut replacement, 0, 5, b"<rect");
                    splice(&mut svg, element, filler.len(), &replacement);
                    // The pattern may come after the element.
                    if element < at {
                        let grown = replacement.len() as isize - filler.len() as isize;
                        at = (at as isize + grown) as usize;
                        end = (end as isize + grown) as usize;
                    }
                }
            }
        }
        if let Some(rect) = bounds.filter(|rect| rect.width() > 0.0 && rect.height() > 0.0) {
            let transform = format!(
                " patternTransform=\"matrix({} 0 0 {} {} {})\"",
                format_g(f64::from(rect.width())),
                format_g(f64::from(rect.height())),
                format_g(f64::from(rect.x())),
                format_g(f64::from(rect.y()))
            );
            splice(&mut svg, end, 0, transform.as_bytes());
        }
        search = next(at, &svg);
    }

    let rules = class_rules(&svg);
    if rules.is_empty() {
        return svg;
    }
    let mut out = Vec::with_capacity(svg.len());
    let mut from = 0;
    while let Some(tag) = find_byte(&svg, b'<', from) {
        let Some(end) = find_byte(&svg, b'>', tag) else { break };
        let mut element = svg[tag..end].to_vec();
        out.extend_from_slice(&svg[from..tag]);
        from = end;
        let classes = attribute_value(&element, "class");
        let (Some((first, last)), true) = (classes, element.len() >= 2 && element[1].is_ascii_alphabetic()) else {
            out.extend_from_slice(&element);
            continue;
        };
        let declarations: Vec<u8> = element[first..last]
            .split(|&b| is_space(b))
            .filter(|name| !name.is_empty())
            .filter_map(|name| rules.get(name))
            .flatten()
            .copied()
            .collect();
        if !declarations.is_empty() {
            match attribute_value(&element, "style") {
                Some((style, _)) => splice(&mut element, style, 0, &declarations),
                None => {
                    let attribute = [b" style=\"".as_slice(), &declarations, b"\""].concat();
                    splice(&mut element, last + 1, 0, &attribute);
                }
            }
        }
        out.extend_from_slice(&element);
    }
    out.extend_from_slice(&svg[from..]);
    out
}

/// Where `needle` last starts at or before `before`.
fn find_last(text: &[u8], needle: &[u8], before: usize) -> Option<usize> {
    let last = before.min(text.len().checked_sub(needle.len())?);
    (0..=last).rev().find(|&at| text[at..].starts_with(needle))
}

fn trim_bytes(mut text: &[u8]) -> &[u8] {
    let space = |b: &u8| matches!(b, b' ' | b'\t' | b'\r' | b'\n');
    while text.first().is_some_and(space) {
        text = &text[1..];
    }
    while text.last().is_some_and(space) {
        text = &text[..text.len() - 1];
    }
    text
}

/// The declarations of the `<style>` rules for single class selectors, by
/// class, each ending in a semicolon.
fn class_rules(svg: &[u8]) -> HashMap<Vec<u8>, Vec<u8>> {
    let mut rules: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
    let mut search = find(svg, b"<style", 0);
    while let Some(at) = search {
        let (Some(open), Some(close)) = (find_byte(svg, b'>', at), find(svg, b"</style>", at)) else { break };
        // Up to the end tag, or past it to the end for a malformed one.
        let mut css = if close > open { svg[open + 1..close].to_vec() } else { svg[open + 1..].to_vec() };
        for marker in [b"<![CDATA[".as_slice(), b"]]>"] {
            if let Some(found) = find(&css, marker, 0) {
                splice(&mut css, found, marker.len(), &[]);
            }
        }
        let mut from = 0;
        while let Some(brace) = find_byte(&css, b'{', from) {
            let Some(end) = find_byte(&css, b'}', brace) else { break };
            // Skia stops at an empty declaration, so they are joined without.
            let mut declarations = Vec::new();
            for part in split_fields(&css[brace + 1..end], b';') {
                let part = trim_bytes(part);
                if !part.is_empty() {
                    declarations.extend_from_slice(part);
                    declarations.push(b';');
                }
            }
            for selector in split_fields(css.get(from..brace).unwrap_or_default(), b',') {
                let selector = trim_bytes(selector);
                let simple_class = selector.len() > 1
                    && selector[0] == b'.'
                    && !selector[1..].iter().any(|b| b" .>+~:[#\t\n".contains(b));
                if simple_class {
                    rules.entry(selector[1..].to_vec()).or_default().extend_from_slice(&declarations);
                }
            }
            from = end + 1;
        }
        search = find(svg, b"<style", at + 1);
    }
    rules
}

/// The fields of `text` between separators, as a line reader returns them:
/// no empty field after a final separator.
fn split_fields(text: &[u8], separator: u8) -> impl Iterator<Item = &[u8]> {
    let trailing = text.last() == Some(&separator) || text.is_empty();
    let mut fields: Vec<&[u8]> = text.split(move |&b| b == separator).collect();
    if trailing {
        fields.pop();
    }
    fields.into_iter()
}

/// Base64 as data URIs carry it; nothing for anything else.
fn decode_base64(text: &[u8]) -> Option<Vec<u8>> {
    let value = |byte: u8| match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let text = match text.iter().position(|&b| b == b'=') {
        Some(padding) if text[padding..].iter().all(|&b| b == b'=') && text[padding..].len() <= 2 => &text[..padding],
        Some(_) => return None,
        None => text,
    };
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0;
    for &byte in text {
        buffer = buffer << 6 | u32::from(value(byte)?);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

// Pictures decoded from data URIs lately, by their URI: application icons
// share one shadow picture.
const DATA_URI_IMAGES: usize = 8;

thread_local! {
    // Most recently used first.
    static DECODED: RefCell<Vec<(String, ImageAsset)>> = const { RefCell::new(Vec::new()) };
}

/// Loads the raster images SVG icons carry in base64 data URIs, and nothing
/// else: no files, no fonts.
struct DataUris;

impl ResourceProvider for DataUris {
    fn load(&self, _path: &str, _name: &str) -> Option<Data> {
        None
    }

    fn load_image_asset(&self, _path: &str, name: &str, _id: &str) -> Option<ImageAsset> {
        if !name.starts_with("data:image/") {
            return None;
        }
        let shared = DECODED.with(|decoded| {
            let mut decoded = decoded.borrow_mut();
            let index = decoded.iter().position(|(uri, _)| uri == name)?;
            let entry = decoded.remove(index);
            let asset = entry.1.clone();
            decoded.insert(0, entry);
            Some(asset)
        });
        if shared.is_some() {
            return shared;
        }
        const ENCODING: &str = ";base64,";
        let encoded = &name[name["data:image/".len()..].find(ENCODING)? + "data:image/".len() + ENCODING.len()..];
        let bytes = decode_base64(encoded.as_bytes())?;
        let asset = ImageAsset::from_data(Data::new_copy(&bytes), ImageDecodeStrategy::PreDecode)?;
        DECODED.with(|decoded| {
            let mut decoded = decoded.borrow_mut();
            decoded.insert(0, (name.to_owned(), asset.clone()));
            decoded.truncate(DATA_URI_IMAGES);
        });
        Some(asset)
    }

    fn load_typeface(&self, _name: &str, _url: &str) -> Option<Typeface> {
        None
    }

    fn font_mgr(&self) -> FontMgr {
        FontMgr::empty()
    }
}

/// An SVG file's bytes made into a drawing; nothing when they aren't SVG.
pub(super) fn load_svg(data: &[u8]) -> Option<Dom> {
    let provider: NativeResourceProvider = DataUris.into();
    Dom::from_bytes(&prepare_svg(data), provider).ok()
}

/// Fits the drawing to `width` × `height` device pixels: its view box, or
/// the file's own size without one, centred, its aspect kept whatever the
/// file asks.
pub(super) fn fit_svg(dom: &mut Dom, width: i32, height: i32) {
    let mut root = dom.root();
    let absolute = |length: &Length| {
        length.value > 0.0 && (length.unit == LengthUnit::Number || length.unit == LengthUnit::PX)
    };
    let (file_width, file_height) = (root.width(), root.height());
    if root.view_box().is_none() && absolute(file_width) && absolute(file_height) {
        root.set_view_box(Rect::from_wh(file_width.value, file_height.value));
    }
    root.set_preserve_aspect_ratio(PreserveAspectRatio::new(Align::XMidYMid, Scale::Meet));
    root.set_width(Length::new(100.0, LengthUnit::Percentage));
    root.set_height(Length::new(100.0, LengthUnit::Percentage));
    dom.set_container_size(Size::new(width as f32, height as f32));
}

/// The drawing filling `width` × `height` device pixels (`height` 0 for a
/// square), tinted where it has coverage when a tint is given.
pub(super) fn render_svg(dom: Option<&mut Dom>, width: i32, height: i32, tint: Option<Color>) -> Option<Image> {
    let height = if height <= 0 { width } else { height };
    let dom = dom?;
    if width <= 0 {
        return None;
    }
    let mut surface = surfaces::raster_n32_premul((width, height))?;
    let canvas = surface.canvas();
    canvas.clear(skia_safe::Color::TRANSPARENT);
    fit_svg(dom, width, height);
    match tint {
        Some(tint) => {
            // A single-colour glyph takes the colour wherever it has coverage.
            let mut paint = Paint::default();
            paint.set_color_filter(color_filters::blend(skia_safe::Color::new(tint.argb()), BlendMode::SrcIn));
            canvas.save_layer(&SaveLayerRec::default().paint(&paint));
            dom.render(canvas);
            canvas.restore();
        }
        None => dom.render(canvas),
    }
    Some(surface.image_snapshot())
}

/// An SVG file's bytes drawn to fill `width` × `height` device pixels.
pub(super) fn render_svg_data(data: &[u8], width: i32, height: i32, tint: Option<Color>) -> Option<Image> {
    render_svg(load_svg(data).as_mut(), width, height, tint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_print_as_c_does() {
        for (value, text) in [
            (0.0, "0"),
            (16.0, "16"),
            (0.5, "0.5"),
            (1.0 / 3.0, "0.333333"),
            (123456.0, "123456"),
            (1234567.0, "1.23457e+06"),
            (0.0001, "0.0001"),
            (0.00001234, "1.234e-05"),
            (-2.5, "-2.5"),
            (999999.5, "1e+06"),
            (f64::from(0.1f32), "0.1"),
        ] {
            assert_eq!(format_g(value), text, "{value}");
        }
    }

    #[test]
    fn numbers_read_as_c_does() {
        assert_eq!(leading_number(b" 12.5px"), Some((12.5, 5)));
        assert_eq!(leading_number(b".5.5"), Some((0.5, 2)));
        assert_eq!(leading_number(b"-1e2,"), Some((-100.0, 4)));
        assert_eq!(leading_number(b"1e"), Some((1.0, 1)));
        assert_eq!(leading_number(b"h16"), None);
        assert_eq!(leading_number(b"-"), None);
    }

    #[test]
    fn line_paths_have_bounds() {
        assert_eq!(line_bounds(b"M0 0h16v16H0z"), Some(Rect::new(0.0, 0.0, 16.0, 16.0)));
        assert_eq!(line_bounds(b"m2,3 4,0 0,5 z"), Some(Rect::new(2.0, 3.0, 6.0, 8.0)));
        assert_eq!(line_bounds(b"M1 1L5 5C1 2 3 4 5 6"), None);
        assert_eq!(line_bounds(b"0 0"), None);
        assert_eq!(line_bounds(b""), None);
    }

    #[test]
    fn attributes_are_found_by_whole_name() {
        let tag = b"<rect data-x=\"1\" x = '2' width=\"3\"";
        let (from, to) = attribute_value(tag, "x").unwrap();
        assert_eq!(&tag[from..to], b"2");
        assert_eq!(attribute_value(tag, "y"), None);
        assert_eq!(attribute_value(b"<a x=\"open", "x"), None);
    }

    #[test]
    fn class_rules_become_styles() {
        let svg = br#"<svg><style type="text/css"><![CDATA[
  .a, .b { fill: red ;; stroke: blue }
  g .c { fill: green }
]]></style><rect class="a b" style="opacity:0.5"/><path class="b"/><g class="c"/></svg>"#;
        let prepared = String::from_utf8(prepare_svg(svg)).unwrap();
        assert!(prepared.contains(r#"<rect class="a b" style="fill: red;stroke: blue;fill: red;stroke: blue;opacity:0.5"/>"#), "{prepared}");
        assert!(prepared.contains(r#"<path class="b" style="fill: red;stroke: blue;"/>"#), "{prepared}");
        assert!(prepared.contains(r#"<g class="c"/>"#), "{prepared}");
    }

    #[test]
    fn data_uris_lose_their_line_breaks() {
        let svg = b"<image href=\"data:image/png;base64,AAAA\n    BBBB\"/>";
        assert_eq!(prepare_svg(svg), b"<image href=\"data:image/png;base64,AAAABBBB\"/>".to_vec());
    }

    #[test]
    fn bounding_box_patterns_take_the_box() {
        let svg = br##"<svg><path fill="url(#p)" d="M1 2h16v8H1z"/><defs><pattern id="p" patternContentUnits="objectBoundingBox" width="1" height="1"></pattern></defs></svg>"##;
        let prepared = String::from_utf8(prepare_svg(svg)).unwrap();
        assert!(prepared.contains(r#"<rect fill="url(#p)" x="1" y="2" width="16" height="8"/>"#), "{prepared}");
        assert!(prepared.contains(r#"height="1" patternTransform="matrix(16 0 0 8 1 2)">"#), "{prepared}");
    }

    #[test]
    fn base64_decodes() {
        assert_eq!(decode_base64(b"SGVsbG8=").unwrap(), b"Hello");
        assert_eq!(decode_base64(b"SGVsbG8h").unwrap(), b"Hello!");
        assert_eq!(decode_base64(b"SGVs*G8h"), None);
    }
}
