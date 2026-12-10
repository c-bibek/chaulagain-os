// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A picture from a file, decoded on a thread at the device size it is
//! shown at; or pixels given to it. Decoded pictures are shared between
//! views through a cache, and pictures that finish within a refresh of one
//! another show in the same frame.

use std::cell::{Cell, RefCell};
use std::os::unix::fs::MetadataExt;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use danphe_base::event_loop::{EventLoop, TimerId};
use danphe_base::thread_pool::{Job, ThreadPool};
use skia_safe::{AlphaType, ColorType, Data, FilterMode, Image as SkImage, ImageInfo, MipmapMode, Paint, SamplingOptions, images};

use crate::geometry::{RectF, SizeF};
use crate::image::Image;
use crate::image_decoder::{ImageRequest, ImageScaling, decode_image};
use crate::masked_layer::{self, MaskedLayerItem, MaskedLayerTextures};
use crate::painter::{Corners, Painter};
use crate::thumbnail_cache;
use crate::view::{View, ViewCore, new_view};

/// How the picture fills the view.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum FillMode {
    /// The view's whole rect, the aspect ignored; the default.
    #[default]
    Stretch,
    /// Inside the rect, centred.
    PreserveAspectFit,
    /// Covering the rect, centred and cut to it.
    PreserveAspectCrop,
    /// At its own size, centred.
    Pad,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Status {
    #[default]
    Null,
    Loading,
    Ready,
    Error,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Rendering {
    /// On device pixels, cut to the corner radius with antialiasing.
    #[default]
    Direct,
    /// Masked by a rounded rectangle of the corner radius through layers
    /// ([`MaskedLayerItem`]): drawn into a layer of the view's size and
    /// placed at the view's exact, unsnapped position, both filtered.
    MaskedLayer,
}

/// A decoded picture, shared by the views that show it.
#[derive(Default)]
pub struct Picture {
    image: Option<SkImage>,
    /// The picture's own size in device pixels at the ratio below; its
    /// aspect is the one drawn.
    width: f64,
    height: f64,
    device_pixel_ratio: f64,
    /// MaskedLayer's textures, made with the picture off the UI thread, for
    /// the item the key describes.
    layer_key: String,
    layer: MaskedLayerTextures,
}

/// Pictures that finish within a refresh of one another are shown
/// together, in one frame; one held back waits for the others at most
/// that long.
const DELIVERY_WINDOW: Duration = Duration::from_millis(16);

/// Decoded pictures by request, least recently used first, within a
/// budget.
const CACHE_BYTES: usize = 64 * 1024 * 1024;

struct Arrival {
    view: Weak<ImageView>,
    key: String,
    picture: Option<Arc<Picture>>,
}

#[derive(Default)]
struct Deliveries {
    running: i32,
    arrived: Vec<Arrival>,
    timer: Option<TimerId>,
}

#[derive(Default)]
struct Cache {
    entries: Vec<(String, Arc<Picture>)>,
    bytes: usize,
}

thread_local! {
    static DELIVERIES: RefCell<Deliveries> = RefCell::new(Deliveries::default());
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

fn image_bytes(image: Option<&SkImage>) -> usize {
    image.map_or(0, |image| image.width() as usize * image.height() as usize * 4)
}

fn picture_bytes(picture: &Picture) -> usize {
    image_bytes(picture.image.as_ref()) + image_bytes(picture.layer.layer.as_ref()) + image_bytes(picture.layer.mask.as_ref())
}

fn cached(key: &str) -> Option<Arc<Picture>> {
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let index = cache.entries.iter().position(|(entry, _)| entry == key)?;
        let entry = cache.entries.remove(index);
        let picture = entry.1.clone();
        cache.entries.push(entry);
        Some(picture)
    })
}

fn store(key: &str, picture: Arc<Picture>) {
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.entries.iter().any(|(entry, _)| entry == key) {
            return;
        }
        cache.bytes += picture_bytes(&picture);
        cache.entries.push((key.to_owned(), picture));
        while cache.bytes > CACHE_BYTES && cache.entries.len() > 1 {
            let (_, oldest) = cache.entries.remove(0);
            cache.bytes -= picture_bytes(&oldest);
        }
    });
}

/// Changes when the file is written over or replaced under the same name.
fn file_stamp(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    match std::fs::metadata(path) {
        Ok(info) => format!("{}:{}:{}.{}", info.ino(), info.size(), info.mtime(), info.mtime_nsec()),
        Err(_) => String::new(),
    }
}

/// Two threads: scrolling a grid queues many.
fn decode_pool() -> &'static ThreadPool {
    static POOL: OnceLock<ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| ThreadPool::new(2))
}

/// A decode under way: its job, and the flag that has a queued decode skip
/// its work once nothing waits for it.
struct Loading {
    _job: Job,
    abandoned: Arc<AtomicBool>,
    running: bool,
}

impl Drop for Loading {
    fn drop(&mut self) {
        self.abandoned.store(true, Ordering::Release);
        if !self.running {
            return;
        }
        // A view gone or loading something else no longer holds the others
        // back.
        let deliver_now = DELIVERIES
            .try_with(|deliveries| {
                let mut deliveries = deliveries.borrow_mut();
                deliveries.running -= 1;
                deliveries.running == 0 && !deliveries.arrived.is_empty()
            })
            .unwrap_or(false);
        if deliver_now {
            if let Some(event_loop) = EventLoop::current() {
                event_loop.post(deliver);
            }
        }
    }
}

fn arrive(view: &Rc<ImageView>, key: String, picture: Option<Arc<Picture>>) {
    if let Some(loading) = view.loading.borrow_mut().as_mut() {
        loading.running = false;
    }
    DELIVERIES.with(|deliveries| deliveries.borrow_mut().running -= 1);
    view.loading.borrow_mut().take();
    let (now, start_timer) = DELIVERIES.with(|deliveries| {
        let mut deliveries = deliveries.borrow_mut();
        deliveries.arrived.push(Arrival { view: Rc::downgrade(view), key, picture });
        (deliveries.running == 0, deliveries.timer.is_none())
    });
    if now {
        deliver();
    } else if start_timer {
        if let Some(event_loop) = EventLoop::current() {
            let timer = event_loop.start_timer(DELIVERY_WINDOW, false, || {
                DELIVERIES.with(|deliveries| deliveries.borrow_mut().timer = None);
                deliver();
            });
            DELIVERIES.with(|deliveries| deliveries.borrow_mut().timer = Some(timer));
        }
    }
}

fn deliver() {
    let (timer, arrived) = DELIVERIES.with(|deliveries| {
        let mut deliveries = deliveries.borrow_mut();
        (deliveries.timer.take(), std::mem::take(&mut deliveries.arrived))
    });
    if let (Some(timer), Some(event_loop)) = (timer, EventLoop::current()) {
        event_loop.stop_timer(timer);
    }
    for arrival in arrived {
        if let Some(view) = arrival.view.upgrade() {
            view.apply(&arrival.key, arrival.picture);
        }
    }
}

/// A picture from a file or from pixels.
pub struct ImageView {
    core: ViewCore,
    this: RefCell<Weak<ImageView>>,
    source: RefCell<String>,
    // The file as it was when set, so a picture written over is not taken
    // from the cache.
    stamp: RefCell<String>,
    thumbnail: Cell<bool>,
    fill_mode: Cell<FillMode>,
    source_size: Cell<SizeF>,
    auto_transform: Cell<bool>,
    radius: Cell<f64>,
    corners: Cell<Corners>,
    smooth: Cell<bool>,
    mipmap: Cell<bool>,
    quarter_turns: Cell<u8>,
    rendering: Cell<Rendering>,
    status: Cell<Status>,
    picture: RefCell<Option<Arc<Picture>>>,
    // The request the picture or the decode under way is for.
    requested: RefCell<String>,
    loading: RefCell<Option<Loading>>,
    // MaskedLayer's pixels and what they were made for.
    composed: RefCell<Option<(String, MaskedLayerTextures)>>,
    on_status_changed: RefCell<Option<Rc<dyn Fn(Status)>>>,
}

impl ImageView {
    /// A view of the file at `path`; empty shows nothing.
    pub fn new(path: &str) -> Rc<ImageView> {
        let view = new_view(|core| ImageView {
            core,
            this: RefCell::new(Weak::new()),
            source: RefCell::new(String::new()),
            stamp: RefCell::new(String::new()),
            thumbnail: Cell::new(false),
            fill_mode: Cell::new(FillMode::Stretch),
            source_size: Cell::new(SizeF::default()),
            auto_transform: Cell::new(false),
            radius: Cell::new(0.0),
            corners: Cell::new(Corners::Circular),
            smooth: Cell::new(true),
            mipmap: Cell::new(false),
            quarter_turns: Cell::new(0),
            rendering: Cell::new(Rendering::Direct),
            status: Cell::new(Status::Null),
            picture: RefCell::new(None),
            requested: RefCell::new(String::new()),
            loading: RefCell::new(None),
            composed: RefCell::new(None),
            on_status_changed: RefCell::new(None),
        });
        *view.this.borrow_mut() = Rc::downgrade(&view);
        view.set_source(path);
        view
    }

    fn reset(&self) {
        self.loading.borrow_mut().take();
        self.picture.borrow_mut().take();
        self.requested.borrow_mut().clear();
    }

    /// A file; empty shows nothing. The same file again is decoded again
    /// when it has been written over since.
    pub fn set_source(&self, path: &str) {
        let stamp = file_stamp(path);
        if *self.source.borrow() == path && self.status.get() != Status::Null {
            // Written over: decoded again, the picture it has showing
            // meanwhile.
            if stamp != *self.stamp.borrow() {
                *self.stamp.borrow_mut() = stamp;
                self.loading.borrow_mut().take();
                self.requested.borrow_mut().clear();
                self.core.request_layout();
            }
            return;
        }
        self.reset();
        *self.source.borrow_mut() = path.to_owned();
        *self.stamp.borrow_mut() = stamp;
        self.set_status(if path.is_empty() { Status::Null } else { Status::Loading });
        self.core.request_layout();
    }

    pub fn source(&self) -> String {
        self.source.borrow().clone()
    }

    /// Through the freedesktop thumbnail cache: a thumbnail big enough for
    /// the source size is read from ~/.cache/thumbnails, or made and stored
    /// there.
    pub fn set_thumbnail(&self, thumbnail: bool) {
        if thumbnail == self.thumbnail.get() {
            return;
        }
        self.thumbnail.set(thumbnail);
        self.requested.borrow_mut().clear();
        self.core.request_layout();
    }

    /// Pixels instead of a file, `device_pixel_ratio` of them to a logical
    /// pixel.
    pub fn set_image(&self, image: &Image, device_pixel_ratio: f64) {
        self.set_pixels(image.width(), image.height(), image.bits(), image.width() as usize * 4, false, device_pixel_ratio);
    }

    /// Pixels instead of a file: 0xAARRGGBB words, rows `stride` bytes
    /// apart.
    pub fn set_pixels(&self, width: i32, height: i32, argb: &[u32], stride: usize, premultiplied: bool, device_pixel_ratio: f64) {
        self.reset();
        self.source.borrow_mut().clear();
        if width <= 0 || height <= 0 || argb.is_empty() || argb.len() * 4 < stride * (height as usize - 1) + width as usize * 4 {
            self.set_status(Status::Null);
            self.core.request_layout();
            return;
        }
        // 0xAARRGGBB words are BGRA bytes on a little-endian machine.
        let source = ImageInfo::new(
            (width, height),
            ColorType::BGRA8888,
            if premultiplied { AlphaType::Premul } else { AlphaType::Unpremul },
            None,
        );
        let target = ImageInfo::new_n32_premul((width, height), None);
        let words = &argb[..(stride * (height as usize - 1) + width as usize * 4).div_ceil(4)];
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_ne_bytes()).collect();
        let converted = images::raster_from_data(&source, Data::new_copy(&bytes), stride).and_then(|image| {
            let mut out = vec![0u8; width as usize * height as usize * 4];
            image
                .read_pixels(&target, &mut out, width as usize * 4, (0, 0), skia_safe::image::CachingHint::Allow)
                .then(|| images::raster_from_data(&target, Data::new_copy(&out), width as usize * 4))
                .flatten()
        });
        let Some(image) = converted else {
            self.set_status(Status::Error);
            return;
        };
        *self.picture.borrow_mut() = Some(Arc::new(Picture {
            image: Some(image),
            width: f64::from(width),
            height: f64::from(height),
            device_pixel_ratio: if device_pixel_ratio > 0.0 { device_pixel_ratio } else { 1.0 },
            ..Picture::default()
        }));
        self.set_status(Status::Ready);
        self.core.request_layout();
    }

    pub fn set_fill_mode(&self, mode: FillMode) {
        if mode == self.fill_mode.get() {
            return;
        }
        self.fill_mode.set(mode);
        self.core.request_layout();
    }

    pub fn fill_mode(&self) -> FillMode {
        self.fill_mode.get()
    }

    /// The size to decode at, in logical pixels; the view's own size when
    /// empty. A fixed one keeps a resize from decoding again.
    pub fn set_source_size(&self, size: SizeF) {
        if size == self.source_size.get() {
            return;
        }
        self.source_size.set(size);
        self.core.request_layout();
    }

    /// Turns the picture this many quarters clockwise as it is drawn,
    /// without decoding it again; the view's rect holds the turned picture.
    /// Direct rendering only.
    pub fn set_quarter_turns(&self, turns: i32) {
        let turns = turns.rem_euclid(4) as u8;
        if turns == self.quarter_turns.get() {
            return;
        }
        self.quarter_turns.set(turns);
        self.core.request_layout();
        self.core.request_paint();
    }

    /// Turns the pixels as the file's EXIF orientation says; off by
    /// default. Thumbnails are always turned.
    pub fn set_auto_transform(&self, auto_transform: bool) {
        if auto_transform == self.auto_transform.get() {
            return;
        }
        self.auto_transform.set(auto_transform);
        self.core.request_layout();
    }

    /// Cuts the picture to a rounded rect of the view.
    pub fn set_corner_radius(&self, radius: f64, corners: Corners) {
        self.radius.set(radius);
        self.corners.set(corners);
        self.core.request_paint();
    }

    /// Off draws pixels unfiltered.
    pub fn set_smooth(&self, smooth: bool) {
        self.smooth.set(smooth);
        self.core.request_paint();
    }

    /// Trilinear filtering when shrinking; used by the masked layer, which
    /// otherwise filters bilinearly.
    pub fn set_mipmap(&self, mipmap: bool) {
        self.mipmap.set(mipmap);
        self.core.request_paint();
    }

    pub fn set_rendering(&self, rendering: Rendering) {
        self.rendering.set(rendering);
        self.core.request_paint();
    }

    pub fn status(&self) -> Status {
        self.status.get()
    }

    pub fn set_on_status_changed(&self, callback: impl Fn(Status) + 'static) {
        *self.on_status_changed.borrow_mut() = Some(Rc::new(callback));
    }

    fn set_status(&self, status: Status) {
        if status == self.status.get() {
            return;
        }
        self.status.set(status);
        let callback = self.on_status_changed.borrow().clone();
        if let Some(callback) = callback {
            callback(status);
        }
    }

    /// Starts decoding for the size the view now needs, unless that is
    /// what it has or is getting; meanwhile the picture it has stays.
    fn load(&self, scale: f64) {
        let source = self.source.borrow().clone();
        if source.is_empty() {
            return;
        }
        let source_size = self.source_size.get();
        let fixed = source_size.width > 0.0 && source_size.height > 0.0;
        let (mut width, mut height) = (0, 0);
        let mut scaling = ImageScaling::Fit;
        let fill_mode = self.fill_mode.get();
        if fill_mode != FillMode::Pad {
            let mut size = if fixed { source_size } else { self.core.geometry().size() };
            if self.quarter_turns.get() % 2 != 0 && !fixed {
                size = SizeF::new(size.height, size.width);
            }
            width = (size.width * scale).round() as i32;
            height = (size.height * scale).round() as i32;
            if width <= 0 || height <= 0 {
                return;
            }
            if fill_mode == FillMode::PreserveAspectCrop {
                scaling = ImageScaling::Cover;
            } else if fill_mode == FillMode::Stretch && !fixed {
                // A source size bounds the picture; without one it is drawn
                // at the view's exact size.
                scaling = ImageScaling::Stretch;
            }
        }
        let scaling_index = match scaling {
            ImageScaling::Stretch => 0,
            ImageScaling::Fit => 1,
            ImageScaling::Cover => 2,
        };
        let key = format!(
            "{}{source}|{}|{width}x{height}|{scaling_index}{}",
            if self.thumbnail.get() { "thumbnail:" } else { "file:" },
            self.stamp.borrow(),
            if self.auto_transform.get() { "|turned" } else { "" }
        );
        if key == *self.requested.borrow() {
            return;
        }
        *self.requested.borrow_mut() = key.clone();
        if let Some(picture) = cached(&key) {
            self.loading.borrow_mut().take();
            *self.picture.borrow_mut() = Some(picture);
            self.set_status(Status::Ready);
            self.core.request_layout();
            return;
        }

        let request = ImageRequest {
            path: source,
            width,
            height,
            scaling,
            auto_transform: self.auto_transform.get(),
            ..ImageRequest::default()
        };
        let thumbnail = self.thumbnail.get();
        let ratio = if fixed { scale } else { 1.0 };
        let geometry = self.core.geometry();
        let layered = self.rendering.get() == Rendering::MaskedLayer
            && fill_mode != FillMode::Pad
            && geometry.width > 0.0
            && geometry.height > 0.0;
        let item = self.layer_item(scale);
        let abandoned = Arc::new(AtomicBool::new(false));
        let flag = abandoned.clone();
        DELIVERIES.with(|deliveries| deliveries.borrow_mut().running += 1);
        // The old decode goes first, so it no longer counts as running.
        self.loading.borrow_mut().take();
        let this = self.this.borrow().clone();
        let job = decode_pool().run(
            move || -> Option<Arc<Picture>> {
                // Scrolled away before its turn came.
                if flag.load(Ordering::Acquire) {
                    return None;
                }
                let mut picture = Picture { device_pixel_ratio: ratio, ..Picture::default() };
                if thumbnail {
                    picture.image = thumbnail_cache::request(&request.path, request.width, request.height);
                    if let Some(image) = &picture.image {
                        picture.width = f64::from(image.width());
                        picture.height = f64::from(image.height());
                    }
                } else {
                    let decoded = decode_image(&request);
                    // Without a source size the picture keeps its own size
                    // in logical pixels.
                    let (own_width, own_height) =
                        decoded.image.as_ref().map_or((0, 0), |image| (image.width(), image.height()));
                    picture.width = f64::from(if ratio == 1.0 { decoded.original_width } else { own_width });
                    picture.height = f64::from(if ratio == 1.0 { decoded.original_height } else { own_height });
                    picture.image = decoded.image;
                }
                if layered {
                    if let Some(image) = &picture.image {
                        picture.layer = masked_layer::render_masked_layer_textures(image, &item);
                        picture.layer_key = layer_key(&item);
                    }
                }
                picture.image.is_some().then(|| Arc::new(picture))
            },
            move |picture| {
                if let Some(view) = this.upgrade() {
                    arrive(&view, key, picture);
                }
            },
        );
        *self.loading.borrow_mut() = Some(Loading { _job: job, abandoned, running: true });
    }

    fn apply(&self, key: &str, picture: Option<Arc<Picture>>) {
        // Loading something else since.
        if key != *self.requested.borrow() {
            return;
        }
        let Some(picture) = picture else {
            self.picture.borrow_mut().take();
            self.set_status(Status::Error);
            self.core.request_layout();
            return;
        };
        store(key, picture.clone());
        *self.picture.borrow_mut() = Some(picture);
        self.set_status(Status::Ready);
        self.core.request_layout();
    }

    fn layer_item(&self, scale: f64) -> MaskedLayerItem {
        let geometry = self.core.geometry();
        MaskedLayerItem {
            width: geometry.width,
            height: geometry.height,
            scale,
            fill_mode: match self.fill_mode.get() {
                FillMode::PreserveAspectFit => masked_layer::FillMode::PreserveAspectFit,
                FillMode::PreserveAspectCrop => masked_layer::FillMode::PreserveAspectCrop,
                _ => masked_layer::FillMode::Stretch,
            },
            smooth: self.smooth.get(),
            mipmap: self.mipmap.get(),
            radius: self.radius.get(),
            continuous_corners: self.corners.get() == Corners::Continuous,
            ..MaskedLayerItem::default()
        }
    }

    /// The textures come with the picture, or are made here when the size
    /// or the scale changed since; moving the view only draws them
    /// elsewhere.
    fn paint_masked_layer(&self, painter: &mut Painter, picture: &Picture, image: &SkImage) {
        let item = self.layer_item(painter.scale());
        let key = layer_key(&item);
        let offset = painter.offset();
        if picture.layer_key == key {
            masked_layer::draw_masked_layer(painter.canvas(), &picture.layer, offset.x, offset.y, painter.opacity() as f32);
            return;
        }
        let composed_key = format!("{} {key}", image.unique_id());
        let mut composed = self.composed.borrow_mut();
        if composed.as_ref().is_none_or(|(existing, _)| *existing != composed_key) {
            *composed = Some((composed_key, masked_layer::render_masked_layer_textures(image, &item)));
        }
        let textures = &composed.as_ref().unwrap().1;
        masked_layer::draw_masked_layer(painter.canvas(), textures, offset.x, offset.y, painter.opacity() as f32);
    }
}

fn layer_key(item: &MaskedLayerItem) -> String {
    format!(
        "{:.6} {:.6} {:.4} {} {} {} {:.4} {}",
        item.width,
        item.height,
        item.scale,
        item.fill_mode as i32,
        i32::from(item.smooth),
        i32::from(item.mipmap),
        item.radius,
        i32::from(item.continuous_corners)
    )
}

impl View for ImageView {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    /// Once ready: the picture's size in logical pixels.
    fn size_hint(&self) -> SizeF {
        match self.picture.borrow().as_ref() {
            Some(picture) => SizeF::new(picture.width / picture.device_pixel_ratio, picture.height / picture.device_pixel_ratio),
            None => SizeF::default(),
        }
    }

    /// An unsnapped masked layer reaches into the pixels around the view.
    fn visual_rect(&self) -> RectF {
        let local = self.core.local_rect();
        if self.rendering.get() == Rendering::MaskedLayer { local.adjusted(-1.0, -1.0, 1.0, 1.0) } else { local }
    }

    fn layout(&self) {
        if let Some(window) = self.core.window() {
            self.load(window.scale());
        }
    }

    fn paint(&self, painter: &mut Painter) {
        let Some(picture) = self.picture.borrow().clone() else { return };
        let Some(image) = picture.image.clone() else { return };
        let fill_mode = self.fill_mode.get();
        if self.rendering.get() == Rendering::MaskedLayer && fill_mode != FillMode::Pad {
            self.paint_masked_layer(painter, &picture, &image);
            return;
        }
        let local = self.core.local_rect();
        let rect = painter.device_rect(local);
        if rect.width <= 0 || rect.height <= 0 {
            return;
        }
        // A picture turned a quarter is drawn upright into the rect turned
        // about its centre, then turned with the canvas.
        let turns = self.quarter_turns.get();
        let mut frame = rect;
        if turns % 2 != 0 {
            frame = crate::geometry::Rect::new(
                rect.x + (rect.width - rect.height) / 2,
                rect.y + (rect.height - rect.width) / 2,
                rect.height,
                rect.width,
            );
        }
        // The picture's aspect, from its own size: a decoded copy may be
        // rounded.
        let aspect_width = if picture.width > 0.0 { picture.width } else { f64::from(image.width()) };
        let aspect_height = if picture.height > 0.0 { picture.height } else { f64::from(image.height()) };
        let (box_width, box_height) = (f64::from(frame.width), f64::from(frame.height));
        let (width, height) = match fill_mode {
            FillMode::Stretch => (box_width, box_height),
            FillMode::PreserveAspectFit | FillMode::PreserveAspectCrop => {
                let fit = (box_width / aspect_width).min(box_height / aspect_height);
                let cover = (box_width / aspect_width).max(box_height / aspect_height);
                let factor = if fill_mode == FillMode::PreserveAspectFit { fit } else { cover };
                ((aspect_width * factor).round(), (aspect_height * factor).round())
            }
            FillMode::Pad => (
                (aspect_width / picture.device_pixel_ratio * painter.scale()).round(),
                (aspect_height / picture.device_pixel_ratio * painter.scale()).round(),
            ),
        };
        // Centred on whole device pixels.
        let x = f64::from(frame.x) + ((box_width - width) / 2.0).floor();
        let y = f64::from(frame.y) + ((box_height - height) / 2.0).floor();
        let target = skia_safe::Rect::from_xywh(x as f32, y as f32, width as f32, height as f32);

        painter.save();
        if self.radius.get() > 0.0 {
            painter.clip_rounded_rect(local, self.radius.get(), self.corners.get());
        } else {
            painter.clip(local);
        }
        if turns != 0 {
            let centre = skia_safe::Point::new(
                (f64::from(rect.x) + f64::from(rect.width) / 2.0) as f32,
                (f64::from(rect.y) + f64::from(rect.height) / 2.0) as f32,
            );
            painter.canvas().rotate(90.0 * f32::from(turns), Some(centre));
        }
        let mut paint = Paint::default();
        paint.set_alpha_f(painter.opacity() as f32);
        let shrinks = width < f64::from(image.width()) || height < f64::from(image.height());
        let sampling = if !self.smooth.get() {
            SamplingOptions::from(FilterMode::Nearest)
        } else if shrinks {
            SamplingOptions::new(FilterMode::Linear, MipmapMode::Linear)
        } else {
            SamplingOptions::from(FilterMode::Linear)
        };
        painter.canvas().draw_image_rect_with_sampling_options(&image, None, target, sampling, &paint);
        painter.restore();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;
    use std::time::Instant;

    use danphe_base::event_loop::EventLoop;

    use super::*;
    use crate::geometry::Color;
    use crate::test_input::TestInput;
    use crate::view::Container;
    use crate::window::Window;

    const RED: Color = Color::rgb(0xFF0000);
    const BLUE: Color = Color::rgb(0x0000FF);
    const WHITE: Color = Color::rgb(0xFFFFFF);

    pub(crate) fn near(a: Color, b: Color, tolerance: i32) -> bool {
        (i32::from(a.r) - i32::from(b.r)).abs() <= tolerance
            && (i32::from(a.g) - i32::from(b.g)).abs() <= tolerance
            && (i32::from(a.b) - i32::from(b.b)).abs() <= tolerance
    }

    /// A folder of the test's own, removed when it ends.
    pub(crate) struct Folder(pub PathBuf);

    impl Folder {
        pub(crate) fn new(name: &str) -> Folder {
            let path = std::env::temp_dir().join(format!("danphe-ui-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Folder(path)
        }

        pub(crate) fn path(&self, name: &str) -> String {
            self.0.join(name).to_string_lossy().into_owned()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Red on the left half, blue on the right, saved as a PNG.
    pub(crate) fn write_png(path: &str, width: i32, height: i32) -> String {
        let mut image = Image::new(width, height);
        for y in 0..height {
            for x in 0..width {
                image.set_pixel(x, y, if x < width / 2 { RED } else { BLUE });
            }
        }
        assert!(image.save_png(path));
        path.to_owned()
    }

    /// A window's pixels as the frame draws them.
    pub(crate) struct Grab(Image);

    impl Grab {
        pub(crate) fn of(window: &Window) -> Grab {
            let scale = window.scale();
            let image = TestInput::grab(window, scale);
            let mut out = Image::new(image.width(), image.height());
            let info = ImageInfo::new((image.width(), image.height()), ColorType::BGRA8888, AlphaType::Unpremul, None);
            let row_bytes = image.width() as usize * 4;
            // SAFETY: plain words viewed as their bytes.
            let bytes = unsafe { std::slice::from_raw_parts_mut(out.bits_mut().as_mut_ptr().cast::<u8>(), out.bits().len() * 4) };
            assert!(image.read_pixels(&info, bytes, row_bytes, (0, 0), skia_safe::image::CachingHint::Allow));
            Grab(out)
        }

        pub(crate) fn pixel(&self, x: i32, y: i32) -> Color {
            self.0.pixel(x, y)
        }

        pub(crate) fn width(&self) -> i32 {
            self.0.width()
        }
    }

    /// Turns the loop until no view loads, or five seconds pass.
    pub(crate) fn wait_for_loads(event_loop: &EventLoop, views: &[&Rc<ImageView>]) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while views.iter().any(|view| view.status() == Status::Loading) && Instant::now() < deadline {
            event_loop.turn(Some(Duration::from_millis(5)));
        }
        views.iter().all(|view| view.status() != Status::Loading)
    }

    struct Shown {
        window: Window,
        view: Rc<ImageView>,
    }

    fn show(path: &str, size: SizeF, mode: FillMode, scale: f64, set_up: impl FnOnce(&ImageView)) -> Shown {
        let window = Window::new();
        TestInput::set_scale(&window, scale);
        window.resize(size);
        window.set_background_color(Some(WHITE.into()));
        let view = ImageView::new("");
        view.set_fill_mode(mode);
        set_up(&view);
        view.set_source(path);
        window.set_content_view(view.clone());
        window.show();
        Grab::of(&window);
        Shown { window, view }
    }

    #[test]
    fn stretches_fits_crops_and_pads() {
        let event_loop = EventLoop::new().unwrap();
        let folder = Folder::new("image-view-modes");
        let path = write_png(&folder.path("halves.png"), 40, 20);
        let stretch = show(&path, SizeF::new(40.0, 20.0), FillMode::Stretch, 1.0, |_| {});
        assert!(wait_for_loads(&event_loop, &[&stretch.view]));
        assert_eq!(stretch.view.status(), Status::Ready);
        let image = Grab::of(&stretch.window);
        assert!(near(image.pixel(5, 10), RED, 6));
        assert!(near(image.pixel(35, 10), BLUE, 6));
        // A 40 × 20 picture in a 40 × 40 view: centred between white bands.
        let fit = show(&path, SizeF::new(40.0, 40.0), FillMode::PreserveAspectFit, 1.0, |_| {});
        assert!(wait_for_loads(&event_loop, &[&fit.view]));
        let image = Grab::of(&fit.window);
        assert!(near(image.pixel(5, 5), WHITE, 6));
        assert!(near(image.pixel(5, 20), RED, 6));
        assert!(near(image.pixel(35, 20), BLUE, 6));
        assert!(near(image.pixel(35, 35), WHITE, 6));
        // Scaled to 80 × 40 and cut to the middle: half red, half blue.
        let crop = show(&path, SizeF::new(40.0, 40.0), FillMode::PreserveAspectCrop, 1.0, |_| {});
        assert!(wait_for_loads(&event_loop, &[&crop.view]));
        let image = Grab::of(&crop.window);
        assert!(near(image.pixel(5, 5), RED, 6));
        assert!(near(image.pixel(35, 35), BLUE, 6));
        let pad = show(&path, SizeF::new(60.0, 60.0), FillMode::Pad, 1.0, |_| {});
        assert!(wait_for_loads(&event_loop, &[&pad.view]));
        let image = Grab::of(&pad.window);
        assert!(near(image.pixel(5, 30), WHITE, 6));
        assert!(near(image.pixel(15, 30), RED, 6));
        assert!(near(image.pixel(45, 30), BLUE, 6));
        assert!(near(image.pixel(30, 15), WHITE, 6));
        assert_eq!(pad.view.size_hint(), SizeF::new(40.0, 20.0));
    }

    #[test]
    fn decodes_at_the_device_size() {
        let event_loop = EventLoop::new().unwrap();
        let folder = Folder::new("image-view-device");
        let path = write_png(&folder.path("large.png"), 400, 200);
        let shown = show(&path, SizeF::new(40.0, 20.0), FillMode::Stretch, 1.5, |_| {});
        assert!(wait_for_loads(&event_loop, &[&shown.view]));
        let image = Grab::of(&shown.window);
        assert_eq!(image.width(), 60);
        assert!(near(image.pixel(10, 15), RED, 6));
        assert!(near(image.pixel(50, 15), BLUE, 6));
    }

    #[test]
    fn reports_status() {
        let event_loop = EventLoop::new().unwrap();
        let folder = Folder::new("image-view-status");
        let seen = Rc::new(RefCell::new(Vec::new()));
        let into = seen.clone();
        let missing = show(&folder.path("missing.png"), SizeF::new(20.0, 20.0), FillMode::Stretch, 1.0, move |view| {
            view.set_on_status_changed(move |status| into.borrow_mut().push(status));
        });
        assert!(wait_for_loads(&event_loop, &[&missing.view]));
        assert_eq!(missing.view.status(), Status::Error);
        assert_eq!(*seen.borrow(), [Status::Loading, Status::Error]);
        missing.view.set_source("");
        assert_eq!(missing.view.status(), Status::Null);
    }

    // A file written over under the same name, as a service that keeps one
    // copy per account does, shows its new picture when it is set again.
    #[test]
    fn decodes_a_file_written_over_again() {
        let event_loop = EventLoop::new().unwrap();
        let folder = Folder::new("image-view-over");
        let path = write_png(&folder.path("written-over.png"), 40, 20);
        let shown = show(&path, SizeF::new(60.0, 60.0), FillMode::Pad, 1.0, |_| {});
        assert!(wait_for_loads(&event_loop, &[&shown.view]));
        assert_eq!(shown.view.size_hint(), SizeF::new(40.0, 20.0));
        shown.view.set_source(&path);
        assert_eq!(shown.view.status(), Status::Ready);
        std::thread::sleep(Duration::from_millis(10));
        write_png(&path, 20, 40);
        shown.view.set_source(&path);
        // The old picture stays while the new one decodes.
        assert_eq!(shown.view.status(), Status::Ready);
        let deadline = Instant::now() + Duration::from_secs(5);
        while shown.view.size_hint() != SizeF::new(20.0, 40.0) && Instant::now() < deadline {
            Grab::of(&shown.window);
            event_loop.turn(Some(Duration::from_millis(5)));
        }
        assert_eq!(shown.view.size_hint(), SizeF::new(20.0, 40.0));
        let image = Grab::of(&shown.window);
        assert!(near(image.pixel(25, 15), RED, 6));
        assert!(near(image.pixel(35, 15), BLUE, 6));
        assert!(near(image.pixel(10, 30), WHITE, 6));
    }

    #[test]
    fn cuts_to_rounded_corners() {
        let event_loop = EventLoop::new().unwrap();
        let folder = Folder::new("image-view-corners");
        let path = write_png(&folder.path("corners.png"), 40, 40);
        let shown = show(&path, SizeF::new(40.0, 40.0), FillMode::Stretch, 1.0, |view| {
            view.set_corner_radius(12.0, Corners::Circular)
        });
        assert!(wait_for_loads(&event_loop, &[&shown.view]));
        let image = Grab::of(&shown.window);
        assert!(near(image.pixel(0, 0), WHITE, 6));
        assert!(near(image.pixel(39, 39), WHITE, 6));
        assert!(near(image.pixel(12, 20), RED, 6));
    }

    #[test]
    fn shows_pixels() {
        let _event_loop = EventLoop::new().unwrap();
        // Half-transparent red, straight and premultiplied.
        let window = Window::new();
        window.resize(SizeF::new(20.0, 10.0));
        window.set_background_color(Some(WHITE.into()));
        let content = Container::new();
        let straight = ImageView::new("");
        straight.core().set_geometry(RectF::new(0.0, 0.0, 10.0, 10.0));
        let premultiplied = ImageView::new("");
        premultiplied.core().set_geometry(RectF::new(10.0, 0.0, 10.0, 10.0));
        straight.set_pixels(10, 10, &[0x80FF0000; 100], 40, false, 1.0);
        premultiplied.set_pixels(10, 10, &[0x80800000; 100], 40, true, 1.0);
        assert_eq!(straight.status(), Status::Ready);
        content.core().add_child(straight);
        content.core().add_child(premultiplied);
        window.set_content_view(content);
        window.show();
        let image = Grab::of(&window);
        let pink = Color::rgb(0xFF7F7F);
        assert!(near(image.pixel(5, 5), pink, 3));
        assert!(near(image.pixel(15, 5), pink, 3));
    }

    fn data(name: &str) -> String {
        format!("{}/tests/data/images/{name}", env!("CARGO_MANIFEST_DIR"))
    }

    #[test]
    fn reads_other_formats() {
        let event_loop = EventLoop::new().unwrap();
        for name in ["halves.webp", "halves.tif", "halves.jxl"] {
            let path = data(name);
            let shown = show(&path, SizeF::new(40.0, 20.0), FillMode::Stretch, 1.0, |_| {});
            assert!(wait_for_loads(&event_loop, &[&shown.view]), "{name}");
            let library = match name {
                "halves.webp" => crate::codecs::webp::WebP::get().is_some(),
                "halves.tif" => crate::codecs::tiff::Tiff::get().is_some(),
                _ => crate::codecs::jxl::Jxl::get().is_some(),
            };
            if !library {
                eprintln!("skipped {name}: its library is missing");
                continue;
            }
            assert_eq!(shown.view.status(), Status::Ready, "{name}");
            let image = Grab::of(&shown.window);
            assert!(near(image.pixel(5, 10), RED, 6), "{name}");
            assert!(near(image.pixel(35, 10), BLUE, 6), "{name}");
        }
    }

    #[test]
    fn turns_by_exif_only_when_asked() {
        let event_loop = EventLoop::new().unwrap();
        let path = data("turned.jpg");
        let plain = show(&path, SizeF::new(40.0, 40.0), FillMode::Pad, 1.0, |_| {});
        assert!(wait_for_loads(&event_loop, &[&plain.view]));
        assert_eq!(plain.view.size_hint(), SizeF::new(40.0, 20.0));
        let turned = show(&path, SizeF::new(40.0, 40.0), FillMode::Pad, 1.0, |view| view.set_auto_transform(true));
        assert!(wait_for_loads(&event_loop, &[&turned.view]));
        assert_eq!(turned.view.size_hint(), SizeF::new(20.0, 40.0));
        // Turned clockwise, the left half goes to the top.
        let image = Grab::of(&turned.window);
        assert!(near(image.pixel(20, 8), RED, 30));
        assert!(near(image.pixel(20, 32), BLUE, 30));
    }

    #[test]
    fn shares_the_freedesktop_thumbnail_cache() {
        let event_loop = EventLoop::new().unwrap();
        let folder = Folder::new("thumbnail-test");
        let path = write_png(&folder.path("a b[1].png"), 300, 150);
        let uri = thumbnail_cache::file_uri(&path);
        let home = format!("{}/.cache/thumbnails", danphe_base::paths::home());
        let cached = format!("{home}/large/{}.png", thumbnail_cache::md5_hex(uri.as_bytes()));
        let _ = std::fs::remove_file(&cached);
        let shown = show(&path, SizeF::new(200.0, 100.0), FillMode::PreserveAspectCrop, 1.0, |view| view.set_thumbnail(true));
        assert!(wait_for_loads(&event_loop, &[&shown.view]));
        assert_eq!(shown.view.status(), Status::Ready);
        let info = std::fs::metadata(&cached).expect("a cached thumbnail");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(info.permissions().mode() & 0o777, 0o600);
        // The largest flavour that holds 200 is 256, and the picture keeps
        // its aspect.
        assert_eq!(shown.view.size_hint(), SizeF::new(256.0, 128.0));
        let _ = std::fs::remove_file(&cached);

        let broken = folder.path("broken.png");
        std::fs::write(&broken, "not an image").unwrap();
        let uri = thumbnail_cache::file_uri(&broken);
        let marker = format!("{home}/fail/danphe/{}.png", thumbnail_cache::md5_hex(uri.as_bytes()));
        let _ = std::fs::remove_file(&marker);
        let failed = show(&broken, SizeF::new(100.0, 100.0), FillMode::Stretch, 1.0, |view| view.set_thumbnail(true));
        assert!(wait_for_loads(&event_loop, &[&failed.view]));
        assert_eq!(failed.view.status(), Status::Error);
        assert!(std::path::Path::new(&marker).exists());
        let _ = std::fs::remove_file(&marker);
    }

    #[test]
    fn draws_as_a_masked_layer() {
        let _event_loop = EventLoop::new().unwrap();
        // Reference pixels of the wallpaper selection's picture (mipmapped
        // and smooth, masked through layers by a rounded rectangle of radius
        // 12 with continuous corners) showing this picture at 150%.
        let pixels: Vec<u32> = (0..256 * 160).map(|i| if i % 256 < 128 { 0xFFE6281E } else { 0xFF143CDC }).collect();
        let window = Window::new();
        TestInput::set_scale(&window, 1.5);
        window.resize(SizeF::new(300.0, 200.0));
        window.set_background_color(Some(WHITE.into()));
        let content = Container::new();
        let view = ImageView::new("");
        // The item as the wallpaper selection anchors it, 0.375 / dpr down
        // and right.
        view.core().set_geometry(RectF::new(30.1666 + 4.0 + 0.25, 40.5 + 4.0 + 0.25, 128.75 - 8.0, 80.333 - 8.0));
        view.set_fill_mode(FillMode::PreserveAspectCrop);
        view.set_mipmap(true);
        view.set_corner_radius(12.0, Corners::Continuous);
        view.set_rendering(Rendering::MaskedLayer);
        view.set_pixels(256, 160, &pixels, 256 * 4, false, 1.0);
        content.core().add_child(view);
        window.set_content_view(content);
        window.show();
        let image = Grab::of(&window);
        let expected = [
            (52, 100, 0xE6281F),
            (53, 100, 0xE6281E),
            (142, 100, 0x4538B0),
            (143, 100, 0x173CD9),
            (231, 100, 0x1B42DD),
            (232, 100, 0x3255E0),
            (233, 100, 0xFFFFFF),
            (140, 67, 0xE62A20),
            (140, 68, 0xE6281E),
            (140, 174, 0xEF756F),
            (140, 175, 0xFFFFFF),
            (52, 68, 0xFFFFFF),
            (54, 70, 0xFFFFFF),
            (60, 75, 0xE6281E),
            (230, 174, 0xFFFFFF),
            (225, 170, 0x5572E6),
            (52, 175, 0xFFFFFF),
        ];
        for (x, y, rgb) in expected {
            let got = image.pixel(x, y);
            assert!(near(got, Color::rgb(rgb), 2), "{x},{y} {:08x}", got.argb());
        }
    }

    #[test]
    fn shows_pictures_that_finish_together_together() {
        // Results arriving within a refresh of one another reach the views in
        // one turn of the loop, so they show in the same frame.
        let event_loop = EventLoop::new().unwrap();
        let folder = Folder::new("image-view-together");
        let window = Window::new();
        window.resize(SizeF::new(240.0, 40.0));
        let content = Container::new();
        let ready_at = Rc::new(RefCell::new(vec![None; 6]));
        let mut views = Vec::new();
        for i in 0..6 {
            let path = write_png(&folder.path(&format!("together{i}.png")), 400, 200);
            let view = ImageView::new("");
            view.core().set_geometry(RectF::new(f64::from(i) * 40.0, 0.0, 40.0, 20.0));
            let into = ready_at.clone();
            view.set_on_status_changed(move |status| {
                if status == Status::Ready {
                    into.borrow_mut()[i as usize] = Some(Instant::now());
                }
            });
            view.set_source(&path);
            content.core().add_child(view.clone());
            views.push(view);
        }
        window.set_content_view(content);
        window.show();
        Grab::of(&window);
        assert!(wait_for_loads(&event_loop, &views.iter().collect::<Vec<_>>()));
        let times: Vec<Instant> = ready_at.borrow().iter().map(|time| time.unwrap()).collect();
        let spread = times.iter().max().unwrap().duration_since(*times.iter().min().unwrap());
        assert!(spread < Duration::from_millis(1), "{spread:?}");
    }

    #[test]
    fn draws_svg_as_the_icon_loader_does() {
        let event_loop = EventLoop::new().unwrap();
        let folder = Folder::new("image-view-svg");
        // Style sheet classes, as theme icons use them.
        let path = folder.path("styled.svg");
        std::fs::write(
            &path,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\"><style>.plate{fill:#ff0000}</style><rect class=\"plate\" width=\"16\" height=\"16\"/></svg>",
        )
        .unwrap();
        let shown = show(&path, SizeF::new(32.0, 32.0), FillMode::PreserveAspectFit, 1.0, |_| {});
        assert!(wait_for_loads(&event_loop, &[&shown.view]));
        assert!(near(Grab::of(&shown.window).pixel(16, 16), RED, 6));
    }
}

#[cfg(test)]
mod painter_tests {
    use danphe_base::event_loop::EventLoop;

    use super::tests::{Grab, near};
    use super::*;
    use crate::geometry::Color;
    use crate::test_input::TestInput;
    use crate::window::Window;

    struct ImagePainter {
        core: ViewCore,
        image: Image,
    }

    impl View for ImagePainter {
        fn core(&self) -> &ViewCore {
            &self.core
        }

        fn paint(&self, painter: &mut Painter) {
            if let Some(image) = self.image.to_sk_image() {
                painter.draw_image(&image, RectF::new(10.0, 10.0, 20.0, 20.0));
            }
        }
    }

    #[test]
    fn painter_scales_images_into_rects() {
        let _event_loop = EventLoop::new().unwrap();
        let mut picture = Image::new(44, 44);
        for y in 0..44 {
            for x in 0..44 {
                picture.set_pixel(x, y, if x < 22 { Color::rgb(0xFF0000) } else { Color::rgb(0x0000FF) });
            }
        }
        let window = Window::new();
        TestInput::set_scale(&window, 2.0);
        window.resize(SizeF::new(40.0, 40.0));
        window.set_background_color(Some(Color::WHITE.into()));
        window.set_content_view(new_view(|core| ImagePainter { core, image: picture }));
        window.show();
        let image = Grab::of(&window);
        assert!(near(image.pixel(19, 19), Color::WHITE, 6));
        assert!(near(image.pixel(24, 40), Color::rgb(0xFF0000), 6));
        assert!(near(image.pixel(56, 40), Color::rgb(0x0000FF), 6));
        assert!(near(image.pixel(61, 61), Color::WHITE, 6));
    }
}
