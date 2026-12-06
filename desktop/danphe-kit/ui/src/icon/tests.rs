// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The loader and the views against themes made for each test. Each test
//! runs on its own thread, so it has its own loader and theme.

use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use danphe_base::EventLoop;
use skia_safe::{Image, surfaces};

use super::theme::{Directory, SizeType};
use super::*;
use crate::geometry::{Color, RectF};
use crate::painter::Painter;
use crate::view::View;

/// A directory of its own under the system's temporary one, removed when
/// dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "danphe-icon-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }

    fn path(&self, relative: &str) -> String {
        self.0.join(relative).to_string_lossy().into_owned()
    }

    fn write(&self, relative: &str, contents: impl AsRef<[u8]>) -> String {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();
        path.to_string_lossy().into_owned()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Searches `scratch`'s "icons" for themes and its "pixmaps" last, with
/// `theme` as the person's icon theme.
fn use_themes(scratch: &Scratch, theme: &str) {
    let mut current = crate::theme::Theme::current();
    current.icon_theme = theme.into();
    crate::theme::Theme::set_current(current);
    IconLoader::with(|loader| loader.set_search_paths(vec![scratch.path("icons")], scratch.path("pixmaps")));
}

fn index_theme(inherits: &str, directories: &[(&str, &str)]) -> String {
    let names: Vec<&str> = directories.iter().map(|(name, _)| *name).collect();
    let mut text = format!("[Icon Theme]\nName=Test\nInherits={inherits}\nDirectories={}\n\n", names.join(","));
    for (name, keys) in directories {
        text += &format!("[{name}]\n{keys}\n\n");
    }
    text
}

/// A drawing of a rectangle filling the left or the right half of a 20 px
/// icon.
fn half_icon(left: bool) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"20\" height=\"20\" viewBox=\"0 0 20 20\">\
         <rect x=\"{}\" width=\"10\" height=\"20\"/></svg>",
        if left { 0 } else { 10 }
    )
}

const SQUARE: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 16 16\"><rect width=\"16\" height=\"16\" fill=\"#00f\"/></svg>";

fn pixels(image: &Image) -> IconPixels {
    IconPixels::of(image).unwrap()
}

impl IconPixels {
    fn at(&self, x: i32, y: i32) -> [u8; 4] {
        let i = (y * self.width + x) as usize * 4;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2], self.rgba[i + 3]]
    }
}

fn near(pixel: [u8; 4], color: Color, tolerance: i32) -> bool {
    let expected = [color.r, color.g, color.b, color.a];
    pixel.iter().zip(expected).all(|(&a, b)| (i32::from(a) - i32::from(b)).abs() <= tolerance)
}

/// What `view` paints into a transparent surface of `size` logical pixels
/// at `scale`.
fn paint_view(view: &dyn View, size: f64, scale: f64) -> IconPixels {
    let pixels = (size * scale).round() as i32;
    let mut surface = surfaces::raster_n32_premul((pixels, pixels)).unwrap();
    surface.canvas().clear(skia_safe::Color::TRANSPARENT);
    view.core().set_geometry(RectF::new(0.0, 0.0, size, size));
    {
        let mut painter = Painter::new(surface.canvas(), scale);
        view.paint(&mut painter);
    }
    self::pixels(&surface.image_snapshot())
}

fn path_of(name: &str, size: i32, scale: f64) -> Option<String> {
    theme_icon_path(name, size, scale).map(|path| path.to_string_lossy().into_owned())
}

#[test]
fn directories_match_sizes_as_the_specification_says() {
    let directory = |size_type, size, minimum, maximum, scale| Directory {
        path: String::new(),
        size,
        minimum,
        maximum,
        threshold: 2,
        scale,
        size_type,
        generic: true,
        applications: false,
    };
    let fixed = directory(SizeType::Fixed, 16, 16, 16, 1);
    assert!(fixed.matches_size(16, 1));
    assert!(!fixed.matches_size(16, 2));
    assert_eq!(fixed.size_distance(22, 1), 6);
    assert_eq!(fixed.size_distance(16, 2), 16);
    let scalable = directory(SizeType::Scalable, 32, 16, 256, 2);
    assert!(scalable.matches_size(300, 2) == false && scalable.matches_size(64, 2));
    assert_eq!(scalable.size_distance(8, 1), 24);
    assert_eq!(scalable.size_distance(600, 1), 88);
    let threshold = directory(SizeType::Threshold, 22, 20, 30, 1);
    assert!(threshold.matches_size(24, 1) && !threshold.matches_size(25, 1));
    // Measured from the minimum and maximum, not the threshold.
    assert_eq!(threshold.size_distance(10, 1), 10);
    assert_eq!(threshold.size_distance(40, 1), 10);
    assert_eq!(threshold.size_distance(23, 1), 0);
}

#[test]
fn integers_read_as_c_does() {
    assert_eq!(theme::atoi(" 42px"), 42);
    assert_eq!(theme::atoi("-3"), -3);
    assert_eq!(theme::atoi("x"), 0);
    assert_eq!(theme::atoi(""), 0);
}

#[test]
fn theme_icons_follow_the_inherit_chain() {
    let scratch = Scratch::new("inherit");
    scratch.write(
        "icons/Test/index.theme",
        index_theme("Parent", &[("apps/48", "Size=48\nContext=Applications\nType=Fixed")]),
    );
    scratch.write("icons/Test/apps/48/own.svg", SQUARE);
    scratch.write(
        "icons/Parent/index.theme",
        index_theme(
            "",
            &[("places/16", "Size=16\nContext=Places\nType=Fixed"), ("places/32", "Size=32\nContext=Places\nType=Fixed")],
        ),
    );
    let folder16 = scratch.write("icons/Parent/places/16/folder.svg", SQUARE);
    let folder32 = scratch.write("icons/Parent/places/32/folder.svg", SQUARE);
    scratch.write("icons/hicolor/index.theme", index_theme("", &[("apps", "Size=48\nContext=Applications\nType=Fixed")]));
    let fallback = scratch.write("icons/hicolor/apps/fallback.svg", SQUARE);
    use_themes(&scratch, "Test");

    assert_eq!(path_of("own", 48, 1.0), Some(scratch.path("icons/Test/apps/48/own.svg")));
    assert_eq!(path_of("folder", 16, 1.0), Some(folder16.clone()));
    // The closest size when none is exact.
    assert_eq!(path_of("folder", 28, 1.0), Some(folder32.clone()));
    assert_eq!(path_of("folder", 16, 2.0), Some(folder32));
    // An unknown name falls back along its dashes.
    assert_eq!(path_of("folder-some-unknown-kind", 16, 1.0), Some(folder16));
    // Hicolor is searched last whatever the theme inherits.
    assert_eq!(path_of("fallback", 48, 1.0), Some(fallback));
    assert_eq!(path_of("no-such-icon", 48, 1.0), None);
    // A shortened name leaves applications out.
    assert_eq!(path_of("own-thing", 48, 1.0), None);
}

#[test]
fn pictures_come_before_drawings_and_scaled_directories_serve_fractional_scales() {
    let scratch = Scratch::new("order");
    scratch.write(
        "icons/Test/index.theme",
        index_theme(
            "",
            &[
                ("a/scalable", "Size=16\nMinSize=8\nMaxSize=512\nContext=Actions\nType=Scalable"),
                ("b/scalable", "Size=16\nMinSize=8\nMaxSize=512\nContext=Actions\nType=Scalable"),
                ("a@2x/scalable", "Size=16\nScale=2\nMinSize=8\nMaxSize=512\nContext=Actions\nType=Scalable"),
            ],
        ),
    );
    scratch.write("icons/Test/a/scalable/mark.svg", SQUARE);
    let png = scratch.write("icons/Test/b/scalable/mark.png", b"not decoded");
    let scaled = scratch.write("icons/Test/a@2x/scalable/mark.svg", SQUARE);
    use_themes(&scratch, "Test");
    assert_eq!(path_of("mark", 24, 1.0), Some(png));
    assert_eq!(path_of("mark", 24, 1.25), Some(scaled.clone()));
    assert_eq!(path_of("mark", 24, 2.0), Some(scaled));
}

#[test]
fn absolute_paths_name_files() {
    let scratch = Scratch::new("absolute");
    let file = scratch.write("mark.svg", half_icon(true));
    use_themes(&scratch, "Test");
    assert_eq!(path_of(&file, 48, 2.0), Some(file.clone()));
    assert_eq!(path_of(&format!("{file}.missing"), 48, 2.0), None);
    let drawn = theme_icon_pixels(&file, 48, 2.0).unwrap();
    assert_eq!((drawn.width, drawn.height), (96, 96));
    assert!(drawn.at(20, 48)[3] > 0 && drawn.at(76, 48)[3] == 0);
}

/// A minimal icon-theme.cache: one hash bucket, the icons chained in it.
fn icon_cache(directories: &[&str], icons: &[(&str, &[(u16, u16)])]) -> Vec<u8> {
    let mut data = vec![0u8; 12];
    let align = |data: &mut Vec<u8>| data.resize(data.len().next_multiple_of(4), 0);
    let string = |data: &mut Vec<u8>, text: &str| {
        let at = data.len() as u32;
        data.extend_from_slice(text.as_bytes());
        data.push(0);
        align(data);
        at
    };
    let put = |data: &mut Vec<u8>, at: usize, value: u32| data[at..at + 4].copy_from_slice(&value.to_be_bytes());
    data[0..2].copy_from_slice(&1u16.to_be_bytes());
    let directory_names: Vec<u32> = directories.iter().map(|name| string(&mut data, name)).collect();
    let list = data.len();
    data.extend_from_slice(&(directories.len() as u32).to_be_bytes());
    for offset in directory_names {
        data.extend_from_slice(&offset.to_be_bytes());
    }
    let mut entries = Vec::new();
    for (name, images) in icons {
        let name_offset = string(&mut data, name);
        let image_list = data.len() as u32;
        data.extend_from_slice(&(images.len() as u32).to_be_bytes());
        for (directory, flags) in *images {
            data.extend_from_slice(&directory.to_be_bytes());
            data.extend_from_slice(&flags.to_be_bytes());
            data.extend_from_slice(&0u32.to_be_bytes());
        }
        let entry = data.len();
        data.extend_from_slice(&u32::MAX.to_be_bytes());
        data.extend_from_slice(&name_offset.to_be_bytes());
        data.extend_from_slice(&image_list.to_be_bytes());
        entries.push(entry);
    }
    for pair in entries.windows(2) {
        put(&mut data, pair[0], pair[1] as u32);
    }
    let table = data.len();
    data.extend_from_slice(&1u32.to_be_bytes());
    data.extend_from_slice(&entries.first().map_or(u32::MAX, |&entry| entry as u32).to_be_bytes());
    put(&mut data, 4, table as u32);
    put(&mut data, 8, list as u32);
    data
}

#[test]
fn the_icon_cache_says_where_names_are() {
    let scratch = Scratch::new("cache");
    scratch.write(
        "icons/Test/index.theme",
        index_theme(
            "",
            &[
                ("apps/scalable", "Size=16\nMinSize=8\nMaxSize=512\nContext=Applications\nType=Scalable"),
                ("apps@2x/scalable", "Size=16\nScale=2\nMinSize=8\nMaxSize=512\nContext=Applications\nType=Scalable"),
            ],
        ),
    );
    let one = scratch.write("icons/Test/apps/scalable/terminal.svg", SQUARE);
    let two = scratch.write("icons/Test/apps@2x/scalable/terminal.svg", SQUARE);
    // Listed in the cache only: the cache is taken at its word.
    let listed = scratch.path("icons/Test/apps/scalable/listed.png");
    let cache = icon_cache(
        &["apps/scalable", "apps@2x/scalable"],
        &[("terminal", &[(0, 2), (1, 2)]), ("listed", &[(0, 4)])],
    );
    scratch.write("icons/Test/icon-theme.cache", cache);
    use_themes(&scratch, "Test");

    assert_eq!(path_of("listed", 24, 1.0), Some(listed.clone()));
    // A miss leaves the cache usable.
    assert_eq!(path_of("org.example.NoSuchIcon", 24, 2.0), None);
    assert_eq!(path_of("terminal", 24, 2.0), Some(two.clone()));
    assert_eq!(path_of("terminal", 23, 1.5), Some(two));
    assert_eq!(path_of("terminal", 24, 1.0), Some(one));
    assert_eq!(path_of("listed", 32, 1.0), Some(listed));
}

#[test]
fn a_stale_icon_cache_is_left_aside() {
    let scratch = Scratch::new("stale");
    scratch.write(
        "icons/Test/index.theme",
        index_theme("", &[("apps/scalable", "Size=16\nMinSize=8\nMaxSize=512\nContext=Applications\nType=Scalable")]),
    );
    scratch.write("icons/Test/icon-theme.cache", icon_cache(&["apps/scalable"], &[("listed", &[(0, 4)])]));
    // The directory changes after the cache was written.
    std::thread::sleep(Duration::from_millis(20));
    let real = scratch.write("icons/Test/apps/scalable/real.svg", SQUARE);
    use_themes(&scratch, "Test");
    assert_eq!(path_of("listed", 24, 1.0), None);
    assert_eq!(path_of("real", 24, 1.0), Some(real));
}

const PLATE: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 64 64\"><rect x=\"4\" y=\"4\" width=\"56\" height=\"56\" fill=\"#808080\"/></svg>";
const DISC: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 100\"><circle cx=\"50\" cy=\"50\" r=\"25\" fill=\"#f00\"/></svg>";
const TILE: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 64 64\"><rect width=\"64\" height=\"64\" fill=\"#0f0\"/></svg>";

fn plate_themes(scratch: &Scratch) {
    scratch.write(
        "icons/Test/index.theme",
        index_theme("", &[("apps/scalable", "Size=64\nMinSize=8\nMaxSize=512\nContext=Applications\nType=Scalable")]),
    );
    scratch.write("icons/Test/apps/scalable/danphe-application-plate.svg", PLATE);
    scratch.write("icons/Test/apps/scalable/own.svg", DISC);
    scratch.write(
        "icons/hicolor/index.theme",
        index_theme("", &[("scalable/apps", "Size=64\nMinSize=8\nMaxSize=512\nContext=Applications\nType=Scalable")]),
    );
    scratch.write("icons/hicolor/scalable/apps/foreign.svg", DISC);
    scratch.write("icons/hicolor/scalable/apps/tiled.svg", TILE);
    scratch.write("icons/hicolor/scalable/apps/foreign-symbolic.svg", DISC);
    scratch.write("pixmaps/old.svg", DISC);
    use_themes(scratch, "Test");
}

#[test]
fn applications_from_outside_the_theme_sit_on_its_plate() {
    let scratch = Scratch::new("plate");
    plate_themes(&scratch);
    let grey = Color::rgb(0x808080);
    let red = Color::rgb(0xFF0000);
    let own = pixels(&IconLoader::with(|loader| loader.theme_icon("own", 64, 1.0)).unwrap());
    assert_eq!(own.at(6, 32)[3], 0);
    assert!(near(own.at(32, 32), red, 0));
    for name in ["foreign", "old"] {
        let icon = pixels(&IconLoader::with(|loader| loader.theme_icon(name, 64, 1.0)).unwrap());
        assert!(near(icon.at(6, 32), grey, 0), "{name}");
        assert!(near(icon.at(32, 32), red, 0), "{name}");
        // The disc's visible part is 44 of 64 pixels wide.
        assert!(near(icon.at(11, 32), red, 2) && near(icon.at(9, 32), grey, 2), "{name}");
    }
    // A plate of its own takes the theme plate's place, 56 of 64 wide.
    let tiled = pixels(&IconLoader::with(|loader| loader.theme_icon("tiled", 64, 1.0)).unwrap());
    assert!(near(tiled.at(5, 32), Color::rgb(0x00FF00), 0));
    assert_eq!(tiled.at(3, 32)[3], 0);
    // Symbolic icons stay as they are.
    let symbolic = pixels(&IconLoader::with(|loader| loader.theme_icon("foreign-symbolic", 64, 1.0)).unwrap());
    assert_eq!(symbolic.at(6, 32)[3], 0);
}

#[test]
fn fitted_drawings_are_preferred() {
    let scratch = Scratch::new("fitted");
    let file = scratch.write("20/mark.svg", half_icon(true));
    scratch.write("20@30px/mark.svg", half_icon(false));
    use_themes(&scratch, "Test");
    let inked_left = |pixels: i32| {
        let image = pixels_of(IconLoader::with(|loader| loader.theme_icon_at(&file, 20, 1, pixels)));
        assert_eq!(image.width, pixels);
        image.at(pixels / 4, pixels / 2)[3] > 0
    };
    assert!(inked_left(20));
    assert!(!inked_left(30));
    assert!(!inked_left(60));
    assert!(inked_left(25));
}

fn pixels_of(image: Option<Image>) -> IconPixels {
    pixels(&image.expect("an icon"))
}

/// Whether the icon drawn now has its rectangle on the left.
fn drawn_left(name: &str) -> bool {
    let image = theme_icon_pixels(name, 20, 1.0).expect("an icon");
    assert_ne!(image.at(5, 10)[3] > 0, image.at(15, 10)[3] > 0);
    image.at(5, 10)[3] > 0
}

#[test]
fn reloaded_theme_icons_draw_their_new_files() {
    let scratch = Scratch::new("reload");
    let file = scratch.write("mark.svg", half_icon(true));
    use_themes(&scratch, "Test");
    assert!(drawn_left(&file));
    // Drawn once, it comes from the cache until the reload.
    scratch.write("mark.svg", half_icon(false));
    assert!(drawn_left(&file));
    let generation = theme_icons_generation();
    reload_theme_icons();
    assert!(theme_icons_generation() > generation);
    assert!(!drawn_left(&file));
}

#[test]
fn the_cache_keeps_the_most_recent_icons() {
    let scratch = Scratch::new("limit");
    let file = scratch.write("mark.svg", SQUARE);
    use_themes(&scratch, "Test");
    let first = IconLoader::with(|loader| loader.svg(&file, 1, 1, None)).unwrap();
    for size in 2..600 {
        IconLoader::with(|loader| loader.svg(&file, size, 1, None));
        // The first stays in use.
        IconLoader::with(|loader| loader.svg(&file, 1, 1, None));
    }
    assert_eq!(IconLoader::with(|loader| loader.cached_count()), 512);
    let again = IconLoader::with(|loader| loader.svg(&file, 1, 1, None)).unwrap();
    assert_eq!(first.unique_id(), again.unique_id());
    let second = IconLoader::with(|loader| loader.cached(&format!("svg:{file}@2x1#00000000")));
    assert!(second.is_none());
}

#[test]
fn preloading_without_a_loop_fills_the_cache_now() {
    let scratch = Scratch::new("preload-now");
    let file = scratch.write("mark.svg", half_icon(true));
    use_themes(&scratch, "Test");
    let done = Rc::new(Cell::new(false));
    let flag = done.clone();
    preload_theme_icons(&[file.as_str(), "/no/such/AppIcon.icns"], 20, 1.0, move || flag.set(true));
    assert!(done.get());
    assert!(IconLoader::with(|loader| loader.cached(&format!("theme:Test/{file}@20x20")).is_some()));
}

#[test]
fn theme_icons_preload_on_other_threads() {
    let scratch = Scratch::new("preload");
    plate_themes(&scratch);
    let event_loop = EventLoop::new().unwrap();
    let done = Rc::new(Cell::new(false));
    let flag = done.clone();
    preload_theme_icons(&["foreign", "own", "no-such-icon-at-all"], 105, 1.5, move || flag.set(true));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done.get() && Instant::now() < deadline {
        event_loop.turn(Some(Duration::from_millis(10)));
    }
    assert!(done.get());
    let key = |name: &str| format!("theme:Test/{name}@105x158");
    let preloaded = IconLoader::with(|loader| loader.cached(&key("foreign"))).unwrap();
    assert_eq!(preloaded.width(), 158);
    // The same pixels as drawn here.
    let drawn = raster::rasterise(&scratch.path("icons/hicolor/scalable/apps/foreign.svg"), 158, Some(&scratch.path("icons/Test/apps/scalable/danphe-application-plate.svg")));
    assert_eq!(pixels(&preloaded), pixels(&drawn.unwrap()));
    assert!(IconLoader::with(|loader| loader.cached(&key("no-such-icon-at-all"))).is_none());
}

#[test]
fn theme_icons_reload_when_the_icon_cache_is_written() {
    let scratch = Scratch::new("watch");
    scratch.write(
        "icons/hicolor/index.theme",
        index_theme("", &[("scalable/actions", "Size=16\nMinSize=8\nMaxSize=512\nContext=Actions\nType=Scalable")]),
    );
    let file = scratch.write("icons/hicolor/scalable/actions/org.example.reloaded.svg", half_icon(true));
    let event_loop = EventLoop::new().unwrap();
    use_themes(&scratch, "hicolor");
    assert_eq!(path_of("org.example.reloaded", 20, 1.0), Some(file.clone()));
    assert!(drawn_left("org.example.reloaded"));
    scratch.write("icons/hicolor/scalable/actions/org.example.reloaded.svg", half_icon(false));
    assert!(drawn_left("org.example.reloaded"));
    let generation = theme_icons_generation();
    scratch.write("icons/hicolor/icon-theme.cache", "rewritten");
    let deadline = Instant::now() + Duration::from_secs(5);
    while theme_icons_generation() == generation && Instant::now() < deadline {
        event_loop.turn(Some(Duration::from_millis(10)));
    }
    assert!(theme_icons_generation() > generation);
    assert!(!drawn_left("org.example.reloaded"));
}

#[test]
fn glyphs_fill_their_size() {
    let image = pixels_of(IconLoader::with(|loader| loader.glyph("check", 16, Color::rgb(0xFF0000), 1.0)));
    let covered = image.rgba.chunks(4).filter(|pixel| pixel[3] > 25).count();
    // Drawn at its declared 64 pixels, the check would fall outside 16 by 16.
    assert!(covered > 30, "{covered}");
    assert!(image.rgba.chunks(4).all(|pixel| pixel[1] == 0 && pixel[2] == 0 && pixel[0] == pixel[3]));
}

#[test]
fn small_chevrons_are_heavier() {
    let color = Color::rgb(0x323238);
    let small = |name: &str, size: i32, scale: f64| {
        pixels_of(IconLoader::with(|loader| loader.glyph(name, size, color, scale)))
    };
    let drawn = |name: &str, size: i32| pixels_of(svg::render_svg_data(glyphs::find(name).unwrap(), size, 0, Some(color)));
    assert_eq!(small("chevron-down", 12, 1.0), drawn("chevron-down-small", 12));
    assert_eq!(small("chevron-down", 24, 2.0), drawn("chevron-down-small", 24));
    assert_eq!(small("chevron-down", 13, 1.0), drawn("chevron-down", 13));
}

#[test]
fn registered_glyphs_replace_their_drawings() {
    let red = Color::rgb(0xFF0000);
    Icon::register_glyph("test-mark", half_icon(true));
    let before = pixels_of(IconLoader::with(|loader| loader.glyph("test-mark", 20, red, 1.0)));
    assert!(near(before.at(5, 10), red, 0) && before.at(15, 10)[3] == 0);
    Icon::register_glyph("test-mark", half_icon(false));
    let after = pixels_of(IconLoader::with(|loader| loader.glyph("test-mark", 20, red, 1.0)));
    assert!(after.at(5, 10)[3] == 0 && near(after.at(15, 10), red, 0));
    assert!(IconLoader::with(|loader| loader.glyph("no-such-glyph", 20, red, 1.0)).is_none());
}

#[test]
fn svg_features_skia_leaves_out_are_drawn() {
    let scratch = Scratch::new("svg");
    // A file each: drawings are cached by path.
    let files = Cell::new(0);
    let draw = |svg: &str| {
        files.set(files.get() + 1);
        let file = scratch.write(&format!("{}.svg", files.get()), svg);
        pixels_of(IconLoader::with(|loader| loader.svg(&file, 32, 32, None)))
    };
    let blue = Color::rgb(0x0000FF);
    let red = Color::rgb(0xFF0000);

    // 16 units wide without a view box: the right half fills the right half.
    let unboxed = draw(r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect x="8" y="0" width="8" height="16" fill="#0000ff"/></svg>"##);
    assert!(near(unboxed.at(28, 16), blue, 0));
    assert_eq!(unboxed.at(4, 16)[3], 0);

    let styled = draw(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><defs><style type="text/css">
  .ColorScheme-Text {
    color:#ff0000;
  }
</style></defs><rect width="16" height="16" style="fill:currentColor" class="ColorScheme-Text"/></svg>"##,
    );
    assert!(near(styled.at(16, 16), red, 0));

    // A 2-pixel image stretched over the rect: blue left, red right.
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAAEElEQVR4nGNgYPj//z+QAAAP+QP9HTMzcAAAAABJRU5ErkJggg==";
    let base64: String = png.as_bytes().chunks(16).map(|chunk| String::from_utf8_lossy(chunk) + "\n    ").collect();
    for filler in [r##"<rect width="16" height="16" fill="url(#p)"/>"##, r##"<path fill="url(#p)" d="M0 0h16v16H0z"/>"##] {
        let patterned = draw(&format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 16 16">
{filler}
<defs><pattern id="p" patternContentUnits="objectBoundingBox" width="1" height="1">
<use xlink:href="#i" transform="matrix(0.5 0 0 1 0 0)"/></pattern>
<image id="i" width="2" height="1" preserveAspectRatio="none" xlink:href="data:image/png;base64,{base64}"/>
</defs></svg>"##
        ));
        assert!(near(patterned.at(4, 16), blue, 8), "{filler}");
        assert!(near(patterned.at(28, 16), red, 8), "{filler}");
    }
}

#[test]
fn svg_files_draw_tinted() {
    let scratch = Scratch::new("tint");
    let file = scratch.write(
        "wide.svg",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="8" viewBox="0 0 16 8"><rect x="0" y="0" width="8" height="8" fill="#00ff00"/></svg>"##,
    );
    let plain = pixels_of(IconLoader::with(|loader| loader.svg(&file, 48, 24, None)));
    assert!(near(plain.at(10, 10), Color::rgb(0x00FF00), 0));
    assert_eq!(plain.at(40, 10)[3], 0);
    let tinted = pixels_of(IconLoader::with(|loader| loader.svg(&file, 48, 24, Some(Color::rgb(0xFF0000)))));
    assert!(near(tinted.at(10, 10), Color::rgb(0xFF0000), 0));
    let file_drawn = IconLoader::render_svg_file(&file, 48, 24).map(|image| pixels(&image));
    assert_eq!(file_drawn, Some(plain));
}

#[test]
fn icon_views_draw_glyphs_on_whole_pixels() {
    let blue = Color::rgb(0x0000FF);
    Icon::register_glyph("test-square", r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#000"/></svg>"##);
    let icon = Icon::new("test-square", 16.0);
    icon.set_color(Some(blue.into()));
    assert_eq!(icon.size_hint(), crate::geometry::SizeF::new(16.0, 16.0));
    // 16 logical pixels at 1.5 are 24 device pixels, centred in 20 × 1.5.
    let drawn = paint_view(icon.as_ref(), 20.0, 1.5);
    assert_eq!(drawn.at(2, 15)[3], 0);
    assert!(near(drawn.at(3, 15), blue, 0) && near(drawn.at(26, 15), blue, 0));
    assert_eq!(drawn.at(27, 15)[3], 0);
    // Disabled: the theme's disabled text colour.
    icon.core().set_enabled(false);
    let disabled = paint_view(icon.as_ref(), 20.0, 1.5);
    let theme = crate::theme::Theme::current();
    assert!(near(disabled.at(15, 15), theme.disabled_text, 0));
}

#[test]
fn theme_icons_tint_as_silhouettes() {
    let scratch = Scratch::new("silhouette");
    plate_themes(&scratch);
    let icon = ThemeIcon::new("own", 32.0);
    assert_eq!(icon.path(1.0), Some(PathBuf::from(scratch.path("icons/Test/apps/scalable/own.svg"))));
    icon.set_color(Some(Color::BLACK.into()));
    let tinted = paint_view(icon.as_ref(), 32.0, 1.0);
    let covered = tinted.rgba.chunks(4).filter(|pixel| pixel[3] > 0).count();
    assert!(covered > 100);
    assert!(tinted.rgba.chunks(4).all(|pixel| pixel[0] == 0 && pixel[1] == 0 && pixel[2] == 0));
    // Unset: in its own colours again.
    icon.set_color(None);
    let plain = paint_view(icon.as_ref(), 32.0, 1.0);
    assert!(near(plain.at(16, 16), Color::rgb(0xFF0000), 0));
    // As an image provider: the device size looked up at the integer scale.
    icon.set_image_provider_lookup(true);
    let provided = paint_view(icon.as_ref(), 32.0, 1.5);
    assert_eq!(provided.width, 48);
    assert!(near(provided.at(24, 24), Color::rgb(0xFF0000), 0));
}

#[test]
fn icon_images_copy_their_pixmap_at_its_own_size() {
    let scratch = Scratch::new("pixmap");
    plate_themes(&scratch);
    assert!(IconImage::preload("own", 48));
    assert!(!IconImage::preload("no-such-icon-at-all", 48));
    let image = IconImage::new("no-such-icon-at-all", 48);
    image.set_fallback_name("own");
    let drawn = paint_view(image.as_ref(), 48.0, 1.0);
    let pixmap = pixels_of(IconLoader::with(|loader| loader.pixmap("own", 48)));
    assert_eq!(drawn, pixmap);
    // Stretched, at another size.
    let stretched = paint_view(image.as_ref(), 32.0, 2.0);
    assert!(near(stretched.at(32, 32), Color::rgb(0xFF0000), 0));
}

#[test]
fn paths_are_none_without_a_theme() {
    let scratch = Scratch::new("empty");
    use_themes(&scratch, "Nothing");
    assert_eq!(path_of("folder", 16, 1.0), None);
    assert!(theme_icon_pixels("folder", 16, 1.0).is_none());
}
