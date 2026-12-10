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
    /// A view starts a drag from a press in the window: the host's drag
    /// controller takes the pointer, draws the icon and offers the data to
    /// targets, and calls the source's finished (or ended) handler once.
    /// False refuses the drag.
    fn start_drag(&self, _window: &EmbeddedWindow, _source: crate::drag::DragSource) -> bool {
        false
    }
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

    pub(crate) fn start_drag(&self, window: &Rc<WindowInner>, source: crate::drag::DragSource) -> bool {
        match (self.owned.get(), host()) {
            (true, Some(host)) => host.start_drag(&EmbeddedWindow(Window::from_inner(window.clone())), source),
            _ => false,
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

    /// A drag over the window, in logical coordinates. The offer is the
    /// host's and stays valid until leave or drop. Enter and motion return
    /// the action the target would take (one drop action or a drop_actions
    /// answer; none refuses); drop returns the one it took.
    pub fn drag_enter(&self, position: PointF, offer: Rc<dyn crate::drag::DropOffer>, modifiers: Modifiers) -> u32 {
        if self.0.is_hidden() {
            return crate::drag::NO_ACTION;
        }
        self.0.inner().drag_enter(position, offer, modifiers)
    }

    pub fn drag_motion(&self, position: PointF, modifiers: Modifiers) -> u32 {
        self.0.inner().drag_motion(position, modifiers)
    }

    pub fn drag_leave(&self) {
        self.0.inner().drag_leave();
    }

    pub fn drop(&self) -> u32 {
        self.0.inner().drop_here()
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

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::time::Duration;

    use super::*;
    use crate::application::{Application, Platform};
    use crate::event::{CONTROL, KeyEvent, MouseButton, NO_MODIFIER, SHIFT, TextInputEvent};
    use crate::geometry::{Color, PointF, RectF, SizeF};
    use crate::painter::Painter;
    use crate::text_field::TextField;
    use crate::view::{Container, View, ViewCore, new_view};
    use crate::window::{PopupAnchor, PopupPlacement, Window};

    const START: u64 = 1_000_000_000;

    fn at(milliseconds: u64) -> u64 {
        START + milliseconds * 1_000_000
    }

    // An embedded application on this test's thread, as the compositor has.
    fn application() -> Application {
        Application::instance().unwrap_or_else(|| Application::new_embedded().expect("an embedded application"))
    }

    // A rect of one colour.
    struct Patch {
        core: ViewCore,
        color: Cell<Color>,
        shape: Cell<CursorShape>,
    }

    impl View for Patch {
        fn core(&self) -> &ViewCore {
            &self.core
        }

        fn paint(&self, painter: &mut Painter) {
            painter.fill_rect(self.core.local_rect(), self.color.get());
        }

        fn accepts_pointer(&self) -> bool {
            true
        }

        fn cursor_shape(&self) -> CursorShape {
            self.shape.get()
        }
    }

    fn patch(color: Color, geometry: RectF) -> Rc<Patch> {
        let patch = new_view(|core| Patch { core, color: Cell::new(color), shape: Cell::new(CursorShape::Default) });
        patch.core().set_geometry(geometry);
        patch
    }

    fn free() -> Rc<Container> {
        Container::new()
    }

    fn pixel(frame: &Frame, x: i32, y: i32) -> [u8; 4] {
        let pixels = frame.pixels().expect("pixels");
        let at = y as usize * frame.stride + x as usize * 4;
        [pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]]
    }

    #[test]
    fn needs_no_session_bus() {
        let app = application();
        assert_eq!(app.platform(), Platform::Embedded);
        assert!(!app.has_connection());
    }

    #[test]
    fn uses_the_host_loop() {
        let host = danphe_base::EventLoop::new().unwrap();
        let app = application();
        assert!(app.event_loop().handle().post(|| {}));
        // The thread's current loop, the host's, is the one it uses.
        let _ = host;
        assert!(danphe_base::EventLoop::current().is_some());
    }

    #[test]
    fn renders_premultiplied_rgba_at_the_scale() {
        let _app = application();
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let window = EmbeddedWindow::new();
            let content = free();
            content.core().add_child(patch(Color::new(255, 0, 0, 128), RectF::new(10.0, 10.0, 20.0, 20.0)));
            window.set_content_view(content);
            window.set_scale(scale);
            window.set_size(SizeF::new(101.0, 51.0));
            let frame = window.render(at(0));
            assert_eq!(frame.width, (101.0 * scale).round() as i32);
            assert_eq!(frame.height, (51.0 * scale).round() as i32);
            assert_eq!(frame.stride, frame.width as usize * 4);
            // Premultiplied red at half alpha, over nothing.
            assert_eq!(pixel(&frame, (20.0 * scale) as i32, (20.0 * scale) as i32), [128, 0, 0, 128]);
            assert_eq!(pixel(&frame, 1, 1)[3], 0);
            // The first frame is new everywhere.
            assert_eq!(frame.damage, [Rect::new(0, 0, frame.width, frame.height)]);
        }
    }

    #[test]
    fn damage_says_when_something_changed() {
        let _app = application();
        let window = EmbeddedWindow::new();
        let content = free();
        let left = patch(Color::rgb(0x0000ff), RectF::new(0.0, 0.0, 10.0, 10.0));
        let right = patch(Color::rgb(0x00ff00), RectF::new(50.0, 0.0, 10.0, 10.0));
        content.core().add_child(left.clone());
        content.core().add_child(right.clone());
        window.set_content_view(content);
        window.set_scale(1.5);
        window.set_size(SizeF::new(100.0, 20.0));
        drop(window.render(at(0)));
        assert!(!window.needs_render());
        // Nothing changed: nothing to upload.
        assert!(window.render(at(16)).damage.is_empty());

        let requests = Rc::new(Cell::new(0));
        let counted = requests.clone();
        window.set_on_render_requested(move || counted.set(counted.get() + 1));
        right.color.set(Color::rgb(0xff0000));
        right.core().request_paint();
        assert_eq!(requests.get(), 1);
        assert!(window.needs_render());
        let frame = window.render(at(33));
        // The whole frame (see the report: the toolkit's damage is per view).
        assert!(frame.damage.iter().any(|rect| rect.x <= 80 && rect.x + rect.width > 80));
        assert_eq!(pixel(&frame, 80, 5)[0], 255);
        // The rest of the buffer still holds what it held.
        assert_eq!(pixel(&frame, 5, 5)[2], 255);
        drop(frame);
        assert!(!window.needs_render());
    }

    #[test]
    fn asks_once_until_rendered() {
        let _app = application();
        let window = EmbeddedWindow::new();
        let content = free();
        let square = patch(Color::rgb(0), RectF::new(0.0, 0.0, 10.0, 10.0));
        content.core().add_child(square.clone());
        window.set_content_view(content);
        window.set_size(SizeF::new(20.0, 20.0));
        drop(window.render(at(0)));
        let requests = Rc::new(Cell::new(0));
        let counted = requests.clone();
        window.set_on_render_requested(move || counted.set(counted.get() + 1));
        square.core().request_paint();
        square.core().request_paint();
        window.request_layout();
        assert_eq!(requests.get(), 1);
        drop(window.render(at(16)));
        square.core().request_paint();
        assert_eq!(requests.get(), 2);
    }

    #[test]
    fn scale_and_appearance_repaint() {
        let _app = application();
        let window = EmbeddedWindow::new();
        window.set_content_view(free());
        window.set_size(SizeF::new(40.0, 30.0));
        drop(window.render(at(0)));
        let requests = Rc::new(Cell::new(0));
        let counted = requests.clone();
        window.set_on_render_requested(move || counted.set(counted.get() + 1));
        window.set_scale(1.75);
        assert_eq!(requests.get(), 1);
        {
            let frame = window.render(at(16));
            assert_eq!((frame.width, frame.height), (70, 53));
            assert_eq!(frame.damage, [Rect::new(0, 0, 70, 53)]);
        }
        let previous = crate::theme::Theme::current();
        let mut dark = crate::theme::Theme::dark();
        dark.highlight = Color::rgb(0x3cb371);
        crate::theme::Theme::set_current(dark);
        assert_eq!(requests.get(), 2);
        assert_eq!(window.render(at(33)).damage.len(), 1);
        crate::theme::Theme::set_current(previous);
    }

    #[test]
    fn animations_follow_the_hosts_frames() {
        let _app = application();
        let window = EmbeddedWindow::new();
        window.set_content_view(free());
        window.set_size(SizeF::new(10.0, 10.0));
        drop(window.render(at(0)));
        let requests = Rc::new(Cell::new(0));
        let counted = requests.clone();
        window.set_on_render_requested(move || counted.set(counted.get() + 1));
        let animation = crate::animation::Animation::new(Some(&window));
        animation.set_duration(Duration::from_millis(200));
        animation.set_easing(crate::animation::Easing::Linear);
        let value = Rc::new(Cell::new(-1.0));
        let seen = value.clone();
        animation.set_on_update(move |v| seen.set(v));
        animation.start();
        assert_eq!(requests.get(), 1);
        assert!(window.needs_render());
        // The first frame anchors the start; each render asks for the next.
        drop(window.render(at(100)));
        assert_eq!(value.get(), 0.0);
        assert_eq!(requests.get(), 2);
        drop(window.render(at(150)));
        assert_eq!(value.get(), 0.25);
        assert_eq!(requests.get(), 3);
        drop(window.render(at(300)));
        assert_eq!(value.get(), 1.0);
        assert!(!animation.is_running());
        // Finished: no more frames wanted.
        assert_eq!(requests.get(), 3);
        assert!(!window.needs_render());
    }

    #[test]
    fn beginning_a_frame_runs_its_animations_before_the_host_sizes_it() {
        let _app = application();
        let window = EmbeddedWindow::new();
        window.set_content_view(free());
        window.set_size(SizeF::new(10.0, 10.0));
        drop(window.render(at(0)));
        let animation = crate::animation::Animation::new(Some(&window));
        animation.set_duration(Duration::from_millis(200));
        animation.set_easing(crate::animation::Easing::Linear);
        let updates = Rc::new(Cell::new(0));
        let (counted, resized) = (updates.clone(), window.clone());
        animation.set_on_update(move |v| {
            counted.set(counted.get() + 1);
            resized.resize(SizeF::new(10.0, 10.0 + 20.0 * v));
        });
        animation.start();
        drop(window.render(at(100)));
        assert_eq!(updates.get(), 1);
        // The animation grows the window before the host reads its size,
        // and the render of that frame only paints it.
        window.begin_frame(at(200));
        assert_eq!(updates.get(), 2);
        assert_eq!(window.pixel_height(), 20);
        assert_eq!(window.render(at(200)).height, 20);
        assert_eq!(updates.get(), 2);
        // A render at another time than the begun frame runs its own.
        window.begin_frame(at(250));
        assert_eq!(updates.get(), 3);
        drop(window.render(at(300)));
        assert_eq!(updates.get(), 4);
        assert_eq!(window.render(at(300)).height, 30);
    }

    #[test]
    fn pointer_and_cursor_shape() {
        let _app = application();
        let window = EmbeddedWindow::new();
        let content = free();
        let button = patch(Color::rgb(0x888888), RectF::new(10.0, 10.0, 80.0, 30.0));
        let field = patch(Color::rgb(0xffffff), RectF::new(10.0, 50.0, 200.0, 35.0));
        field.shape.set(CursorShape::Text);
        content.core().add_child(button.clone());
        content.core().add_child(field.clone());
        window.set_content_view(content);
        window.set_scale(1.5);
        window.set_size(SizeF::new(220.0, 100.0));
        drop(window.render(at(0)));
        let shapes = Rc::new(RefCell::new(Vec::new()));
        let seen = shapes.clone();
        window.set_on_cursor_shape_changed(move |shape| seen.borrow_mut().push(shape));
        window.pointer_enter(PointF::new(50.0, 25.0));
        window.pointer_button(MouseButton::Left, true, NO_MODIFIER);
        window.pointer_button(MouseButton::Left, false, NO_MODIFIER);
        assert_eq!(window.cursor_shape(), CursorShape::Default);
        window.pointer_move(PointF::new(50.0, 60.0));
        assert_eq!(window.cursor_shape(), CursorShape::Text);
        window.pointer_move(PointF::new(215.0, 95.0));
        assert_eq!(window.cursor_shape(), CursorShape::Default);
        window.pointer_move(PointF::new(50.0, 60.0));
        window.pointer_leave();
        assert_eq!(window.cursor_shape(), CursorShape::Default);
        assert_eq!(*shapes.borrow(), [CursorShape::Text, CursorShape::Default, CursorShape::Text, CursorShape::Default]);
    }

    fn key(keysym: u32, text: &str, modifiers: u32) -> KeyEvent {
        KeyEvent { key: keysym, keycode: 0, text: text.to_owned(), modifiers, repeat: false }
    }

    #[test]
    fn keys_as_the_hosts_xkb_gives_them() {
        let _app = application();
        let window = EmbeddedWindow::new();
        let content = free();
        let field = TextField::new("");
        field.core().set_geometry(RectF::new(10.0, 10.0, 200.0, 35.0));
        content.core().add_child(field.clone());
        window.set_content_view(content);
        window.set_size(SizeF::new(220.0, 60.0));
        window.set_active(true);
        window.set_keyboard_focus(true);
        field.core().set_focus(crate::event::FocusReason::Other);
        let type_key = |keysym: u32, text: &str, modifiers: u32| {
            window.key(&key(keysym, text, modifiers), true);
            window.key(&key(keysym, text, modifiers), false);
        };
        type_key(0x41, "A", SHIFT);
        type_key(0x62, "b", NO_MODIFIER);
        assert_eq!(field.text(), "Ab");
        // Ctrl+A as xkb gives it: the control character, which is no text.
        type_key(0x61, "\u{1}", CONTROL);
        assert!(field.has_selection());
        type_key(0xff08, "\u{8}", NO_MODIFIER);
        assert_eq!(field.text(), "");
        // A repeat from the host.
        window.key(&key(0x78, "x", NO_MODIFIER), true);
        let mut repeat = key(0x78, "x", NO_MODIFIER);
        repeat.repeat = true;
        window.key(&repeat, true);
        window.key(&repeat, false);
        assert_eq!(field.text(), "xx");
    }

    #[test]
    fn several_windows_share_the_application() {
        let _app = application();
        let first = EmbeddedWindow::new();
        let second = EmbeddedWindow::new();
        for window in [&first, &second] {
            let content = free();
            content.core().add_child(patch(Color::rgb(0xffffff), RectF::new(0.0, 0.0, 4.0, 4.0)));
            window.set_content_view(content);
        }
        first.set_scale(1.25);
        first.set_size(SizeF::new(8.0, 8.0));
        second.set_scale(2.0);
        second.set_size(SizeF::new(8.0, 8.0));
        assert_eq!(first.render(at(0)).width, 10);
        assert_eq!(second.render(at(0)).width, 16);
        assert_eq!(pixel(&second.frame(), 7, 7)[3], 255);
        assert_eq!(pixel(&second.frame(), 8, 8)[3], 0);
    }

    // What a host hears, in order.
    #[derive(Default)]
    struct Host {
        heard: RefCell<Vec<String>>,
        text_inputs: RefCell<Vec<(Option<TextInputState>, bool)>>,
    }

    impl EmbeddedHost for Host {
        fn popup_shown(&self, popup: &EmbeddedWindow) {
            self.heard.borrow_mut().push(format!("shown {}x{}", popup.size().width, popup.size().height));
            // Placed below its anchor, as a positioner would.
            let placement = popup.popup_placement();
            popup.set_popup_geometry(RectF::new(
                placement.anchor_rect.x,
                placement.anchor_rect.bottom(),
                popup.size().width,
                popup.size().height,
            ));
        }
        fn popup_repositioned(&self, popup: &EmbeddedWindow) {
            self.heard.borrow_mut().push(format!("repositioned {}x{}", popup.size().width, popup.size().height));
        }
        fn popup_hidden(&self, _popup: &EmbeddedWindow) {
            self.heard.borrow_mut().push("hidden".to_owned());
        }
        fn activation_requested(&self, _window: &EmbeddedWindow) {
            self.heard.borrow_mut().push("activate".to_owned());
        }
        fn text_input_changed(&self, _window: &EmbeddedWindow, state: Option<&TextInputState>, from_input_method: bool) {
            self.text_inputs.borrow_mut().push((state.cloned(), from_input_method));
        }
        fn blur_changed(&self, window: &EmbeddedWindow) {
            let rect = window.blur_rect();
            self.heard.borrow_mut().push(format!("blur {} {} {} {} {}", rect.x, rect.y, rect.width, rect.height, window.blur_radius()));
        }
    }

    #[test]
    fn popups_go_through_the_host_and_with_their_window() {
        let _app = application();
        let host = Rc::new(Host::default());
        EmbeddedWindow::set_host(Some(host.clone()));
        let window = EmbeddedWindow::new();
        window.set_content_view(free());
        window.set_size(SizeF::new(200.0, 100.0));
        let placement = PopupPlacement {
            anchor_rect: RectF::new(10.0, 20.0, 30.0, 5.0),
            anchor: PopupAnchor::BottomLeft,
            gravity: PopupAnchor::BottomRight,
            ..PopupPlacement::default()
        };
        let popup = Window::new_popup(&window, placement, true);
        popup.set_content_view(free());
        popup.resize(SizeF::new(60.0, 40.0));
        popup.show();
        let popup = EmbeddedWindow::from_window(&popup).expect("an embedded popup");
        assert!(popup.is_grabbing_popup());
        assert!(popup.popup_parent().is_some_and(|parent| parent.same(&window)));
        assert_eq!(popup.popup_geometry(), RectF::new(10.0, 25.0, 60.0, 40.0));
        assert_eq!(popup.render(at(0)).width, 60);
        popup.resize(SizeF::new(70.0, 40.0));
        // Dismissed as a broken grab dismisses it.
        let closed = Rc::new(Cell::new(false));
        let seen = closed.clone();
        popup.set_on_close_requested(move || seen.set(true));
        window.close_popups();
        assert!(closed.get());
        assert!(popup.is_hidden());
        assert_eq!(*host.heard.borrow(), ["shown 60x40", "repositioned 70x40", "hidden"]);
        EmbeddedWindow::set_host(None);
    }

    #[test]
    fn activation_and_blur_reach_the_host() {
        let _app = application();
        let host = Rc::new(Host::default());
        EmbeddedWindow::set_host(Some(host.clone()));
        let window = EmbeddedWindow::new();
        window.set_content_view(free());
        window.set_size(SizeF::new(100.0, 50.0));
        window.activate();
        window.set_background_blur(RectF::new(0.0, 0.0, 100.0, 50.0), 12.0);
        window.set_background_blur(RectF::new(0.0, 0.0, 100.0, 50.0), 12.0);
        assert_eq!(*host.heard.borrow(), ["activate", "blur 0 0 100 50 12"]);
        EmbeddedWindow::set_host(None);
    }

    #[test]
    fn text_input_drives_the_input_method() {
        let _app = application();
        let host = Rc::new(Host::default());
        EmbeddedWindow::set_host(Some(host.clone()));
        let window = EmbeddedWindow::new();
        let content = free();
        let field = TextField::new("");
        field.core().set_geometry(RectF::new(10.0, 10.0, 200.0, 35.0));
        content.core().add_child(field.clone());
        window.set_content_view(content);
        window.set_size(SizeF::new(220.0, 60.0));
        window.set_keyboard_focus(true);
        field.core().set_focus(crate::event::FocusReason::Other);
        assert!(host.text_inputs.borrow().last().is_some_and(|(state, cause)| state.is_some() && !cause));
        window.text_input(&TextInputEvent { commit: "hi".to_owned(), ..TextInputEvent::default() });
        assert_eq!(field.text(), "hi");
        let last = host.text_inputs.borrow().last().cloned().unwrap();
        assert_eq!(last.0.map(|state| state.surrounding_text), Some("hi".to_owned()));
        assert!(last.1);
        window.set_keyboard_focus(false);
        assert_eq!(host.text_inputs.borrow().last().map(|(state, _)| state.is_none()), Some(true));
        EmbeddedWindow::set_host(None);
    }

    // Counts presses and gestures.
    struct Pad {
        core: ViewCore,
        presses: Cell<u32>,
        releases: Cell<u32>,
        device: Cell<crate::event::PointerDevice>,
        gestures: RefCell<Vec<crate::event::GestureType>>,
    }

    impl View for Pad {
        fn core(&self) -> &ViewCore {
            &self.core
        }
        fn accepts_pointer(&self) -> bool {
            true
        }
        fn pointer_press(&self, event: &crate::event::PointerEvent) {
            self.presses.set(self.presses.get() + 1);
            self.device.set(event.device);
        }
        fn pointer_release(&self, event: &crate::event::PointerEvent) {
            if self.core.local_rect().contains(event.position) {
                self.releases.set(self.releases.get() + 1);
            }
        }
        fn gesture(&self, event: &crate::event::GestureEvent) -> bool {
            self.gestures.borrow_mut().push(event.kind);
            true
        }
    }

    fn pad() -> Rc<Pad> {
        let pad = new_view(|core| Pad {
            core,
            presses: Cell::new(0),
            releases: Cell::new(0),
            device: Cell::new(crate::event::PointerDevice::Mouse),
            gestures: RefCell::new(Vec::new()),
        });
        pad.core().set_geometry(RectF::new(0.0, 0.0, 50.0, 50.0));
        pad
    }

    #[test]
    fn touch_drives_the_pointer() {
        let _app = application();
        let window = EmbeddedWindow::new();
        let content = free();
        let pad = pad();
        content.core().add_child(pad.clone());
        window.set_content_view(content);
        window.set_size(SizeF::new(100.0, 100.0));
        window.touch_down(3, PointF::new(10.0, 10.0));
        // A second finger is not taken.
        window.touch_down(4, PointF::new(20.0, 20.0));
        window.touch_up(3);
        assert_eq!((pad.presses.get(), pad.releases.get()), (1, 1));
        assert_eq!(pad.device.get(), crate::event::PointerDevice::TouchScreen);
        assert!(!window.pointer_inside());
        // Cancelled: released where nothing is clicked.
        window.touch_down(5, PointF::new(10.0, 10.0));
        window.touch_cancel();
        assert_eq!((pad.presses.get(), pad.releases.get()), (2, 1));
    }

    #[test]
    fn gestures_stay_with_the_view_that_took_them() {
        use crate::event::{GestureEvent, GestureType};
        let _app = application();
        let window = EmbeddedWindow::new();
        let content = free();
        let pad = pad();
        content.core().add_child(pad.clone());
        window.set_content_view(content);
        window.set_size(SizeF::new(100.0, 100.0));
        window.pointer_enter(PointF::new(10.0, 10.0));
        let event = |kind| GestureEvent { kind, ..GestureEvent::default() };
        window.gesture(&event(GestureType::PinchBegin));
        // Wherever the pointer goes meanwhile.
        window.pointer_move(PointF::new(90.0, 90.0));
        window.gesture(&event(GestureType::PinchUpdate));
        window.gesture(&event(GestureType::PinchEnd));
        window.gesture(&event(GestureType::PinchUpdate));
        assert_eq!(*pad.gestures.borrow(), [GestureType::PinchBegin, GestureType::PinchUpdate, GestureType::PinchEnd]);
    }
}
