// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Icons: the toolkit's single-colour glyphs, applications' own, icons of
//! the person's icon theme and SVG files, rasterised at the exact device
//! size they are drawn at and cached; and the views that show them.
//!
//! A view draws an icon in device pixels: it asks the [`IconLoader`] for
//! the raster at `round(size × scale)` pixels and puts it, unscaled, on the
//! square [`icon_rect`] gives, as [`Icon`] and [`ThemeIcon`] do.

mod glyphs;
mod loader;
mod raster;
mod svg;
mod theme;
mod views;
mod watch;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use danphe_base::event_loop::EventLoop;
use skia_safe::{AlphaType, ColorType, Image, ImageInfo, image::CachingHint};

pub use loader::IconLoader;
pub use views::{Icon, IconImage, ThemeIcon, draw_icon, icon_rect};
pub(crate) use raster::icns_png;

use crate::theme::Theme;

impl IconLoader {
    /// An SVG file filling `width` × `height` device pixels, uncached; on
    /// any thread, as image views decode files.
    pub fn render_svg_file(path: impl AsRef<Path>, width: i32, height: i32) -> Option<Image> {
        let data = std::fs::read(path).ok()?;
        svg::render_svg_data(&data, width, height, None)
    }

    /// The same from an SVG file's bytes.
    pub fn render_svg_data(data: &[u8], width: i32, height: i32) -> Option<Image> {
        svg::render_svg_data(data, width, height, None)
    }
}

/// The file the icon theme (its parents, hicolor, the dash fallbacks, then
/// /usr/share/pixmaps) gives for `name` at a logical size and scale, as
/// [`ThemeIcon`] draws it; nothing when nothing has it. Needs no view or
/// window; cached.
pub fn theme_icon_path(name: &str, size: i32, scale: f64) -> Option<PathBuf> {
    IconLoader::with(|loader| loader.theme_icon_path(name, size, scale))
}

/// Forgets the icon themes, the lookups made in them and the icons drawn
/// from their files, so that icons installed since are found and drawn
/// again, and has the windows paint again. Done on its own once an install
/// writes a theme's icon-theme.cache again.
pub fn reload_theme_icons() {
    IconLoader::with(IconLoader::reload);
    Theme::changed().fire();
}

/// Goes up at every reload: icons preloaded before are to be preloaded
/// again.
pub fn theme_icons_generation() -> u64 {
    IconLoader::with(|loader| loader.generation())
}

/// An icon's pixels: RGBA, eight bits each, premultiplied, row by row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IconPixels {
    pub width: i32,
    pub height: i32,
    pub rgba: Vec<u8>,
}

impl IconPixels {
    pub fn of(image: &Image) -> Option<IconPixels> {
        let (width, height) = (image.width(), image.height());
        let info = ImageInfo::new((width, height), ColorType::RGBA8888, AlphaType::Premul, None);
        let mut rgba = vec![0u8; width as usize * height as usize * 4];
        image
            .read_pixels(&info, &mut rgba, width as usize * 4, (0, 0), CachingHint::Allow)
            .then_some(IconPixels { width, height, rgba })
    }
}

/// A theme icon as a [`ThemeIcon`] of the size draws it at the scale:
/// round(size × scale) pixels square, from the cache when it is there;
/// nothing when the theme has none.
pub fn theme_icon_pixels(name: &str, size: i32, scale: f64) -> Option<IconPixels> {
    IconPixels::of(&IconLoader::with(|loader| loader.theme_icon(name, size, scale))?)
}

struct Job {
    key: String,
    path: String,
    plate: Option<String>,
}

thread_local! {
    static PRELOADS: RefCell<HashMap<u64, Box<dyn FnOnce()>>> = RefCell::new(HashMap::new());
    static NEXT_PRELOAD: Cell<u64> = const { Cell::new(0) };
}

/// Makes the theme icons a [`ThemeIcon`] of the size draws at the scale
/// ahead of time: the lookups now, the rasterising on other threads, the
/// images into the cache on this thread's loop, then `done` there. Icons
/// cached already are skipped. Without a loop it all happens now.
pub fn preload_theme_icons<S: AsRef<str>>(names: &[S], size: i32, scale: f64, done: impl FnOnce() + 'static) {
    let device = (f64::from(size) * scale).round() as i32;
    let theme = Theme::with(|theme| theme.icon_theme.clone());
    let (jobs, generation) = IconLoader::with(|loader| {
        let mut jobs: Vec<Job> = Vec::new();
        for name in names {
            let name = name.as_ref();
            let key = format!("theme:{theme}/{name}@{size}x{device}");
            if loader.cached(&key).is_some() || jobs.iter().any(|job| job.key == key) {
                continue;
            }
            // A file named by its path may sit on a mount whose reads hang;
            // the other threads find out whether it is there.
            if name.starts_with('/') {
                jobs.push(Job { key, path: name.to_owned(), plate: None });
                continue;
            }
            let resolved = loader.resolve(name, size, scale);
            if let Some(path) = resolved.path {
                jobs.push(Job { key, path, plate: resolved.plate });
            }
        }
        (jobs, loader.generation())
    });
    if jobs.is_empty() {
        done();
        return;
    }
    let Some(event_loop) = EventLoop::current() else {
        let images: Vec<_> = jobs.iter().map(|job| raster::rasterise(&job.path, device, job.plate.as_deref())).collect();
        let keys = jobs.into_iter().map(|job| job.key).collect();
        store_preloaded(keys, images, generation);
        done();
        return;
    };
    let id = NEXT_PRELOAD.with(|next| next.replace(next.get() + 1));
    PRELOADS.with(|preloads| preloads.borrow_mut().insert(id, Box::new(done)));
    let handle = event_loop.handle();
    let count = jobs.len();
    let keys: Vec<String> = jobs.iter().map(|job| job.key.clone()).collect();
    let queue = Arc::new(Mutex::new(jobs.into_iter().enumerate().collect::<VecDeque<_>>()));
    let images = Arc::new(Mutex::new(vec![None; count]));
    let remaining = Arc::new(AtomicUsize::new(count));
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(count);
    let keys = Arc::new(Mutex::new(Some(keys)));
    for _ in 0..threads {
        let (queue, images, remaining, keys, handle) =
            (queue.clone(), images.clone(), remaining.clone(), keys.clone(), handle.clone());
        std::thread::spawn(move || {
            loop {
                let job = queue.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
                let Some((index, job)) = job else { return };
                let image = raster::rasterise(&job.path, device, job.plate.as_deref());
                images.lock().unwrap_or_else(PoisonError::into_inner)[index] = image;
                if remaining.fetch_sub(1, Ordering::AcqRel) != 1 {
                    continue;
                }
                // The last one in stores them all, on the loop.
                let images = std::mem::take(&mut *images.lock().unwrap_or_else(PoisonError::into_inner));
                let keys = keys.lock().unwrap_or_else(PoisonError::into_inner).take().unwrap_or_default();
                handle.post(move || {
                    store_preloaded(keys, images, generation);
                    if let Some(done) = PRELOADS.with(|preloads| preloads.borrow_mut().remove(&id)) {
                        done();
                    }
                });
            }
        });
    }
}

/// Keeps what a preload drew, unless a reload came in between: the files
/// may have been replaced since.
fn store_preloaded(keys: Vec<String>, images: Vec<Option<Image>>, generation: u64) {
    IconLoader::with(|loader| {
        for (key, image) in keys.iter().zip(images) {
            if let Some(image) = image {
                if generation == loader.generation() && loader.cached(key).is_none() {
                    loader.store(key, image);
                }
            }
        }
    });
}
