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
use crate::event::{
    ALT, CONTROL, CursorShape, FocusReason, KeyEvent, Modifiers, MouseButton, PointerEvent, SHIFT, SUPER, ScrollEvent,
    TextInputEvent,
};
use crate::geometry::{Color, PointF, RectF, SizeF};
use crate::path::Path;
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

thread_local! {
    // Every window made on the thread, for what looks for its dialogs and
    // popups.
    static ALL_WINDOWS: RefCell<Vec<Weak<WindowInner>>> = const { RefCell::new(Vec::new()) };
}
const DOUBLE_CLICK_DISTANCE: f64 = 4.0;
// How far a press on a window's header must move to drag the window.
const WINDOW_DRAG_DISTANCE: f64 = 8.0;

/// Where a popup hangs from its anchor rect, and the way it grows from
/// there; the values follow xdg_positioner's anchors and gravities.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum PopupAnchor {
    #[default]
    Center,
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    BottomLeft,
    TopRight,
    BottomRight,
}

/// Where a popup goes, relative to its parent window. The compositor moves
/// it as allowed when it would not fit on the screen.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PopupPlacement {
    /// In the parent window's coordinates.
    pub anchor_rect: RectF,
    /// The point of the rect the popup hangs from, and the way it grows.
    pub anchor: PopupAnchor,
    pub gravity: PopupAnchor,
    pub offset: PointF,
    pub flip_x: bool,
    pub flip_y: bool,
    pub slide: bool,
    pub resize: bool,
}

impl Default for PopupPlacement {
    fn default() -> Self {
        PopupPlacement {
            anchor_rect: RectF::default(),
            anchor: PopupAnchor::BottomLeft,
            gravity: PopupAnchor::BottomRight,
            offset: PointF::default(),
            flip_x: true,
            flip_y: true,
            slide: true,
            resize: false,
        }
    }
}

/// The compositor's glass material, every parameter as its protocol names
/// it; the defaults are the compositor's. Lengths are logical pixels, angles
/// degrees, colours straight alpha from 0 to 1.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct GlassMaterial {
    pub blur_sigma: f64,
    pub bevel: f64,
    pub depth: f64,
    pub ior: f64,
    pub profile: f64,
    pub displacement: f64,
    pub chroma: f64,
    pub light_angle: f64,
    pub specular_intensity: f64,
    pub shininess: f64,
    pub sheen: f64,
    pub ambient_occlusion: f64,
    pub ambient_occlusion_radius: f64,
    pub saturation: f64,
    pub tint_red: f64,
    pub tint_green: f64,
    pub tint_blue: f64,
    pub tint_alpha: f64,
    /// An edge drawn by the material instead of the window outline; 0 for
    /// none.
    pub rim: f64,
}

impl Default for GlassMaterial {
    fn default() -> Self {
        GlassMaterial {
            blur_sigma: 1.2,
            bevel: 14.0,
            depth: 16.0,
            ior: 1.7,
            profile: 2.5,
            displacement: 36.0,
            chroma: 0.05,
            light_angle: 50.0,
            specular_intensity: 0.0,
            shininess: 42.0,
            sheen: 0.0,
            ambient_occlusion: 0.0,
            ambient_occlusion_radius: 4.0,
            saturation: 1.0,
            tint_red: 1.0,
            tint_green: 1.0,
            tint_blue: 1.0,
            tint_alpha: 0.12,
            rim: 0.0,
        }
    }
}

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
    // The pointer's look last asked for over this window; none since the
    // pointer came in.
    cursor_shape: Cell<Option<CursorShape>>,
    focus: RefCell<Option<Rc<dyn View>>>,
    focus_reason: Cell<FocusReason>,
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
    // Text laid out with advances and line metrics on whole pixels where
    // the scale allows (the default), or unrounded at every scale.
    hinted_text_layout: Cell<bool>,
    // The window hints asked for, applied once the window shows.
    skip_taskbar: Cell<Option<bool>>,
    always_on_top: Cell<Option<bool>>,
    // A popup's parent, its placement and whether it grabs.
    parent: RefCell<Weak<WindowInner>>,
    placement: Cell<PopupPlacement>,
    grab: Cell<bool>,
    // Popups keep no keyboard focus of their own: the root window's keys go
    // to the innermost grabbing popup, as the compositor leaves them.
    grabbing_popups: RefCell<Vec<Weak<WindowInner>>>,
    glass: Cell<Option<GlassMaterial>>,
    blur_shape: RefCell<Path>,
    // The header's mode apart from the theme's, as over a dark picture.
    header_dark_mode: Cell<Option<bool>>,
    // Moves asked of the compositor, counted for tests.
    move_requests: Cell<u32>,
    // Another program's window this one is a dialog of, by the handle it
    // exported, and whether it is modal to it.
    foreign_parent: RefCell<Option<(String, bool)>>,
    // The tool tip shown, the view it explains, the view whose tip a press
    // dismissed until the pointer leaves it, and the tip's delay.
    tool_tip: RefCell<Option<Rc<crate::tool_tip::ToolTipView>>>,
    tool_tip_owner: RefCell<Option<Weak<dyn View>>>,
    tool_tip_dismissed: RefCell<Option<Weak<dyn View>>>,
    tool_tip_timer: Cell<Option<danphe_base::event_loop::TimerId>>,
    tool_tip_pinned: Cell<bool>,
    // Views over the content, such as toasts: each covers the window.
    overlay: RefCell<Option<Rc<dyn View>>>,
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
            cursor_shape: Cell::new(None),
            focus: RefCell::new(None),
            focus_reason: Cell::new(FocusReason::Other),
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
            hinted_text_layout: Cell::new(true),
            skip_taskbar: Cell::new(None),
            always_on_top: Cell::new(None),
            parent: RefCell::new(Weak::new()),
            placement: Cell::new(PopupPlacement::default()),
            grab: Cell::new(false),
            grabbing_popups: RefCell::new(Vec::new()),
            glass: Cell::new(None),
            blur_shape: RefCell::new(Path::new()),
            header_dark_mode: Cell::new(None),
            move_requests: Cell::new(0),
            foreign_parent: RefCell::new(None),
            tool_tip: RefCell::new(None),
            tool_tip_owner: RefCell::new(None),
            tool_tip_dismissed: RefCell::new(None),
            tool_tip_timer: Cell::new(None),
            tool_tip_pinned: Cell::new(false),
            overlay: RefCell::new(None),
        });
        // On screen, the scale the window most likely shows at, until the
        // compositor tells it its own, so what it measures first holds.
        if let Some(app) = Application::instance() {
            inner.scale.set(app.connection().expected_scale());
        }
        ALL_WINDOWS.with(|windows| {
            let mut windows = windows.borrow_mut();
            windows.retain(|window| window.strong_count() > 0);
            windows.push(Rc::downgrade(&inner));
        });
        let weak = Rc::downgrade(&inner);
        *inner.theme_subscription.borrow_mut() = Some(crate::theme::Theme::changed().connect(move |_| {
            crate::text::lines::clear_subpixel_coverage();
            if let Some(inner) = weak.upgrade() {
                // Font sizes may have changed: everything measures again.
                if let Some(content) = inner.content.borrow().clone() {
                    content.core().invalidate_tree();
                }
                if let Some(overlay) = inner.overlay_view() {
                    overlay.core().invalidate_tree();
                }
                inner.request_paint();
            }
        }));
        Window(inner)
    }

    /// A popup of `parent`. With `grab` it takes the keyboard, and a press
    /// anywhere else closes it. Its size is the one given to
    /// [`Window::resize`] before [`Window::show`].
    pub fn new_popup(parent: &Window, placement: PopupPlacement, grab: bool) -> Window {
        let window = Window::new();
        let (inner, root) = (&window.0, &parent.0);
        *inner.parent.borrow_mut() = Rc::downgrade(root);
        inner.placement.set(placement);
        inner.grab.set(grab);
        if grab {
            root.grabbing_popups.borrow_mut().push(Rc::downgrade(inner));
        }
        // The keyboard goes where the root's goes, and a popup's text is
        // drawn as its window's, at its scale until it hears its own.
        inner.keyboard_focus.set(root.keyboard_focus.get());
        inner.hinted_text_layout.set(root.hinted_text_layout.get());
        inner.translucent_subpixel.set(root.translucent_subpixel.get());
        inner.scale.set(root.scale.get());
        inner.active.set(root.active.get());
        window
    }

    pub fn is_popup(&self) -> bool {
        self.0.parent.borrow().upgrade().is_some()
    }

    /// A popup's parent window.
    pub fn parent_window(&self) -> Option<Window> {
        self.0.parent.borrow().upgrade().map(Window)
    }

    /// A popup placed again by `placement` at its size now, shown or not.
    pub fn set_popup_placement(&self, placement: PopupPlacement) {
        self.0.placement.set(placement);
        let Some(app) = Application::instance() else { return };
        if let Some(popup) = self.0.toplevel.borrow().as_ref() {
            let size = self.0.size.get();
            popup.reposition(&app.connection(), &placement, size.width.ceil() as i32, size.height.ceil() as i32);
            app.connection().flush();
        }
    }

    /// Glass instead of the plain blur over the blur rect, or the plain blur
    /// again without one.
    pub fn set_background_glass(&self, material: Option<GlassMaterial>) {
        if self.0.glass.replace(material) == material {
            return;
        }
        if let (Some(app), Some(shell)) = (Application::instance(), self.0.toplevel.borrow().as_ref()) {
            shell.set_glass(&app.connection(), material.as_ref());
        }
        self.0.request_paint();
    }

    /// Whether the compositor draws the blur and glass asked for.
    pub fn background_glass_available(&self) -> bool {
        Application::instance().is_some_and(|app| app.connection().globals().blur.is_some())
    }

    /// The outline that masks the blur instead of the rounded rect; an empty
    /// path for none.
    pub fn set_background_blur_shape(&self, path: &Path) {
        if *self.0.blur_shape.borrow() == *path {
            return;
        }
        *self.0.blur_shape.borrow_mut() = path.clone();
        if let (Some(app), Some(shell)) = (Application::instance(), self.0.toplevel.borrow().as_ref()) {
            shell.set_blur_shape(&app.connection(), path);
        }
        self.0.request_paint();
    }

    /// The logical size of the screen the window is on, the whole output;
    /// empty when unknown.
    pub fn screen_size(&self) -> SizeF {
        let Some(app) = Application::instance() else { return SizeF::default() };
        let connection = app.connection();
        if let Some(key) = self.0.toplevel.borrow().as_ref().map(Toplevel::key) {
            if let Some(size) = connection.surface_output_size(key) {
                return size;
            }
        }
        if let Some(parent) = self.parent_window() {
            return parent.screen_size();
        }
        connection.primary_output_size()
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

    /// The view over the content, made on first use: each child covers
    /// the window and places its own views, as toasts do. Only views that
    /// take the pointer stop it; elsewhere it reaches the content.
    pub fn overlay(&self) -> Rc<dyn View> {
        if let Some(overlay) = self.0.overlay_view() {
            return overlay;
        }
        let overlay: Rc<dyn View> = crate::view::new_view(|core| OverlayView { core });
        overlay.core().set_window(&Rc::downgrade(&self.0));
        overlay.core().set_geometry(RectF::from_size(self.0.size.get()));
        overlay.core().request_layout();
        *self.0.overlay.borrow_mut() = Some(overlay.clone());
        self.0.request_paint();
        overlay
    }

    /// The topmost view at a point of the window, the overlay's first;
    /// with `input`, the one that takes the pointer there.
    pub fn view_at(&self, point: PointF, input: bool) -> Option<Rc<dyn View>> {
        self.0.view_at(point, input)
    }

    pub fn show(&self) {
        let inner = &self.0;
        if !inner.hidden.replace(false) {
            return;
        }
        let Some(app) = Application::instance() else { return };
        let connection = app.connection();
        if let Some(parent) = inner.parent.borrow().upgrade() {
            if inner.grab.get() && !parent.grabbing_popups.borrow().iter().any(|p| std::ptr::eq(p.as_ptr(), Rc::as_ptr(inner))) {
                parent.grabbing_popups.borrow_mut().push(Rc::downgrade(inner));
            }
            let parent_shell = parent.toplevel.borrow();
            let Some(parent_shell) = parent_shell.as_ref() else {
                inner.hidden.set(true);
                return;
            };
            let handler: Weak<dyn SurfaceHandler> = Rc::downgrade(inner) as Weak<WindowInner>;
            let key = connection.register(handler);
            let size = inner.size.get();
            let grab = inner.grab.get().then(|| connection.input_serial());
            let popup = Toplevel::new_popup(
                &connection,
                key,
                parent_shell,
                &inner.placement.get(),
                size.width.ceil() as i32,
                size.height.ceil() as i32,
                grab,
            );
            if let Some(glass) = inner.glass.get() {
                popup.set_glass(&connection, Some(&glass));
            }
            if !inner.blur_shape.borrow().is_empty() {
                popup.set_blur_shape(&connection, &inner.blur_shape.borrow());
            }
            popup.map();
            *inner.toplevel.borrow_mut() = Some(popup);
            inner.configured.set(false);
            app.window_shown(inner);
            connection.flush();
            return;
        }
        let handler: Weak<dyn SurfaceHandler> = Rc::downgrade(inner) as Weak<WindowInner>;
        let key = connection.register(handler);
        let toplevel = Toplevel::new(&connection, key);
        toplevel.set_app_id(&app.application_id());
        toplevel.set_title(&inner.title.borrow());
        if let Some(skip) = inner.skip_taskbar.get() {
            toplevel.set_skip_taskbar(&connection, skip);
        }
        if let Some(on_top) = inner.always_on_top.get() {
            toplevel.set_always_on_top(&connection, on_top);
        }
        inner.fit_content_height();
        let (min, max) = (inner.minimum_size.get(), inner.maximum_size.get());
        toplevel.set_minimum_size(min.width.ceil() as i32, min.height.ceil() as i32);
        toplevel.set_maximum_size(max.width.floor() as i32, max.height.floor() as i32);
        if !inner.user_resizable.get() {
            toplevel.set_server_resize(&connection, false);
        }
        if let Some(glass) = inner.glass.get() {
            toplevel.set_glass(&connection, Some(&glass));
        }
        if !inner.blur_shape.borrow().is_empty() {
            toplevel.set_blur_shape(&connection, &inner.blur_shape.borrow());
        }
        let mut toplevel = toplevel;
        let parent = inner.transient_parent.borrow().clone();
        if let Some((parent, modal)) = parent {
            if let Some(parent) = parent.upgrade() {
                toplevel.set_parent(&connection, parent.toplevel.borrow().as_ref(), modal);
            }
        }
        if let Some((handle, modal)) = inner.foreign_parent.borrow().clone() {
            toplevel.set_foreign_parent(&connection, &handle, modal);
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

    /// Off, text lays out unrounded at every scale, so lines wrap where they
    /// always do; on (the default), advances and line metrics sit on whole
    /// pixels where the scale allows.
    pub fn set_hinted_text_layout(&self, hinted: bool) {
        if self.0.hinted_text_layout.replace(hinted) == hinted {
            return;
        }
        if let Some(content) = self.content_view() {
            content.core().invalidate_tree();
        }
        self.0.request_paint();
    }

    pub fn hinted_text_layout(&self) -> bool {
        self.0.hinted_text_layout.get()
    }

    /// Kept out of the dock and the window switcher, as tool windows are.
    pub fn set_skip_taskbar(&self, skip: bool) {
        self.0.skip_taskbar.set(Some(skip));
        if let (Some(app), Some(toplevel)) = (Application::instance(), self.0.toplevel.borrow().as_ref()) {
            toplevel.set_skip_taskbar(&app.connection(), skip);
        }
    }

    /// Above ordinary windows.
    pub fn set_always_on_top(&self, on_top: bool) {
        self.0.always_on_top.set(Some(on_top));
        if let (Some(app), Some(toplevel)) = (Application::instance(), self.0.toplevel.borrow().as_ref()) {
            toplevel.set_always_on_top(&app.connection(), on_top);
        }
    }

    /// Asks the compositor to focus the window and raise it, through
    /// xdg-activation, with the last input.
    pub fn activate(&self) {
        let Some(app) = Application::instance() else { return };
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            app.connection().activate(toplevel.surface(), &app.application_id());
        }
    }

    /// As [`Window::activate`], with an xdg-activation token another
    /// process was given for this, such as the one a program was started
    /// with; an empty token is [`Window::activate`].
    pub fn activate_with_token(&self, token: &str) {
        if token.is_empty() {
            self.activate();
            return;
        }
        let Some(app) = Application::instance() else { return };
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            app.connection().activate_with_token(toplevel.surface(), token);
        }
    }

    /// Asks the compositor for an xdg-activation token for another process
    /// to activate its window with, from the last input on this window;
    /// `done` gets it, empty when there is none to be had.
    pub fn request_activation_token(&self, done: impl FnOnce(String) + 'static) {
        let Some(app) = Application::instance() else {
            done(String::new());
            return;
        };
        let surface = self.0.toplevel.borrow().as_ref().map(|toplevel| toplevel.surface().clone());
        app.connection().request_activation_token(surface.as_ref(), Box::new(done));
    }

    /// Makes the window a dialog of another program's window, by the handle
    /// that window exported ("wayland:<handle>", as portals pass it),
    /// through xdg-foreign; an empty handle unsets it.
    pub fn set_transient_for_foreign(&self, handle: &str, modal: bool) {
        *self.0.foreign_parent.borrow_mut() = Some((handle.to_owned(), modal));
        if let (Some(app), Some(toplevel)) = (Application::instance(), self.0.toplevel.borrow_mut().as_mut()) {
            toplevel.set_foreign_parent(&app.connection(), handle, modal);
            app.connection().flush();
        }
    }

    /// The handle and modality [`Window::set_transient_for_foreign`] set.
    pub fn foreign_parent(&self) -> Option<(String, bool)> {
        self.0.foreign_parent.borrow().clone()
    }

    /// The header's controls in dark or light mode whatever the theme's;
    /// `None` follows the theme.
    pub fn set_header_dark_mode(&self, dark: Option<bool>) {
        if self.0.header_dark_mode.replace(dark) != dark {
            self.0.request_paint();
        }
    }

    pub fn header_dark_mode(&self) -> bool {
        self.0.header_dark_mode.get().unwrap_or_else(|| crate::theme::Theme::with(|theme| theme.dark_mode))
    }

    /// Shows `text` by `rect` of `view` (in its coordinates) until
    /// [`Window::unpin_tool_tip`], whatever the pointer does.
    pub fn pin_tool_tip(&self, view: &Rc<dyn View>, rect: RectF, text: &str) {
        self.0.stop_tool_tip_timer();
        self.0.tool_tip_pinned.set(true);
        self.0.show_tool_tip(view, rect, text);
    }

    pub fn unpin_tool_tip(&self, view: &Rc<dyn View>) {
        let owner = self.0.tool_tip_owner.borrow().as_ref().and_then(Weak::upgrade);
        if self.0.tool_tip_pinned.get() && owner.is_some_and(|owner| Rc::ptr_eq(&owner, view)) {
            self.0.hide_tool_tip();
            *self.0.tool_tip_dismissed.borrow_mut() = Some(Rc::downgrade(view));
        }
    }

    /// The text of the tool tip shown, if one is.
    pub fn tool_tip_text(&self) -> Option<String> {
        self.0.tool_tip.borrow().as_ref().map(|tip| tip.text())
    }

    /// Whether the compositor's keyboard is on the window.
    pub fn has_keyboard_focus(&self) -> bool {
        self.0.keyboard_focus.get()
    }

    /// Makes the window a dialog of `parent`, kept above it; a modal one
    /// blocks it. Applies when the window shows.
    pub fn set_transient_parent(&self, parent: Option<&Window>, modal: bool) {
        *self.0.transient_parent.borrow_mut() = parent.map(|parent| (Rc::downgrade(&parent.0), modal));
    }

    /// The menu the menu bar shows while this window is active.
    pub fn main_menu(&self) -> Option<Menu> {
        self.0.main_menu.borrow().clone()
    }

    /// The window this one is a dialog of, if any.
    pub fn transient_parent(&self) -> Option<Window> {
        self.0.transient_parent.borrow().as_ref().and_then(|(parent, _)| parent.upgrade()).map(Window)
    }

    /// The thread's windows that are still there, oldest first.
    pub fn all_windows() -> Vec<Window> {
        ALL_WINDOWS.with(|windows| windows.borrow().iter().filter_map(Weak::upgrade).map(Window).collect())
    }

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
            let parent = current
                .transient_parent
                .borrow()
                .as_ref()
                .and_then(|(parent, _)| parent.upgrade())
                .or_else(|| current.parent.borrow().upgrade());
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
        // No menu, and none to take back: nothing to tell.
        if menu.is_none() && self.menu_mirror.borrow().is_none() {
            return;
        }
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
        // Keys a closed popup would still take go back to its parent.
        if let Some(parent) = self.parent.borrow().upgrade() {
            parent.grabbing_popups.borrow_mut().retain(|popup| popup.strong_count() > 0 && !std::ptr::eq(popup.as_ptr(), self));
        }
        if self.hidden.replace(true) {
            return;
        }
        self.hide_tool_tip();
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
            if self.focus_reason.replace(reason) != reason {
                self.request_paint();
            }
            return;
        }
        let old = self.focus.replace(view.clone());
        self.focus_reason.set(reason);
        if let Some(old) = old {
            old.focus_out();
            old.core().request_paint();
        }
        if let Some(view) = view {
            view.focus_in(reason);
            view.core().request_paint();
        }
        self.update_text_input();
        self.request_paint();
    }

    pub(crate) fn focus_reason(&self) -> FocusReason {
        self.focus_reason.get()
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active.get()
    }


    /// Tells the input method about the focused view: what it edits, or
    /// that nothing takes text.
    pub(crate) fn update_text_input(&self) {
        let Some(app) = Application::instance() else { return };
        let Some(key) = self.toplevel.borrow().as_ref().map(Toplevel::key) else { return };
        let view = self.focus_view();
        let state = match view {
            Some(view) if self.keyboard_focus.get() && view.core().is_enabled() && view.accepts_text_input() => {
                Some(view.text_input_state())
            }
            _ => None,
        };
        app.connection().set_text_input(key, state.as_ref());
    }

    fn handle_text_input(&self, event: &TextInputEvent) {
        if let Some(view) = self.focus_view() {
            if view.core().is_enabled() && view.accepts_text_input() {
                view.text_input(event);
            }
        }
    }

    // Tab and Shift+Tab: the next view that takes the focus, in tree order,
    // round to the first.
    fn focus_next(&self, backwards: bool) {
        let Some(content) = self.content.borrow().clone() else { return };
        fn collect(view: &Rc<dyn View>, chain: &mut Vec<Rc<dyn View>>) {
            let core = view.core();
            if !core.is_visible() || !core.is_enabled_itself() {
                return;
            }
            if view.accepts_focus() && !core.is_click_focus_only() {
                chain.push(view.clone());
            }
            for child in core.children() {
                collect(&child, chain);
            }
        }
        let mut chain = Vec::new();
        collect(&content, &mut chain);
        if let Some(overlay) = self.overlay_view() {
            collect(&overlay, &mut chain);
        }
        if chain.is_empty() {
            return;
        }
        let focus = self.focus_view();
        let current = focus.and_then(|focus| chain.iter().position(|view| Rc::ptr_eq(view, &focus)));
        let index = match current {
            None if backwards => chain.len() - 1,
            None => 0,
            Some(at) if backwards => (at + chain.len() - 1) % chain.len(),
            Some(at) => (at + 1) % chain.len(),
        };
        self.set_focus_view(Some(chain[index].clone()), FocusReason::Keyboard);
    }

    // A key a text field keeps from the window's shortcuts: Control, with
    // or without Shift, for copy, cut, paste, undo, redo, select all, word
    // and document moves and word deletes.
    fn is_editing_sequence(event: &KeyEvent) -> bool {
        if event.modifiers & !SHIFT != CONTROL {
            return false;
        }
        matches!(
            event.key,
            k if k == keys::letter('a')
                || k == keys::letter('c')
                || k == keys::letter('x')
                || k == keys::letter('v')
                || k == keys::letter('z')
                || k == keys::letter('y')
                || k == keys::LEFT
                || k == keys::RIGHT
                || k == keys::UP
                || k == keys::DOWN
                || k == keys::HOME
                || k == keys::END
                || k == keys::INSERT
                || k == keys::BACKSPACE
                || k == keys::DELETE
        )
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

    pub(crate) fn layout_for_test(&self) {
        self.layout_if_needed();
    }

    fn layout_if_needed(&self) {
        self.fit_content_height();
        let Some(content) = self.content.borrow().clone() else { return };
        content.core().set_geometry(RectF::from_size(self.size.get()));
        let overlay = self.overlay_view();
        if let Some(overlay) = &overlay {
            overlay.core().set_geometry(RectF::from_size(self.size.get()));
        }
        // Laying out may ask for more layout; a few rounds settle it.
        for _ in 0..8 {
            let overlay_pending = overlay.as_ref().is_some_and(view::tree_needs_layout);
            if !view::tree_needs_layout(&content) && !overlay_pending {
                break;
            }
            view::layout_tree(&content);
            if let Some(overlay) = &overlay {
                view::layout_tree(overlay);
            }
        }
    }

    pub(crate) fn overlay_view(&self) -> Option<Rc<dyn View>> {
        self.overlay.borrow().clone()
    }

    // The overlay's views first: one that takes the pointer stops it, and
    // the topmost view there answers; elsewhere the content's.
    pub(crate) fn view_at(&self, point: PointF, input: bool) -> Option<Rc<dyn View>> {
        if let Some(overlay) = self.overlay_view() {
            if let Some(view) = view::view_at(&overlay, point, true) {
                return if input { Some(view) } else { view::view_at(&overlay, point, false) };
            }
        }
        let content = self.content.borrow().clone()?;
        view::view_at(&content, point, input)
    }

    // The content, then the overlay, then the tool tip.
    pub(crate) fn paint_views(&self, painter: &mut Painter) {
        let content = self.content.borrow().clone();
        let Some(content) = content else { return };
        view::paint_tree(&content, painter);
        if let Some(overlay) = self.overlay_view() {
            view::paint_tree(&overlay, painter);
        }
        if let Some(tip) = self.tool_tip_view() {
            view::paint_tree(&tip, painter);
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
            if content.is_some() {
                let mut painter = Painter::new(canvas, scale);
                self.paint_views(&mut painter);
            }
        });
        if let Err(error) = result {
            eprintln!("A window couldn't draw a frame: {error}");
            self.frame_pending.set(false);
        }
    }

    fn start_move(&self) {
        self.move_requests.set(self.move_requests.get() + 1);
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
        let contains_weak = |slot: &RefCell<Option<Weak<dyn View>>>| {
            slot.borrow().as_ref().and_then(Weak::upgrade).is_some_and(|v| view.core().contains(&v))
        };
        if contains_weak(&self.tool_tip_owner) {
            self.hide_tool_tip();
        }
        if contains_weak(&self.tool_tip_dismissed) {
            self.tool_tip_dismissed.borrow_mut().take();
        }
        let contains = |slot: &RefCell<Option<Rc<dyn View>>>| slot.borrow().as_ref().is_some_and(|v| view.core().contains(v));
        if contains(&self.gesture_target) {
            self.gesture_target.borrow_mut().take();
        }
        let mut untracked = Vec::new();
        self.hover_chain.borrow_mut().retain(|hovered| {
            if !view.core().contains(hovered) {
                return true;
            }
            hovered.core().hover_tracked.set(false);
            hovered.core().hover_position.set(None);
            untracked.push(hovered.clone());
            false
        });
        if contains(&self.pressed) {
            self.pressed.borrow_mut().take();
        }
        if contains(&self.focus) {
            self.set_focus_view(None, FocusReason::Other);
        }
        // Disabled, hidden or taken out, a view is no longer hovered; it
        // hears no leave from the pointer.
        for hovered in untracked {
            hovered.hover_changed();
        }
        if contains(&self.hovered) {
            let hovered = self.hovered.borrow_mut().take();
            if let Some(hovered) = hovered {
                hovered.pointer_leave();
            }
        }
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
            let _ = content;
            let mut current = self.view_at(point, false);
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
            (Some(_), true) => self.view_at(point, true),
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
        if self.tool_tip_pinned.get() {
            return;
        }

        // The innermost view with a tip under the pointer, while nothing is
        // pressed.
        let mut owner = match (&content, inside && self.pressed.borrow().is_none()) {
            (Some(_), true) => self.view_at(point, false),
            _ => None,
        };
        while let Some(view) = &owner {
            if !view.core().tool_tip().is_empty() {
                break;
            }
            owner = view.core().parent();
        }
        let same = |a: &Option<Rc<dyn View>>, b: &Option<Weak<dyn View>>| {
            let b = b.as_ref().and_then(Weak::upgrade);
            match (a, &b) {
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
        };
        if !same(&owner, &self.tool_tip_dismissed.borrow()) {
            self.tool_tip_dismissed.borrow_mut().take();
        }
        let dismissed = owner.is_some() && same(&owner, &self.tool_tip_dismissed.borrow());
        if !same(&owner, &self.tool_tip_owner.borrow()) && !dismissed {
            self.schedule_tool_tip(owner);
        }
    }

    fn stop_tool_tip_timer(&self) {
        if let (Some(timer), Some(event_loop)) = (self.tool_tip_timer.take(), danphe_base::EventLoop::current()) {
            event_loop.stop_timer(timer);
        }
    }

    // The tip of `view` after the delay, the shown one gone.
    fn schedule_tool_tip(&self, view: Option<Rc<dyn View>>) {
        self.hide_tool_tip();
        let Some(view) = view else { return };
        *self.tool_tip_owner.borrow_mut() = Some(Rc::downgrade(&view));
        let Some(event_loop) = danphe_base::EventLoop::current() else { return };
        let weak = self.this.clone();
        let timer = event_loop.start_timer(crate::tool_tip::DELAY, false, move || {
            let Some(inner) = weak.upgrade() else { return };
            inner.tool_tip_timer.set(None);
            let owner = inner.tool_tip_owner.borrow().as_ref().and_then(Weak::upgrade);
            if let Some(owner) = owner {
                let text = owner.core().tool_tip();
                inner.show_tool_tip(&owner, owner.core().local_rect(), &text);
            }
        });
        self.tool_tip_timer.set(Some(timer));
    }

    pub(crate) fn show_tool_tip(&self, view: &Rc<dyn View>, rect: RectF, text: &str) {
        let tip = crate::tool_tip::ToolTipView::new(text);
        let as_view: Rc<dyn View> = tip.clone();
        as_view.core().set_window(&self.this);
        let size = as_view.size_hint();
        let top_left = view.core().map_to_window(PointF::new(rect.x, rect.y));
        as_view.core().set_geometry(crate::tool_tip::place(size, top_left, rect, self.size.get()));
        for _ in 0..8 {
            if !view::tree_needs_layout(&as_view) {
                break;
            }
            view::layout_tree(&as_view);
        }
        *self.tool_tip.borrow_mut() = Some(tip);
        *self.tool_tip_owner.borrow_mut() = Some(Rc::downgrade(view));
        self.request_paint();
    }

    pub(crate) fn hide_tool_tip(&self) {
        self.stop_tool_tip_timer();
        self.tool_tip_owner.borrow_mut().take();
        self.tool_tip_pinned.set(false);
        if self.tool_tip.borrow_mut().take().is_some() {
            self.request_paint();
        }
    }

    /// The window drawn off screen as a frame draws it: at its scale, with
    /// its surface's text settings, into premultiplied BGRA.
    pub(crate) fn grab_frame(&self) -> Option<skia_safe::Image> {
        self.layout_if_needed();
        let size = self.size.get();
        let scale = self.scale.get();
        let (width, height) = ((size.width * scale).round() as i32, (size.height * scale).round() as i32);
        let background = self.background_color();
        let text = crate::text::TextContext::current();
        text.set_target(crate::text::TextTarget {
            transparent_window: self.background.get().is_some() && background.a == 0,
            translucent_subpixel: self.translucent_subpixel.get(),
        });
        let props = text.surface_props(true);
        let info = skia_safe::ImageInfo::new(
            (width.max(1), height.max(1)),
            skia_safe::ColorType::BGRA8888,
            skia_safe::AlphaType::Premul,
            None,
        );
        let mut surface = skia_safe::surfaces::raster(&info, None, Some(&props))?;
        let canvas = surface.canvas();
        canvas.clear(skia_safe::Color::from_argb(background.a, background.r, background.g, background.b));
        let mut painter = Painter::new(canvas, scale);
        self.paint_views(&mut painter);
        Some(surface.image_snapshot())
    }

    pub(crate) fn tool_tip_view(&self) -> Option<Rc<dyn View>> {
        self.tool_tip.borrow().clone().map(|tip| tip as Rc<dyn View>)
    }

    pub(crate) fn move_requests(&self) -> u32 {
        self.move_requests.get()
    }

    pub(crate) fn last_cursor_shape(&self) -> Option<CursorShape> {
        self.cursor_shape.get()
    }

    pub(crate) fn update_cursor(&self) {
        // The view holding the pointer keeps its look until the release;
        // otherwise the first enabled view with a look of its own, from the
        // one under the pointer up.
        let pressed = self.pressed.borrow().clone();
        let mut current = pressed.or_else(|| {
            let content = self.content.borrow().clone();
            content.and_then(|_| self.view_at(self.pointer.get(), false))
        });
        let mut shape = CursorShape::Default;
        while let Some(view) = current {
            if view.core().is_enabled() && view.cursor_shape() != CursorShape::Default {
                shape = view.cursor_shape();
                break;
            }
            current = view.core().parent();
        }
        if self.cursor_shape.replace(Some(shape)) == Some(shape) {
            return;
        }
        let surface = self.toplevel.borrow().as_ref().map(|toplevel| toplevel.key());
        if let (Some(app), Some(surface)) = (Application::instance(), surface) {
            app.connection().set_cursor_shape(surface, shape);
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
        let owner = self.tool_tip_owner.borrow().clone();
        *self.tool_tip_dismissed.borrow_mut() = owner;
        self.hide_tool_tip();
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
        let _ = &content;
        let target = held.clone().or_else(|| self.view_at(point, true));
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
        self.hide_tool_tip();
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
        let _ = &content;
        let mut current = self.view_at(self.pointer.get(), false);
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

    // The innermost grabbing popup still there.
    fn grabbing_popup(&self) -> Option<Rc<WindowInner>> {
        let mut popups = self.grabbing_popups.borrow_mut();
        popups.retain(|popup| popup.strong_count() > 0);
        popups.last().and_then(Weak::upgrade)
    }

    fn key(&self, event: &KeyEvent, pressed: bool) {
        if let Some(popup) = self.grabbing_popup() {
            popup.key(event, pressed);
            return;
        }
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
        self.hide_tool_tip();
        // A text field claims unmodified and Shift keys and its editing
        // sequences, and leaves the window's shortcuts with Control, Alt or
        // Super to run first.
        if let Some(view) = &focus {
            if view.core().is_enabled()
                && view.accepts_text_input()
                && event.modifiers & (CONTROL | ALT | SUPER) != 0
                && !Self::is_editing_sequence(event)
                && self.run_shortcut(event)
            {
                return;
            }
        }
        let mut current = focus;
        while let Some(view) = current {
            if view.core().is_enabled() && view.key_press(event) {
                return;
            }
            current = view.core().parent();
        }
        if event.key == keys::TAB && event.modifiers & !SHIFT == 0 {
            self.focus_next(event.modifiers & SHIFT != 0);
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
                    // Text is shaped at the device size: everything measures
                    // and lays out again.
                    if let Some(content) = self.content.borrow().clone() {
                        content.core().invalidate_tree();
                    }
                    if let Some(overlay) = self.overlay_view() {
                        overlay.core().invalidate_tree();
                    }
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
                self.cursor_shape.set(None);
                self.update_hover();
            }
            SurfaceEvent::PointerLeave => {
                self.pointer_inside.set(false);
                self.hide_tool_tip();
                // A press doesn't outlive the pointer leaving: the release
                // may never come (a drag taken by the compositor, say).
                self.pressed.borrow_mut().take();
                self.update_hover();
            }
            SurfaceEvent::PointerMotion(point) => self.pointer_motion(point),
            SurfaceEvent::PointerButton { button, pressed, serial } => self.pointer_button(button, pressed, serial),
            SurfaceEvent::Scroll(event) => self.scroll(&event),
            SurfaceEvent::KeyboardEnter => self.keyboard_focus_changed(true),
            SurfaceEvent::KeyboardLeave => self.keyboard_focus_changed(false),
            SurfaceEvent::Key { event, pressed } => self.key(&event, pressed),
            SurfaceEvent::TextInput(event) => self.handle_text_input(&event),
            _ => {}
        }
    }
}

impl WindowInner {
    fn keyboard_focus_changed(&self, focused: bool) {
        let popups: Vec<Rc<WindowInner>> = {
            let mut popups = self.grabbing_popups.borrow_mut();
            popups.retain(|popup| popup.strong_count() > 0);
            popups.iter().filter_map(Weak::upgrade).collect()
        };
        for popup in popups {
            popup.keyboard_focus_changed(focused);
        }
        self.keyboard_focus.set(focused);
        if !focused {
            self.interrupt(crate::animation::Interruption::Deactivated);
        }
        self.update_text_input();
        // The caret follows the keyboard; the rest of the window follows
        // whether it is active.
        if let Some(view) = self.focus_view() {
            view.core().request_paint();
        }
    }
}

impl Drop for WindowInner {
    fn drop(&mut self) {
        self.hide();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_input::TestInput;
    use crate::view::{ViewCore, new_view};

    // A view that counts its layouts.
    struct Counting {
        core: crate::view::ViewCore,
        layouts: Cell<u32>,
    }

    impl View for Counting {
        fn core(&self) -> &ViewCore {
            &self.core
        }

        fn layout(&self) {
            self.layouts.set(self.layouts.get() + 1);
        }
    }

    #[test]
    fn a_scale_change_lays_everything_out_again() {
        let window = Window::new();
        let outer = new_view(|core| Counting { core, layouts: Cell::new(0) });
        let inner = new_view(|core| Counting { core, layouts: Cell::new(0) });
        outer.core().add_child(inner.clone());
        window.set_content_view(outer.clone());
        window.resize(SizeF::new(100.0, 50.0));
        TestInput::layout(&window);
        let (outer_before, inner_before) = (outer.layouts.get(), inner.layouts.get());
        TestInput::layout(&window);
        assert_eq!((outer.layouts.get(), inner.layouts.get()), (outer_before, inner_before));
        // Text is shaped at the device size: what was measured at the old
        // scale is measured again, everywhere.
        TestInput::set_scale(&window, 1.25);
        TestInput::layout(&window);
        assert_eq!((outer.layouts.get(), inner.layouts.get()), (outer_before + 1, inner_before + 1));
        // The same scale again changes nothing.
        TestInput::set_scale(&window, 1.25);
        TestInput::layout(&window);
        assert_eq!(inner.layouts.get(), inner_before + 1);
    }
}

// The window's overlay: every child covers the window and places its own
// views.
struct OverlayView {
    core: crate::view::ViewCore,
}

impl View for OverlayView {
    fn core(&self) -> &crate::view::ViewCore {
        &self.core
    }

    fn layout(&self) {
        for child in self.core.children() {
            child.core().set_geometry(self.core.local_rect());
        }
    }
}
