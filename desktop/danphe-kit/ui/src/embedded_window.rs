// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Windows inside a process that owns the screen, such as the compositor,
//! on [`Platform::Embedded`](crate::application::Platform::Embedded). An
//! embedded window has no surface of its own: the host gives it a size, a
//! scale and the keyboard, feeds it input, renders it when it composites
//! and draws the pixels and the cursor itself. Nothing here blocks or
//! starts a thread.

use std::cell::{Cell, Ref, RefCell};
use std::ops::Deref;
use std::rc::Rc;

use crate::event::{CursorShape, KeyEvent, Modifiers, MouseButton, NO_MODIFIER, ScrollEvent, TextInputEvent, TextInputState};
use crate::geometry::{PointF, Rect, RectF, SizeF};
use crate::path::Path;
use crate::window::{PopupPlacement, Window, WindowInner};

/// What embedded windows ask of the process that hosts them, for what a
/// Wayland client asks of the compositor: popups placed by xdg_positioner's
/// rules, activation, text-input-v3 and the blur behind a window. One per
/// process, see [`EmbeddedWindow::set_host`]. A host draws the glass of
/// popups (the popup glass, tint included) into their blur rect, masked by
/// their blur shape, so menus paint no body of their own while one is set.
/// Every call comes on the UI thread, from inside the kit's calls; none may
/// drop the window it names. What a host leaves out refuses or ignores.
pub trait EmbeddedHost {
    /// A popup of an embedded window maps, at its size: place it against
    /// [`EmbeddedWindow::popup_parent`] by [`EmbeddedWindow::popup_placement`]
    /// (logical, the parent's coordinates) as an xdg_popup, stack it above
    /// the parent, give it the scale of the output it lands on and tell it
    /// where it went with [`EmbeddedWindow::set_popup_geometry`]. A grabbing
    /// popup holds an xdg_popup grab: a press outside the chain of popups of
    /// its root window dismisses them, innermost first, with
    /// [`EmbeddedWindow::close_popups`] on the root. Keys stay with the root
    /// window, which passes them to its innermost grabbing popup itself.
    fn popup_shown(&self, _popup: &EmbeddedWindow) {}
    /// A shown popup's size or placement changed, as xdg_popup.reposition:
    /// place it again.
    fn popup_repositioned(&self, _popup: &EmbeddedWindow) {}
    /// Off screen now, hidden or going: neither render it nor send it input
    /// any more.
    fn popup_hidden(&self, _popup: &EmbeddedWindow) {}
    /// [`Window::activate`]: the window asks for focus and to be raised.
    fn activation_requested(&self, _window: &EmbeddedWindow) {}
    /// text-input-v3 for the window's focused text view: a state enables it
    /// (or updates it), none disables it. Called only on a change, and only
    /// while the window has the keyboard. The change came from the input
    /// method's last event when `from_input_method`: text-input-v3's change
    /// cause. The input method's events go back through
    /// [`EmbeddedWindow::text_input`].
    fn text_input_changed(&self, _window: &EmbeddedWindow, _state: Option<&TextInputState>, _from_input_method: bool) {}
    /// The blur behind the window changed: [`EmbeddedWindow::blur_rect`],
    /// [`EmbeddedWindow::blur_radius`] and [`EmbeddedWindow::blur_shape`],
    /// as danphe_surface_blur_v1 takes them.
    fn blur_changed(&self, _window: &EmbeddedWindow) {}
}

thread_local! {
    static HOST: RefCell<Option<Rc<dyn EmbeddedHost>>> = const { RefCell::new(None) };
}

fn host() -> Option<Rc<dyn EmbeddedHost>> {
    HOST.with(|host| host.borrow().clone())
}

/// Pixels of the last render, kept by the window until the next render or
/// a change of size or scale.
#[derive(Default)]
pub struct Frame {
    pixels: Vec<u8>,
    cpu: bool,
    /// round(logical size × scale) on each axis.
    pub width: i32,
    pub height: i32,
    /// Bytes per row of [`Frame::pixels`]; 0 after a render on the GPU.
    pub stride: usize,
    /// Device pixels that changed since the render before; empty when none
    /// did. The whole frame after a change of size or scale.
    pub damage: Vec<Rect>,
}

impl Frame {
    /// RGBA8888, premultiplied, row by row; none before the first render on
    /// the CPU, and after a render on the GPU.
    pub fn pixels(&self) -> Option<&[u8]> {
        (self.cpu && !self.pixels.is_empty()).then_some(&self.pixels[..])
    }
}

/// A host texture drawn into for a render on the GPU.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuTexture {
    /// A GL_TEXTURE_2D of the host's with 8-bit RGBA texels, exactly the
    /// frame's size, on the context the [`crate::embedded_gpu::EmbeddedGpu`]
    /// was made on.
    pub id: u32,
    pub width: i32,
    pub height: i32,
    /// It still holds what the last render into it drew, and nothing was
    /// rendered elsewhere since: only the damage is repainted.
    pub keeps_last_frame: bool,
}

/// The embedded side of a window: what the host hears and reads.
pub(crate) struct EmbeddedPlatform {
    /// Drawn and heard by a host: made through [`EmbeddedWindow`]. A plain
    /// window of an embedded application is never drawn.
    pub(crate) owned: Cell<bool>,
    popup: bool,
    placement: Cell<PopupPlacement>,
    grab: bool,
    popup_shown: Cell<bool>,
    blur_rect: Cell<RectF>,
    blur_radius: Cell<f64>,
    blur_shape: RefCell<Path>,
    // What the host last heard; none while disabled.
    text_input: RefCell<Option<TextInputState>>,
    // The next state change comes from the input method.
    pub(crate) input_method_cause: Cell<bool>,
    // The buffer holds the last frame drawn on the CPU.
    holds_frame: Cell<bool>,
    render_requested: Cell<bool>,
    // The texture the last frame went into, 0 after a frame in memory, and
    // that texture as wrapped for drawing while it holds the last frame.
    last_texture: Cell<u32>,
    gpu_surface: RefCell<Option<(skia_safe::Surface, bool)>>,
    frame: RefCell<Frame>,
    begun_frame_ns: Cell<u64>,
    reported_shape: Cell<CursorShape>,
    popup_geometry: Cell<RectF>,
    on_render_requested: RefCell<Option<Rc<dyn Fn()>>>,
    on_cursor_shape_changed: RefCell<Option<Rc<dyn Fn(CursorShape)>>>,
}

impl EmbeddedPlatform {
    pub(crate) fn new(popup: bool, placement: PopupPlacement, grab: bool) -> EmbeddedPlatform {
        EmbeddedPlatform {
            owned: Cell::new(false),
            popup,
            placement: Cell::new(placement),
            grab,
            popup_shown: Cell::new(false),
            blur_rect: Cell::new(RectF::default()),
            blur_radius: Cell::new(0.0),
            blur_shape: RefCell::new(Path::new()),
            text_input: RefCell::new(None),
            input_method_cause: Cell::new(false),
            holds_frame: Cell::new(false),
            render_requested: Cell::new(false),
            last_texture: Cell::new(0),
            gpu_surface: RefCell::new(None),
            frame: RefCell::new(Frame::default()),
            begun_frame_ns: Cell::new(0),
            reported_shape: Cell::new(CursorShape::Default),
            popup_geometry: Cell::new(RectF::default()),
            on_render_requested: RefCell::new(None),
            on_cursor_shape_changed: RefCell::new(None),
        }
    }

    /// Tells the host a frame is wanted, once until it renders.
    pub(crate) fn request_render(&self) {
        if self.render_requested.replace(true) {
            return;
        }
        let handler = self.on_render_requested.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }

    pub(crate) fn shown(&self, window: &Rc<WindowInner>) {
        if self.popup && self.owned.get() && !self.popup_shown.replace(true) {
            if let Some(host) = host() {
                host.popup_shown(&EmbeddedWindow(Window::from_inner(window.clone())));
            }
        }
    }

    pub(crate) fn hidden(&self, window: &Rc<WindowInner>) {
        if !self.popup_shown.replace(false) {
            return;
        }
        if let (Some(host), true) = (host(), self.owned.get()) {
            host.popup_hidden(&EmbeddedWindow(Window::from_inner(window.clone())));
        }
    }

    pub(crate) fn set_placement(&self, window: &Rc<WindowInner>, placement: PopupPlacement) {
        self.placement.set(placement);
        self.repositioned(window);
    }

    pub(crate) fn repositioned(&self, window: &Rc<WindowInner>) {
        if let (true, true, Some(host)) = (self.popup_shown.get(), self.owned.get(), host()) {
            host.popup_repositioned(&EmbeddedWindow(Window::from_inner(window.clone())));
        }
    }

    pub(crate) fn activate(&self, window: &Rc<WindowInner>) {
        if let (true, Some(host)) = (self.owned.get(), host()) {
            host.activation_requested(&EmbeddedWindow(Window::from_inner(window.clone())));
        }
    }

    pub(crate) fn set_blur(&self, window: &Rc<WindowInner>, rect: RectF, radius: f64) {
        if self.blur_rect.get() == rect && self.blur_radius.get() == radius {
            return;
        }
        self.blur_rect.set(rect);
        self.blur_radius.set(radius);
        self.blur_changed(window);
    }

    pub(crate) fn set_blur_shape(&self, window: &Rc<WindowInner>, path: &Path) {
        if *self.blur_shape.borrow() == *path {
            return;
        }
        *self.blur_shape.borrow_mut() = path.clone();
        self.blur_changed(window);
    }

    fn blur_changed(&self, window: &Rc<WindowInner>) {
        if let (true, Some(host)) = (self.owned.get(), host()) {
            host.blur_changed(&EmbeddedWindow(Window::from_inner(window.clone())));
        }
    }

    /// As over text-input-v3: only changes go out, and the cause stays with
    /// the input method until a state is sent.
    pub(crate) fn set_text_input(&self, window: &Rc<WindowInner>, state: Option<&TextInputState>) {
        let same = match (&*self.text_input.borrow(), state) {
            (Some(old), Some(new)) => old == new,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        *self.text_input.borrow_mut() = state.cloned();
        let from_input_method = self.input_method_cause.replace(false);
        if let (true, Some(host)) = (self.owned.get(), host()) {
            host.text_input_changed(&EmbeddedWindow(Window::from_inner(window.clone())), state, from_input_method);
        }
    }

    pub(crate) fn set_cursor_shape(&self, shape: CursorShape) {
        if self.reported_shape.replace(shape) == shape {
            return;
        }
        let handler = self.on_cursor_shape_changed.borrow().clone();
        if let Some(handler) = handler {
            handler(shape);
        }
    }

    /// Paints a frame of `width` × `height` pixels, on the GPU into the
    /// target when there is one, else into memory; `paint` gets the canvas
    /// and whether it still holds the last frame. False when nothing could
    /// be drawn.
    pub(crate) fn present(
        &self,
        width: i32,
        height: i32,
        opaque: bool,
        gpu: Option<&crate::embedded_gpu::GpuTarget>,
        paint: impl FnOnce(&skia_safe::Canvas, bool),
    ) -> bool {
        if width <= 0 || height <= 0 {
            return false;
        }
        // Glyphs over a translucent frame stay greyscale.
        let props = crate::text::TextContext::current().surface_props(opaque);
        if let Some(target) = gpu {
            if target.width != width || target.height != height {
                return false;
            }
            let holds_frame = target.keeps_last_frame && self.last_texture.get() == target.texture;
            let mut slot = self.gpu_surface.borrow_mut();
            // A texture kept since the last frame is the same GL object, so
            // its framebuffer is too; any other may reuse a deleted name.
            let reusable = holds_frame
                && slot.as_mut().is_some_and(|(surface, was_opaque)| {
                    surface.width() == width
                        && surface.height() == height
                        && *was_opaque == opaque
                        && surface.direct_context().is_some_and(|context| target.is_context(&context))
                });
            if !reusable {
                *slot = target.wrap_texture(&props).map(|surface| (surface, opaque));
            }
            let Some((surface, _)) = slot.as_mut() else { return false };
            paint(surface.canvas(), holds_frame);
            target.flush(surface);
            self.last_texture.set(target.texture);
            self.holds_frame.set(false);
            return true;
        }
        let mut frame = self.frame.borrow_mut();
        if width != frame.width || height != frame.height || frame.pixels.is_empty() {
            frame.width = width;
            frame.height = height;
            frame.pixels = vec![0; width as usize * height as usize * 4];
            self.holds_frame.set(false);
        }
        let info = skia_safe::ImageInfo::new(
            (width, height),
            skia_safe::ColorType::RGBA8888,
            skia_safe::AlphaType::Premul,
            None,
        );
        let row_bytes = width as usize * 4;
        let Some(canvas) = skia_safe::Canvas::from_raster_direct(&info, &mut frame.pixels[..], row_bytes, Some(&props))
        else {
            return false;
        };
        paint(&canvas, self.holds_frame.get());
        drop(canvas);
        self.holds_frame.set(true);
        self.last_texture.set(0);
        self.gpu_surface.borrow_mut().take();
        true
    }
}

/// An embedded window. Cheap to clone: clones are the same window. Derefs
/// to its [`Window`].
#[derive(Clone)]
pub struct EmbeddedWindow(Window);

impl Deref for EmbeddedWindow {
    type Target = Window;

    fn deref(&self) -> &Window {
        &self.0
    }
}

impl Default for EmbeddedWindow {
    fn default() -> Self {
        EmbeddedWindow::new()
    }
}

impl EmbeddedWindow {
    /// A toplevel. Needs an embedded application.
    pub fn new() -> EmbeddedWindow {
        EmbeddedWindow::adopt(Window::new())
    }

    /// A popup of `parent`, as [`Window::new_popup`] makes them on an
    /// embedded application: the host hears of it through
    /// [`EmbeddedHost::popup_shown`] and places it.
    pub fn new_popup(parent: &Window, placement: PopupPlacement, grab: bool) -> EmbeddedWindow {
        let window = Window::new_popup(parent, placement, grab);
        EmbeddedWindow::adopt(window)
    }

    fn adopt(window: Window) -> EmbeddedWindow {
        let Some(platform) = window.inner().embedded() else {
            panic!("an EmbeddedWindow needs an embedded application (Application::new_embedded)");
        };
        platform.owned.set(true);
        // The shell's references match the unrounded layout.
        window.set_hinted_text_layout(false);
        // What the host composites it over shows through.
        window.set_background_color(Some(crate::colors::ColorRecipe::from(crate::geometry::Color::new(0, 0, 0, 0))));
        EmbeddedWindow(window)
    }

    /// The embedded window `window` is, if it is one.
    pub fn from_window(window: &Window) -> Option<EmbeddedWindow> {
        window.inner().embedded().filter(|platform| platform.owned.get()).map(|_| EmbeddedWindow(window.clone()))
    }

    pub fn window(&self) -> &Window {
        &self.0
    }

    fn platform(&self) -> Rc<EmbeddedPlatform> {
        self.0.inner().embedded().expect("an embedded window")
    }

    /// The process's host; none (the default) refuses or ignores what
    /// windows ask of it. Set it before the first window.
    pub fn set_host(host: Option<Rc<dyn EmbeddedHost>>) {
        HOST.with(|slot| *slot.borrow_mut() = host);
    }

    pub fn host() -> Option<Rc<dyn EmbeddedHost>> {
        host()
    }

    /// The logical size; fractional sizes are kept as they are. The window
    /// shows from the first size on.
    pub fn set_size(&self, size: SizeF) {
        self.0.inner().embedded_set_size(size);
    }

    /// The keyboard is the host's to give: keys reach the window either
    /// way, but carets blink and text fields show focus only while it has it.
    pub fn set_keyboard_focus(&self, focused: bool) {
        self.0.inner().embedded_set_keyboard_focus(focused);
    }

    /// [`Window::is_active`]: focus rings and other active looks.
    pub fn set_active(&self, active: bool) {
        self.0.inner().embedded_set_active(active);
    }

    /// A popup's parent; none for others.
    pub fn popup_parent(&self) -> Option<EmbeddedWindow> {
        self.0.parent_window().as_ref().and_then(EmbeddedWindow::from_window)
    }

    pub fn popup_placement(&self) -> PopupPlacement {
        self.platform().placement.get()
    }

    /// It holds an xdg_popup grab, see [`EmbeddedHost::popup_shown`].
    pub fn is_grabbing_popup(&self) -> bool {
        let platform = self.platform();
        platform.popup && platform.grab
    }

    /// Where the host placed the popup, in the parent's logical
    /// coordinates; a size other than the window's resizes it, as a
    /// positioner allowed to resize does.
    pub fn set_popup_geometry(&self, geometry: RectF) {
        self.platform().popup_geometry.set(geometry);
        if geometry.width > 0.0 && geometry.height > 0.0 {
            self.set_size(SizeF::new(geometry.width, geometry.height));
        }
    }

    pub fn popup_geometry(&self) -> RectF {
        self.platform().popup_geometry.get()
    }

    /// xdg_popup.popup_done, or a toplevel's close button: the window's
    /// close handler. A menu closes itself.
    pub fn request_close(&self) {
        self.0.close();
    }

    /// Dismisses every popup of the window, innermost first, as a broken
    /// grab does.
    pub fn close_popups(&self) {
        self.0.inner().embedded_close_popups();
    }

    /// The rounded rect the host blurs behind, in logical coordinates; an
    /// empty rect for none.
    pub fn blur_rect(&self) -> RectF {
        self.platform().blur_rect.get()
    }

    pub fn blur_radius(&self) -> f64 {
        self.platform().blur_radius.get()
    }

    /// The outline masking the blur instead of the rounded rect, in logical
    /// coordinates, as danphe_surface_blur_v1.set_shape; empty for none.
    pub fn blur_shape(&self) -> Path {
        self.platform().blur_shape.borrow().clone()
    }

    /// Lays the views out now rather than at the next render, as to read a
    /// view's place before the first frame.
    pub fn update_layout(&self) {
        self.0.inner().embedded_update_layout();
    }

    /// Whether a render would draw something new: a change, an animation
    /// running, a pending layout.
    pub fn needs_render(&self) -> bool {
        self.0.inner().embedded_needs_render()
    }

    /// Called once whenever a render becomes wanted, until the host renders;
    /// also after a render while animations run. It may come from inside
    /// any call into the kit, the input calls included.
    pub fn set_on_render_requested(&self, handler: impl Fn() + 'static) {
        *self.platform().on_render_requested.borrow_mut() = Some(Rc::new(handler));
    }

    /// Ticks animations at the frame time and lays out, which may resize the
    /// window: a host sizes the next render's texture by
    /// [`EmbeddedWindow::pixel_width`] and height after it. That render, at
    /// the same frame time, only paints.
    pub fn begin_frame(&self, frame_time_ns: u64) {
        let time = if frame_time_ns != 0 { frame_time_ns } else { crate::animation::monotonic_ns() };
        if self.0.inner().embedded_begin_frame(time) {
            self.platform().begun_frame_ns.set(time);
        }
    }

    // At begin_frame()'s time when it ran for this one.
    fn render_frame_at(&self, frame_time_ns: u64, gpu: Option<&crate::embedded_gpu::GpuTarget>) -> Option<bool> {
        let platform = self.platform();
        let begun = platform.begun_frame_ns.replace(0);
        if begun != 0 && (frame_time_ns == 0 || frame_time_ns == begun) {
            return self.0.inner().embedded_render(begun, true, gpu);
        }
        let time = if frame_time_ns != 0 { frame_time_ns } else { crate::animation::monotonic_ns() };
        self.0.inner().embedded_render(time, false, gpu)
    }

    /// Lays out, ticks animations at the frame time (nanoseconds of the
    /// monotonic clock, now when 0) and repaints what changed, into memory
    /// the window owns.
    pub fn render(&self, frame_time_ns: u64) -> Ref<'_, Frame> {
        let platform = self.platform();
        platform.render_requested.set(false);
        platform.frame.borrow_mut().damage.clear();
        if let Some(painted) = self.render_frame_at(frame_time_ns, None) {
            let size = self.pixel_size();
            {
                let mut frame = platform.frame.borrow_mut();
                frame.cpu = true;
                frame.width = size.0;
                frame.height = size.1;
                frame.stride = size.0.max(0) as usize * 4;
                if painted {
                    frame.damage.push(Rect::new(0, 0, size.0, size.1));
                }
            }
            self.finish_frame();
        }
        self.0.inner().embedded_frame()
    }

    /// As [`EmbeddedWindow::render`], with Skia on the GPU into the host's
    /// texture, its first row the frame's top as an upload of the CPU
    /// frame's pixels would put it. None when nothing was drawn: the context
    /// is not current or was lost, or the texture's size is not the frame's;
    /// render on the CPU then.
    pub fn render_gpu(
        &self,
        gpu: &crate::embedded_gpu::EmbeddedGpu,
        texture: &GpuTexture,
        frame_time_ns: u64,
    ) -> Option<Ref<'_, Frame>> {
        let (width, height) = self.pixel_size();
        if texture.width != width || texture.height != height || !self.0.inner().embedded_renderable() {
            return None;
        }
        let scope = gpu.scope()?;
        let target = scope.target(texture);
        let platform = self.platform();
        platform.render_requested.set(false);
        let painted = self.render_frame_at(frame_time_ns, Some(&target))?;
        drop(scope);
        {
            let mut frame = platform.frame.borrow_mut();
            frame.cpu = false;
            frame.width = texture.width;
            frame.height = texture.height;
            frame.stride = 0;
            frame.damage.clear();
            if painted {
                frame.damage.push(Rect::new(0, 0, texture.width, texture.height));
            }
        }
        self.finish_frame();
        Some(self.0.inner().embedded_frame())
    }

    /// The last frame.
    pub fn frame(&self) -> Ref<'_, Frame> {
        self.0.inner().embedded_frame()
    }

    // The next request, after either render.
    fn finish_frame(&self) {
        if self.0.inner().embedded_wants_another_frame() {
            self.platform().request_render();
        }
    }

    fn pixel_size(&self) -> (i32, i32) {
        (self.pixel_width(), self.pixel_height())
    }

    /// round(logical size × scale): the frame's size in pixels.
    pub fn pixel_width(&self) -> i32 {
        (self.0.size().width * self.0.scale()).round() as i32
    }

    pub fn pixel_height(&self) -> i32 {
        (self.0.size().height * self.0.scale()).round() as i32
    }

    /// Pointer input in the window's logical coordinates. Moves outside the
    /// window still go to a view holding a press.
    pub fn pointer_enter(&self, position: PointF) {
        if !self.0.is_hidden() {
            self.0.inner().embedded_pointer_enter(position);
        }
    }

    pub fn pointer_move(&self, position: PointF) {
        if self.0.is_hidden() {
            return;
        }
        self.0.inner().embedded_pointer_move(position);
    }

    pub fn pointer_leave(&self) {
        if !self.0.inner().embedded_pointer_leave() {
            return;
        }
        // Nothing in the window asks for a shape any more.
        self.platform().set_cursor_shape(CursorShape::Default);
    }

    pub fn pointer_button(&self, button: MouseButton, pressed: bool, modifiers: Modifiers) {
        if !self.0.is_hidden() {
            self.0.inner().embedded_pointer_button(button, pressed, modifiers);
        }
    }

    /// [`EmbeddedWindow::pointer_button`] without modifiers.
    pub fn pointer_button_plain(&self, button: MouseButton, pressed: bool) {
        self.pointer_button(button, pressed, NO_MODIFIER);
    }

    pub fn scroll(&self, event: &ScrollEvent) {
        if !self.0.is_hidden() {
            self.0.inner().embedded_scroll(event);
        }
    }

    /// A key as the host's xkb state gives it: the keysym of
    /// xkb_state_key_get_one_sym, its xkb_state_key_get_utf8 text and the
    /// modifiers in effect. Letters are taken in lower case, ISO_Left_Tab as
    /// Tab, and control characters drop out of the text, as on Wayland. The
    /// host repeats keys itself, with `repeat` set.
    pub fn key(&self, event: &KeyEvent, pressed: bool) {
        if self.0.is_hidden() {
            return;
        }
        let mut normalized = event.clone();
        normalized.key = crate::wayland::keyboard::normalize_keysym(event.key);
        let mut chars = normalized.text.chars();
        if let (Some(first), None) = (chars.next(), chars.next()) {
            if (first as u32) < 0x20 || first as u32 == 0x7f {
                normalized.text.clear();
            }
        }
        self.0.inner().embedded_key(&normalized, pressed);
    }

    /// What the input method sent, as text-input-v3's done gathers it, for
    /// the focused text view.
    pub fn text_input(&self, event: &TextInputEvent) {
        if self.0.is_hidden() {
            return;
        }
        self.platform().input_method_cause.set(true);
        self.0.inner().embedded_text_input(event);
    }

    /// Touch points in the window's logical coordinates. The first point
    /// drives the pointer as synthesized mouse events: a press, moves and a
    /// release from the touch screen, with no hover left behind; other
    /// points are not taken. Cancel releases without a click.
    pub fn touch_down(&self, id: i32, position: PointF) {
        if !self.0.is_hidden() {
            self.0.inner().embedded_touch_down(id, position);
        }
    }

    pub fn touch_motion(&self, id: i32, position: PointF) {
        self.0.inner().embedded_touch_motion(id, position);
    }

    pub fn touch_up(&self, id: i32) {
        self.0.inner().embedded_touch_up(id);
    }

    pub fn touch_cancel(&self) {
        self.0.inner().embedded_touch_cancel();
    }

    /// A touchpad gesture over the window, see [`crate::view::View::gesture`].
    /// A hold's begin also stops whatever coasts, as on Wayland.
    pub fn gesture(&self, event: &crate::event::GestureEvent) {
        if !self.0.is_hidden() {
            self.0.inner().embedded_gesture(event);
        }
    }

    /// What the pointer asks for over the view under it, or the view
    /// holding a press.
    pub fn cursor_shape(&self) -> CursorShape {
        self.platform().reported_shape.get()
    }

    pub fn set_on_cursor_shape_changed(&self, handler: impl Fn(CursorShape) + 'static) {
        *self.platform().on_cursor_shape_changed.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn same(&self, other: &EmbeddedWindow) -> bool {
        self.0.same(&other.0)
    }
}

impl Drop for EmbeddedPlatform {
    fn drop(&mut self) {
        // A texture the host may have deleted is not touched again.
        if let Some((surface, _)) = self.gpu_surface.get_mut().take() {
            drop(surface);
        }
    }
}

pub(crate) fn frame_of(platform: &EmbeddedPlatform) -> Ref<'_, Frame> {
    platform.frame.borrow()
}
