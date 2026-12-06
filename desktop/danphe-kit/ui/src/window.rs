// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Toplevel windows: a content view drawn on the GPU into a compositor
//! surface, frame by frame as the compositor asks, and the input that
//! comes to it, routed to the views.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use danphe_base::Signal;

use crate::application::Application;
use crate::colors::{ColorId, ColorProvider, ColorRecipe};
use crate::event::{CursorShape, FocusReason, KeyEvent, Modifiers, MouseButton, PointerEvent, ScrollEvent, CONTROL, ALT, SHIFT, SUPER};
use crate::geometry::{Color, PointF, RectF, SizeF};
use crate::gpu::WindowSurface;
use crate::keys;
use crate::menu::Menu;
use crate::wayland::main_menu::MainMenuMirror;
use crate::painter::Painter;
use crate::view::{self, View};
use crate::wayland::toplevel::Toplevel;
use crate::wayland::{SurfaceEvent, SurfaceHandler, WindowStates};

// Presses this close in time and place count up, for double clicks.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
const DOUBLE_CLICK_DISTANCE: f64 = 4.0;
// How far a press on a window's header must move to drag the window.
const WINDOW_DRAG_DISTANCE: f64 = 8.0;

struct Shortcut {
    id: u64,
    modifiers: Modifiers,
    key: u32,
    action: Rc<dyn Fn()>,
}

pub struct WindowInner {
    this: Weak<WindowInner>,
    toplevel: RefCell<Option<Toplevel>>,
    surface: RefCell<Option<WindowSurface>>,
    content: RefCell<Option<Rc<dyn View>>>,
    title: RefCell<String>,
    size: Cell<SizeF>,
    minimum_size: Cell<SizeF>,
    maximum_size: Cell<SizeF>,
    scale: Cell<f64>,
    background: Cell<Option<ColorRecipe>>,
    blur: Cell<Option<(RectF, f64)>>,
    states: Cell<WindowStates>,
    configured: Cell<bool>,
    hidden: Cell<bool>,
    frame_pending: Cell<bool>,
    needs_paint: Cell<bool>,
    render_scheduled: Cell<bool>,
    keyboard_focus: Cell<bool>,
    pointer: Cell<PointF>,
    pointer_inside: Cell<bool>,
    modifiers: Cell<Modifiers>,
    hovered: RefCell<Option<Rc<dyn View>>>,
    hover_chain: RefCell<Vec<Rc<dyn View>>>,
    pressed: RefCell<Option<Rc<dyn View>>>,
    pressed_button: Cell<MouseButton>,
    press_serial: Cell<u32>,
    focus: RefCell<Option<Rc<dyn View>>>,
    click_count: Cell<u32>,
    last_press: Cell<Option<(Instant, PointF, MouseButton)>>,
    press_position: Cell<PointF>,
    shortcuts: RefCell<Vec<Shortcut>>,
    next_shortcut: Cell<u64>,
    on_close_requested: RefCell<Option<Rc<dyn Fn()>>>,
    active_changed: Signal<()>,
    states_changed: Signal<()>,
    theme_subscription: RefCell<Option<danphe_base::Subscription>>,
    main_menu: RefCell<Option<Menu>>,
    menu_mirror: RefCell<Option<Rc<MainMenuMirror>>>,
    // The time the frame being drawn will show at, kept to the display's
    // rhythm, and that rhythm.
    frame_time_ns: Cell<u64>,
    refresh_ns: Cell<u64>,
    // The view a touchpad gesture goes to until the fingers lift.
    gesture_target: RefCell<Option<Rc<dyn View>>>,
    // Subpixel text over translucent parts, blended per channel.
    translucent_subpixel: Cell<bool>,
    user_resizable: Cell<bool>,
    fits_content_height: Cell<bool>,
    transient_parent: RefCell<Option<(Weak<WindowInner>, bool)>>,
    // Active: the compositor's activation, of this window or of one of
    // its family (its dialogs, the window it's a dialog of).
    active: Cell<bool>,
}

/// A toplevel window. Cheap to clone: clones are the same window.
#[derive(Clone)]
pub struct Window(Rc<WindowInner>);

impl Default for Window {
    fn default() -> Self {
        Window::new()
    }
}

impl Window {
    pub fn new() -> Window {
        let inner = Rc::new_cyclic(|this| WindowInner {
            this: this.clone(),
            toplevel: RefCell::new(None),
            surface: RefCell::new(None),
            content: RefCell::new(None),
            title: RefCell::new(String::new()),
            size: Cell::new(SizeF::new(640.0, 480.0)),
            minimum_size: Cell::new(SizeF::default()),
            maximum_size: Cell::new(SizeF::default()),
            scale: Cell::new(1.0),
            background: Cell::new(None),
            blur: Cell::new(None),
            states: Cell::new(WindowStates::default()),
            configured: Cell::new(false),
            hidden: Cell::new(true),
            frame_pending: Cell::new(false),
            needs_paint: Cell::new(true),
            render_scheduled: Cell::new(false),
            keyboard_focus: Cell::new(false),
            pointer: Cell::new(PointF::default()),
            pointer_inside: Cell::new(false),
            modifiers: Cell::new(0),
            hovered: RefCell::new(None),
            hover_chain: RefCell::new(Vec::new()),
            pressed: RefCell::new(None),
            pressed_button: Cell::new(MouseButton::Left),
            press_serial: Cell::new(0),
            focus: RefCell::new(None),
            click_count: Cell::new(0),
            last_press: Cell::new(None),
            press_position: Cell::new(PointF::default()),
            shortcuts: RefCell::new(Vec::new()),
            next_shortcut: Cell::new(1),
            on_close_requested: RefCell::new(None),
            active_changed: Signal::new(),
            states_changed: Signal::new(),
            theme_subscription: RefCell::new(None),
            main_menu: RefCell::new(None),
            menu_mirror: RefCell::new(None),
            frame_time_ns: Cell::new(0),
            refresh_ns: Cell::new(16_666_667),
            gesture_target: RefCell::new(None),
            translucent_subpixel: Cell::new(true),
            user_resizable: Cell::new(true),
            fits_content_height: Cell::new(false),
            transient_parent: RefCell::new(None),
            active: Cell::new(false),
        });
        let weak = Rc::downgrade(&inner);
        *inner.theme_subscription.borrow_mut() = Some(crate::theme::Theme::changed().connect(move |_| {
            crate::text::lines::clear_subpixel_coverage();
            if let Some(inner) = weak.upgrade() {
                inner.request_paint();
            }
        }));
        Window(inner)
    }

    pub(crate) fn from_inner(inner: Rc<WindowInner>) -> Window {
        Window(inner)
    }

    pub(crate) fn inner(&self) -> &Rc<WindowInner> {
        &self.0
    }

    pub fn set_title(&self, title: &str) {
        *self.0.title.borrow_mut() = title.to_owned();
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_title(title);
        }
    }

    pub fn resize(&self, size: SizeF) {
        self.0.size.set(self.0.clamped(size));
        if let Some(content) = self.content_view() {
            content.core().set_geometry(RectF::from_size(self.0.size.get()));
        }
        self.0.request_paint();
    }

    pub fn size(&self) -> SizeF {
        self.0.size.get()
    }

    pub fn set_minimum_size(&self, size: SizeF) {
        self.0.minimum_size.set(size);
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_minimum_size(size.width.ceil() as i32, size.height.ceil() as i32);
        }
    }

    pub fn set_maximum_size(&self, size: SizeF) {
        self.0.maximum_size.set(size);
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_maximum_size(size.width.floor() as i32, size.height.floor() as i32);
        }
    }

    /// The colour the window clears to before its views paint; the theme's
    /// background without one.
    pub fn set_background_color(&self, color: Option<ColorRecipe>) {
        self.0.background.set(color);
        self.0.request_paint();
    }

    /// The window's rounded body, which the compositor blurs behind,
    /// outlines and shadows.
    pub fn set_background_blur(&self, rect: RectF, radius: f64) {
        self.0.blur.set(Some((rect, radius)));
        self.0.request_paint();
    }

    pub fn set_content_view(&self, view: Rc<dyn View>) {
        view.core().set_window(&Rc::downgrade(&self.0));
        view.core().set_geometry(RectF::from_size(self.0.size.get()));
        view.core().request_layout();
        *self.0.content.borrow_mut() = Some(view);
        self.0.request_paint();
    }

    pub fn content_view(&self) -> Option<Rc<dyn View>> {
        self.0.content.borrow().clone()
    }

    pub fn show(&self) {
        let inner = &self.0;
        if !inner.hidden.replace(false) {
            return;
        }
        let Some(app) = Application::instance() else { return };
        let connection = app.connection();
        let handler: Weak<dyn SurfaceHandler> = Rc::downgrade(inner) as Weak<WindowInner>;
        let key = connection.register(handler);
        let toplevel = Toplevel::new(&connection, key);
        toplevel.set_app_id(&app.application_id());
        toplevel.set_title(&inner.title.borrow());
        inner.fit_content_height();
        let (min, max) = (inner.minimum_size.get(), inner.maximum_size.get());
        toplevel.set_minimum_size(min.width.ceil() as i32, min.height.ceil() as i32);
        toplevel.set_maximum_size(max.width.floor() as i32, max.height.floor() as i32);
        if !inner.user_resizable.get() {
            toplevel.set_server_resize(&connection, false);
        }
        let mut toplevel = toplevel;
        let parent = inner.transient_parent.borrow().clone();
        if let Some((parent, modal)) = parent {
            if let Some(parent) = parent.upgrade() {
                toplevel.set_parent(&connection, parent.toplevel.borrow().as_ref(), modal);
            }
        }
        toplevel.map();
        *inner.toplevel.borrow_mut() = Some(toplevel);
        inner.attach_main_menu();
        inner.configured.set(false);
        app.window_shown(inner);
        connection.flush();
    }

    pub fn hide(&self) {
        self.0.hide();
    }

    /// Whether the person can resize the window by its edges; they can at first.
    pub fn set_user_resizable(&self, resizable: bool) {
        self.0.user_resizable.set(resizable);
        if let (Some(app), Some(toplevel)) = (Application::instance(), self.0.toplevel.borrow().as_ref()) {
            toplevel.set_server_resize(&app.connection(), resizable);
        }
    }

    /// Keeps the window as tall as its content is at its width, and that
    /// size fixed.
    pub fn set_fits_content_height(&self, fits: bool) {
        self.0.fits_content_height.set(fits);
        self.0.request_paint();
    }

    /// Makes the window a dialog of `parent`, kept above it; a modal one
    /// blocks it. Applies when the window shows.
    pub fn set_transient_parent(&self, parent: Option<&Window>, modal: bool) {
        *self.0.transient_parent.borrow_mut() = parent.map(|parent| (Rc::downgrade(&parent.0), modal));
    }

    /// The menu the menu bar shows while this window is active.
    pub fn set_main_menu(&self, menu: Option<&Menu>) {
        *self.0.main_menu.borrow_mut() = menu.cloned();
        self.0.attach_main_menu();
    }

    /// Hides all the application's windows, as its menu's Hide does.
    pub fn hide_application(&self) {
        let Some(app) = Application::instance() else { return };
        let connection = app.connection();
        if let (Some(hints), Some(toplevel)) = (&connection.globals().window_hints, self.0.toplevel.borrow().as_ref()) {
            hints.hide_application(toplevel.surface());
            connection.flush();
        }
    }

    pub fn is_hidden(&self) -> bool {
        self.0.hidden.get()
    }

    /// Whether this window, or a dialog of it or the window it's a dialog
    /// of, has the person's attention.
    pub fn is_active(&self) -> bool {
        self.0.active.get()
    }

    pub fn states(&self) -> WindowStates {
        self.0.states.get()
    }

    /// Fired when the window becomes active or stops being so.
    pub fn active_changed(&self) -> &Signal<()> {
        &self.0.active_changed
    }

    pub fn states_changed(&self) -> &Signal<()> {
        &self.0.states_changed
    }

    /// Called instead of hiding when the person closes the window.
    pub fn set_on_close_requested(&self, handler: impl Fn() + 'static) {
        *self.0.on_close_requested.borrow_mut() = Some(Rc::new(handler));
    }

    /// Runs `action` for the key with exactly these modifiers, when no view
    /// takes it first.
    pub fn add_shortcut(&self, modifiers: Modifiers, key: u32, action: impl Fn() + 'static) -> u64 {
        let id = self.0.next_shortcut.get();
        self.0.next_shortcut.set(id + 1);
        self.0.shortcuts.borrow_mut().push(Shortcut { id, modifiers, key, action: Rc::new(action) });
        id
    }

    pub fn remove_shortcut(&self, id: u64) {
        self.0.shortcuts.borrow_mut().retain(|shortcut| shortcut.id != id);
    }

    pub fn focus_view(&self) -> Option<Rc<dyn View>> {
        self.0.focus_view()
    }

    pub fn scale(&self) -> f64 {
        self.0.scale.get()
    }

    /// Whether text over translucent parts stays subpixel, blended per
    /// channel; on at first, off for glass.
    pub fn set_translucent_subpixel_text(&self, subpixel: bool) {
        self.0.translucent_subpixel.set(subpixel);
        self.0.request_paint();
    }

    pub fn minimize(&self) {
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.minimize();
        }
    }

    pub fn set_maximized(&self, maximized: bool) {
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_maximized(maximized);
        }
    }

    /// Lets the person drag the window from the press in progress.
    pub fn start_move(&self) {
        self.0.start_move();
    }

    /// Asks the person's window manager to close it, as its close control does.
    pub fn close(&self) {
        self.0.close_requested();
    }

    pub fn request_paint(&self) {
        self.0.request_paint();
    }

    pub fn request_layout(&self) {
        self.0.schedule_layout();
    }

    /// The window's background colour, resolved.
    pub fn background_color(&self) -> Color {
        self.0.background_color()
    }

    pub fn same(&self, other: &Window) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl WindowInner {
    // The window its dialog parents lead to.
    fn family_root(&self) -> Option<Rc<WindowInner>> {
        let mut current = self.this.upgrade()?;
        loop {
            let parent = current.transient_parent.borrow().as_ref().and_then(|(parent, _)| parent.upgrade());
            match parent {
                Some(parent) => current = parent,
                None => return Some(current),
            }
        }
    }

    /// Takes the family's activation as the compositor has it now.
    pub(crate) fn update_active(&self, windows: &[Rc<WindowInner>]) {
        let root = self.family_root();
        let active = windows.iter().any(|member| {
            member.states.get().activated
                && match (member.family_root(), &root) {
                    (Some(a), Some(b)) => Rc::ptr_eq(&a, b),
                    _ => false,
                }
        });
        if self.active.replace(active) != active {
            self.request_paint();
            self.active_changed.fire();
        }
    }

    fn attach_main_menu(&self) {
        let Some(app) = Application::instance() else { return };
        let connection = app.connection();
        let toplevel = self.toplevel.borrow();
        let (Some(manager), Some(toplevel)) = (&connection.globals().main_menu, toplevel.as_ref()) else {
            self.menu_mirror.borrow_mut().take();
            return;
        };
        let menu = self.main_menu.borrow().clone();
        let mirror = menu.and_then(|menu| MainMenuMirror::new(&connection, &menu));
        manager.set_main_menu(toplevel.surface(), mirror.as_ref().map(|m| m.proxy()));
        *self.menu_mirror.borrow_mut() = mirror;
        connection.flush();
    }

    fn clamped(&self, size: SizeF) -> SizeF {
        let (min, max) = (self.minimum_size.get(), self.maximum_size.get());
        let mut size = size;
        if min.width > 0.0 {
            size.width = size.width.max(min.width);
        }
        if min.height > 0.0 {
            size.height = size.height.max(min.height);
        }
        if max.width > 0.0 {
            size.width = size.width.min(max.width);
        }
        if max.height > 0.0 {
            size.height = size.height.min(max.height);
        }
        size
    }

    fn background_color(&self) -> Color {
        let provider = ColorProvider::current();
        match self.background.get() {
            Some(recipe) => provider.make(recipe),
            None => provider.get(ColorId::BACKGROUND),
        }
    }

    fn hide(&self) {
        if self.hidden.replace(true) {
            return;
        }
        let app = Application::instance();
        if let Some(toplevel) = self.toplevel.borrow_mut().take() {
            if let Some(app) = &app {
                app.connection().unregister(toplevel.key());
            }
            if let (Some(app), Some(surface)) = (&app, self.surface.borrow_mut().take()) {
                app.gpu().destroy_surface(surface);
            }
            drop(toplevel);
        }
        self.menu_mirror.borrow_mut().take();
        let mut states = self.states.get();
        states.activated = false;
        self.states.set(states);
        if self.active.replace(false) {
            self.active_changed.fire();
        }
        self.configured.set(false);
        self.frame_pending.set(false);
        self.pressed.borrow_mut().take();
        self.hovered.borrow_mut().take();
        self.hover_chain.borrow_mut().clear();
        if let Some(app) = app {
            app.window_hidden(self);
            app.connection().flush();
        }
    }

    pub(crate) fn focus_view(&self) -> Option<Rc<dyn View>> {
        self.focus.borrow().clone()
    }

    pub(crate) fn set_focus_view(&self, view: Option<Rc<dyn View>>, reason: FocusReason) {
        let same = match (&*self.focus.borrow(), &view) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        let old = self.focus.replace(view.clone());
        if let Some(old) = old {
            old.focus_out();
            old.core().request_paint();
        }
        if let Some(view) = view {
            view.focus_in(reason);
            view.core().request_paint();
        }
    }

    pub(crate) fn schedule_layout(&self) {
        self.request_paint();
    }

    pub(crate) fn request_paint(&self) {
        self.needs_paint.set(true);
        if self.render_scheduled.get() || self.hidden.get() {
            return;
        }
        self.render_scheduled.set(true);
        let weak = self.this.clone();
        danphe_base::event_loop::post(move || {
            if let Some(inner) = weak.upgrade() {
                inner.render_scheduled.set(false);
                inner.render();
            }
        });
    }

    // A window fitting its content: as tall as the content at its width,
    // and fixed at that.
    fn fit_content_height(&self) {
        if !self.fits_content_height.get() {
            return;
        }
        let Some(content) = self.content.borrow().clone() else { return };
        let mut size = self.size.get();
        // Sums of device-pixel heights at a fractional scale land a hair
        // above whole numbers.
        size.height = (content.height_for_width(size.width) - 1e-6).ceil();
        if size == self.size.get() && self.minimum_size.get() == size {
            return;
        }
        self.size.set(size);
        self.minimum_size.set(size);
        self.maximum_size.set(size);
        if let Some(toplevel) = self.toplevel.borrow().as_ref() {
            toplevel.set_minimum_size(size.width.ceil() as i32, size.height.ceil() as i32);
            toplevel.set_maximum_size(size.width.floor() as i32, size.height.floor() as i32);
        }
    }

    fn layout_if_needed(&self) {
        self.fit_content_height();
        let Some(content) = self.content.borrow().clone() else { return };
        content.core().set_geometry(RectF::from_size(self.size.get()));
        // Laying out may ask for more layout; a few rounds settle it.
        for _ in 0..8 {
            if !view::tree_needs_layout(&content) {
                break;
            }
            view::layout_tree(&content);
        }
    }

    /// Whether the window draws frames itself, so animations can wait
    /// for them rather than for a timer.
    pub(crate) fn draws_frames(&self) -> bool {
        self.configured.get() && !self.hidden.get() && Application::instance().is_some()
    }

    /// Asks for a frame for animations, even with nothing new to paint.
    pub(crate) fn request_animation_frame(&self) {
        if self.render_scheduled.get() || self.hidden.get() {
            return;
        }
        self.render_scheduled.set(true);
        let weak = self.this.clone();
        danphe_base::event_loop::post(move || {
            if let Some(inner) = weak.upgrade() {
                inner.render_scheduled.set(false);
                inner.render();
            }
        });
    }

    fn ticking(&self) -> bool {
        self.this.upgrade().is_some_and(|inner| crate::animation::has_ticking_clients(&Window::from_inner(inner)))
    }

    // The time the next frame shows at: the display's rhythm, nudged
    // towards the clock, or the clock after a pause.
    fn next_frame_time(&self, now: u64) -> u64 {
        let interval = self.refresh_ns.get() as f64;
        let last = self.frame_time_ns.get();
        let since = now.wrapping_sub(last) as i64 as f64;
        let time = if last == 0 || since > 3.0 * interval || -since > 2.0 * interval {
            now
        } else {
            let predicted = last as f64 + interval * (since / interval).round().max(1.0);
            (predicted + 0.1 * (now as f64 - predicted)) as u64
        };
        self.frame_time_ns.set(time);
        time
    }

    fn render(&self) {
        if !self.configured.get() || self.frame_pending.get() || self.hidden.get() {
            return;
        }
        let ticking = self.ticking();
        if !self.needs_paint.get() && !ticking {
            return;
        }
        let Some(app) = Application::instance() else { return };
        if ticking {
            if let Some(inner) = self.this.upgrade() {
                let time = self.next_frame_time(crate::animation::monotonic_ns());
                crate::animation::run_frame(&Window::from_inner(inner), time);
            }
        }
        self.layout_if_needed();
        self.needs_paint.set(false);
        let connection = app.connection();
        let size = self.size.get();
        let scale = self.scale.get();
        let (width, height) = ((size.width * scale).round() as i32, (size.height * scale).round() as i32);
        {
            let mut toplevel = self.toplevel.borrow_mut();
            let Some(toplevel) = toplevel.as_mut() else { return };
            toplevel.set_logical_size(size.width.round() as i32, size.height.round() as i32);
            toplevel.set_blur(&connection, self.blur.get());
            toplevel.request_frame(&connection);
            if self.surface.borrow().is_none() {
                match app.gpu().create_surface(toplevel.surface(), width, height) {
                    Ok(surface) => *self.surface.borrow_mut() = Some(surface),
                    Err(error) => {
                        eprintln!("A window can't draw: {error}");
                        return;
                    }
                }
            }
        }
        let background = self.background_color();
        let text = crate::text::TextContext::current();
        text.set_target(crate::text::TextTarget {
            transparent_window: self.background.get().is_some() && background.a == 0,
            translucent_subpixel: self.translucent_subpixel.get(),
        });
        let props = text.surface_props(true);
        let content = self.content.borrow().clone();
        let mut surface = self.surface.borrow_mut();
        let Some(surface) = surface.as_mut() else { return };
        self.frame_pending.set(true);
        let result = app.gpu().render(surface, width, height, &props, |target| {
            let canvas = target.canvas();
            canvas.clear(skia_safe::Color::from_argb(background.a, background.r, background.g, background.b));
            if let Some(content) = &content {
                let mut painter = Painter::new(canvas, scale);
                view::paint_tree(content, &mut painter);
            }
        });
        if let Err(error) = result {
            eprintln!("A window couldn't draw a frame: {error}");
            self.frame_pending.set(false);
        }
    }

    fn start_move(&self) {
        // The compositor takes the pointer for the move and sends no release.
        self.pressed.borrow_mut().take();
        let Some(app) = Application::instance() else { return };
        if let Some(toplevel) = self.toplevel.borrow().as_ref() {
            toplevel.start_move(&app.connection(), self.press_serial.get());
        }
    }

    fn close_requested(&self) {
        let handler = self.on_close_requested.borrow().clone();
        match handler {
            Some(handler) => handler(),
            None => self.hide(),
        }
    }

    pub(crate) fn view_removed(&self, view: &Rc<dyn View>) {
        let contains = |slot: &RefCell<Option<Rc<dyn View>>>| slot.borrow().as_ref().is_some_and(|v| view.core().contains(v));
        if contains(&self.pressed) {
            self.pressed.borrow_mut().take();
        }
        if contains(&self.hovered) {
            self.hovered.borrow_mut().take();
        }
        if contains(&self.focus) {
            self.set_focus_view(None, FocusReason::Other);
        }
        if contains(&self.gesture_target) {
            self.gesture_target.borrow_mut().take();
        }
        self.hover_chain.borrow_mut().retain(|v| !view.core().contains(v));
        self.hover_maybe_changed();
    }

    pub(crate) fn hover_maybe_changed(&self) {
        let weak = self.this.clone();
        danphe_base::event_loop::post(move || {
            if let Some(inner) = weak.upgrade() {
                inner.update_hover();
            }
        });
    }

    fn pointer_event(&self, view: &Rc<dyn View>) -> PointerEvent {
        PointerEvent {
            position: view.core().map_from_window(self.pointer.get()),
            button: self.pressed_button.get(),
            modifiers: self.modifiers.get(),
            click_count: self.click_count.get().max(1),
            ..PointerEvent::default()
        }
    }

    fn update_hover(&self) {
        let content = self.content.borrow().clone();
        let inside = self.pointer_inside.get();
        let point = self.pointer.get();
        // The views that track hover under the pointer, innermost first.
        let mut chain = Vec::new();
        if let (Some(content), true) = (&content, inside) {
            let mut current = view::view_at(content, point, false);
            while let Some(candidate) = current {
                let core = candidate.core();
                if core.tracks_hover() && core.is_enabled() && core.local_rect().contains(core.map_from_window(point)) {
                    chain.push(candidate.clone());
                }
                current = core.parent();
            }
        }
        let previous = self.hover_chain.replace(chain.clone());
        let in_chain = |list: &[Rc<dyn View>], view: &Rc<dyn View>| list.iter().any(|other| Rc::ptr_eq(other, view));
        for view in &previous {
            if !in_chain(&chain, view) {
                view.core().hover_tracked.set(false);
                view.core().hover_position.set(None);
                view.hover_changed();
            }
        }
        for view in &chain {
            if !view.core().hover_tracked.get() {
                view.core().hover_tracked.set(true);
                view.hover_changed();
            }
        }
        for view in &chain {
            if !in_chain(&self.hover_chain.borrow(), view) {
                continue;
            }
            let event = self.pointer_event(view);
            if view.core().hover_position.get() == Some(event.position) {
                continue;
            }
            view.core().hover_position.set(Some(event.position));
            view.hover_move(&event);
        }

        let target = match (&content, inside) {
            (Some(content), true) => view::view_at(content, point, true),
            _ => None,
        };
        let changed = match (&*self.hovered.borrow(), &target) {
            (Some(a), Some(b)) => !Rc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        if changed {
            let previous = self.hovered.replace(target.clone());
            if let Some(previous) = previous {
                previous.pointer_leave();
            }
            if let Some(target) = target {
                target.pointer_enter();
            }
        }
        self.update_cursor();
    }

    pub(crate) fn update_cursor(&self) {
        let view = self.pressed.borrow().clone().or_else(|| self.hovered.borrow().clone());
        let shape = view.map_or(CursorShape::Default, |view| view.cursor_shape());
        if let Some(app) = Application::instance() {
            app.connection().set_cursor_shape(shape);
        }
    }

    fn press_moves_window(&self) -> bool {
        let pressed = self.pressed.borrow().clone();
        let Some(pressed) = pressed else { return false };
        if self.pressed_button.get() != MouseButton::Left
            || !pressed.core().moves_window()
            || self.states.get().fullscreen
            || !crate::window_header::is_inside_header(&*pressed)
        {
            return false;
        }
        let (now, then) = (self.pointer.get(), self.press_position.get());
        (now.x - then.x).abs() > WINDOW_DRAG_DISTANCE || (now.y - then.y).abs() > WINDOW_DRAG_DISTANCE
    }

    fn pointer_button(&self, button: MouseButton, pressed: bool, serial: u32) {
        let Some(content) = self.content.borrow().clone() else { return };
        if !pressed {
            let held = self.pressed.borrow().clone();
            if let Some(view) = held {
                if button == self.pressed_button.get() {
                    self.pressed.borrow_mut().take();
                    let mut event = self.pointer_event(&view);
                    event.button = button;
                    view.pointer_release(&event);
                }
            }
            self.update_hover();
            return;
        }
        self.press_serial.set(serial);
        self.interrupt(crate::animation::Interruption::Input);
        let now = Instant::now();
        let point = self.pointer.get();
        let repeated = self.last_press.get().is_some_and(|(time, position, last)| {
            last == button
                && now.duration_since(time) < DOUBLE_CLICK
                && (point.x - position.x).hypot(point.y - position.y) <= DOUBLE_CLICK_DISTANCE
        });
        self.click_count.set(if repeated { self.click_count.get() + 1 } else { 1 });
        self.last_press.set(Some((now, point, button)));
        self.press_position.set(point);
        // A second button while one is held goes to the view holding the first.
        let held = self.pressed.borrow().clone();
        let target = held.clone().or_else(|| view::view_at(&content, point, true));
        if held.is_none() {
            *self.pressed.borrow_mut() = target.clone();
            self.pressed_button.set(button);
        }
        let mut current = target.clone();
        while let Some(view) = current {
            if view.accepts_focus() && view.core().is_enabled() {
                self.set_focus_view(Some(view), FocusReason::Mouse);
                break;
            }
            current = view.core().parent();
        }
        if let Some(target) = target {
            let mut event = self.pointer_event(&target);
            event.button = button;
            target.pointer_press(&event);
        }
        self.update_cursor();
    }

    fn pointer_motion(&self, point: PointF) {
        self.pointer.set(point);
        self.pointer_inside.set(true);
        let pressed = self.pressed.borrow().clone();
        if let Some(view) = &pressed {
            view.pointer_move(&self.pointer_event(view));
        }
        if pressed.is_some() && self.press_moves_window() {
            let view = self.pressed.borrow_mut().take();
            if let Some(view) = view {
                // As an ungrab: the release lands nowhere, so nothing is clicked.
                let mut event = self.pointer_event(&view);
                event.position = view.core().map_from_window(PointF::new(-1e9, -1e9));
                view.pointer_release(&event);
            }
            self.start_move();
            return;
        }
        self.update_hover();
    }

    fn scroll(&self, event: &ScrollEvent) {
        let Some(content) = self.content.borrow().clone() else { return };
        // A touchpad gesture stays with the view that took its first
        // event, until the fingers lift.
        let target = self.gesture_target.borrow().clone();
        if let (true, Some(target)) = (event.precise, target) {
            if event.stop {
                self.gesture_target.replace(None);
            }
            target.scroll(event);
            return;
        }
        if event.precise && !event.stop {
            self.interrupt(crate::animation::Interruption::ScrollBegan);
        }
        let mut current = view::view_at(&content, self.pointer.get(), false);
        while let Some(view) = current {
            if view.core().is_enabled() && view.scroll(event) {
                if event.precise && !event.stop {
                    self.gesture_target.replace(Some(view));
                }
                return;
            }
            current = view.core().parent();
        }
    }

    fn interrupt(&self, reason: crate::animation::Interruption) {
        if let Some(inner) = self.this.upgrade() {
            crate::animation::interrupt(&Window::from_inner(inner), reason);
        }
    }

    fn key(&self, event: &KeyEvent, pressed: bool) {
        self.modifiers.set(event.modifiers);
        let focus = self.focus_view();
        if !pressed {
            let mut current = focus;
            while let Some(view) = current {
                if view.key_release(event) {
                    return;
                }
                current = view.core().parent();
            }
            return;
        }
        self.interrupt(crate::animation::Interruption::Input);
        let mut current = focus;
        while let Some(view) = current {
            if view.core().is_enabled() && view.key_press(event) {
                return;
            }
            current = view.core().parent();
        }
        if event.key == keys::TAB && event.modifiers & !SHIFT == 0 {
            return;
        }
        self.run_shortcut(event);
    }

    fn run_shortcut(&self, event: &KeyEvent) -> bool {
        let wanted = event.modifiers & (CONTROL | ALT | SUPER | SHIFT);
        let action = self
            .shortcuts
            .borrow()
            .iter()
            .find(|shortcut| shortcut.key == event.key && shortcut.modifiers == wanted)
            .map(|shortcut| shortcut.action.clone());
        match action {
            Some(action) => {
                action();
                true
            }
            None => false,
        }
    }
}

impl SurfaceHandler for WindowInner {
    fn surface_event(&self, event: SurfaceEvent) {
        match event {
            SurfaceEvent::Configure { width, height, states } => {
                if width > 0 && height > 0 {
                    self.size.set(self.clamped(SizeF::new(width as f64, height as f64)));
                }
                let old = self.states.replace(states);
                self.configured.set(true);
                self.needs_paint.set(true);
                // Activation counts once the whole batch of configures is in:
                // focus passing to a dialog leaves the family active.
                if old.activated != states.activated {
                    match Application::instance() {
                        Some(app) => app.schedule_active_update(),
                        // Without a compositor to wait for, as in tests: at once.
                        None => {
                            if let Some(this) = self.this.upgrade() {
                                self.update_active(&[this]);
                            }
                        }
                    }
                }
                if old != states {
                    self.states_changed.fire();
                }
                self.render();
            }
            SurfaceEvent::CloseRequested => self.close_requested(),
            SurfaceEvent::Scale(scale) => {
                if self.scale.replace(scale) != scale {
                    crate::text::lines::clear_subpixel_coverage();
                    self.request_paint();
                }
            }
            SurfaceEvent::FrameDone => {
                self.frame_pending.set(false);
                if self.needs_paint.get() || self.ticking() {
                    self.render();
                }
            }
            SurfaceEvent::PointerEnter(point) => {
                self.pointer.set(point);
                self.pointer_inside.set(true);
                self.update_hover();
            }
            SurfaceEvent::PointerLeave => {
                self.pointer_inside.set(false);
                // A press doesn't outlive the pointer leaving: the release
                // may never come (a drag taken by the compositor, say).
                self.pressed.borrow_mut().take();
                self.update_hover();
            }
            SurfaceEvent::PointerMotion(point) => self.pointer_motion(point),
            SurfaceEvent::PointerButton { button, pressed, serial } => self.pointer_button(button, pressed, serial),
            SurfaceEvent::Scroll(event) => self.scroll(&event),
            SurfaceEvent::KeyboardEnter => self.keyboard_focus.set(true),
            SurfaceEvent::KeyboardLeave => {
                self.keyboard_focus.set(false);
                self.interrupt(crate::animation::Interruption::Deactivated);
            }
            SurfaceEvent::Key { event, pressed } => self.key(&event, pressed),
            _ => {}
        }
    }
}

impl Drop for WindowInner {
    fn drop(&mut self) {
        self.hide();
    }
}
