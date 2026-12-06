// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The icon loader: finds icons in the icon theme, rasterises them at the
//! exact device size they are drawn at, so they land on whole pixels at
//! every scale, and keeps them for reuse.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use skia_safe::Image;

use super::glyphs;
use super::raster::{self, Pixmap};
use super::svg;
use super::theme::{Directory, IconTheme};
use super::watch::CacheWatch;
use crate::geometry::Color;
use crate::theme::Theme;

/// Enough for every icon a few windows show at two scales.
const CACHE_LIMIT: usize = 512;
/// The icon theme's plate, drawn under applications' own icons from outside
/// the theme.
const PLATE_NAME: &str = "danphe-application-plate";
const PIXMAPS: &str = "/usr/share/pixmaps";

/// The file a lookup settles on, and the theme's plate when the file is an
/// application's own icon from outside the theme.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Resolved {
    pub path: Option<String>,
    pub plate: Option<String>,
}

/// Rasterised icons by key, least recently used first.
#[derive(Default)]
struct ImageCache {
    entries: HashMap<String, (Image, u64)>,
    order: BTreeMap<u64, String>,
    tick: u64,
}

impl ImageCache {
    fn touch(&mut self, key: &str) -> u64 {
        self.tick += 1;
        let tick = self.tick;
        if let Some((_, used)) = self.entries.get_mut(key) {
            self.order.remove(used);
            *used = tick;
            self.order.insert(tick, key.to_owned());
        }
        tick
    }

    fn get(&mut self, key: &str) -> Option<Image> {
        let image = self.entries.get(key)?.0.clone();
        self.touch(key);
        Some(image)
    }

    fn insert(&mut self, key: &str, image: Image) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.0 = image;
            self.touch(key);
            return;
        }
        self.tick += 1;
        self.entries.insert(key.to_owned(), (image, self.tick));
        self.order.insert(self.tick, key.to_owned());
        while self.entries.len() > CACHE_LIMIT {
            let Some((_, oldest)) = self.order.pop_first() else { break };
            self.entries.remove(&oldest);
        }
    }

    fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        let entries = &mut self.entries;
        self.order.retain(|_, key| {
            let kept = keep(key);
            if !kept {
                entries.remove(key.as_str());
            }
            kept
        });
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Finds and rasterises icons: the toolkit's single-colour glyphs,
/// applications' own glyphs, icons of the person's icon theme (its parents,
/// hicolor, then /usr/share/pixmaps) and SVG files. Each thread has its
/// own, reached through [`IconLoader::with`]; what it rasterises stays
/// cached, up to 512 icons.
pub struct IconLoader {
    glyphs: HashMap<String, String>,
    themes: HashMap<String, IconTheme>,
    paths: HashMap<String, Resolved>,
    images: ImageCache,
    generation: u64,
    /// Where icon themes live, first match first.
    icon_bases: Vec<String>,
    pixmaps: String,
    pub(super) watch: Option<CacheWatch>,
}

thread_local! {
    static LOADER: RefCell<IconLoader> = RefCell::new(IconLoader::new(system_icon_bases(), PIXMAPS.to_owned()));
}

/// The account's home directory, as the password database has it.
fn home() -> String {
    // SAFETY: passwd is plain data, for which all zeros is a valid value.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    let mut buffer = vec![0 as libc::c_char; 4096];
    // SAFETY: the buffer and the entry outlive the call; the strings it
    // fills in point into the buffer, read before it goes.
    let found = unsafe {
        libc::getpwuid_r(libc::getuid(), &mut entry, buffer.as_mut_ptr(), buffer.len(), &mut result) == 0
            && !result.is_null()
            && !entry.pw_dir.is_null()
    };
    if !found {
        return "/".into();
    }
    // SAFETY: pw_dir is a NUL-terminated string inside the buffer.
    unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) }.to_string_lossy().into_owned()
}

/// The icon directories of the account and the system, the exports of
/// sandboxed applications' installers among them.
fn system_icon_bases() -> Vec<String> {
    let home = home();
    let data_home = format!("{home}/.local/share");
    let data_directories = [
        format!("{data_home}/flatpak/exports/share"),
        "/var/lib/flatpak/exports/share".into(),
        "/usr/local/share".into(),
        "/usr/share".into(),
        "/var/lib/snapd/desktop".into(),
    ];
    let mut bases = vec![format!("{home}/.icons"), format!("{data_home}/icons")];
    bases.extend(data_directories.iter().map(|directory| format!("{directory}/icons")));
    bases
}

fn icon_theme() -> String {
    Theme::with(|theme| theme.icon_theme.clone())
}

struct Entry {
    directory: Directory,
    path: String,
}

impl IconLoader {
    fn new(icon_bases: Vec<String>, pixmaps: String) -> IconLoader {
        IconLoader {
            glyphs: HashMap::new(),
            themes: HashMap::new(),
            paths: HashMap::new(),
            images: ImageCache::default(),
            generation: 0,
            icon_bases,
            pixmaps,
            watch: None,
        }
    }

    /// Runs `f` with this thread's loader. Not re-entrant: `f` must not
    /// call `with` again.
    pub fn with<R>(f: impl FnOnce(&mut IconLoader) -> R) -> R {
        LOADER.with(|loader| f(&mut loader.borrow_mut()))
    }

    /// As [`IconLoader::with`], nothing while the loader is busy or gone.
    pub(super) fn try_with<R>(f: impl FnOnce(&mut IconLoader) -> R) -> Option<R> {
        LOADER.try_with(|loader| loader.try_borrow_mut().ok().map(|mut loader| f(&mut loader))).ok().flatten()
    }

    /// Looks in other places than the system's, for tests: `icon_bases` for
    /// themes, `pixmaps` last.
    #[cfg(test)]
    pub(super) fn set_search_paths(&mut self, icon_bases: Vec<String>, pixmaps: String) {
        self.icon_bases = icon_bases;
        self.pixmaps = pixmaps;
        self.themes.clear();
        self.paths.clear();
        self.images = ImageCache::default();
    }

    pub(super) fn cached(&mut self, key: &str) -> Option<Image> {
        self.images.get(key)
    }

    pub(super) fn store(&mut self, key: &str, image: Image) {
        self.images.insert(key, image);
    }

    #[cfg(test)]
    pub(super) fn cached_count(&self) -> usize {
        self.images.len()
    }

    /// One of the toolkit's single-colour glyphs, or an application's, in
    /// `color`, `size` device pixels square; `scale` gives its logical size,
    /// which picks the heavier "-small" chevrons at 12 and below.
    pub fn glyph(&mut self, name: &str, size: i32, color: Color, scale: f64) -> Option<Image> {
        // At 12 logical pixels and below the chevrons thin to under a
        // pixel; they have heavier drawings for that.
        let file = if f64::from(size) / scale <= 12.0 + 1e-6 && name.starts_with("chevron-") {
            format!("{name}-small")
        } else {
            name.to_owned()
        };
        let key = format!("glyph:{file}@{size}#{:08x}", color.argb());
        if let Some(image) = self.cached(&key) {
            return Some(image);
        }
        let data = match self.glyphs.get(name) {
            Some(svg) => svg.as_bytes(),
            None => glyphs::find(&file).or_else(|| glyphs::find(name))?,
        };
        let image = svg::render_svg_data(data, size, 0, Some(color))?;
        self.store(&key, image.clone());
        Some(image)
    }

    /// Adds an application's own single-colour glyph, drawn tinted like the
    /// built-in ones: the SVG's text, not a file name.
    pub fn register_glyph(&mut self, name: &str, svg: impl Into<String>) {
        self.glyphs.insert(name.to_owned(), svg.into());
        // Drawings of the name made before are stale.
        let prefix = format!("glyph:{name}@");
        self.images.retain(|key| !key.starts_with(&prefix));
    }

    /// An icon of the theme, its parents or hicolor, for an item of the
    /// logical `size` at `scale`: the file the lookup picks, rasterised at
    /// round(size × scale) pixels square. An absolute path names a file.
    /// An application's own icon from outside the theme sits on the theme's
    /// plate when the theme has one.
    pub fn theme_icon(&mut self, name: &str, size: i32, scale: f64) -> Option<Image> {
        let device = (f64::from(size) * scale).round() as i32;
        let key = format!("theme:{}/{name}@{size}x{device}", icon_theme());
        if let Some(image) = self.cached(&key) {
            return Some(image);
        }
        let resolved = self.resolve(name, size, scale);
        let image = raster::rasterise(resolved.path.as_deref()?, device, resolved.plate.as_deref())?;
        self.store(&key, image.clone());
        Some(image)
    }

    /// The theme searched at `size` and the integer `icon_scale`,
    /// rasterised at `pixels`: from the drawing the theme fitted to that many
    /// pixels when it has one.
    pub fn theme_icon_at(&mut self, name: &str, size: i32, icon_scale: i32, pixels: i32) -> Option<Image> {
        let key = format!("theme:{}/{name}@{size}x{icon_scale}:{pixels}", icon_theme());
        if let Some(image) = self.cached(&key) {
            return Some(image);
        }
        let resolved = self.resolve(name, size, f64::from(icon_scale));
        let path = raster::fitted_drawing(resolved.path.as_deref()?, pixels);
        let image = raster::rasterise(&path, pixels, resolved.plate.as_deref())?;
        self.store(&key, image.clone());
        Some(image)
    }

    /// The theme's icon for a name, or the file at an absolute path, as a
    /// pixmap `pixels` square at a device pixel ratio of 1: drawings at that
    /// size, larger pictures scaled down, smaller ones as they are, ICNS
    /// icons with their plate as large as the theme's.
    pub fn pixmap(&mut self, name: &str, pixels: i32) -> Option<Image> {
        if pixels <= 0 {
            return None;
        }
        let key = format!("pixmap:{}/{name}@{pixels}", icon_theme());
        if let Some(image) = self.cached(&key) {
            return Some(image);
        }
        let resolved = self.resolve(name, pixels, 1.0);
        let path = resolved.path.as_deref()?;
        let image = if path.ends_with(".svg") || resolved.plate.is_some() {
            raster::rasterise(path, pixels, resolved.plate.as_deref())
        } else {
            match raster::pixmap_file(path, pixels)? {
                Pixmap::Fits(image) => Some(image),
                Pixmap::Larger => raster::rasterise(path, pixels, None),
            }
        }?;
        self.store(&key, image.clone());
        Some(image)
    }

    /// The file the theme lookup settles on for an item of the logical
    /// `size` at `scale`.
    pub fn theme_icon_path(&mut self, name: &str, size: i32, scale: f64) -> Option<PathBuf> {
        self.resolve(name, size, scale).path.map(PathBuf::from)
    }

    /// An SVG file filling `width` × `height` device pixels, tinted where it
    /// has coverage when a tint is given.
    pub fn svg(&mut self, path: &str, width: i32, height: i32, tint: Option<Color>) -> Option<Image> {
        let tint_key = tint.map_or(0, Color::argb);
        let key = format!("svg:{path}@{width}x{height}#{tint_key:08x}{}", if tint.is_some() { "t" } else { "" });
        if let Some(image) = self.cached(&key) {
            return Some(image);
        }
        let data = std::fs::read(path).ok()?;
        let image = svg::render_svg_data(&data, width, height, tint)?;
        self.store(&key, image.clone());
        Some(image)
    }

    /// Reads the themes again at the next lookup, and draws again what was
    /// drawn from their files and from SVG files, which an update may have
    /// replaced; the glyphs stay. Windows don't paint again by themselves:
    /// [`reload_theme_icons`](super::reload_theme_icons) asks them to.
    pub fn reload(&mut self) {
        self.themes.clear();
        self.paths.clear();
        self.images.retain(|key| key.starts_with("glyph:"));
        self.generation += 1;
    }

    /// Goes up at every reload: icons preloaded before are to be preloaded
    /// again.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The theme named `name`, read when it wasn't, or again when a base it
    /// was missing from appeared since.
    fn theme(&mut self, name: &str) -> &mut IconTheme {
        let reread = match self.themes.get(name) {
            Some(theme) => theme.missing.iter().any(|root| Path::new(root).is_dir()),
            None => true,
        };
        if reread {
            if self.themes.contains_key(name) {
                self.paths.clear();
            }
            let theme = IconTheme::load(name, &self.icon_bases);
            self.themes.insert(name.to_owned(), theme);
        }
        // A theme read before the loop ran is followed from the first
        // lookup after.
        if reread || !self.is_watching() {
            let bases = self.themes[name].bases.clone();
            self.watch_caches(&bases);
        }
        self.themes.get_mut(name).expect("the theme was just read")
    }

    /// Searches `theme_name` and then its parents, depth first, hicolor
    /// last, for `name`: the first theme with any file of it gives every file
    /// it has, pictures ahead of drawings. Returns the theme that had it.
    fn search(
        &mut self,
        theme_name: &str,
        name: &str,
        shortened: bool,
        visited: &mut Vec<String>,
        entries: &mut Vec<Entry>,
    ) -> Option<String> {
        if theme_name.is_empty() || visited.iter().any(|seen| seen == theme_name) {
            return None;
        }
        visited.push(theme_name.to_owned());
        let theme = self.theme(theme_name);
        for (root, cache) in theme.bases.iter().zip(theme.caches.iter_mut()) {
            // The cache's directories for the name, in its order, and the
            // file types it records, save looking at the files.
            let cached = cache.lookup(name);
            if cache.is_valid() {
                for image in cached {
                    let Some(directory) = theme.directories.iter().find(|d| d.path == image.directory) else {
                        continue;
                    };
                    if shortened && !directory.generic {
                        continue;
                    }
                    let base = format!("{root}/{}/{name}", directory.path);
                    if image.png {
                        entries.insert(0, Entry { directory: directory.clone(), path: base + ".png" });
                    } else if image.svg {
                        entries.push(Entry { directory: directory.clone(), path: base + ".svg" });
                    }
                }
                continue;
            }
            for directory in &theme.directories {
                if shortened && !directory.generic {
                    continue;
                }
                let base = format!("{root}/{}/{name}", directory.path);
                let (png, svg) = (format!("{base}.png"), format!("{base}.svg"));
                if Path::new(&png).exists() {
                    entries.insert(0, Entry { directory: directory.clone(), path: png });
                } else if Path::new(&svg).exists() {
                    entries.push(Entry { directory: directory.clone(), path: svg });
                }
            }
        }
        if !entries.is_empty() {
            return Some(theme_name.to_owned());
        }
        let mut parents = theme.parents.clone();
        if theme_name != "hicolor" && !parents.iter().any(|parent| parent == "hicolor") {
            parents.push("hicolor".into());
        }
        for parent in parents {
            let found = self.search(&parent, name, shortened, visited, entries);
            if !entries.is_empty() {
                return found;
            }
        }
        None
    }

    /// The theme lookup for `name` (`requested` shortened at its dashes):
    /// an exact size first, else the closest. Also whether the file is an
    /// application icon only a parent or hicolor has.
    fn lookup(&mut self, name: &str, requested: &str, size: i32, scale: i32) -> Option<(String, bool)> {
        let current = icon_theme();
        let mut entries = Vec::new();
        let found = self.search(&current, name, name.len() < requested.len(), &mut Vec::new(), &mut entries);
        let best = entries.iter().find(|entry| entry.directory.matches_size(size, scale)).or_else(|| {
            let mut best: Option<(&Entry, i32)> = None;
            for entry in &entries {
                let distance = entry.directory.size_distance(size, scale);
                if best.is_none_or(|(_, closest)| distance < closest) {
                    best = Some((entry, distance));
                }
            }
            best.map(|(entry, _)| entry)
        })?;
        let foreign = found.as_deref() != Some(current.as_str()) && best.directory.applications;
        Some((best.path.clone(), foreign))
    }

    /// The file for `name` at `size` and `scale`, remembered per theme. A
    /// missing "a-b-c" falls back to "a-b", then "a"; then the pixmaps
    /// directory is looked in for the name itself.
    pub(super) fn resolve(&mut self, name: &str, size: i32, scale: f64) -> Resolved {
        // A desktop entry's Icon may name a file by its absolute path.
        if name.starts_with('/') {
            return Resolved { path: Path::new(name).is_file().then(|| name.to_owned()), plate: None };
        }
        let icon_scale = scale.ceil() as i32;
        let key = format!("{name}@{size}x{icon_scale}/{}", icon_theme());
        if let Some(resolved) = self.paths.get(&key) {
            return resolved.clone();
        }
        let mut found = None;
        let mut candidate = name;
        while !candidate.is_empty() {
            found = self.lookup(candidate, name, size, icon_scale);
            if found.is_some() {
                break;
            }
            candidate = candidate.rfind('-').map_or("", |dash| &candidate[..dash]);
        }
        if found.is_none() {
            found = [".png", ".svg"].iter().find_map(|extension| {
                let path = format!("{}/{name}{extension}", self.pixmaps);
                Path::new(&path).exists().then_some((path, true))
            });
        }
        let mut resolved = Resolved::default();
        if let Some((path, foreign)) = found {
            if foreign && !name.ends_with("-symbolic") {
                resolved.plate = self.lookup(PLATE_NAME, PLATE_NAME, 64, 1).map(|(plate, _)| plate);
            }
            resolved.path = Some(path);
        }
        self.paths.insert(key, resolved.clone());
        resolved
    }
}
