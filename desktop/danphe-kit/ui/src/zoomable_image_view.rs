// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A picture fitted to the view, never enlarged past its own pixels until
//! the person zooms. Zoom 1 is one picture pixel per device pixel.
//! Ctrl+wheel and pinch zoom about the pointer, a double click toggles fit
//! and actual size, and a zoomed picture pans by dragging and scrolling.
//! The fitted decode is joined by a full-resolution one from the first zoom
//! past fit, and decoded again when the view grows; an SVG is drawn again
//! at the zoom it comes to rest at, and an animated picture plays.
//!
//! The view holds a scroll view, whose content draws the picture; it sees
//! that scroll view's wheel steps first, and pinches and the pointer over
//! all of it.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::timer::Timer;

use crate::animated_image::AnimatedImage;
use crate::animation::{Animation, Easing};
use crate::event::{CONTROL, CursorShape, GestureEvent, GestureType, MouseButton, PointerEvent, ScrollEvent};
use crate::geometry::{PointF, RectF, SizeF};
use crate::image_info::ImageInfo;
use crate::image_view::{FillMode, ImageView, Status};
use crate::painter::Painter;
use crate::scroll_bar::ScrollBar;
use crate::scroll_view::ScrollView;
use crate::view::{View, ViewCore, new_view};

/// The largest texture to ask for; a 50 MP photo stays inside common GPU
/// limits.
fn capped_size(width: f64, height: f64) -> SizeF {
    let scale = (8192.0 / width.max(height)).min(1.0);
    SizeF::new((width * scale).round(), (height * scale).round())
}

/// The scrolled content: the frame, centred while smaller than the view,
/// and its two layers.
struct Canvas {
    core: ViewCore,
    this: RefCell<Weak<Canvas>>,
    view: RefCell<Weak<ZoomableImageView>>,
    fit: Rc<ImageView>,
    detail: Rc<ImageView>,
    animated_path: RefCell<String>,
    animated: RefCell<Option<AnimatedImage>>,
    animated_failed: Cell<bool>,
    panning: Cell<bool>,
    start: Cell<PointF>,
    start_pan: Cell<PointF>,
}

impl Canvas {
    fn view(&self) -> Option<Rc<ZoomableImageView>> {
        self.view.borrow().upgrade()
    }

    /// GIF, APNG and animated WebP play as an animated picture instead.
    fn set_animated(&self, path: &str) {
        *self.animated_path.borrow_mut() = path.to_owned();
        self.animated.borrow_mut().take();
        self.load_animated();
    }

    fn animated_loading(&self) -> bool {
        !self.animated_path.borrow().is_empty()
            && self.animated.borrow().as_ref().is_none_or(|animated| !animated.is_loaded())
            && !self.animated_failed.get()
    }

    fn load_animated(&self) {
        let path = self.animated_path.borrow().clone();
        if path.is_empty() || self.animated.borrow().is_some() {
            return;
        }
        let Some(window) = self.core.window() else { return };
        self.animated_failed.set(false);
        let animated = AnimatedImage::new(Some(&window));
        let weak = self.this.borrow().clone();
        let on_loaded = weak.clone();
        animated.set_on_loaded(move |ok| {
            let Some(canvas) = on_loaded.upgrade() else { return };
            canvas.animated_failed.set(!ok);
            if ok {
                if let Some(animated) = canvas.animated.borrow().as_ref() {
                    animated.set_playing(true);
                }
            }
            canvas.core.request_paint();
            if let Some(zoomable) = canvas.view() {
                zoomable.status_changed();
            }
        });
        animated.set_on_frame_changed(move || {
            if let Some(canvas) = weak.upgrade() {
                canvas.core.request_paint();
            }
        });
        animated.load(&path);
        *self.animated.borrow_mut() = Some(animated);
    }

    fn update_cursor(&self) {
        if !self.panning.get() {
            let zoomed = self.view().is_some_and(|view| view.is_zoomed());
            self.core.set_cursor_shape(if zoomed { CursorShape::Grab } else { CursorShape::Default });
        }
    }

    /// A point of the content in the view's coordinates.
    fn view_point(&self, content: PointF) -> PointF {
        let pan = self.view().map_or_else(PointF::default, |view| view.scroll_position());
        PointF::new(content.x - pan.x, content.y - pan.y)
    }
}

impl View for Canvas {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let Some(view) = self.view() else { return SizeF::default() };
        let frame = view.frame_size();
        let geometry = view.core.geometry();
        SizeF::new(geometry.width.max(frame.width), geometry.height.max(view.top_inset.get() + frame.height))
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn paint(&self, painter: &mut Painter) {
        if let Some(animated) = self.animated.borrow().as_ref() {
            if animated.is_loaded() {
                animated.draw(painter, self.fit.core().geometry(), true);
            }
        }
    }

    fn layout(&self) {
        let Some(view) = self.view() else { return };
        let frame = view.frame_size();
        let zoom = view.zoom.get();
        let rect = RectF::new(view.snap(view.frame_x(zoom)), view.snap(view.frame_y(zoom)), frame.width, frame.height);
        self.fit.core().set_geometry(rect);
        self.detail.core().set_geometry(rect);
        self.load_animated();
        self.detail.core().set_visible(view.is_zoomed() && self.detail.status() == Status::Ready);
    }

    fn pointer_press(&self, event: &PointerEvent) {
        let Some(view) = self.view() else { return };
        if event.button == MouseButton::Right {
            let callback = view.on_context_menu_requested.borrow().clone();
            if let Some(callback) = callback {
                callback(self.core.map_to_window(event.position));
                return;
            }
        }
        if event.click_count == 2 {
            view.toggle_actual_size(self.view_point(event.position));
            return;
        }
        self.panning.set(view.is_zoomed());
        if !self.panning.get() {
            return;
        }
        view.stop_animation();
        view.anchored.set(false);
        self.start.set(self.core.map_to_window(event.position));
        self.start_pan.set(view.scroll_position());
        self.core.set_cursor_shape(CursorShape::Grabbing);
    }

    fn pointer_move(&self, event: &PointerEvent) {
        if !self.panning.get() {
            return;
        }
        let Some(view) = self.view() else { return };
        let now = self.core.map_to_window(event.position);
        let (start, start_pan) = (self.start.get(), self.start_pan.get());
        view.set_pan(start_pan.x - (now.x - start.x), start_pan.y - (now.y - start.y));
    }

    fn pointer_release(&self, _event: &PointerEvent) {
        self.panning.set(false);
        self.update_cursor();
    }

}

/// A picture to look at closely.
pub struct ZoomableImageView {
    core: ViewCore,
    this: RefCell<Weak<ZoomableImageView>>,
    scroll: Rc<ScrollView>,
    canvas: Rc<Canvas>,
    path: RefCell<String>,
    info: Cell<ImageInfo>,
    ratio: Cell<f64>,
    quarter_turns: Cell<i32>,
    zoom: Cell<f64>,
    fitted: Cell<bool>,
    anchored: Cell<bool>,
    anchor_view: Cell<PointF>,
    anchor_image: Cell<PointF>,
    pointer: Cell<PointF>,
    animation_from: Cell<f64>,
    animation_to: Cell<f64>,
    animation: RefCell<Option<Animation>>,
    vector_timer: RefCell<Option<Timer>>,
    // The size the fitted layer decodes at.
    fit_source: Cell<SizeF>,
    refit_timer: RefCell<Option<Timer>>,
    last_size: Cell<SizeF>,
    pinch_scale: Cell<f64>,
    top_inset: Cell<f64>,
    on_status_changed: RefCell<Option<Rc<dyn Fn()>>>,
    on_context_menu_requested: RefCell<Option<Rc<dyn Fn(PointF)>>>,
    scroll_handler: RefCell<Option<Rc<dyn Fn(&ScrollEvent) -> bool>>>,
}

impl ZoomableImageView {
    pub fn new() -> Rc<ZoomableImageView> {
        let fit = ImageView::new("");
        fit.set_fill_mode(FillMode::PreserveAspectFit);
        fit.set_auto_transform(true);
        let detail = ImageView::new("");
        detail.set_fill_mode(FillMode::PreserveAspectFit);
        detail.set_auto_transform(true);
        detail.core().set_visible(false);
        let canvas = new_view(|core| Canvas {
            core,
            this: RefCell::new(Weak::new()),
            view: RefCell::new(Weak::new()),
            fit: fit.clone(),
            detail: detail.clone(),
            animated_path: RefCell::new(String::new()),
            animated: RefCell::new(None),
            animated_failed: Cell::new(false),
            panning: Cell::new(false),
            start: Cell::new(PointF::default()),
            start_pan: Cell::new(PointF::default()),
        });
        *canvas.this.borrow_mut() = Rc::downgrade(&canvas);
        canvas.core.add_child(fit.clone());
        canvas.core.add_child(detail.clone());
        let scroll = ScrollView::new();
        scroll.set_scroll_directions(true, true);
        scroll.core().set_clips_children(true);
        scroll.set_content(canvas.clone());

        let view = new_view(|core| ZoomableImageView {
            core,
            this: RefCell::new(Weak::new()),
            scroll: scroll.clone(),
            canvas: canvas.clone(),
            path: RefCell::new(String::new()),
            info: Cell::new(ImageInfo::default()),
            ratio: Cell::new(1.0),
            quarter_turns: Cell::new(0),
            zoom: Cell::new(1.0),
            fitted: Cell::new(true),
            anchored: Cell::new(false),
            anchor_view: Cell::new(PointF::default()),
            anchor_image: Cell::new(PointF::default()),
            pointer: Cell::new(PointF::default()),
            animation_from: Cell::new(1.0),
            animation_to: Cell::new(1.0),
            animation: RefCell::new(None),
            vector_timer: RefCell::new(None),
            fit_source: Cell::new(SizeF::default()),
            refit_timer: RefCell::new(None),
            last_size: Cell::new(SizeF::default()),
            pinch_scale: Cell::new(1.0),
            top_inset: Cell::new(0.0),
            on_status_changed: RefCell::new(None),
            on_context_menu_requested: RefCell::new(None),
            scroll_handler: RefCell::new(None),
        });
        *view.this.borrow_mut() = Rc::downgrade(&view);
        // The pointer over the picture and over the scroll bars alike, and
        // every scroll step over either, as the scroll view the C++ toolkit's
        // view was saw them.
        view.core.set_tracks_hover(true);
        let weak = Rc::downgrade(&view);
        scroll.set_scroll_filter(move |event| weak.upgrade().is_some_and(|view| view.zoom_scroll(event)));
        view.core.add_child(scroll);
        *canvas.view.borrow_mut() = Rc::downgrade(&view);

        let weak = Rc::downgrade(&view);
        fit.set_on_status_changed(move |_| {
            if let Some(view) = weak.upgrade() {
                view.status_changed();
            }
        });
        let weak = Rc::downgrade(&canvas);
        detail.set_on_status_changed(move |_| {
            if let Some(canvas) = weak.upgrade() {
                canvas.core.request_layout();
            }
        });
        view.make_timers();
        view
    }

    fn make_timers(self: &Rc<Self>) {
        // Timers need the thread's loop; a view made without one has none.
        if danphe_base::event_loop::EventLoop::current().is_none() {
            return;
        }
        // A vector picture is drawn again at the zoom it comes to rest at.
        let vector = Timer::new();
        vector.set_single_shot(true);
        vector.set_interval(Duration::from_millis(150));
        let weak = Rc::downgrade(self);
        vector.set_on_timeout(move || {
            let Some(view) = weak.upgrade() else { return };
            if view.is_zoomed() {
                let ratio = view.ratio.get();
                let frame = view.upright(view.frame_size());
                let size = capped_size((frame.width * ratio).ceil(), (frame.height * ratio).ceil());
                view.canvas.detail.set_source_size(SizeF::new(size.width / ratio, size.height / ratio));
            }
        });
        *self.vector_timer.borrow_mut() = Some(vector);

        // The fitted decode grows with the view once a resize comes to rest.
        let refit = Timer::new();
        refit.set_single_shot(true);
        refit.set_interval(Duration::from_millis(150));
        let weak = Rc::downgrade(self);
        refit.set_on_timeout(move || {
            let Some(view) = weak.upgrade() else { return };
            if !view.fitted.get() {
                return;
            }
            let ratio = view.ratio.get();
            let frame = view.upright(view.frame_size());
            let source = view.fit_source.get();
            if (frame.width * ratio).ceil() > (source.width * ratio).ceil()
                || (frame.height * ratio).ceil() > (source.height * ratio).ceil()
            {
                view.fit_source.set(frame);
                view.canvas.fit.set_source_size(frame);
            }
        });
        *self.refit_timer.borrow_mut() = Some(refit);
    }

    fn status_changed(&self) {
        let callback = self.on_status_changed.borrow().clone();
        if let Some(callback) = callback {
            callback();
        }
    }

    /// The file and what its header says; an empty path shows nothing.
    /// `prepared` is the size in device pixels that an image view fitting
    /// the file with its EXIF orientation applied decoded it at, so it
    /// comes from the picture cache; empty decodes at the view's size.
    /// `ratio` is the device pixels per logical pixel the picture is shown
    /// at.
    pub fn set_image(&self, path: &str, info: ImageInfo, prepared: SizeF, ratio: f64) {
        *self.path.borrow_mut() = path.to_owned();
        self.info.set(info);
        self.ratio.set(if ratio > 0.0 { ratio } else { 1.0 });
        self.quarter_turns.set(0);
        self.canvas.fit.set_quarter_turns(0);
        self.canvas.detail.set_quarter_turns(0);
        self.canvas.detail.set_source("");
        self.reset_zoom();
        // The size first, so the new source is decoded once.
        let ratio = self.ratio.get();
        let fit_source = if prepared.width > 0.0 {
            SizeF::new(prepared.width / ratio, prepared.height / ratio)
        } else {
            self.core.geometry().size()
        };
        self.fit_source.set(fit_source);
        self.canvas.fit.set_source_size(fit_source);
        self.canvas.fit.set_source(if info.animated { "" } else { path });
        self.canvas.set_animated(if info.animated { path } else { "" });
        self.canvas.core.request_layout();
        self.core.request_layout();
    }

    pub fn is_loading(&self) -> bool {
        if self.info.get().animated {
            return self.canvas.animated_loading();
        }
        self.canvas.fit.status() == Status::Loading
    }

    pub fn has_failed(&self) -> bool {
        if self.info.get().animated {
            return self.canvas.animated_failed.get();
        }
        self.canvas.fit.status() == Status::Error
    }

    /// Past the fitted zoom.
    pub fn is_zoomed(&self) -> bool {
        self.zoom.get() > self.fit_zoom() + 0.0001
    }

    /// Device pixels per picture pixel: 1 is the actual size.
    pub fn zoom(&self) -> f64 {
        self.zoom.get()
    }

    /// The point of the picture, in its pixels, under a point of the view.
    pub fn image_point(&self, at: PointF) -> PointF {
        let pan = self.scroll_position();
        let (zoom, ratio) = (self.zoom.get(), self.ratio.get());
        PointF::new((at.x + pan.x - self.frame_x(zoom)) / zoom * ratio, (at.y + pan.y - self.frame_y(zoom)) / zoom * ratio)
    }

    /// Turns the picture as shown this many quarters clockwise, fitted
    /// again, without decoding it again; it then shows its fitted layer
    /// alone, zoomed or not, until [`set_image`](Self::set_image) turns it
    /// back.
    pub fn set_quarter_turns(&self, turns: i32) {
        let turns = turns.rem_euclid(4);
        if turns == self.quarter_turns.get() {
            return;
        }
        self.quarter_turns.set(turns);
        self.canvas.fit.set_quarter_turns(turns);
        self.canvas.detail.set_quarter_turns(turns);
        self.reset_zoom();
    }

    pub fn quarter_turns(&self) -> i32 {
        self.quarter_turns.get()
    }

    /// Shows the picture at this zoom with the content at this scroll
    /// position, as the person left another view of the same picture.
    pub fn set_zoom_and_position(&self, zoom: f64, position: PointF) {
        self.stop_animation();
        let zoom = zoom.clamp(self.fit_zoom(), self.max_zoom());
        self.fitted.set(zoom <= self.fit_zoom() + 0.0001);
        self.anchored.set(false);
        self.set_zoom(zoom);
        self.set_pan(position.x, position.y);
    }

    /// Steps compound on an animation's target, so quick wheel clicks add
    /// up.
    pub fn zoom_by(&self, factor: f64, at: PointF, animate: bool) {
        let running = self.animation.borrow().as_ref().is_some_and(Animation::is_running);
        let base = if running { self.animation_to.get() } else { self.zoom.get() };
        self.zoom_to(base * factor, at, animate);
    }

    pub fn zoom_to(&self, target: f64, at: PointF, animate: bool) {
        let target = target.clamp(self.fit_zoom(), self.max_zoom());
        let pan = self.scroll_position();
        let zoom = self.zoom.get();
        self.anchor_image.set(PointF::new(
            ((at.x + pan.x - self.frame_x(zoom)) / zoom).clamp(0.0, self.natural_width()),
            ((at.y + pan.y - self.frame_y(zoom)) / zoom).clamp(0.0, self.natural_height()),
        ));
        self.anchor_view.set(at);
        self.fitted.set(target <= self.fit_zoom() + 0.0001);
        self.stop_animation();
        self.anchored.set(true);
        let window = self.core.window();
        if animate && (target - zoom).abs() > 0.0001 && window.is_some() {
            if self.animation.borrow().is_none() {
                let animation = Animation::new(window.as_ref());
                animation.set_duration(Duration::from_millis(200));
                animation.set_easing(Easing::OutCubic);
                let weak = self.this.borrow().clone();
                animation.set_on_update(move |value| {
                    let Some(view) = weak.upgrade() else { return };
                    let (from, to) = (view.animation_from.get(), view.animation_to.get());
                    view.set_zoom(from + (to - from) * value);
                });
                *self.animation.borrow_mut() = Some(animation);
            }
            self.animation_from.set(zoom);
            self.animation_to.set(target);
            if let Some(animation) = self.animation.borrow().as_ref() {
                animation.start();
            }
        } else {
            self.set_zoom(target);
        }
    }

    pub fn zoom_to_fit(&self) {
        self.zoom_to(self.fit_zoom(), self.center(), true);
    }

    pub fn zoom_to_actual_size(&self) {
        self.zoom_to(1.0, self.center(), true);
    }

    /// The middle of the area below the top inset.
    pub fn center(&self) -> PointF {
        let geometry = self.core.geometry();
        let inset = self.top_inset.get();
        PointF::new(geometry.width / 2.0, inset + (geometry.height - inset) / 2.0)
    }

    /// The top this far down lies under a floating header: the picture is
    /// fitted and centred below it, and a zoomed picture pans under it.
    pub fn set_top_inset(&self, inset: f64) {
        if inset == self.top_inset.get() {
            return;
        }
        self.top_inset.set(inset);
        self.scroll.set_vertical_bar_padding(inset + ScrollBar::INSET, ScrollBar::INSET);
        // A new viewport, as a resize is.
        self.last_size.set(SizeF::default());
        self.canvas.core.request_layout();
        self.core.request_layout();
    }

    pub fn top_inset(&self) -> f64 {
        self.top_inset.get()
    }

    pub fn set_on_status_changed(&self, callback: impl Fn() + 'static) {
        *self.on_status_changed.borrow_mut() = Some(Rc::new(callback));
    }

    /// A right press, at its position in the window, instead of a pan.
    pub fn set_on_context_menu_requested(&self, callback: impl Fn(PointF) + 'static) {
        *self.on_context_menu_requested.borrow_mut() = Some(Rc::new(callback));
    }

    /// Sees every scroll step over the picture before the view does, as a
    /// subclass overriding scroll would; true takes the step, as a two-finger
    /// swipe stepping between pictures does.
    pub fn set_scroll_handler(&self, handler: impl Fn(&ScrollEvent) -> bool + 'static) {
        *self.scroll_handler.borrow_mut() = Some(Rc::new(handler));
    }

    /// The scroll view the picture pans in.
    pub fn scroll_view(&self) -> &Rc<ScrollView> {
        &self.scroll
    }

    pub fn scroll_position(&self) -> PointF {
        self.scroll.scroll_position()
    }

    pub fn set_scroll_position(&self, position: PointF) {
        self.scroll.set_scroll_position(position);
    }

    pub fn content_size(&self) -> SizeF {
        self.scroll.content_size()
    }

    fn natural_width(&self) -> f64 {
        let info = self.info.get();
        if info.width <= 0 || info.height <= 0 {
            return self.core.geometry().width.max(1.0);
        }
        f64::from(if self.quarter_turns.get() % 2 != 0 { info.height } else { info.width }) / self.ratio.get()
    }

    fn natural_height(&self) -> f64 {
        let info = self.info.get();
        if info.width <= 0 || info.height <= 0 {
            return self.core.geometry().height.max(1.0);
        }
        f64::from(if self.quarter_turns.get() % 2 != 0 { info.width } else { info.height }) / self.ratio.get()
    }

    fn frame_size(&self) -> SizeF {
        SizeF::new(self.natural_width() * self.zoom.get(), self.natural_height() * self.zoom.get())
    }

    /// The upright size of a frame of the picture as shown.
    fn upright(&self, frame: SizeF) -> SizeF {
        if self.quarter_turns.get() % 2 != 0 { SizeF::new(frame.height, frame.width) } else { frame }
    }

    fn fit_zoom(&self) -> f64 {
        let geometry = self.core.geometry();
        let width = geometry.width;
        let height = geometry.height - self.top_inset.get();
        if width <= 0.0 || height <= 0.0 {
            return 1.0;
        }
        1.0f64.min(width / self.natural_width()).min(height / self.natural_height())
    }

    fn max_zoom(&self) -> f64 {
        self.fit_zoom().max(8.0)
    }

    /// Where the frame sits in the content at a zoom: centred while smaller
    /// than the view.
    fn frame_x(&self, zoom: f64) -> f64 {
        ((self.core.geometry().width - self.natural_width() * zoom) / 2.0).max(0.0)
    }

    fn frame_y(&self, zoom: f64) -> f64 {
        let inset = self.top_inset.get();
        inset + ((self.core.geometry().height - inset - self.natural_height() * zoom) / 2.0).max(0.0)
    }

    fn snap(&self, value: f64) -> f64 {
        (value * self.ratio.get()).round() / self.ratio.get()
    }

    fn set_pan(&self, x: f64, y: f64) {
        let geometry = self.core.geometry();
        let max_x = (self.natural_width() * self.zoom.get() - geometry.width).max(0.0);
        let max_y = (self.top_inset.get() + self.natural_height() * self.zoom.get() - geometry.height).max(0.0);
        self.scroll.set_scroll_position(PointF::new(x.clamp(0.0, max_x), y.clamp(0.0, max_y)));
    }

    fn stop_animation(&self) {
        if let Some(animation) = self.animation.borrow().as_ref() {
            animation.stop();
        }
    }

    fn reset_zoom(&self) {
        self.stop_animation();
        self.anchored.set(false);
        self.fitted.set(true);
        self.zoom.set(self.fit_zoom());
        self.canvas.core.request_layout();
        self.core.request_layout();
        self.set_pan(0.0, 0.0);
        self.canvas.update_cursor();
    }

    fn set_zoom(&self, zoom: f64) {
        self.zoom.set(zoom);
        // Laid out now, so the pan below is clamped against the new content.
        self.canvas.core.request_layout();
        self.layout();
        if self.anchored.get() {
            let (image, at) = (self.anchor_image.get(), self.anchor_view.get());
            self.set_pan(self.frame_x(zoom) + image.x * zoom - at.x, self.frame_y(zoom) + image.y * zoom - at.y);
        } else {
            let position = self.scroll_position();
            self.set_pan(position.x, position.y);
        }
        if self.is_zoomed() {
            self.start_detail();
        }
        if self.info.get().vector {
            if let Some(timer) = self.vector_timer.borrow().as_ref() {
                timer.start();
            }
        }
        self.canvas.update_cursor();
    }

    /// The full-resolution decode, the first time the picture is zoomed past
    /// fit.
    fn start_detail(&self) {
        let info = self.info.get();
        // A turned picture shows its fitted layer until set_image.
        if !self.canvas.detail.source().is_empty() || info.animated || self.quarter_turns.get() != 0 {
            return;
        }
        if !info.vector && info.width > 0 && info.height > 0 {
            let size = capped_size(f64::from(info.width), f64::from(info.height));
            let ratio = self.ratio.get();
            self.canvas.detail.set_source_size(SizeF::new(size.width / ratio, size.height / ratio));
            self.canvas.detail.set_mipmap(true);
        } else if !info.vector {
            return;
        }
        let path = self.path.borrow().clone();
        self.canvas.detail.set_source(&path);
    }

    fn toggle_actual_size(&self, at: PointF) {
        if self.is_zoomed() {
            self.zoom_to(self.fit_zoom(), at, true);
        } else {
            self.zoom_to(if self.fit_zoom() < 1.0 { 1.0 } else { 2.0 }, at, true);
        }
    }

    /// Ctrl and the wheel zoom about the pointer; anything else scrolls.
    fn zoom_scroll(&self, event: &ScrollEvent) -> bool {
        let handler = self.scroll_handler.borrow().clone();
        if handler.is_some_and(|handler| handler(event)) {
            return true;
        }
        if event.modifiers & CONTROL == 0 {
            // A pan ends a running zoom, or its anchor would pull the view
            // back.
            let running = self.animation.borrow().as_ref().is_some_and(Animation::is_running);
            if running {
                self.stop_animation();
                self.set_zoom(self.animation_to.get());
            }
            self.anchored.set(false);
            return false;
        }
        if event.value120_y != 0 {
            self.zoom_by(1.25f64.powf(-f64::from(event.value120_y) / 120.0), self.pointer.get(), true);
        } else if event.delta_y != 0.0 {
            self.zoom_by(1.006f64.powf(-event.delta_y), self.pointer.get(), false);
        }
        true
    }

    fn zoom_gesture(&self, event: &GestureEvent) -> bool {
        match event.kind {
            GestureType::PinchBegin => {
                self.pinch_scale.set(1.0);
                true
            }
            GestureType::PinchUpdate => {
                let delta = event.scale / self.pinch_scale.get();
                self.pinch_scale.set(event.scale);
                self.zoom_to(self.zoom.get() * delta, self.pointer.get(), false);
                true
            }
            GestureType::PinchEnd => true,
            _ => false,
        }
    }
}

impl View for ZoomableImageView {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn hover_move(&self, event: &PointerEvent) {
        self.pointer.set(event.position);
    }

    fn gesture(&self, event: &GestureEvent) -> bool {
        self.zoom_gesture(event)
    }

    fn layout(&self) {
        let size = self.core.geometry().size();
        if size != self.last_size.get() {
            self.last_size.set(size);
            if self.fitted.get() {
                self.zoom.set(self.fit_zoom());
                self.canvas.core.request_layout();
                let source = self.fit_source.get();
                if source.width > 0.0 && source.height > 0.0 && !self.info.get().animated {
                    if let Some(timer) = self.refit_timer.borrow().as_ref() {
                        timer.start();
                    }
                }
            }
        }
        self.scroll.core().set_geometry(self.core.local_rect());
        self.scroll.layout();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use danphe_base::event_loop::EventLoop;

    use super::*;
    use crate::geometry::Color;
    use crate::image::Image;
    use crate::image_info::read_image_info;
    use crate::image_view::tests::{Folder, Grab};
    use crate::test_input::TestInput;
    use crate::window::Window;

    struct Fixture {
        event_loop: EventLoop,
        folder: Folder,
        window: Window,
        view: Rc<ZoomableImageView>,
    }

    impl Fixture {
        fn new(name: &str) -> Fixture {
            let event_loop = EventLoop::new().unwrap();
            let window = Window::new();
            window.resize(SizeF::new(100.0, 100.0));
            let view = ZoomableImageView::new();
            window.set_content_view(view.clone());
            window.show();
            Grab::of(&window);
            Fixture { event_loop, folder: Folder::new(&format!("zoomable-{name}")), window, view }
        }

        fn write_png(&self, name: &str, width: i32, height: i32) -> String {
            let mut image = Image::new(width, height);
            for y in 0..height {
                for x in 0..width {
                    image.set_pixel(x, y, Color::rgb(0xFF0000));
                }
            }
            let path = self.folder.path(name);
            assert!(image.save_png(&path));
            path
        }

        fn show(&self, path: &str) {
            self.view.set_image(path, read_image_info(path, "image/png"), SizeF::default(), 1.0);
            Grab::of(&self.window);
        }

        fn gesture(&self, kind: GestureType, scale: f64) {
            let event = GestureEvent { kind, scale, ..GestureEvent::default() };
            self.window.inner().embedded_gesture(&event);
        }
    }

    #[test]
    fn zooms_about_the_anchor_and_fits_again_on_a_new_image() {
        let fixture = Fixture::new("anchor");
        let path = fixture.write_png("wide.png", 200, 100);
        fixture.show(&path);
        let view = &fixture.view;
        assert!(!view.is_zoomed());
        // The centre of the fitted 100 × 50 frame stays under the view's
        // centre.
        view.zoom_to(1.0, view.center(), false);
        assert!(view.is_zoomed());
        assert_eq!(view.scroll_position().x, 50.0);
        assert_eq!(view.scroll_position().y, 0.0);
        fixture.show(&path);
        assert!(!view.is_zoomed());
        assert_eq!(view.scroll_position().x, 0.0);
    }

    #[test]
    fn small_images_are_not_enlarged_to_fit() {
        let fixture = Fixture::new("small");
        fixture.show(&fixture.write_png("small.png", 20, 10));
        let view = &fixture.view;
        view.zoom_to(1.0, view.center(), false);
        assert!(!view.is_zoomed());
        view.zoom_to(2.0, view.center(), false);
        assert!(view.is_zoomed());
    }

    #[test]
    fn a_pinch_zooms_about_the_pointer() {
        let fixture = Fixture::new("pinch");
        fixture.show(&fixture.write_png("pinch.png", 400, 400));
        let view = &fixture.view;
        let pointer = PointF::new(30.0, 70.0);
        TestInput::move_pointer(&fixture.window, pointer);
        let before = view.image_point(pointer);
        fixture.gesture(GestureType::PinchBegin, 1.0);
        fixture.gesture(GestureType::PinchUpdate, 3.0);
        fixture.gesture(GestureType::PinchEnd, 3.0);
        assert_eq!(view.zoom(), 0.75);
        let after = view.image_point(pointer);
        assert!((after.x - before.x).abs() <= 0.5 && (after.y - before.y).abs() <= 0.5, "{after:?} {before:?}");
        // Not below the fit.
        fixture.gesture(GestureType::PinchBegin, 1.0);
        fixture.gesture(GestureType::PinchUpdate, 0.1);
        assert_eq!(view.zoom(), 0.25);
    }

    // The pointer over a scroll bar is where Ctrl and the wheel zoom about,
    // as over the picture.
    #[test]
    fn the_wheel_over_the_scroll_bars_zooms_about_the_pointer() {
        let fixture = Fixture::new("bars");
        fixture.show(&fixture.write_png("bars.png", 400, 400));
        let view = &fixture.view;
        view.zoom_to(1.0, view.center(), false);
        Grab::of(&fixture.window);
        // The vertical bar is the right 8 pixels.
        let pointer = PointF::new(96.0, 50.0);
        TestInput::move_pointer(&fixture.window, pointer);
        let before = view.image_point(pointer);
        let position = view.scroll_position();
        let event = ScrollEvent { delta_y: -40.0, precise: true, modifiers: CONTROL, ..ScrollEvent::default() };
        TestInput::scroll(&fixture.window, pointer, event);
        // Zoomed, not paged as Ctrl and the wheel page a scroll view.
        assert!((view.zoom() - 1.006f64.powf(40.0)).abs() < 1e-9, "{}", view.zoom());
        assert_ne!(view.scroll_position(), position);
        let after = view.image_point(pointer);
        assert!((after.x - before.x).abs() <= 0.5 && (after.y - before.y).abs() <= 0.5, "{after:?} {before:?}");
        // A step without Ctrl scrolls.
        let position = view.scroll_position();
        let zoom = view.zoom();
        let event = ScrollEvent { delta_y: 10.0, value120_y: 120, ..ScrollEvent::default() };
        TestInput::scroll(&fixture.window, PointF::new(50.0, 50.0), event);
        assert_eq!(view.zoom(), zoom);
        assert!(view.scroll_position().y > position.y);
    }

    #[test]
    fn a_quarter_turn_turns_the_picture_without_decoding_again() {
        let fixture = Fixture::new("turn");
        // Red on the left half, blue on the right.
        let mut image = Image::new(200, 100);
        for y in 0..100 {
            for x in 0..200 {
                image.set_pixel(x, y, Color::rgb(if x < 100 { 0xFF0000 } else { 0x0000FF }));
            }
        }
        let path = fixture.folder.path("halves.png");
        assert!(image.save_png(&path));
        fixture.show(&path);
        let view = &fixture.view;
        // Until the fitted decode is in.
        let deadline = Instant::now() + Duration::from_secs(5);
        while view.is_loading() && Instant::now() < deadline {
            fixture.event_loop.turn(Some(Duration::from_millis(5)));
        }
        view.set_quarter_turns(1);
        let shown = Grab::of(&fixture.window);
        // Turned clockwise: the left half is on top, in a 50 × 100 frame.
        assert_eq!(shown.pixel(50, 25), Color::rgb(0xFF0000));
        assert_eq!(shown.pixel(50, 75), Color::rgb(0x0000FF));
        assert_eq!(view.image_point(PointF::new(50.0, 0.0)).y, 0.0);
        assert!(!view.is_loading());
        fixture.show(&path);
        assert_eq!(view.quarter_turns(), 0);
    }

    // Under a floating header 20 tall the picture fits and centres below
    // it, and only a zoomed picture pans under it.
    #[test]
    fn a_top_inset_fits_below_the_header_and_pans_under_it() {
        let fixture = Fixture::new("inset");
        let view = &fixture.view;
        view.set_top_inset(20.0);
        fixture.show(&fixture.write_png("tall.png", 100, 200));
        Grab::of(&fixture.window);
        // 80 tall below the header: a 40 × 80 frame, centred there.
        assert_eq!(view.zoom(), 0.4);
        assert_eq!(view.center(), PointF::new(50.0, 60.0));
        let top = view.image_point(PointF::new(50.0, 20.0));
        assert!(top.y.abs() < 1e-9);
        assert_eq!(view.content_size().height, 100.0);
        view.zoom_to(1.0, view.center(), false);
        // 200 tall from 20 down: 120 past the view's bottom at the most.
        view.set_scroll_position(PointF::new(0.0, 1000.0));
        assert_eq!(view.scroll_position().y, 120.0);
        assert!((view.image_point(PointF::new(50.0, 99.5)).y - 199.5).abs() < 1e-9);
        view.set_scroll_position(PointF::new(0.0, 0.0));
        assert!(view.image_point(PointF::new(50.0, 20.0)).y.abs() < 1e-9);
    }
}
