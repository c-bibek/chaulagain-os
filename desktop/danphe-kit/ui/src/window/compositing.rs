// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! How a window composites its views: layered and transformed views are
//! painted into textures of their own and drawn from them, and a frame
//! repaints only what changed since the frame its buffer shows.
//!
//! Damage is kept in the window's device pixels at its scale. A view that
//! changes damages where it is before the change ([`ViewCore::invalidate`])
//! and, once the frame collects it, where it is then. A layered view's
//! texture keeps what its subtree painted until something in it changes:
//! opacity, transform and moves by whole device pixels cost no repaint.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::{Rc, Weak};

use skia_safe::{self as sk, IRect, Matrix, Region, RoundOut, region::RegionOp};

use super::WindowInner;
use crate::geometry::{PointF, Rect, RectF, SizeF};
use crate::painter::{Corners, Painter};
use crate::view::{BackdropArea, View, ViewCore};

// Frames whose damage is kept for buffer age; older buffers repaint whole.
const DAMAGE_HISTORY: usize = 4;
// Past this many rects a region clips as its bounds, which is cheaper to draw.
const MAXIMUM_DAMAGE_RECTS: usize = 16;

/// A layered view's texture: the view and its children painted
/// untransformed.
pub(crate) struct Layer {
    pub(crate) surface: Option<sk::Surface>,
    // Where the texture sits untransformed, in window device pixels, and
    // where the view was then, untransformed, in logical pixels.
    bounds: IRect,
    position: PointF,
    // Window device pixels, untransformed, whose texture content is stale.
    damage: Region,
    repaint_all: bool,
    // Moves of texture content asked for since the last frame, in order.
    scrolls: Vec<Scroll>,
}

impl Default for Layer {
    fn default() -> Self {
        Layer {
            surface: None,
            bounds: IRect::new_empty(),
            position: PointF::default(),
            damage: Region::new(),
            repaint_all: true,
            scrolls: Vec::new(),
        }
    }
}

// Window device pixels, untransformed, and whole-pixel offsets.
#[derive(Copy, Clone)]
struct Scroll {
    rect: IRect,
    dx: i32,
    dy: i32,
}

/// What changed in the window since the last presented frame.
pub(crate) struct FrameDamage {
    pending: Region,
    full: bool,
    // What each of the last presented frames changed, newest first.
    history: VecDeque<Region>,
}

impl Default for FrameDamage {
    fn default() -> Self {
        FrameDamage { pending: Region::new(), full: true, history: VecDeque::new() }
    }
}

fn intersection(a: IRect, b: IRect) -> IRect {
    IRect::intersect(&a, &b).unwrap_or_default()
}

fn round_out(rect: sk::Rect) -> IRect {
    RoundOut::<IRect>::round_out(&rect)
}

fn to_irect(rect: Rect) -> IRect {
    IRect::from_xywh(rect.x, rect.y, rect.width, rect.height)
}

thread_local! {
    // Kept from frame to frame for raster repaints.
    static SCRATCH: RefCell<Option<sk::Surface>> = const { RefCell::new(None) };
}

// Repaints the target inside the clip; `paint` culls by the region it gets.
// The GPU clips. The raster backend antialiases edges a clip of many parts
// crosses differently, so it paints aside, clipped to the parts' bounds
// alone, and copies the clip in, to match full repaints. The scratch reaches
// from the origin: shaders evaluated at other coordinates differ by a level.
fn repaint(target: &sk::Canvas, clip: &Region, paint: impl FnOnce(&sk::Canvas)) {
    if clip.is_empty() {
        return;
    }
    if target.recording_context().is_some() {
        target.save();
        target.clip_region(clip, None);
        paint(target);
        target.restore();
        return;
    }
    let bounds = *clip.bounds();
    let properties = target.base_props();
    let info = target.image_info();
    // Out of its slot while in use: a paint that repaints in turn makes its own.
    let mut scratch = SCRATCH.with(|slot| slot.borrow_mut().take());
    let fits = scratch.as_ref().is_some_and(|surface| {
        surface.width() >= bounds.right
            && surface.height() >= bounds.bottom
            && surface.image_info().color_type() == info.color_type()
            && surface.image_info().alpha_type() == info.alpha_type()
            && *surface.props() == properties
    });
    if !fits {
        let dimensions = (info.width().max(bounds.right), info.height().max(bounds.bottom));
        scratch = sk::surfaces::raster(&info.with_dimensions(dimensions), None, Some(&properties));
    }
    let Some(mut surface) = scratch else { return };
    {
        let canvas = surface.canvas();
        canvas.save();
        canvas.clip_irect(bounds, None);
        paint(canvas);
        canvas.restore();
    }
    let mut copy = sk::Paint::default();
    copy.set_blend_mode(sk::BlendMode::Src);
    target.save();
    target.clip_region(clip, None);
    target.draw_image(surface.image_snapshot(), (0, 0), Some(&copy));
    target.restore();
    SCRATCH.with(|slot| *slot.borrow_mut() = Some(surface));
}

// The device pixels a logical rect touches, and one more for antialiasing.
fn device_bounds(rect: RectF, scale: f64) -> IRect {
    IRect::new(
        (rect.x * scale).floor() as i32 - 1,
        (rect.y * scale).floor() as i32 - 1,
        (rect.right() * scale).ceil() as i32 + 1,
        (rect.bottom() * scale).ceil() as i32 + 1,
    )
}

// As Painter::clip() rounds it.
fn clip_bounds(core: &ViewCore, position: PointF, scale: f64) -> IRect {
    let geometry = core.geometry();
    IRect::new(
        (position.x * scale).round() as i32,
        (position.y * scale).round() as i32,
        ((position.x + geometry.width) * scale).round() as i32,
        ((position.y + geometry.height) * scale).round() as i32,
    )
}

fn layer_matrix(core: &ViewCore, position: PointF, scale: f64) -> Matrix {
    let transform = core.transform();
    // Exact, where going through the centre in floats could land a hair
    // short. Whole device pixels, so a texture at rest lands on the pixels
    // it was drawn for.
    if transform.scale == 1.0 {
        return Matrix::translate((
            (transform.translation.x * scale).round() as f32,
            (transform.translation.y * scale).round() as f32,
        ));
    }
    // A scaled texture is filtered anyway: it moves by fractions of a pixel too.
    let dx = transform.translation.x * scale;
    let dy = transform.translation.y * scale;
    let geometry = core.geometry();
    let centre_x = (position.x + geometry.width / 2.0) * scale;
    let centre_y = (position.y + geometry.height / 2.0) * scale;
    let mut matrix = Matrix::translate(((centre_x + dx) as f32, (centre_y + dy) as f32));
    matrix.pre_scale((transform.scale as f32, transform.scale as f32), None);
    matrix.pre_translate(((-centre_x) as f32, (-centre_y) as f32));
    matrix
}

// The view's untransformed position in the window, as its layer is laid out.
fn untransformed_position(core: &ViewCore) -> PointF {
    let mut position = core.geometry().top_left();
    let mut parent = core.parent();
    while let Some(ancestor) = parent {
        position += ancestor.core().geometry().top_left();
        parent = ancestor.core().parent();
    }
    position
}

fn untransformed_device_rect(core: &ViewCore, rect: RectF, scale: f64) -> sk::Rect {
    let position = untransformed_position(core);
    sk::Rect::from_xywh(
        ((position.x + rect.x) * scale) as f32,
        ((position.y + rect.y) * scale) as f32,
        (rect.width * scale) as f32,
        (rect.height * scale) as f32,
    )
}

fn same_context(a: Option<sk::gpu::RecordingContext>, b: Option<sk::gpu::RecordingContext>) -> bool {
    let id = |context: Option<sk::gpu::RecordingContext>| {
        context.and_then(|mut context| context.as_direct_context()).map(|context| context.id())
    };
    match (&a, &b) {
        (None, None) => true,
        (Some(_), Some(_)) => id(a) == id(b),
        _ => false,
    }
}

// Layered views' backdrops, kept apart from the views.
#[derive(Clone)]
struct Backdrop {
    areas: Vec<BackdropArea>,
    blur: f64,
    saturation: f64,
}

thread_local! {
    static BACKDROPS: RefCell<Vec<(Weak<dyn View>, Backdrop)>> = const { RefCell::new(Vec::new()) };
}

fn is_view(entry: &Weak<dyn View>, view: &Rc<dyn View>) -> bool {
    std::ptr::addr_eq(entry.as_ptr(), Rc::as_ptr(view))
}

/// Sets or clears the view's backdrop; true when it changed.
pub(crate) fn set_backdrop(view: &Rc<dyn View>, areas: &[BackdropArea], blur: f64, saturation: f64) -> bool {
    BACKDROPS.with(|table| {
        let mut table = table.borrow_mut();
        table.retain(|(entry, _)| entry.strong_count() > 0);
        let found = table.iter().position(|(entry, _)| is_view(entry, view));
        if areas.is_empty() || blur <= 0.0 {
            match found {
                Some(index) => {
                    table.remove(index);
                    true
                }
                None => false,
            }
        } else {
            let backdrop = Backdrop { areas: areas.to_vec(), blur, saturation };
            match found {
                Some(index) => {
                    let old = &table[index].1;
                    if old.areas == backdrop.areas && old.blur == blur && old.saturation == saturation {
                        return false;
                    }
                    table[index].1 = backdrop;
                }
                None => table.push((Rc::downgrade(view), backdrop)),
            }
            true
        }
    })
}

fn backdrop_of(view: &Rc<dyn View>) -> Option<Backdrop> {
    BACKDROPS.with(|table| {
        let table = table.borrow();
        table.iter().find(|(entry, _)| is_view(entry, view)).map(|(_, backdrop)| backdrop.clone())
    })
}

/// Whether a view of the window has a backdrop.
pub(crate) fn window_has_backdrop(window: &WindowInner) -> bool {
    BACKDROPS.with(|table| {
        table.borrow().iter().any(|(entry, _)| {
            entry.upgrade().and_then(|view| view.core().window_inner()).is_some_and(|inner| std::ptr::eq(&*inner, window))
        })
    })
}

// How far, in device pixels, the blur of a backdrop reaches past its area.
fn backdrop_reach(backdrop: &Backdrop, scale: f64) -> i32 {
    (3.0 * backdrop.blur * scale / 2.0).ceil() as i32 + 1
}

fn shown_in_window(view: &Rc<dyn View>, window: &WindowInner) -> bool {
    let mut current = Some(view.clone());
    while let Some(ancestor) = current {
        if !ancestor.core().is_visible() || ancestor.core().opacity() <= 0.0 {
            return false;
        }
        current = ancestor.core().parent();
    }
    view.core().window_inner().is_some_and(|inner| std::ptr::eq(&*inner, window))
}

// What a change in the region does to the backdrops over it: each one it
// reaches is blurred again whole, from what lies around it as far as its
// blur reaches, which is painted again too.
fn grow_for_backdrops(region: &mut Region, window: &WindowInner, scale: f64) {
    if region.is_empty() {
        return;
    }
    let entries: Vec<(Rc<dyn View>, Backdrop)> = BACKDROPS.with(|table| {
        table.borrow().iter().filter_map(|(entry, backdrop)| entry.upgrade().map(|view| (view, backdrop.clone()))).collect()
    });
    for (view, backdrop) in entries {
        if !view.core().is_layered() || !shown_in_window(&view, window) {
            continue;
        }
        let reach = backdrop_reach(&backdrop, scale);
        for area in &backdrop.areas {
            let around = round_out(untransformed_device_rect(view.core(), area.rect, scale)).with_outset((reach, reach));
            if region.intersects_rect(around) {
                region.op_rect(around, RegionOp::Union);
            }
        }
    }
}

// Blurs what the canvas holds under the view's backdrop areas, the view at
// `position` (logical) and composited through `matrix`.
fn paint_backdrop(canvas: &sk::Canvas, backdrop: &Backdrop, matrix: &Matrix, position: PointF, scale: f64, opacity: f32) {
    let sigma = (backdrop.blur * scale / 2.0) as f32;
    let Some(mut filter) = sk::image_filters::blur((sigma, sigma), sk::TileMode::Clamp, None, None) else { return };
    if backdrop.saturation != 1.0 {
        let mut saturate = sk::ColorMatrix::default();
        saturate.set_saturation(backdrop.saturation.max(0.0) as f32);
        match sk::image_filters::color_filter(sk::color_filters::matrix(&saturate, None), filter.clone(), None) {
            Some(saturated) => filter = saturated,
            None => return,
        }
    }
    let mut replace = sk::Paint::default();
    // Shown in part as the view fades.
    if opacity < 1.0 {
        replace.set_alpha_f(opacity);
    } else {
        replace.set_blend_mode(sk::BlendMode::Src);
    }
    for area in &backdrop.areas {
        let (rect, _) = matrix.map_rect(sk::Rect::from_xywh(
            ((position.x + area.rect.x) * scale) as f32,
            ((position.y + area.rect.y) * scale) as f32,
            (area.rect.width * scale) as f32,
            (area.rect.height * scale) as f32,
        ));
        let radius = (area.radius * scale) as f32;
        canvas.save();
        canvas.clip_rrect(sk::RRect::new_rect_xy(rect, radius, radius), sk::ClipOp::Intersect, true);
        canvas.save_layer(&sk::canvas::SaveLayerRec::default().paint(&replace).backdrop(&filter));
        canvas.restore();
        canvas.restore();
    }
}

// How much larger the buffer is than the window at its scale: 1 but for a
// window composed at another scale.
fn composition(canvas: &sk::Canvas, size: SizeF, scale: f64) -> f64 {
    let width = (size.width * scale).round();
    if width <= 0.0 {
        return 1.0;
    }
    let ratio = f64::from(canvas.image_info().width()) / width;
    if (ratio - 1.0).abs() < 1e-3 { 1.0 } else { ratio }
}

// The buffer pixels a region of window pixels touches, and one more for
// the filtering.
fn composed_region(region: &Region, ratio: f64, buffer: IRect) -> Region {
    let mut composed = Region::new();
    let mut it = sk::region::Iterator::new(region);
    while !it.is_done() {
        let rect = *it.rect();
        let scaled = IRect::new(
            (f64::from(rect.left) * ratio).floor() as i32 - 1,
            (f64::from(rect.top) * ratio).floor() as i32 - 1,
            (f64::from(rect.right) * ratio).ceil() as i32 + 1,
            (f64::from(rect.bottom) * ratio).ceil() as i32 + 1,
        );
        composed.op_rect(intersection(scaled, buffer), RegionOp::Union);
        it.next();
    }
    composed
}

fn region_rects(region: &Region) -> Vec<Rect> {
    let mut rects = Vec::new();
    let mut it = sk::region::Iterator::new(region);
    while !it.is_done() {
        let rect = *it.rect();
        rects.push(Rect::new(rect.left, rect.top, rect.width(), rect.height()));
        it.next();
    }
    rects
}

/// Paints `view` and its children, in its parent's coordinates: a layered
/// view from its texture, as last updated, the rest directly. Culls what
/// lies outside the region, in the target's device pixels.
pub(crate) fn paint_tree(view: &Rc<dyn View>, painter: &mut Painter, region: Option<&Region>) {
    let core = view.core();
    if !core.is_visible() || core.opacity() <= 0.0 {
        return;
    }
    let layer = core.layer.borrow().as_ref().map(|layer| (layer.surface.clone(), layer.bounds));
    let Some((surface, bounds)) = layer else {
        painter.save();
        painter.multiply_opacity(core.opacity());
        paint_content(view, painter, region);
        painter.restore();
        return;
    };
    let Some(mut surface) = surface else { return };
    if bounds.is_empty() {
        return;
    }
    let scale = painter.scale();
    let position = painter.offset() + core.geometry().top_left();
    let matrix = layer_matrix(core, position, scale);
    if let Some(region) = region {
        let placed = round_out(matrix.map_rect(sk::Rect::from_irect(bounds)).0).with_outset((1, 1));
        if !region.intersects_rect(placed) {
            return;
        }
    }
    let canvas = painter.canvas();
    let opacity = (painter.opacity() * core.opacity()) as f32;
    let mut paint = sk::Paint::default();
    paint.set_alpha_f(opacity);
    if let Some(backdrop) = backdrop_of(view) {
        paint_backdrop(canvas, &backdrop, &matrix, position, scale, opacity);
    }
    canvas.save();
    canvas.concat(&matrix);
    // At rest the texture lands pixel for pixel; scaled, or composed into a
    // buffer at another scale, it filters.
    let exact = core.transform().scale == 1.0 && canvas.local_to_device_as_3x3().is_translate();
    let sampling = if exact {
        sk::SamplingOptions::default()
    } else {
        sk::SamplingOptions::new(sk::FilterMode::Linear, sk::MipmapMode::None)
    };
    // The texture may be larger than what it holds; filtering stays inside.
    let constraint = if exact { sk::canvas::SrcRectConstraint::Fast } else { sk::canvas::SrcRectConstraint::Strict };
    let source = sk::Rect::from_wh(bounds.width() as f32, bounds.height() as f32);
    canvas.draw_image_rect_with_sampling_options(
        surface.image_snapshot(),
        Some((&source, constraint)),
        sk::Rect::from_irect(bounds),
        sampling,
        &paint,
    );
    canvas.restore();
}

/// The view and its children as painted into its layer: the view at the
/// painter's offset plus its position, clipped as it clips its children.
pub(crate) fn paint_content(view: &Rc<dyn View>, painter: &mut Painter, region: Option<&Region>) {
    let core = view.core();
    painter.save();
    painter.translate(core.geometry().top_left());
    if core.clips_children() {
        if let Some(region) = region {
            if !region.intersects_rect(to_irect(painter.device_rect(core.local_rect()))) {
                painter.restore();
                return;
            }
        }
        let radius = core.child_clip_radius();
        if radius > 0.0 {
            painter.clip_rounded_rect(core.local_rect(), radius, Corners::Circular);
        } else {
            painter.clip(core.local_rect());
        }
    }
    if region.is_none_or(|region| region.intersects_rect(to_irect(painter.device_rect(view.visual_rect())).with_outset((1, 1)))) {
        view.paint(painter);
    }
    for child in core.children() {
        paint_tree(&child, painter, region);
    }
    painter.restore();
}

/// A chain of buffers taken in turn, as a window without a compositor
/// presents into for tests, so frames repaint what changed since the
/// buffer's last frame as on screen.
#[derive(Default)]
pub(crate) struct BufferChain {
    buffers: [Vec<u8>; 3],
    ages: [i32; 3],
    size: (i32, i32),
    next: usize,
    presented: Option<usize>,
}

impl BufferChain {
    fn info(&self) -> sk::ImageInfo {
        sk::ImageInfo::new(self.size, sk::ColorType::BGRA8888, sk::AlphaType::Premul, None)
    }

    fn present(&mut self, width: i32, height: i32, paint: impl FnOnce(&sk::Canvas, i32)) -> bool {
        if width <= 0 || height <= 0 {
            return false;
        }
        if (width, height) != self.size {
            self.size = (width, height);
            for buffer in &mut self.buffers {
                *buffer = vec![0; width as usize * height as usize * 4];
            }
            self.ages = [0; 3];
        }
        let index = self.next;
        self.next = (self.next + 1) % self.buffers.len();
        let info = self.info();
        let properties = crate::text::TextContext::current().surface_props(true);
        let age = self.ages[index];
        {
            let Some(canvas) = sk::Canvas::from_raster_direct(&info, &mut self.buffers[index][..], width as usize * 4, Some(&properties))
            else {
                return false;
            };
            paint(&canvas, age);
        }
        for age in &mut self.ages {
            if *age > 0 {
                *age += 1;
            }
        }
        self.ages[index] = 1;
        self.presented = Some(index);
        true
    }

    fn presented_image(&self) -> Option<sk::Image> {
        let index = self.presented?;
        let data = sk::Data::new_copy(&self.buffers[index]);
        sk::images::raster_from_data(&self.info(), data, self.size.0 as usize * 4)
    }
}

impl WindowInner {
    fn device_size(&self) -> IRect {
        let size = self.size.get();
        let scale = self.scale.get();
        IRect::from_wh((size.width * scale).round() as i32, (size.height * scale).round() as i32)
    }

    fn root_views(&self) -> Vec<Rc<dyn View>> {
        let content = self.content.borrow().clone();
        let overlay = self.overlay.borrow().clone();
        [content, overlay, self.tool_tip_view()].into_iter().flatten().collect()
    }

    // Everything the view and its children paint, untransformed, in window
    // device pixels, from the view's parent at `origin` (logical); through
    // the transforms of layered views under it, as drawn or as they will be.
    fn subtree_rect(&self, view: &Rc<dyn View>, origin: PointF, painted: bool) -> IRect {
        let core = view.core();
        if !core.is_visible() || core.opacity() <= 0.0 {
            return IRect::new_empty();
        }
        let scale = self.scale.get();
        let position = origin + core.geometry().top_left();
        let visual = view.visual_rect();
        let mut rect =
            device_bounds(RectF::new(position.x + visual.x, position.y + visual.y, visual.width, visual.height), scale);
        for child in core.children() {
            rect = IRect::join(&rect, &self.placed_rect(&child, position, painted));
        }
        // An opaque texture holds the view's rect and nothing around it.
        if core.clips_children() || (core.opaque_layer.get() && core.needs_layer()) {
            rect = intersection(rect, clip_bounds(core, position, scale));
        }
        rect
    }

    // As subtree_rect(), through the view's own transform when layered.
    fn placed_rect(&self, view: &Rc<dyn View>, origin: PointF, painted: bool) -> IRect {
        let rect = self.subtree_rect(view, origin, painted);
        if rect.is_empty() || !view.core().is_composited(painted) {
            return rect;
        }
        self.map_through_transform(view.core(), rect, origin + view.core().geometry().top_left())
    }

    fn map_through_transform(&self, core: &ViewCore, rect: IRect, position: PointF) -> IRect {
        let matrix = layer_matrix(core, position, self.scale.get());
        if core.transform().scale == 1.0 {
            return rect.with_offset((matrix.translate_x() as i32, matrix.translate_y() as i32));
        }
        // Filtering reaches a pixel beyond the scaled edge.
        round_out(matrix.map_rect(sk::Rect::from_irect(rect)).0).with_outset((1, 1))
    }

    // Adds the rect, in the coordinates around the view, to every layer and
    // to the window as it reaches them through clips and transforms.
    fn add_damage(&self, view: &Rc<dyn View>, mut rect: IRect, painted: bool) {
        // The ancestors with their untransformed positions, nearest first.
        let mut ancestors: Vec<(Rc<dyn View>, PointF)> = Vec::new();
        let mut parent = view.core().parent();
        while let Some(ancestor) = parent {
            parent = ancestor.core().parent();
            ancestors.push((ancestor, PointF::default()));
        }
        let mut origin = PointF::default();
        for entry in ancestors.iter_mut().rev() {
            origin += entry.0.core().geometry().top_left();
            entry.1 = origin;
        }
        let scale = self.scale.get();
        for (ancestor, position) in &ancestors {
            let core = ancestor.core();
            if !core.is_visible() || core.opacity() <= 0.0 {
                return;
            }
            if core.clips_children() || (core.opaque_layer.get() && core.needs_layer()) {
                rect = intersection(rect, clip_bounds(core, *position, scale));
            }
            if rect.is_empty() {
                return;
            }
            if core.is_composited(painted) {
                if let Ok(mut layer) = core.layer.try_borrow_mut() {
                    if let Some(layer) = layer.as_mut() {
                        layer.damage.op_rect(rect, RegionOp::Union);
                    }
                }
                rect = self.map_through_transform(core, rect, *position);
            }
        }
        let window = self.device_size();
        self.frame_damage.borrow_mut().pending.op_rect(intersection(rect, window), RegionOp::Union);
    }

    /// Damages where the view and its children are drawn now.
    pub(crate) fn damage_now(&self, view: &Rc<dyn View>) {
        let mut origin = PointF::default();
        let mut parent = view.core().parent();
        while let Some(ancestor) = parent {
            origin += ancestor.core().geometry().top_left();
            parent = ancestor.core().parent();
        }
        let rect = self.placed_rect(view, origin, true);
        self.add_damage(view, rect, true);
    }

    /// Damages a rect of the view, in its coordinates, where it is drawn now.
    pub(crate) fn damage_rect(&self, view: &Rc<dyn View>, rect: RectF) {
        let core = view.core();
        let scale = self.scale.get();
        let position = untransformed_position(core);
        let mut device = round_out(sk::Rect::from_xywh(
            ((position.x + rect.x) * scale) as f32,
            ((position.y + rect.y) * scale) as f32,
            (rect.width * scale) as f32,
            (rect.height * scale) as f32,
        ));
        if core.is_composited(true) {
            device = self.map_through_transform(core, device, position);
        }
        self.add_damage(view, device, true);
    }

    /// The rect, in the layered view's coordinates, in its texture.
    pub(crate) fn damage_layer(&self, view: &Rc<dyn View>, rect: RectF) {
        let core = view.core();
        let device = round_out(untransformed_device_rect(core, rect, self.scale.get()));
        if let Some(layer) = core.layer.borrow_mut().as_mut() {
            layer.damage.op_rect(device, RegionOp::Union);
        }
    }

    /// Queues a move of the layered view's texture content and moves its
    /// damage along; false when the texture cannot be moved.
    pub(crate) fn scroll_layer(&self, view: &Rc<dyn View>, rect: RectF, dx: f64, dy: f64) -> bool {
        let core = view.core();
        let scale = self.scale.get();
        {
            let mut slot = core.layer.borrow_mut();
            let Some(layer) = slot.as_mut() else { return false };
            if layer.surface.is_none() || layer.repaint_all || layer.bounds.is_empty() {
                return false;
            }
            let device_x = dx * scale;
            let device_y = dy * scale;
            let move_x = device_x.round() as i32;
            let move_y = device_y.round() as i32;
            if (device_x - f64::from(move_x)).abs() > 1e-3 || (device_y - f64::from(move_y)).abs() > 1e-3 {
                return false;
            }
            // Only pixels wholly inside the rect move; partly covered edge
            // pixels are painted again.
            let exact = untransformed_device_rect(core, rect, scale);
            let area = intersection(exact.round_in(), layer.bounds);
            let kept = intersection(area, area.with_offset((move_x, move_y)));
            if kept.is_empty() {
                return false;
            }
            layer.scrolls.push(Scroll { rect: area, dx: move_x, dy: move_y });

            let mut waiting = layer.damage.clone();
            waiting.op_rect(area, RegionOp::Intersect);
            waiting.translate((move_x, move_y));
            waiting.op_rect(area, RegionOp::Intersect);
            layer.damage.op_rect(area, RegionOp::Difference);
            layer.damage.op_region(&waiting, RegionOp::Union);
            let mut uncovered = Region::from_rect(round_out(exact));
            uncovered.op_rect(kept, RegionOp::Difference);
            layer.damage.op_region(&uncovered, RegionOp::Union);
        }
        if !core.composite_dirty.get() {
            self.damage_rect(view, rect);
        }
        self.schedule_frame();
        true
    }

    // Damages what changed in the views since the last frame: where they
    // are now, as they will be drawn.
    fn collect_damage(&self, view: &Rc<dyn View>, origin: PointF) {
        let core = view.core();
        // A hidden view stays dirty and is damaged once shown.
        if !core.is_visible() {
            return;
        }
        if core.dirty.get() || core.composite_dirty.get() {
            if core.dirty.get() {
                if let Some(layer) = core.layer.borrow_mut().as_mut() {
                    layer.repaint_all = true;
                }
            }
            let rect = self.placed_rect(view, origin, false);
            self.add_damage(view, rect, false);
            core.dirty.set(false);
            core.composite_dirty.set(false);
        }
        let position = origin + core.geometry().top_left();
        for child in core.children() {
            self.collect_damage(&child, position);
        }
    }

    /// What changed in every view since the last frame, as a frame takes it.
    pub(crate) fn collect_all_damage(&self) {
        for view in self.root_views() {
            self.collect_damage(&view, PointF::default());
        }
    }

    /// The whole window is painted again, from the textures as they are.
    pub(crate) fn damage_whole(&self) {
        self.frame_damage.borrow_mut().full = true;
    }

    /// The whole window and every texture are painted again: the scale,
    /// the theme or the text settings changed.
    pub(crate) fn damage_all(&self) {
        self.damage_whole();
        fn mark(view: &Rc<dyn View>) {
            if let Some(layer) = view.core().layer.borrow_mut().as_mut() {
                layer.repaint_all = true;
            }
            for child in view.core().children() {
                mark(&child);
            }
        }
        for view in self.root_views() {
            mark(&view);
        }
        self.schedule_frame();
    }

    pub(crate) fn has_pending_damage(&self) -> bool {
        let damage = self.frame_damage.borrow();
        damage.full || !damage.pending.is_empty()
    }

    /// What the last frame changed, in device pixels.
    pub(crate) fn last_frame_damage(&self) -> Vec<Rect> {
        self.frame_damage.borrow().history.front().map(region_rects).unwrap_or_default()
    }

    // Brings each texture up to date, inner ones first, then the view's
    // own; `visible` is the window's device pixels, or none below a layer:
    // textures wholly outside it wait until they come back.
    fn update_layers(&self, view: &Rc<dyn View>, origin: PointF, target: &sk::Canvas, visible: Option<IRect>) {
        let core = view.core();
        if !core.is_visible() || core.opacity() <= 0.0 {
            return;
        }
        let scale = self.scale.get();
        let position = origin + core.geometry().top_left();
        let child_visible = match visible {
            Some(visible) if !core.needs_layer() => Some(if core.clips_children() {
                intersection(visible, clip_bounds(core, position, scale))
            } else {
                visible
            }),
            _ => None,
        };
        for child in core.children() {
            self.update_layers(&child, position, target, child_visible);
        }
        if !core.needs_layer() {
            core.layer.borrow_mut().take();
            return;
        }
        let bounds = self.subtree_rect(view, origin, false);
        let (surface, damage) = {
            let mut slot = core.layer.borrow_mut();
            let layer = slot.get_or_insert_with(Box::default);
            // Moves apply only to the texture they were asked of.
            let scrolls = std::mem::take(&mut layer.scrolls);
            if bounds.is_empty() {
                layer.surface = None;
                layer.bounds = bounds;
                return;
            }
            // Clipped away whole, as rows scrolled out of a list: painting it
            // would show nothing. The texture is kept for when it comes back,
            // but drawn nowhere meanwhile.
            if let Some(visible) = visible {
                if !IRect::intersects(&self.map_through_transform(core, bounds, position), &visible) {
                    layer.bounds = IRect::new_empty();
                    return;
                }
            }
            // A texture holding the bounds is kept while it is not much
            // larger, so a view resized every frame does not get a new one
            // every frame.
            let fits = layer.surface.as_ref().is_some_and(|surface| {
                surface.width() >= bounds.width()
                    && surface.height() >= bounds.height()
                    && i64::from(surface.width()) * i64::from(surface.height())
                        <= 2 * i64::from(bounds.width()) * i64::from(bounds.height())
            });
            let context_changed = layer
                .surface
                .as_mut()
                .is_some_and(|surface| !same_context(surface.recording_context(), target.recording_context()));
            if !fits || context_changed {
                // Room to grow once the size has changed.
                let resized = layer.surface.is_some();
                let room = |size: i32| if resized { size + 32.max(size / 8) } else { size };
                // A transparent texture needs greyscale text.
                let opaque = core.opaque_layer.get();
                let properties = crate::text::TextContext::current().surface_props(opaque);
                let info = target
                    .image_info()
                    .with_dimensions((room(bounds.width()), room(bounds.height())))
                    .with_alpha_type(if opaque { sk::AlphaType::Opaque } else { sk::AlphaType::Premul });
                let previous = layer.surface.take();
                layer.surface = target.new_surface(&info, Some(&properties));
                let Some(surface) = layer.surface.as_mut() else { return };
                // Grown past its texture about the same top left, it takes
                // what the old one holds along.
                let keeps = match &previous {
                    Some(previous) => {
                        core.keeps_layer_on_resize.get()
                            && !layer.repaint_all
                            && same_context(previous.recording_context(), target.recording_context())
                            && !layer.bounds.is_empty()
                            && bounds.left == layer.bounds.left
                            && bounds.top == layer.bounds.top
                            && scrolls.is_empty()
                    }
                    None => false,
                };
                if keeps {
                    let mut previous = previous.expect("kept");
                    let mut copy = sk::Paint::default();
                    copy.set_blend_mode(sk::BlendMode::Src);
                    let kept = IRect::from_wh(
                        layer.bounds.width().min(bounds.width()),
                        layer.bounds.height().min(bounds.height()),
                    );
                    if let Some(pixels) = previous.image_snapshot_with_bounds(kept) {
                        surface.canvas().draw_image(pixels, (0, 0), Some(&copy));
                    }
                } else {
                    layer.repaint_all = true;
                }
            }
            if bounds != layer.bounds {
                // Moved by whole device pixels, with nothing else changed:
                // the texture still holds the view as painted there.
                let moved_x = (position.x - layer.position.x) * scale;
                let moved_y = (position.y - layer.position.y) * scale;
                let dx = moved_x.round() as i32;
                let dy = moved_y.round() as i32;
                let whole = (moved_x - f64::from(dx)).abs() < 1e-3 && (moved_y - f64::from(dy)).abs() < 1e-3;
                if !layer.repaint_all
                    && whole
                    && (dx != 0 || dy != 0)
                    && scrolls.is_empty()
                    && bounds == layer.bounds.with_offset((dx, dy))
                {
                    // Damage asked for before the move lies where the view
                    // was, and after it where the view is.
                    let moved = layer.damage.translated((dx, dy));
                    layer.damage.op_region(&moved, RegionOp::Union);
                } else if !layer.repaint_all
                    && dx == 0
                    && dy == 0
                    && core.keeps_layer_on_resize.get()
                    && !layer.bounds.is_empty()
                    && bounds.left == layer.bounds.left
                    && bounds.top == layer.bounds.top
                {
                    // Resized about its top left: the texture, which still
                    // fits, holds what the old size showed.
                    let mut uncovered = Region::from_rect(bounds);
                    uncovered.op_rect(layer.bounds, RegionOp::Difference);
                    layer.damage.op_region(&uncovered, RegionOp::Union);
                } else {
                    layer.repaint_all = true;
                }
                layer.bounds = bounds;
            }
            layer.position = position;
            if !layer.repaint_all {
                if let Some(surface) = layer.surface.as_mut() {
                    for scroll in &scrolls {
                        let destination = intersection(scroll.rect, scroll.rect.with_offset((scroll.dx, scroll.dy)))
                            .with_offset((-bounds.left, -bounds.top));
                        let Some(pixels) =
                            surface.image_snapshot_with_bounds(destination.with_offset((-scroll.dx, -scroll.dy)))
                        else {
                            layer.repaint_all = true;
                            break;
                        };
                        let mut copy = sk::Paint::default();
                        copy.set_blend_mode(sk::BlendMode::Src);
                        surface.canvas().draw_image(
                            pixels,
                            (destination.left as f32, destination.top as f32),
                            Some(&copy),
                        );
                    }
                }
            }
            if layer.repaint_all {
                layer.damage.set_rect(bounds);
                layer.repaint_all = false;
            } else {
                layer.damage.op_rect(bounds, RegionOp::Intersect);
            }
            if layer.damage.is_empty() {
                return;
            }
            (layer.surface.clone(), layer.damage.clone())
        };
        let Some(mut surface) = surface else { return };
        // No borrow is held while the subtree paints: what it asks for
        // lands in the texture's damage, which the paint clears, as it
        // clears what it painted.
        let clip = damage.translated((-bounds.left, -bounds.top));
        // What an opaque view leaves unpainted shows the window's background,
        // as it would without the texture.
        let cleared = if core.opaque_layer.get() {
            let background = self.background_color();
            sk::Color::from_argb(background.a, background.r, background.g, background.b)
        } else {
            sk::Color::TRANSPARENT
        };
        repaint(surface.canvas(), &clip, |canvas| {
            canvas.clear(cleared);
            canvas.save();
            canvas.translate((-bounds.left as f32, -bounds.top as f32));
            let mut painter = Painter::new(canvas, scale);
            painter.set_damage(Some(&damage));
            painter.translate(origin);
            paint_content(view, &mut painter, Some(&damage));
            canvas.restore();
        });
        if let Some(layer) = core.layer.borrow_mut().as_mut() {
            layer.damage.set_empty();
        }
    }

    fn update_all_layers(&self, target: &sk::Canvas, window: IRect) {
        for view in self.root_views() {
            self.update_layers(&view, PointF::default(), target, Some(window));
        }
    }

    /// The views over the background into the canvas, inside the region
    /// (device pixels) or whole; textures first.
    pub(crate) fn paint_window_content(&self, canvas: &sk::Canvas, region: Option<&Region>) {
        let scale = self.scale.get();
        let ratio = composition(canvas, self.size.get(), scale);
        let buffer = IRect::from_wh(canvas.image_info().width(), canvas.image_info().height());
        let window = if ratio == 1.0 { buffer } else { self.device_size() };
        self.update_all_layers(canvas, window);
        let views = self.root_views();
        let background = self.background_color();
        let paint_inside = |target: &sk::Canvas| {
            target.clear(sk::Color::from_argb(background.a, background.r, background.g, background.b));
            target.save();
            if ratio != 1.0 {
                target.scale((ratio as f32, ratio as f32));
            }
            let mut painter = Painter::new(target, scale);
            painter.set_damage(region);
            for view in &views {
                paint_tree(view, &mut painter, region);
            }
            target.restore();
        };
        match region {
            Some(region) if ratio != 1.0 => repaint(canvas, &composed_region(region, ratio, buffer), paint_inside),
            Some(region) => repaint(canvas, region, paint_inside),
            None => paint_inside(canvas),
        }
    }

    /// Paints a frame into a buffer that shows the frame `buffer_age`
    /// frames back (0: unknown): what changed since then. Returns what
    /// changed since the last frame, in buffer pixels; one pixel when
    /// nothing did, as an unchanged frame still commits.
    pub(crate) fn paint_frame(&self, canvas: &sk::Canvas, buffer_age: i32) -> Vec<Rect> {
        self.apply_text_target();
        let scale = self.scale.get();
        // Damage is kept in the window's pixels at its scale, which the
        // buffer may hold at another.
        let ratio = composition(canvas, self.size.get(), scale);
        let buffer = IRect::from_wh(canvas.image_info().width(), canvas.image_info().height());
        let window = if ratio == 1.0 { buffer } else { self.device_size() };
        // Textures first: what their paint changes in the window shows in
        // this frame.
        self.update_all_layers(canvas, window);
        let repaint = {
            let mut damage = self.frame_damage.borrow_mut();
            if damage.full {
                damage.pending.set_rect(window);
            }
            grow_for_backdrops(&mut damage.pending, self, scale);
            damage.pending.op_rect(window, RegionOp::Intersect);
            if damage.pending.compute_region_complexity() > MAXIMUM_DAMAGE_RECTS {
                let bounds = *damage.pending.bounds();
                damage.pending.set_rect(bounds);
            }
            // The buffer shows the frame `buffer_age` frames back: repaint
            // what changed since then too.
            let mut repaint = damage.pending.clone();
            if buffer_age <= 0 || buffer_age as usize > damage.history.len() + 1 {
                repaint.set_rect(window);
            } else {
                for i in 0..(buffer_age - 1) as usize {
                    repaint.op_region(&damage.history[i], RegionOp::Union);
                }
            }
            if repaint.compute_region_complexity() > MAXIMUM_DAMAGE_RECTS {
                let bounds = *repaint.bounds();
                repaint.set_rect(bounds);
            }
            repaint
        };
        self.paint_window_content(canvas, Some(&repaint));

        let mut damage = self.frame_damage.borrow_mut();
        let pending = if ratio == 1.0 { damage.pending.clone() } else { composed_region(&damage.pending, ratio, buffer) };
        let mut rects = region_rects(&pending);
        if rects.is_empty() {
            rects.push(Rect::new(0, 0, 1, 1));
        }
        let presented = std::mem::replace(&mut damage.pending, Region::new());
        damage.history.push_front(presented);
        damage.history.truncate(DAMAGE_HISTORY);
        damage.full = false;
        rects
    }

    /// Presents a frame into the buffers a window without a compositor
    /// keeps, for tests.
    pub(crate) fn present_headless(&self, width: i32, height: i32) -> bool {
        let mut chain = self.headless_buffers.borrow_mut();
        chain.present(width, height, |canvas, age| {
            self.paint_frame(canvas, age);
        })
    }

    /// The buffer a window without a compositor presented last.
    pub(crate) fn headless_presented_image(&self) -> Option<sk::Image> {
        self.headless_buffers.borrow().presented_image()
    }

    /// A frame drawn whole into a buffer `buffer_scale` device pixels a
    /// logical one, as a window composed at its output's scale draws.
    pub(crate) fn compose_frame(&self, buffer_scale: f64) -> Option<sk::Image> {
        if !self.prepare_frame(1) {
            return None;
        }
        let size = self.size.get();
        let width = (size.width * buffer_scale).round() as i32;
        let height = (size.height * buffer_scale).round() as i32;
        let mut surface = sk::surfaces::raster_n32_premul((width.max(1), height.max(1)))?;
        self.damage_whole();
        self.paint_frame(surface.canvas(), 0);
        Some(surface.image_snapshot())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use skia_safe as sk;

    use crate::button::Button;
    use crate::check_box::CheckBox;
    use crate::combo_box::ComboBox;
    use crate::dialog_window::DialogButton;
    use crate::event::{FocusReason, MouseButton, SHIFT, ScrollEvent};
    use crate::geometry::{Color, Margins, PointF, RectF, SizeF, Transform};
    use crate::icon::Icon;
    use crate::keys;
    use crate::label::Label;
    use crate::layout::BoxLayout;
    use crate::painter::{Corners, Painter};
    use crate::progress_bar::ProgressBar;
    use crate::scroll_view::ScrollView;
    use crate::segmented_control::{SegmentedControl, TabBar};
    use crate::slider::Slider;
    use crate::switch::Switch;
    use crate::test_input::TestInput;
    use crate::text::{FontSpec, TextLayout};
    use crate::text_field::TextField;
    use crate::theme::Theme;
    use crate::view::{BackdropArea, LayoutHints, View, ViewCore, ViewRc, new_view};
    use crate::window::Window;
    use crate::window_header::{self, WindowHeader};

    const FRAME_NS: u64 = 16_666_667;
    // What a translucent pixel can gain or lose in 8-bit channels by being
    // blended into a transparent texture before the window.
    const TEXTURE_ROUNDING: i32 = 3;

    fn centre_of(view: &Rc<dyn View>) -> PointF {
        let g = view.core().geometry();
        view.core().map_to_window(PointF::new(g.width / 2.0, g.height / 2.0))
    }

    fn for_each_view(view: &Rc<dyn View>, f: &mut dyn FnMut(&Rc<dyn View>)) {
        f(view);
        for child in view.core().children() {
            for_each_view(&child, f);
        }
    }

    fn mismatches(a: &sk::Image, b: &sk::Image) -> (i32, String) {
        if a.width() != b.width() || a.height() != b.height() {
            return (-1, format!("size {}x{} != {}x{}", a.width(), a.height(), b.width(), b.height()));
        }
        let pa = a.peek_pixels().expect("pixels a");
        let pb = b.peek_pixels().expect("pixels b");
        let mut count = 0;
        let mut first = String::new();
        for y in 0..a.height() {
            for x in 0..a.width() {
                if pa.get_color((x, y)) == pb.get_color((x, y)) {
                    continue;
                }
                if count == 0 {
                    first = format!("{x},{y}");
                }
                count += 1;
            }
        }
        (count, first)
    }

    fn max_difference(a: &sk::Image, b: &sk::Image) -> i32 {
        max_difference_in(a, b, 0, 0, a.width(), a.height())
    }

    fn max_difference_in(a: &sk::Image, b: &sk::Image, x0: i32, y0: i32, x1: i32, y1: i32) -> i32 {
        assert_eq!((a.width(), a.height()), (b.width(), b.height()));
        let pa = a.peek_pixels().expect("pixels a");
        let pb = b.peek_pixels().expect("pixels b");
        let mut largest = 0i32;
        for y in y0..y1 {
            for x in x0..x1 {
                let p = pa.get_color((x, y));
                let q = pb.get_color((x, y));
                largest = largest
                    .max((i32::from(p.r()) - i32::from(q.r())).abs())
                    .max((i32::from(p.g()) - i32::from(q.g())).abs())
                    .max((i32::from(p.b()) - i32::from(q.b())).abs())
                    .max((i32::from(p.a()) - i32::from(q.a())).abs());
            }
        }
        largest
    }

    struct Controls {
        scroll: Rc<ScrollView>,
        page: Rc<BoxLayout>,
        buttons: Rc<BoxLayout>,
        toggle: Rc<Switch>,
        check_box: Rc<CheckBox>,
        slider: Rc<Slider>,
        segments: Rc<SegmentedControl>,
        tabs: Rc<SegmentedControl>,
        field: Rc<TextField>,
        button: Rc<Button>,
    }

    fn build_controls() -> (Rc<dyn View>, Controls) {
        let root = BoxLayout::column();
        let header = WindowHeader::new(window_header::DEFAULT_HEIGHT);
        header.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        header.set_content_view(Label::new("Controls").as_view());
        root.core().add_child(header.as_view());

        let scroll = ScrollView::new();
        scroll.core().set_layout_hints(LayoutHints { fill_width: true, fill_height: true, ..LayoutHints::default() });
        root.core().add_child(scroll.as_view());

        let page = BoxLayout::column();
        page.set_margins(Margins::all(24.0));
        page.set_spacing(14.0);
        scroll.set_content(page.clone());

        let buttons = BoxLayout::row();
        buttons.set_spacing(10.0);
        let button = Button::new("Button");
        buttons.core().add_child(button.as_view());
        let disabled = Button::new("Disabled");
        disabled.core().set_enabled(false);
        buttons.core().add_child(disabled.as_view());
        buttons.core().add_child(DialogButton::new("Cancel", false).as_view());
        buttons.core().add_child(DialogButton::new("Confirm", true).as_view());
        page.core().add_child(buttons.as_view());

        let toggles = BoxLayout::row();
        toggles.set_spacing(10.0);
        let toggle = Switch::new("Switch");
        toggles.core().add_child(toggle.as_view());
        let check_box = CheckBox::new("Check box");
        toggles.core().add_child(check_box.as_view());
        page.core().add_child(toggles.as_view());

        let slider = Slider::new();
        slider.set_value(0.4);
        slider.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        page.core().add_child(slider.as_view());

        let bar = ProgressBar::new();
        bar.set_value(0.65);
        page.core().add_child(bar.as_view());

        let choices = BoxLayout::row();
        choices.set_spacing(10.0);
        let segments = SegmentedControl::new(&["Day", "Week", "Month"]);
        choices.core().add_child(segments.as_view());
        choices.core().add_child(ComboBox::new(&["Automatic", "Light", "Dark"]).as_view());
        page.core().add_child(choices.as_view());

        let tabs = TabBar::new(&["General", "Display", "Sound"]);
        tabs.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        page.core().add_child(tabs.as_view());

        let field = TextField::new("");
        field.set_placeholder("Search");
        field.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        page.core().add_child(field.as_view());

        let icons = BoxLayout::row();
        for name in ["check", "close", "search", "folder"] {
            icons.core().add_child(Icon::new(name, 16.0).as_view());
        }
        page.core().add_child(icons.as_view());

        for i in 0..12 {
            page.core().add_child(Label::new(&format!("Row {i} of text that scrolls")).as_view());
        }

        (
            root.as_view(),
            Controls { scroll, page, buttons, toggle, check_box, slider, segments, tabs, field, button },
        )
    }

    struct Shapes {
        core: ViewCore,
        paints: Cell<i32>,
        color: Cell<Color>,
    }

    impl Shapes {
        fn new() -> Rc<Shapes> {
            new_view(|core| Shapes { core, paints: Cell::new(0), color: Cell::new(Color::rgb(0x2E7DF7)) })
        }
    }

    impl View for Shapes {
        fn core(&self) -> &ViewCore {
            &self.core
        }

        fn size_hint(&self) -> SizeF {
            SizeF::new(60.0, 40.0)
        }

        fn paint(&self, painter: &mut Painter) {
            self.paints.set(self.paints.get() + 1);
            let rect = self.core.local_rect();
            painter.fill_rounded_rect(rect, 8.5, self.color.get(), Corners::Circular);
            painter.stroke_rounded_rect(rect.adjusted(4.3, 4.3, -4.3, -4.3), 4.0, Color::WHITE, 1, Corners::Circular);
            painter.draw_shadow(RectF::new(10.0, 10.0, 20.0, 12.0), 3.0, 2.0, Color::BLACK.with_alpha(0.4), PointF::default());
        }
    }

    struct FixedGrid {
        core: ViewCore,
        paints: Cell<i32>,
        painted: RefCell<Vec<RectF>>,
    }

    impl FixedGrid {
        fn new() -> Rc<FixedGrid> {
            new_view(|core| FixedGrid { core, paints: Cell::new(0), painted: RefCell::new(Vec::new()) })
        }
    }

    impl View for FixedGrid {
        fn core(&self) -> &ViewCore {
            &self.core
        }

        fn paint(&self, painter: &mut Painter) {
            self.paints.set(self.paints.get() + 1);
            *self.painted.borrow_mut() = painter.clip_rects();
            let rect = self.core.local_rect();
            painter.clip(rect);
            painter.fill_rect(rect, Color::rgb(0xF0F0F0));
            let mut y = 0.0;
            while y < rect.height {
                let mut x = 0.0;
                while x < rect.width {
                    painter.fill_rect(RectF::new(x + 4.0, y + 4.0, 12.0, 12.0), Color::rgb(0x2E7DF7));
                    x += 20.0;
                }
                y += 20.0;
            }
        }
    }

    struct Fill {
        core: ViewCore,
        color: Cell<Color>,
        paints: Cell<i32>,
    }

    impl Fill {
        fn new(color: Color) -> Rc<Fill> {
            new_view(|core| Fill { core, color: Cell::new(color), paints: Cell::new(0) })
        }
    }

    impl View for Fill {
        fn core(&self) -> &ViewCore {
            &self.core
        }

        fn paint(&self, painter: &mut Painter) {
            self.paints.set(self.paints.get() + 1);
            painter.fill_rect(self.core.local_rect(), self.color.get());
        }
    }

    struct Board {
        core: ViewCore,
        colors: RefCell<Vec<Color>>,
        last_clip: Cell<RectF>,
    }

    impl Board {
        fn new() -> Rc<Board> {
            new_view(|core| Board {
                core,
                colors: RefCell::new(vec![Color::rgb(0x2E7DF7); 10 * 5]),
                last_clip: Cell::new(RectF::default()),
            })
        }
    }

    impl View for Board {
        fn core(&self) -> &ViewCore {
            &self.core
        }

        fn paint(&self, painter: &mut Painter) {
            self.last_clip.set(painter.clip_bounds());
            for (i, color) in self.colors.borrow().iter().enumerate() {
                painter.fill_rect(RectF::new(f64::from((i % 10) as i32) * 20.0, f64::from((i / 10) as i32) * 20.0, 20.0, 20.0), *color);
            }
        }
    }

    struct Document {
        core: ViewCore,
        offset: Cell<f64>,
        highlighted: Cell<i32>,
        squares: Cell<Color>,
        paints: Cell<i32>,
    }

    impl Document {
        fn new(offset: f64) -> Rc<Document> {
            new_view(|core| Document {
                core,
                offset: Cell::new(offset),
                highlighted: Cell::new(-1),
                squares: Cell::new(Color::rgb(0x2E7DF7)),
                paints: Cell::new(0),
            })
        }
    }

    impl View for Document {
        fn core(&self) -> &ViewCore {
            &self.core
        }

        fn paint(&self, painter: &mut Painter) {
            self.paints.set(self.paints.get() + 1);
            let rect = self.core.local_rect();
            painter.clip(rect);
            painter.fill_rect(rect, Color::WHITE);
            let scale = painter.scale();
            let offset = self.offset.get();
            let mut row = (offset / 18.0).floor() as i32;
            while f64::from(row) * 18.0 - offset < rect.height {
                let y = f64::from(row) * 18.0 - offset;
                let color = if row == self.highlighted.get() { Color::rgb(0xE5484D) } else { self.squares.get() };
                painter.fill_rect(RectF::new(4.0, y + 3.0, 12.0, 12.0), color);
                let mut line = TextLayout::new(
                    format!("Line {row} of the scrolled document"),
                    &FontSpec::new("Noto Sans", 10.0),
                    scale,
                    true,
                );
                line.set_default_color(Color::rgb(0x1C1C1E));
                line.begin_layout();
                line.create_line(rect.width - 24.0, PointF::new(22.0, y + 1.0));
                line.end_layout();
                line.draw(painter, PointF::default());
                row += 1;
            }
        }
    }

    fn document_window(scale: f64, offset: f64) -> (Window, Rc<Document>) {
        let root = crate::view::Container::new();
        let document = Document::new(offset);
        document.core().set_geometry(RectF::new(10.0, 20.0, 220.0, 150.0));
        document.core().set_layered(true);
        document.core().set_opaque_layer(true);
        root.core().add_child(document.as_view());
        let window = Window::new();
        window.resize(SizeF::new(240.0, 180.0));
        window.set_background_color(Some(Color::rgb(0xF6F6F7).into()));
        window.set_content_view(root.as_view());
        window.set_scale(scale);
        window.show();
        (window, document)
    }

    #[test]
    fn visual_rects_hold_everything_painted() {
        for scale in [1.0, 1.5] {
            let window = Window::new();
            let (root, _) = build_controls();
            window.resize(SizeF::new(760.0, 900.0));
            window.set_content_view(root);
            window.set_scale(scale);
            window.show();
            TestInput::set_keyboard_focus(&window, true);
            window.grab(0);

            let check = |view: &Rc<dyn View>, state: &str| {
                let visual = view.visual_rect();
                let ink = TestInput::ink_rect(view, scale);
                if ink.width == 0 {
                    return;
                }
                let left = (visual.x * scale).floor() as i32 - 1;
                let top = (visual.y * scale).floor() as i32 - 1;
                let right = (visual.right() * scale).ceil() as i32 + 1;
                let bottom = (visual.bottom() * scale).ceil() as i32 + 1;
                assert!(
                    ink.x >= left && ink.y >= top && ink.x + ink.width <= right && ink.y + ink.height <= bottom,
                    "{} {state} at {scale}: ink {},{} {}x{} outside {left},{top} {}x{}",
                    std::any::type_name_of_val(&**view),
                    ink.x,
                    ink.y,
                    ink.width,
                    ink.height,
                    right - left,
                    bottom - top,
                );
            };

            let content = window.content_view().unwrap();
            for_each_view(&content, &mut |view| check(view, "at rest"));
            for_each_view(&content, &mut |view| {
                if !view.accepts_focus() || !view.core().is_enabled() {
                    return;
                }
                view.core().set_focus(FocusReason::Keyboard);
                window.grab(0);
                check(view, "focused");
            });
            for_each_view(&content, &mut |view| {
                if !view.accepts_pointer() || !view.core().is_enabled() || Rc::ptr_eq(view, &content) {
                    return;
                }
                TestInput::move_pointer(&window, centre_of(view));
                window.grab(0);
                check(view, "hovered");
                TestInput::press(&window, centre_of(view), MouseButton::Left);
                window.grab(0);
                check(view, "pressed");
                TestInput::release(&window, PointF::new(1.0, 899.0), MouseButton::Left);
            });
        }
    }

    fn translate(x: f64, y: f64) -> Transform {
        Transform { translation: PointF::new(x, y), scale: 1.0 }
    }

    #[test]
    fn incremental_frames_match_full_repaints() {
        let original = Theme::current();
        for scale in [1.0, 1.5] {
            let window = Window::new();
            let (root, controls) = build_controls();
            window.resize(SizeF::new(560.0, 640.0));
            window.set_content_view(root.clone());
            window.set_scale(scale);
            window.show();

            let mut now = 1_000_000_000u64;
            let mut frames = 0;
            let mut frame = |step: &str, count: usize| {
                for _ in 0..count {
                    now += FRAME_NS;
                    let incremental = TestInput::present_frame(&window, now).expect("present");
                    let full = window.grab(now).expect("grab");
                    let (wrong, first) = mismatches(&incremental, &full);
                    frames += 1;
                    assert_eq!(wrong, 0, "{step}, frame {frames} at {scale}, first at {first}");
                }
            };

            frame("start", 4);
            let mut interactive = Vec::new();
            for_each_view(&root, &mut |view| {
                if view.accepts_pointer() && !Rc::ptr_eq(view, &root) {
                    interactive.push(view.clone());
                }
            });
            for view in &interactive {
                TestInput::move_pointer(&window, centre_of(view));
                frame("hover", 2);
            }
            TestInput::click(&window, centre_of(&controls.toggle.as_view()), MouseButton::Left);
            frame("toggles", 20);
            TestInput::click(&window, centre_of(&controls.check_box.as_view()), MouseButton::Left);
            frame("check_box", 10);

            let seg_child = controls.segments.core().children()[1].clone();
            let tab_child = controls.tabs.core().children()[2].clone();
            TestInput::click(&window, centre_of(&seg_child), MouseButton::Left);
            TestInput::click(&window, centre_of(&tab_child), MouseButton::Left);
            frame("segments", 20);

            TestInput::click(&window, centre_of(&controls.field.as_view()), MouseButton::Left);
            TestInput::type_text(&window, "hello");
            frame("text", 3);
            TestInput::type_key(&window, keys::LEFT, SHIFT, "");
            frame("select", 2);

            let start = centre_of(&controls.slider.as_view());
            TestInput::press(&window, start, MouseButton::Left);
            TestInput::move_pointer(&window, PointF::new(start.x + 60.0, start.y));
            frame("slider", 2);
            TestInput::release(&window, PointF::new(start.x + 60.0, start.y), MouseButton::Left);
            frame("slider release", 2);

            let mut wheel = ScrollEvent::default();
            wheel.delta_y = 48.0;
            wheel.value120_y = 120;
            TestInput::scroll(&window, centre_of(&controls.scroll.as_view()), wheel);
            frame("scroll", 30);

            controls.buttons.core().set_transform(translate(30.0, 5.0));
            frame("translate", 2);
            controls.buttons.core().set_transform(Transform { translation: PointF::new(30.4, 7.7), scale: 0.9 });
            frame("scale", 2);
            controls.buttons.core().set_opacity(0.5);
            frame("opacity", 2);
            controls.buttons.core().set_transform(Transform::default());
            controls.buttons.core().set_opacity(1.0);
            frame("reset transform", 2);

            controls.page.core().set_layered(true);
            frame("layered", 2);
            TestInput::move_pointer(&window, centre_of(&controls.button.as_view()));
            frame("layered hover", 2);
            controls.page.core().set_layered(false);
            frame("unlayered", 2);

            controls.buttons.core().set_visible(false);
            frame("hidden", 2);
            controls.buttons.core().set_visible(true);
            controls.button.core().set_enabled(false);
            frame("shown disabled", 2);

            Theme::set_current(Theme::dark());
            frame("dark", 3);
            Theme::set_current(original.clone());
            frame("light", 3);
            assert!(frames > 100);
        }
    }

    #[test]
    fn layer_at_rest_paints_the_same_pixels() {
        for scale in [1.0, 1.25, 1.5, 1.75] {
            let window = Window::new();
            let root = crate::view::Container::new();
            let group = crate::view::Container::new();
            group.core().set_geometry(RectF::new(13.3, 7.7, 200.0, 120.0));
            let s1 = Shapes::new();
            s1.core().set_geometry(RectF::new(5.5, 3.25, 60.0, 40.0));
            let s2 = Shapes::new();
            s2.core().set_geometry(RectF::new(70.2, 50.6, 61.3, 40.1));
            group.core().add_child(s1.as_view());
            group.core().add_child(s2.as_view());
            root.core().add_child(group.as_view());
            window.resize(SizeF::new(240.0, 160.0));
            window.set_content_view(root.as_view());
            window.set_scale(scale);
            window.show();

            let direct = window.grab(0).expect("direct");
            group.core().set_layered(true);
            let layered = window.grab(0).expect("layered");
            assert!(max_difference(&direct, &layered) <= TEXTURE_ROUNDING, "scale {scale}");
        }
    }

    #[test]
    fn composed_at_another_scale_textures_land_on_the_buffers_pixels() {
        let window = Window::new();
        let root = crate::view::Container::new();
        let white = Fill::new(Color::WHITE);
        white.core().set_geometry(RectF::new(0.0, 0.0, 40.0, 20.0));
        white.core().set_layered(true);
        white.core().set_opaque_layer(true);
        let square = Fill::new(Color::BLACK);
        square.core().set_geometry(RectF::new(28.0, 4.0, 8.0, 8.0));
        square.core().set_layered(true);
        root.core().add_child(white.as_view());
        root.core().add_child(square.as_view());
        window.resize(SizeF::new(40.0, 20.0));
        window.set_content_view(root.as_view());
        window.set_scale(2.0);
        window.show();

        let image = TestInput::compose_frame(&window, 1.75).expect("composed");
        assert_eq!(image.width(), 70);
        let px = image.peek_pixels().unwrap();
        // The square spans 49..63 in the 1.75 buffer.
        assert!(px.get_color((50, 14)).r() <= 2);
        assert!(px.get_color((62, 14)).r() <= 2);
        assert!(px.get_color((47, 14)).r() >= 253);
        assert!(px.get_color((64, 14)).r() >= 253);
    }

    #[test]
    fn transforms_move_textures_without_repainting() {
        for scale in [1.0, 1.5] {
            let window = Window::new();
            let root = crate::view::Container::new();
            let moved = Shapes::new();
            moved.core().set_geometry(RectF::new(20.0, 20.0, 60.0, 40.0));
            root.core().add_child(moved.as_view());
            window.resize(SizeF::new(200.0, 100.0));
            window.set_content_view(root.as_view());
            window.set_scale(scale);
            window.show();

            let mut now = 1_000_000_000u64;
            now += FRAME_NS;
            TestInput::present_frame(&window, now);
            moved.core().set_transform(translate(10.0, 0.0));
            now += FRAME_NS;
            TestInput::present_frame(&window, now);
            let paints = moved.paints.get();
            moved.core().set_transform(translate(40.0, 10.0));
            now += FRAME_NS;
            let translated = TestInput::present_frame(&window, now).expect("translated");
            moved.core().set_transform(Transform { translation: PointF::new(40.0, 10.0), scale: 0.8 });
            now += FRAME_NS;
            TestInput::present_frame(&window, now);
            moved.core().set_opacity(0.5);
            now += FRAME_NS;
            TestInput::present_frame(&window, now);
            assert_eq!(moved.paints.get(), paints);

            moved.core().set_opacity(1.0);
            moved.core().set_transform(Transform::default());
            moved.core().set_geometry(RectF::new(60.0, 30.0, 60.0, 40.0));
            assert!(max_difference(&translated, &window.grab(0).unwrap()) <= TEXTURE_ROUNDING);
        }
    }

    fn ink_centre_x(image: &sk::Image) -> f64 {
        let px = image.peek_pixels().unwrap();
        let mut sum = 0.0;
        let mut weight = 0.0;
        for y in 0..image.height() {
            for x in 0..image.width() {
                let ink = f64::from(255 - px.get_color((x, y)).r());
                sum += ink * (f64::from(x) + 0.5);
                weight += ink;
            }
        }
        if weight > 0.0 { sum / weight } else { 0.0 }
    }

    #[test]
    fn a_scaled_texture_moves_by_fractions_of_a_pixel() {
        for scale in [1.0, 1.75] {
            let window = Window::new();
            window.set_background_color(Some(Color::WHITE.into()));
            let root = crate::view::Container::new();
            let moved = Shapes::new();
            moved.color.set(Color::BLACK);
            moved.core().set_geometry(RectF::new(20.0, 20.0, 60.0, 40.0));
            root.core().add_child(moved.as_view());
            window.resize(SizeF::new(200.0, 100.0));
            window.set_content_view(root.as_view());
            window.set_scale(scale);
            window.show();

            let mut now = 1_000_000_000u64;
            let mut first = 0.0;
            let mut previous = 0.0;
            for step in 0..=4 {
                moved.core().set_transform(Transform { translation: PointF::new(f64::from(step) * 0.25 / scale, 0.0), scale: 0.8 });
                now += FRAME_NS;
                let centre = ink_centre_x(&TestInput::present_frame(&window, now).unwrap());
                if step == 0 {
                    first = centre;
                } else {
                    assert!((0.25 - (centre - previous)).abs() <= 0.12, "scale {scale} step {step}");
                }
                previous = centre;
            }
            assert!((1.0 - (previous - first)).abs() <= 0.05, "scale {scale}");

            moved.core().set_transform(translate(0.4 / scale, 0.0));
            now += FRAME_NS;
            let nearly = TestInput::present_frame(&window, now).unwrap();
            moved.core().set_transform(Transform::default());
            now += FRAME_NS;
            assert_eq!(0, max_difference(&nearly, &TestInput::present_frame(&window, now).unwrap()));
        }
    }

    #[test]
    fn moved_layers_keep_their_textures() {
        for scale in [1.0, 1.5] {
            let window = Window::new();
            let root = crate::view::Container::new();
            let group = crate::view::Container::new();
            group.core().set_geometry(RectF::new(0.0, 0.0, 200.0, 100.0));
            let moved = Shapes::new();
            moved.core().set_geometry(RectF::new(20.0, 20.0, 60.0, 40.0));
            moved.core().set_layered(true);
            group.core().add_child(moved.as_view());
            root.core().add_child(group.as_view());
            window.resize(SizeF::new(200.0, 100.0));
            window.set_content_view(root.as_view());
            window.set_scale(scale);
            window.show();

            let mut now = 1_000_000_000u64;
            now += FRAME_NS;
            TestInput::present_frame(&window, now);
            let paints = moved.paints.get();
            moved.core().set_geometry(RectF::new(20.0 + 2.0 / scale, 20.0, 60.0, 40.0));
            now += FRAME_NS;
            TestInput::present_frame(&window, now);
            group.core().set_geometry(RectF::new(0.0, 4.0 / scale, 200.0, 100.0));
            now += FRAME_NS;
            let kept = TestInput::present_frame(&window, now).unwrap();
            assert_eq!(moved.paints.get(), paints);
            moved.core().set_layered(false);
            assert!(max_difference(&kept, &window.grab(0).unwrap()) <= TEXTURE_ROUNDING);

            moved.core().set_layered(true);
            now += FRAME_NS;
            TestInput::present_frame(&window, now);
            let layered_paints = moved.paints.get();
            moved.core().set_geometry(RectF::new(20.25, 20.0, 60.0, 40.0));
            now += FRAME_NS;
            TestInput::present_frame(&window, now);
            assert!(moved.paints.get() > layered_paints);
        }
    }

    fn paints_at(rects: &[RectF], point: PointF) -> bool {
        rects.iter().any(|rect| rect.contains(point))
    }

    #[test]
    fn resized_layers_keep_their_textures() {
        for scale in [1.0, 1.5] {
            let window = Window::new();
            let root = crate::view::Container::new();
            let grid = FixedGrid::new();
            grid.core().set_geometry(RectF::new(10.0, 10.0, 100.0, 60.0));
            grid.core().set_layered(true);
            grid.core().set_opaque_layer(true);
            grid.core().set_keeps_layer_on_resize(true);
            root.core().add_child(grid.as_view());
            window.resize(SizeF::new(400.0, 300.0));
            window.set_content_view(root.as_view());
            window.set_scale(scale);
            window.show();

            let mut now = 1_000_000_000u64;
            now += FRAME_NS;
            TestInput::present_frame(&window, now);
            for size in [SizeF::new(120.0, 70.0), SizeF::new(300.0, 240.0), SizeF::new(80.0, 50.0)] {
                let paints = grid.paints.get();
                let before = grid.core().geometry();
                grid.core().set_geometry(RectF::new(10.0, 10.0, size.width, size.height));
                now += FRAME_NS;
                let kept = TestInput::present_frame(&window, now).unwrap();
                if size.width > before.width {
                    assert!(grid.paints.get() > paints);
                    let painted = grid.painted.borrow();
                    assert!(!paints_at(&painted, PointF::new(before.width / 2.0, before.height / 2.0)));
                    assert!(paints_at(&painted, PointF::new(size.width - 1.0, size.height - 1.0)));
                } else {
                    assert_eq!(grid.paints.get(), paints);
                }
                grid.core().set_layered(false);
                assert!(max_difference(&kept, &window.grab(0).unwrap()) <= TEXTURE_ROUNDING);
                grid.core().set_layered(true);
                now += FRAME_NS;
                TestInput::present_frame(&window, now);
            }

            grid.core().set_keeps_layer_on_resize(false);
            grid.core().set_geometry(RectF::new(10.0, 10.0, 90.0, 60.0));
            now += FRAME_NS;
            TestInput::present_frame(&window, now);
            assert!(paints_at(&grid.painted.borrow(), PointF::new(45.0, 30.0)));
        }
    }

    #[test]
    fn clipped_away_layers_paint_once_in_view() {
        for scale in [1.0, 1.5] {
            let window = Window::new();
            let root = crate::view::Container::new();
            let clip = crate::view::Container::new();
            clip.core().set_geometry(RectF::new(10.0, 10.0, 150.0, 80.0));
            clip.core().set_clips_children(true);
            let shapes = Shapes::new();
            shapes.core().set_geometry(RectF::new(20.0, 120.0, 60.0, 40.0));
            shapes.core().set_transform(Transform { translation: PointF::default(), scale: 0.9 });
            clip.core().add_child(shapes.as_view());
            root.core().add_child(clip.as_view());
            window.resize(SizeF::new(200.0, 200.0));
            window.set_content_view(root.as_view());
            window.set_scale(scale);
            window.show();

            let mut now = 1_000_000_000u64;
            for _ in 0..3 {
                now += FRAME_NS;
                TestInput::present_frame(&window, now);
            }
            shapes.core().set_geometry(RectF::new(20.0, 130.5, 60.0, 40.0));
            now += FRAME_NS;
            TestInput::present_frame(&window, now);
            assert_eq!(shapes.paints.get(), 0);

            shapes.core().set_transform(Transform { translation: PointF::new(3.0, -100.0), scale: 0.9 });
            now += FRAME_NS;
            let incremental = TestInput::present_frame(&window, now).unwrap();
            assert!(shapes.paints.get() > 0);
            assert_eq!(mismatches(&incremental, &window.grab(now).unwrap()).0, 0);
            shapes.core().set_transform(Transform { translation: PointF::new(3.0, 0.0), scale: 0.9 });
            now += FRAME_NS;
            let incremental = TestInput::present_frame(&window, now).unwrap();
            assert_eq!(mismatches(&incremental, &window.grab(now).unwrap()).0, 0);
            shapes.core().set_geometry(RectF::new(25.0, 20.5, 60.0, 40.0));
            shapes.core().set_transform(Transform { translation: PointF::new(3.0, 0.0), scale: 0.95 });
            now += FRAME_NS;
            let incremental = TestInput::present_frame(&window, now).unwrap();
            assert_eq!(mismatches(&incremental, &window.grab(now).unwrap()).0, 0);
        }
    }

    #[test]
    fn damage_stays_with_the_changed_view() {
        let window = Window::new();
        let root = crate::view::Container::new();
        let left = Shapes::new();
        left.core().set_geometry(RectF::new(10.0, 10.0, 60.0, 40.0));
        let right = Shapes::new();
        right.core().set_geometry(RectF::new(200.0, 10.0, 60.0, 40.0));
        root.core().add_child(left.as_view());
        root.core().add_child(right.as_view());
        window.resize(SizeF::new(300.0, 100.0));
        window.set_content_view(root.as_view());
        window.show();

        let mut now = 1_000_000_000u64;
        for _ in 0..4 {
            now += FRAME_NS;
            TestInput::present_frame(&window, now);
        }
        let right_paints = right.paints.get();
        let left_paints = left.paints.get();
        left.color.set(Color::rgb(0xE5484D));
        left.core().request_paint();
        now += FRAME_NS;
        TestInput::present_frame(&window, now);
        assert_eq!(left.paints.get(), left_paints + 1);
        assert_eq!(right.paints.get(), right_paints);
    }

    #[test]
    fn partial_paint_repaints_only_the_rect() {
        let window = Window::new();
        let root = crate::view::Container::new();
        let board = Board::new();
        board.core().set_geometry(RectF::new(10.0, 10.0, 200.0, 100.0));
        root.core().add_child(board.as_view());
        window.resize(SizeF::new(220.0, 120.0));
        window.set_background_color(Some(Color::WHITE.into()));
        window.set_content_view(root.as_view());
        window.show();

        let mut now = 1_000_000_000u64;
        for _ in 0..4 {
            now += FRAME_NS;
            TestInput::present_frame(&window, now);
        }
        {
            let mut colors = board.colors.borrow_mut();
            colors[0] = Color::rgb(0x30A46C);
            colors[12] = Color::rgb(0xE5484D);
        }
        board.core().request_paint_rect(RectF::new(40.0, 20.0, 20.0, 20.0));
        now += FRAME_NS;
        let incremental = TestInput::present_frame(&window, now).unwrap();
        let scale = window.scale();
        let at = |x: f64, y: f64| ((x * scale).round() as i32, (y * scale).round() as i32);
        let inc_px = incremental.peek_pixels().unwrap();
        assert_eq!(inc_px.get_color(at(60.0, 40.0)).r(), 0xE5);
        assert_eq!(inc_px.get_color(at(20.0, 20.0)).r(), 0x2E);
        let clip = board.last_clip.get();
        assert!(clip.x <= 40.0 && clip.y <= 20.0 && clip.right() >= 60.0 && clip.bottom() >= 40.0);

        let full = window.grab(now).unwrap();
        let full_px = full.peek_pixels().unwrap();
        assert_eq!(full_px.get_color(at(20.0, 20.0)).r(), 0x30);
        assert_eq!(full_px.get_color(at(60.0, 40.0)).r(), 0xE5);
        let full_clip = board.last_clip.get();
        assert!(full_clip.right() >= 200.0 && full_clip.bottom() >= 100.0);
    }

    #[test]
    fn scrolled_layers_match_a_fresh_paint() {
        for scale in [1.0, 1.5, 2.0] {
            let (scrolled_win, document) = document_window(scale, 40.0);
            let mut now = 1_000_000_000u64;
            for _ in 0..3 {
                now += FRAME_NS;
                TestInput::present_frame(&scrolled_win, now);
            }
            let all = document.core().local_rect();

            for step in [2.0, -6.0, 30.0] {
                document.offset.set(document.offset.get() + step);
                document.core().scroll_painted(all, 0.0, -step);
                now += FRAME_NS;
                let incremental = TestInput::present_frame(&scrolled_win, now).unwrap();
                let (fresh_win, _) = document_window(scale, document.offset.get());
                assert_eq!(mismatches(&incremental, &fresh_win.grab(0).unwrap()).0, 0, "scale {scale} step {step}");
            }

            document.squares.set(Color::rgb(0x30A46C));
            document.offset.set(document.offset.get() + 30.0);
            document.core().scroll_painted(all, 0.0, -30.0);
            now += FRAME_NS;
            let moved = TestInput::present_frame(&scrolled_win, now).unwrap();
            let top = (20.0 * scale).round() as i32;
            let uncovered = ((20.0 + all.height - 30.0) * scale).round() as i32;
            let bottom = ((20.0 + all.height) * scale).round() as i32;
            let px = moved.peek_pixels().unwrap();
            let (mut green_above, mut green_below) = (0, 0);
            for y in top..bottom {
                for x in 0..moved.width() {
                    let c = px.get_color((x, y));
                    if c.r() == 0x30 && c.g() == 0xA4 && c.b() == 0x6C {
                        if y < uncovered {
                            green_above += 1;
                        } else {
                            green_below += 1;
                        }
                    }
                }
            }
            assert_eq!(green_above, 0);
            assert!(green_below > 0);

            document.squares.set(Color::rgb(0x2E7DF7));
            document.core().request_paint();
            now += FRAME_NS;
            TestInput::present_frame(&scrolled_win, now);

            let highlighted = (document.offset.get() / 18.0) as i32 + 3;
            document.highlighted.set(highlighted);
            document.core().request_paint_rect(RectF::new(
                0.0,
                f64::from(highlighted) * 18.0 - document.offset.get(),
                all.width,
                18.0,
            ));
            document.offset.set(document.offset.get() + 4.0);
            document.core().scroll_painted(all, 0.0, -4.0);
            now += FRAME_NS;
            let incremental = TestInput::present_frame(&scrolled_win, now).unwrap();
            let (fresh_win, fresh_doc) = document_window(scale, document.offset.get());
            fresh_doc.highlighted.set(highlighted);
            assert_eq!(mismatches(&incremental, &fresh_win.grab(0).unwrap()).0, 0);

            let paints = document.paints.get();
            document.offset.set(document.offset.get() + 1.0 / 3.0);
            document.core().scroll_painted(all, 0.0, -1.0 / 3.0);
            now += FRAME_NS;
            let incremental = TestInput::present_frame(&scrolled_win, now).unwrap();
            assert_eq!(document.paints.get(), paints + 1);
            let (frac_win, frac_doc) = document_window(scale, document.offset.get());
            frac_doc.highlighted.set(highlighted);
            assert_eq!(mismatches(&incremental, &frac_win.grab(0).unwrap()).0, 0);
        }
    }

    #[test]
    fn resized_layers_match_a_fresh_paint() {
        for scale in [1.0, 1.5] {
            let (resized_win, resized_doc) = document_window(scale, 10.0);
            let mut now = 1_000_000_000u64;
            now += FRAME_NS;
            TestInput::present_frame(&resized_win, now);
            for width in [226.0, 214.0, 230.0, 160.0, 228.0] {
                let geom = RectF::new(10.0, 20.0, width, 150.0 - (230.0 - width) / 4.0);
                resized_doc.core().set_geometry(geom);
                now += FRAME_NS;
                let incremental = TestInput::present_frame(&resized_win, now).unwrap();
                let (fresh_win, fresh_doc) = document_window(scale, 10.0);
                fresh_doc.core().set_geometry(geom);
                assert_eq!(mismatches(&incremental, &fresh_win.grab(0).unwrap()).0, 0, "scale {scale} width {width}");
            }
        }
    }

    #[test]
    fn opaque_layers_keep_subpixel_text() {
        let (layered, _) = document_window(1.0, 0.0);
        let (direct, direct_doc) = document_window(1.0, 0.0);
        direct_doc.core().set_layered(false);
        assert_eq!(mismatches(&layered.grab(0).unwrap(), &direct.grab(0).unwrap()).0, 0);
    }

    #[test]
    fn layered_opacity_applies_to_the_group() {
        let window = Window::new();
        let root = crate::view::Container::new();
        let group = crate::view::Container::new();
        group.core().set_geometry(RectF::new(0.0, 0.0, 100.0, 100.0));
        let back = Shapes::new();
        back.core().set_geometry(RectF::new(0.0, 0.0, 60.0, 60.0));
        back.color.set(Color::rgb(0xFF0000));
        let front = Shapes::new();
        front.core().set_geometry(RectF::new(30.0, 30.0, 60.0, 60.0));
        front.color.set(Color::rgb(0x0000FF));
        group.core().add_child(back.as_view());
        group.core().add_child(front.as_view());
        root.core().add_child(group.as_view());
        window.resize(SizeF::new(100.0, 100.0));
        window.set_background_color(Some(Color::WHITE.into()));
        window.set_content_view(root.as_view());
        window.show();

        group.core().set_opacity(0.5);
        let separate = window.grab(0).unwrap().peek_pixels().unwrap().get_color((32, 58));
        group.core().set_layered(true);
        let together = window.grab(0).unwrap().peek_pixels().unwrap().get_color((32, 58));
        assert!((i32::from(separate.g()) - 64).abs() <= 2);
        assert!((i32::from(separate.b()) - 191).abs() <= 2);
        assert!((i32::from(together.g()) - 128).abs() <= 2);
        assert!(together.b() >= 254);
    }

    #[test]
    fn input_follows_the_transform() {
        let window = Window::new();
        let root = crate::view::Container::new();
        let button = Button::new("Moved");
        button.core().set_geometry(RectF::new(10.0, 10.0, 80.0, 32.0));
        let clicks = Rc::new(Cell::new(0));
        let counted = clicks.clone();
        button.set_on_clicked(move || counted.set(counted.get() + 1));
        root.core().add_child(button.as_view());
        window.resize(SizeF::new(300.0, 100.0));
        window.set_content_view(root.as_view());
        window.show();
        window.grab(0);

        button.core().set_transform(translate(150.0, 0.0));
        window.grab(0);
        TestInput::click(&window, PointF::new(50.0, 26.0), MouseButton::Left);
        assert_eq!(clicks.get(), 0);
        TestInput::click(&window, PointF::new(200.0, 26.0), MouseButton::Left);
        assert_eq!(clicks.get(), 1);
        assert_eq!(button.core().map_to_window(PointF::default()).x, 160.0);
    }

    // BackdropTest ports.
    struct Stripes {
        core: ViewCore,
        band: Cell<bool>,
    }

    impl Stripes {
        fn new() -> Rc<Stripes> {
            new_view(|core| Stripes { core, band: Cell::new(false) })
        }
    }

    impl View for Stripes {
        fn core(&self) -> &ViewCore {
            &self.core
        }

        fn paint(&self, painter: &mut Painter) {
            let rect = self.core.local_rect();
            painter.fill_rect(rect, Color::WHITE);
            let mut x = 0.0;
            while x < rect.width {
                painter.fill_rect(RectF::new(x, 0.0, 4.0, rect.height), Color::BLACK);
                x += 8.0;
            }
            if self.band.get() {
                painter.fill_rect(RectF::new(0.0, 0.0, rect.width, 44.0), Color::rgb(0xFF0000));
            }
        }
    }

    struct Veil {
        core: ViewCore,
    }

    impl Veil {
        fn new() -> Rc<Veil> {
            new_view(|core| Veil { core })
        }
    }

    impl View for Veil {
        fn core(&self) -> &ViewCore {
            &self.core
        }

        fn paint(&self, painter: &mut Painter) {
            painter.fill_rect(self.core.local_rect(), Color::WHITE.with_alpha(0.3));
            painter.fill_rect(RectF::new(4.0, 4.0, 6.0, 6.0), Color::rgb(0x2050A0));
        }
    }

    fn backdrop_scene(scale: f64) -> (Window, Rc<Stripes>, Rc<Veil>) {
        let root = crate::view::Container::new();
        let stripes = Stripes::new();
        stripes.core().set_geometry(RectF::new(0.0, 0.0, 200.0, 120.0));
        let veil = Veil::new();
        veil.core().set_geometry(RectF::new(40.0, 40.0, 120.0, 60.0));
        veil.core().set_layered(true);
        root.core().add_child(stripes.as_view());
        root.core().add_child(veil.as_view());
        let window = Window::new();
        window.resize(SizeF::new(200.0, 120.0));
        window.set_content_view(root.as_view());
        window.set_scale(scale);
        window.show();
        (window, stripes, veil)
    }

    fn green_range(image: &sk::Image, x0: i32, x1: i32, y: i32) -> i32 {
        let px = image.peek_pixels().unwrap();
        let mut low = 255i32;
        let mut high = 0i32;
        for x in x0..x1 {
            let g = i32::from(px.get_color((x, y)).g());
            low = low.min(g);
            high = high.max(g);
        }
        high - low
    }

    #[test]
    fn backdrop_no_areas_composite_the_texture_alone() {
        let areas = [BackdropArea { rect: RectF::new(20.0, 10.0, 80.0, 40.0), radius: 8.0 }];
        for scale in [1.0, 1.5] {
            let (plain, _, _) = backdrop_scene(scale);
            let before = TestInput::present_frame(&plain, 1_000_000_000 + FRAME_NS).unwrap();

            let (cleared, _, veil) = backdrop_scene(scale);
            let mut then = 1_000_000_000 + FRAME_NS;
            TestInput::present_frame(&cleared, then);
            veil.core().set_backdrop(&areas, 10.0, 1.8);
            then += FRAME_NS;
            TestInput::present_frame(&cleared, then);
            veil.core().set_backdrop(&[], 10.0, 1.0);
            then += FRAME_NS;
            let after = TestInput::present_frame(&cleared, then).unwrap();
            assert_eq!(0, max_difference(&before, &after));
        }
    }

    #[test]
    fn backdrop_areas_blur_what_lies_under_the_view() {
        let areas = [BackdropArea { rect: RectF::new(20.0, 10.0, 80.0, 40.0), radius: 8.0 }];
        for scale in [1.0, 1.5] {
            let (window, _, veil) = backdrop_scene(scale);
            veil.core().set_backdrop(&areas, 10.0, 1.0);
            let shown = TestInput::present_frame(&window, 1_000_000_000 + FRAME_NS).unwrap();
            let px = |logical: f64| (logical * scale) as i32;
            assert!(green_range(&shown, px(80.0), px(120.0), px(70.0)) < 40);
            assert!(green_range(&shown, px(80.0), px(120.0), px(110.0)) > 200);
            assert!(green_range(&shown, px(42.0), px(58.0), px(95.0)) > 120);
            let mark = shown.peek_pixels().unwrap().get_color((px(46.0), px(46.0)));
            assert!(mark.r() < 0x50);
        }
    }

    #[test]
    fn backdrop_changes_under_the_area_blur_it_again() {
        let areas = [BackdropArea { rect: RectF::new(20.0, 10.0, 80.0, 40.0), radius: 8.0 }];
        for scale in [1.0, 1.5] {
            let (window, stripes, veil) = backdrop_scene(scale);
            veil.core().set_backdrop(&areas, 10.0, 1.0);
            let mut now = 1_000_000_000u64;
            for _ in 0..4 {
                now += FRAME_NS;
                TestInput::present_frame(&window, now);
            }
            stripes.band.set(true);
            stripes.core().request_paint_rect(RectF::new(0.0, 0.0, 200.0, 44.0));
            now += FRAME_NS;
            let changed = TestInput::present_frame(&window, now).unwrap();

            let (fresh, fresh_stripes, fresh_veil) = backdrop_scene(scale);
            fresh_stripes.band.set(true);
            fresh_veil.core().set_backdrop(&areas, 10.0, 1.0);
            let whole = TestInput::present_frame(&fresh, 1_000_000_000 + FRAME_NS).unwrap();
            assert!(max_difference(&changed, &whole) <= 2);
        }
    }
}
