// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Toplevel windows and their popups: a content view drawn into a surface,
//! frame by frame as the compositor (or the embedding host) asks, and the
//! input that comes to it, routed to the views.
//!
//! On Wayland a toplevel's surface is made with the window, so what is set
//! on it before it shows reaches the compositor in the order it was set; a
//! popup's is made when it shows, once its size is known. A configure is
//! answered by the next commit with a buffer of the new size.

pub(crate) mod compositing;

use std::cell::{Cell, Ref, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use danphe_base::Signal;
use danphe_base::event_loop::TimerId;

use crate::application::{Application, Platform};
use crate::colors::{ColorId, ColorProvider, ColorRecipe};
use crate::drag::{ASK_ACTION, COPY_ACTION, DragEvent, DragSource, DropOffer, MOVE_ACTION, NO_ACTION};
use crate::embedded_window::{EmbeddedPlatform, Frame};
use crate::event::{
    ALT, CONTROL, CursorShape, FocusReason, GestureEvent, GestureType, KeyEvent, Modifiers, MouseButton, PointerDevice,
    PointerEvent, SHIFT, SUPER, ScrollEvent, TextInputEvent,
};
use crate::geometry::{Color, PointF, RectF, SizeF};
use crate::gpu::{Gpu, WindowSurface};
use crate::keys;
use crate::menu::Menu;
use crate::painter::Painter;
use crate::path::Path;
use crate::view::{self, View};
use crate::wayland::main_menu::MainMenuMirror;
use crate::wayland::toplevel::Toplevel;
use crate::wayland::{Connection, SurfaceEvent, SurfaceHandler, WindowStates};

// Presses this close in time and place count up, for double clicks.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

thread_local! {
    // Every window made on the thread, with an application or without, for
    // what looks for its dialogs and popups.
    static ALL_WINDOWS: RefCell<Vec<Weak<WindowInner>>> = const { RefCell::new(Vec::new()) };
}
const DOUBLE_CLICK_DISTANCE: f64 = 4.0;
// How far a press on a window's header must move to drag the window.
const WINDOW_DRAG_DISTANCE: f64 = 8.0;
// How long a held window presents nothing new at most.
const PRESENTATION_HOLD_LIMIT_NS: u64 = 1_000_000_000;
// The end of a resize comes before the configure carrying its last size.
const SAVE_DELAY: Duration = Duration::from_millis(300);

/// Where a window stacks: among ordinary windows, above them, or above the
/// dock as well.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum WindowLevel {
    #[default]
    Normal,
    Floating,
    AboveDock,
}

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

/// Where a toplevel opens: next to `rect`, in the compositor's global
/// logical coordinates, placed as a popup with this anchor and gravity is.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PlacementAnchor {
    pub rect: RectF,
    pub anchor: PopupAnchor,
    pub gravity: PopupAnchor,
}

impl Default for PlacementAnchor {
    fn default() -> Self {
        PlacementAnchor { rect: RectF::default(), anchor: PopupAnchor::Bottom, gravity: PopupAnchor::Bottom }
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

/// How a blur behind part of a window's fill is blended: the W3C
/// compositing modes, None for no fill.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum BackdropBlend {
    #[default]
    None = 0,
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

/// What a blur behind part of a window lays over the blurred backdrop: a
/// tint, then a colour blended over that. Straight colours, 0 to 1.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct BackdropFill {
    pub tint: [f64; 4],
    pub blend: BackdropBlend,
    pub color: [f64; 4],
}

/// How a window's frames went.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameStatistics {
    /// CLOCK_MONOTONIC.
    pub first_swap_ns: u64,
    pub first_presented_ns: u64,
    pub rendered: u64,
    pub presented: u64,
    pub discarded: u64,
}

struct Shortcut {
    id: u64,
    modifiers: Modifiers,
    key: u32,
    action: Rc<dyn Fn()>,
}

// Every child of the overlay covers the window and places its own views.
struct OverlayView {
    core: crate::view::ViewCore,
}

impl View for OverlayView {
    fn core(&self) -> &crate::view::ViewCore {
        &self.core
    }

    fn layout(&self) {
        let rect = self.core.local_rect();
        for child in self.core.children() {
            child.core().set_geometry(rect);
        }
    }

    fn accepts_pointer(&self) -> bool {
        false
    }
}

// The window's surface on the compositor, and the connection and GPU it
// lives on: the application's, or a trusted connection's.
// The GPU goes before the connection whose display it was made on.
struct WaylandSide {
    gpu: Rc<Gpu>,
    connection: Rc<Connection>,
}

pub struct WindowInner {
    this: Weak<WindowInner>,
    // On Wayland; none headless and embedded.
    wayland: Option<WaylandSide>,
    // On an embedded application.
    embedded: Option<Rc<EmbeddedPlatform>>,
    toplevel: RefCell<Option<Toplevel>>,
    surface: RefCell<Option<WindowSurface>>,
    content: RefCell<Option<Rc<dyn View>>>,
    overlay: RefCell<Option<Rc<dyn View>>>,
    title: RefCell<String>,
    size: Cell<SizeF>,
    minimum_size: Cell<SizeF>,
    maximum_size: Cell<SizeF>,
    scale: Cell<f64>,
    background: Cell<Option<ColorRecipe>>,
    blur: Cell<Option<(RectF, f64)>>,
    states: Cell<WindowStates>,
    configured: Cell<bool>,
    // Shown once; hidden since (or not shown yet).
    shown: Cell<bool>,
    hidden: Cell<bool>,
    // show() called since the last hide(), whether or not anything could
    // show it: without a compositor a window stays hidden but is open.
    show_requested: Cell<bool>,
    frame_pending: Cell<bool>,
    // The frame callback waited for came with a commit that drew nothing.
    frame_pending_unchanged: Cell<bool>,
    // A configure not yet answered by a frame, and whether a frame since
    // the last frame callback answered one.
    configure_unanswered: Cell<bool>,
    configure_answered: Cell<bool>,
    configure_timer: Cell<Option<TimerId>>,
    needs_frame: Cell<bool>,
    render_scheduled: Cell<bool>,
    rendering: Cell<bool>,
    frame_damage: RefCell<compositing::FrameDamage>,
    headless_buffers: RefCell<compositing::BufferChain>,
    subsurfaces: RefCell<Vec<std::sync::Weak<crate::subsurface::SubsurfaceShared>>>,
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
    on_pointer_pressed: RefCell<Option<Rc<dyn Fn(PointF, MouseButton)>>>,
    active_changed: Signal<()>,
    states_changed: Signal<()>,
    interactive_resize_changed: Signal<()>,
    work_area_changed: Signal<()>,
    screen_position_changed: Signal<()>,
    theme_subscription: RefCell<Option<danphe_base::Subscription>>,
    main_menu: RefCell<Option<Menu>>,
    menu_mirror: RefCell<Option<Rc<MainMenuMirror>>>,
    // The time the frame being drawn will show at, kept to the display's
    // rhythm, and that rhythm.
    frame_time_ns: Cell<u64>,
    refresh_ns: Cell<u64>,
    statistics: Cell<FrameStatistics>,
    // While held, nothing new is presented; when the hold began.
    hold_since: Cell<Option<u64>>,
    prepare_frame_handler: RefCell<Option<Rc<dyn Fn()>>>,
    full_screen_reveal_handler: RefCell<Option<Rc<dyn Fn(i32, i32)>>>,
    // The view the current touchpad scroll goes to until the fingers lift,
    // and the view that took the current pinch, swipe or hold.
    gesture_target: RefCell<Option<Rc<dyn View>>>,
    gesture_view: RefCell<Option<Rc<dyn View>>>,
    // What pointer events say they come from, and the touch point that
    // drives the pointer, the first one down.
    pointer_device: Cell<PointerDevice>,
    touch_id: Cell<Option<i32>>,
    // Subpixel text over translucent parts, blended per channel.
    translucent_subpixel: Cell<bool>,
    user_resizable: Cell<bool>,
    fits_content_height: Cell<bool>,
    fitted_size: Cell<SizeF>,
    transient_parent: RefCell<Option<(Weak<WindowInner>, bool)>>,
    // Active: the compositor's activation, of this window or of one of
    // its family (its dialogs, the window it's a dialog of).
    active: Cell<bool>,
    // Text laid out with advances and line metrics on whole pixels where
    // the scale allows (the default), or unrounded at every scale.
    hinted_text_layout: Cell<bool>,
    // A popup's parent, its placement and whether it grabs.
    parent: RefCell<Weak<WindowInner>>,
    placement: Cell<PopupPlacement>,
    grab: Cell<bool>,
    // Popups keep no keyboard focus of their own: the root window's keys go
    // to the innermost grabbing popup, as the compositor leaves them.
    grabbing_popups: RefCell<Vec<Weak<WindowInner>>>,
    // Every popup of this window, grabbing or not, oldest first.
    popups: RefCell<Vec<Weak<WindowInner>>>,
    glass: Cell<Option<GlassMaterial>>,
    blur_shape: RefCell<Path>,
    subsurface_blur: Cell<(RectF, f64)>,
    subsurface_blur_shape: RefCell<Path>,
    subsurface_blur_fill: Cell<BackdropFill>,
    opacity: Cell<f64>,
    input_transparent: Cell<bool>,
    // What was asked of the compositor before the surface came, for one
    // made again after a hide.
    skip_taskbar: Cell<Option<bool>>,
    always_on_top: Cell<Option<bool>>,
    level: Cell<Option<WindowLevel>>,
    resize_around_center: Cell<Option<bool>>,
    restore_id_hint: RefCell<Option<String>>,
    placement_anchor: Cell<Option<Option<PlacementAnchor>>>,
    body_shape: RefCell<Option<Path>>,
    casts_shadow: Cell<Option<bool>>,
    full_screen_bars: Cell<Option<(i32, bool)>>,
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
    // The size the window had before it went maximized, full screen or
    // tiled, for a configure that leaves the size to the window on the way
    // back.
    normal_size: Cell<SizeF>,
    // The work area's size as the compositor bounds the window, which a
    // restored size stays inside.
    bounds: Cell<SizeF>,
    bounds_applied: Cell<bool>,
    interactive_resize: Cell<bool>,
    resized: Cell<bool>,
    // The id the window's size is kept under, and the save's timer.
    restore_id: RefCell<String>,
    save_timer: Cell<Option<TimerId>>,
    // A desktop window's work area, and where the compositor has the window.
    work_area: Cell<RectF>,
    screen_position: Cell<Option<PointF>>,
    // Headless and embedded: the output's logical size.
    screen_size: Cell<SizeF>,
    // The drag over the window, its target and the action the target took.
    drop_offer: RefCell<Option<Rc<dyn DropOffer>>>,
    drop_target: RefCell<Option<Rc<dyn View>>>,
    drop_action: Cell<u32>,
    drop_position: Cell<PointF>,
    drop_modifiers: Cell<Modifiers>,
}

thread_local! {
    // Windows without a compositor report glass as available, for tests.
    static HEADLESS_GLASS: Cell<bool> = const { Cell::new(false) };
}

/// A toplevel window, or a popup of one. Cheap to clone: clones are the
/// same window.
#[derive(Clone)]
pub struct Window(Rc<WindowInner>);

impl Default for Window {
    fn default() -> Self {
        Window::new()
    }
}

impl Window {
    /// A toplevel. On Wayland its surface is made at once.
    pub fn new() -> Window {
        Window::build(None, None)
    }

    /// A toplevel on another connection than the application's, such as the
    /// session's trusted one, for the desktop.
    pub fn new_on(connection: &crate::trusted_connection::TrustedConnection) -> Window {
        Window::build(None, Some((connection.connection().clone(), connection.gpu().clone())))
    }

    /// A popup of `parent`. With `grab` it takes the keyboard, and a press
    /// anywhere else closes it. Its size is the one given to
    /// [`Window::resize`] before [`Window::show`]. On an embedded
    /// application it is an embedded window, which the host places and
    /// draws.
    pub fn new_popup(parent: &Window, placement: PopupPlacement, grab: bool) -> Window {
        let window = Window::build(Some((parent, placement, grab)), None);
        if let Some(platform) = window.0.embedded() {
            // Drawn by the host, as an embedded window; a headless one keeps
            // its window's text layout, as a client's popup does.
            platform.owned.set(true);
            if !Application::instance().is_some_and(|app| app.is_headless()) {
                window.set_hinted_text_layout(false);
            }
            window.set_background_color(Some(ColorRecipe::from(Color::new(0, 0, 0, 0))));
        }
        window
    }

    /// [`Window::new_popup`], as the toolkit names it.
    pub fn create_popup(parent: &Window, placement: PopupPlacement, grab: bool) -> Window {
        Window::new_popup(parent, placement, grab)
    }

    fn build(popup: Option<(&Window, PopupPlacement, bool)>, target: Option<(Rc<Connection>, Rc<Gpu>)>) -> Window {
        let app = Application::instance();
        let platform = app.as_ref().map(Application::platform);
        let wayland = match (target, &app) {
            (Some((connection, gpu)), _) => Some(WaylandSide { connection, gpu }),
            (None, Some(app)) if platform == Some(Platform::Wayland) => {
                match (app.try_connection(), app.try_gpu()) {
                    (Some(connection), Some(gpu)) => Some(WaylandSide { connection, gpu }),
                    _ => None,
                }
            }
            _ => None,
        };
        let embedded = (platform == Some(Platform::Embedded)).then(|| {
            let (is_popup, placement, grab) = popup.map(|(_, placement, grab)| (true, placement, grab)).unwrap_or_default();
            Rc::new(EmbeddedPlatform::new(is_popup, placement, grab))
        });
        let inner = Rc::new_cyclic(|this: &Weak<WindowInner>| WindowInner {
            this: this.clone(),
            wayland,
            embedded,
            toplevel: RefCell::new(None),
            surface: RefCell::new(None),
            content: RefCell::new(None),
            overlay: RefCell::new(None),
            title: RefCell::new(String::new()),
            size: Cell::new(SizeF::new(640.0, 480.0)),
            minimum_size: Cell::new(SizeF::default()),
            maximum_size: Cell::new(SizeF::default()),
            scale: Cell::new(1.0),
            background: Cell::new(None),
            blur: Cell::new(None),
            states: Cell::new(WindowStates::default()),
            configured: Cell::new(false),
            shown: Cell::new(false),
            show_requested: Cell::new(false),
            hidden: Cell::new(true),
            frame_pending: Cell::new(false),
            frame_pending_unchanged: Cell::new(false),
            configure_unanswered: Cell::new(false),
            configure_answered: Cell::new(false),
            configure_timer: Cell::new(None),
            needs_frame: Cell::new(true),
            render_scheduled: Cell::new(false),
            rendering: Cell::new(false),
            frame_damage: RefCell::new(compositing::FrameDamage::default()),
            headless_buffers: RefCell::new(compositing::BufferChain::default()),
            subsurfaces: RefCell::new(Vec::new()),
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
            on_pointer_pressed: RefCell::new(None),
            active_changed: Signal::new(),
            states_changed: Signal::new(),
            interactive_resize_changed: Signal::new(),
            work_area_changed: Signal::new(),
            screen_position_changed: Signal::new(),
            theme_subscription: RefCell::new(None),
            main_menu: RefCell::new(None),
            menu_mirror: RefCell::new(None),
            frame_time_ns: Cell::new(0),
            refresh_ns: Cell::new(16_666_667),
            statistics: Cell::new(FrameStatistics::default()),
            hold_since: Cell::new(None),
            prepare_frame_handler: RefCell::new(None),
            full_screen_reveal_handler: RefCell::new(None),
            gesture_target: RefCell::new(None),
            gesture_view: RefCell::new(None),
            pointer_device: Cell::new(PointerDevice::TouchPad),
            touch_id: Cell::new(None),
            translucent_subpixel: Cell::new(true),
            user_resizable: Cell::new(true),
            fits_content_height: Cell::new(false),
            fitted_size: Cell::new(SizeF::default()),
            transient_parent: RefCell::new(None),
            active: Cell::new(false),
            hinted_text_layout: Cell::new(true),
            parent: RefCell::new(Weak::new()),
            placement: Cell::new(PopupPlacement::default()),
            grab: Cell::new(false),
            grabbing_popups: RefCell::new(Vec::new()),
            popups: RefCell::new(Vec::new()),
            glass: Cell::new(None),
            blur_shape: RefCell::new(Path::new()),
            subsurface_blur: Cell::new((RectF::default(), 0.0)),
            subsurface_blur_shape: RefCell::new(Path::new()),
            subsurface_blur_fill: Cell::new(BackdropFill::default()),
            opacity: Cell::new(1.0),
            input_transparent: Cell::new(false),
            skip_taskbar: Cell::new(None),
            always_on_top: Cell::new(None),
            level: Cell::new(None),
            resize_around_center: Cell::new(None),
            restore_id_hint: RefCell::new(None),
            placement_anchor: Cell::new(None),
            body_shape: RefCell::new(None),
            casts_shadow: Cell::new(None),
            full_screen_bars: Cell::new(None),
            header_dark_mode: Cell::new(None),
            move_requests: Cell::new(0),
            foreign_parent: RefCell::new(None),
            tool_tip: RefCell::new(None),
            tool_tip_owner: RefCell::new(None),
            tool_tip_dismissed: RefCell::new(None),
            tool_tip_timer: Cell::new(None),
            tool_tip_pinned: Cell::new(false),
            normal_size: Cell::new(SizeF::default()),
            bounds: Cell::new(SizeF::default()),
            bounds_applied: Cell::new(false),
            interactive_resize: Cell::new(false),
            resized: Cell::new(false),
            restore_id: RefCell::new(String::new()),
            save_timer: Cell::new(None),
            work_area: Cell::new(RectF::default()),
            screen_position: Cell::new(None),
            screen_size: Cell::new(SizeF::default()),
            drop_offer: RefCell::new(None),
            drop_target: RefCell::new(None),
            drop_action: Cell::new(NO_ACTION),
            drop_position: Cell::new(PointF::default()),
            drop_modifiers: Cell::new(0),
        });
        if let Some((parent, placement, grab)) = popup {
            let root = &parent.0;
            *inner.parent.borrow_mut() = Rc::downgrade(root);
            inner.placement.set(placement);
            inner.grab.set(grab);
            root.popups.borrow_mut().push(Rc::downgrade(&inner));
            if grab {
                root.grabbing_popups.borrow_mut().push(Rc::downgrade(&inner));
            }
            // The keyboard goes where the root's goes, and a popup's text is
            // drawn as its window's, at its scale until it hears its own.
            inner.keyboard_focus.set(root.keyboard_focus.get());
            inner.hinted_text_layout.set(root.hinted_text_layout.get());
            inner.translucent_subpixel.set(root.translucent_subpixel.get());
            inner.scale.set(root.scale.get());
        } else if let Some(side) = &inner.wayland {
            // On screen, the scale the window most likely shows at, until
            // the compositor tells it its own, so what it measures first
            // holds.
            inner.scale.set(side.connection.expected_scale());
            let handler: Weak<dyn SurfaceHandler> = Rc::downgrade(&inner) as Weak<WindowInner>;
            let key = side.connection.register(handler);
            let toplevel = Toplevel::new(&side.connection, key);
            if let Some(app) = &app {
                toplevel.set_app_id(&app.application_id());
            }
            *inner.toplevel.borrow_mut() = Some(toplevel);
            inner.update_main_menu();
        }
        if let Some(app) = &app {
            app.window_made(&inner);
        }
        ALL_WINDOWS.with(|windows| {
            let mut windows = windows.borrow_mut();
            windows.retain(|window| window.strong_count() > 0);
            windows.push(Rc::downgrade(&inner));
        });
        if popup.is_some() {
            inner.active.set(inner.family_activated());
        }
        let weak = Rc::downgrade(&inner);
        *inner.theme_subscription.borrow_mut() = Some(crate::theme::Theme::changed().connect(move |_| {
            crate::text::lines::clear_subpixel_coverage();
            if let Some(inner) = weak.upgrade() {
                // Font sizes may have changed: everything measures again.
                inner.invalidate_trees();
                inner.damage_all();
            }
        }));
        Window(inner)
    }

    pub fn is_popup(&self) -> bool {
        self.0.parent.borrow().upgrade().is_some()
    }

    /// A popup's parent window.
    pub fn parent_window(&self) -> Option<Window> {
        self.0.parent.borrow().upgrade().map(Window)
    }

    /// The window this is a dialog of.
    pub fn transient_parent(&self) -> Option<Window> {
        self.0.transient_parent.borrow().as_ref().and_then(|(parent, _)| parent.upgrade()).map(Window)
    }

    /// The thread's windows that are still there, oldest first.
    pub fn all_windows() -> Vec<Window> {
        ALL_WINDOWS.with(|windows| windows.borrow().iter().filter_map(Weak::upgrade).map(Window).collect())
    }

    /// The topmost view at a point of the window, the overlay's first; with
    /// `input`, the one that takes the pointer there.
    pub fn view_at(&self, point: PointF, input: bool) -> Option<Rc<dyn View>> {
        self.0.view_at(point, input)
    }

    /// A popup placed again by `placement` at its size now, shown or not.
    /// Resize first to move and resize it at once.
    pub fn set_popup_placement(&self, placement: PopupPlacement) {
        if !self.is_popup() {
            return;
        }
        self.0.placement.set(placement);
        if let Some(platform) = self.0.embedded() {
            platform.set_placement(&self.0, placement);
            return;
        }
        if let Some(popup) = self.0.toplevel.borrow().as_ref() {
            let size = self.0.size.get();
            popup.reposition(&placement, size.width as i32, size.height as i32);
            popup.connection().flush();
        }
    }

    /// Glass instead of the plain blur over the blur rect, or the plain blur
    /// again without one. Wayland only; applies with the next frame.
    pub fn set_background_glass(&self, material: Option<GlassMaterial>) {
        if self.0.glass.replace(material) == material {
            return;
        }
        if let Some(shell) = self.0.toplevel.borrow().as_ref() {
            shell.set_glass(material.as_ref());
        }
        self.0.schedule_frame();
    }

    /// Whether the compositor draws the blur and glass asked for; windows
    /// without one say what [`Window::set_headless_glass_available`] set.
    pub fn background_glass_available(&self) -> bool {
        match &self.0.wayland {
            Some(side) => side.connection.globals().blur.is_some(),
            None => HEADLESS_GLASS.with(Cell::get),
        }
    }

    /// For tests: windows without a compositor report glass as one that
    /// draws it would.
    pub fn set_headless_glass_available(available: bool) {
        HEADLESS_GLASS.with(|glass| glass.set(available));
    }

    /// The glass last asked for, as tests read it.
    pub fn requested_glass(&self) -> Option<GlassMaterial> {
        self.0.glass.get()
    }

    /// The outline that masks the blur instead of the rounded rect, such as
    /// a bubble's; an empty path for none. Several subpaths blur several
    /// areas; the blur rect must cover them.
    pub fn set_background_blur_shape(&self, path: &Path) {
        if let Some(platform) = self.0.embedded() {
            *self.0.blur_shape.borrow_mut() = path.clone();
            platform.set_blur_shape(&self.0, path);
            self.0.schedule_frame();
            return;
        }
        if *self.0.blur_shape.borrow() == *path {
            return;
        }
        *self.0.blur_shape.borrow_mut() = path.clone();
        if let Some(shell) = self.0.toplevel.borrow().as_ref() {
            shell.set_blur_shape(path);
        }
        // The shape is surface state the next commit carries.
        self.0.schedule_frame();
    }

    /// A rounded rect the compositor blurs over the subsurfaces placed below
    /// the window (a video under translucent content), together with what
    /// is behind the window; an empty rect for none. Wayland only.
    pub fn set_subsurface_blur(&self, rect: RectF, radius: f64) {
        if self.0.subsurface_blur.replace((rect, radius)) == (rect, radius) {
            return;
        }
        if let Some(shell) = self.0.toplevel.borrow().as_ref() {
            shell.set_subsurface_blur(rect, radius);
        }
        self.0.schedule_frame();
    }

    /// The outline masking that blur instead of its rounded rect; empty for
    /// none. Wayland only.
    pub fn set_subsurface_blur_shape(&self, path: &Path) {
        if *self.0.subsurface_blur_shape.borrow() == *path {
            return;
        }
        *self.0.subsurface_blur_shape.borrow_mut() = path.clone();
        if let Some(shell) = self.0.toplevel.borrow().as_ref() {
            shell.set_subsurface_blur_shape(path);
        }
        self.0.schedule_frame();
    }

    /// What that blur lays over what it blurred, before the window's pixels.
    /// Wayland only.
    pub fn set_subsurface_blur_fill(&self, fill: BackdropFill) {
        if self.0.subsurface_blur_fill.replace(fill) == fill {
            return;
        }
        if let Some(shell) = self.0.toplevel.borrow().as_ref() {
            shell.set_subsurface_blur_fill(&fill);
        }
        self.0.schedule_frame();
    }

    /// The logical size of the screen the window is on, the whole output;
    /// empty when unknown.
    pub fn screen_size(&self) -> SizeF {
        if let Some(side) = &self.0.wayland {
            if let Some(key) = self.0.toplevel.borrow().as_ref().map(Toplevel::key) {
                if let Some(size) = side.connection.surface_output_size(key) {
                    return size;
                }
            }
            if let Some(parent) = self.parent_window() {
                return parent.screen_size();
            }
            return side.connection.primary_output_size();
        }
        let size = self.0.screen_size.get();
        if size.width <= 0.0 {
            if let Some(parent) = self.parent_window() {
                return parent.screen_size();
            }
        }
        size
    }

    /// Headless and embedded windows: the output's logical size; popups
    /// take their parent's while they have none.
    pub fn set_screen_size(&self, size: SizeF) {
        self.0.screen_size.set(size);
    }

    /// The largest size the compositor lets the window take (the work
    /// area's), else the screen's.
    pub fn available_size(&self) -> SizeF {
        let bounds = self.0.bounds.get();
        if bounds.width > 0.0 && bounds.height > 0.0 { bounds } else { self.screen_size() }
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

    /// The size the window asks for when the compositor leaves it the
    /// choice; whole logical pixels.
    pub fn resize(&self, size: SizeF) {
        let previous = self.0.size.get();
        let size = SizeF::new(size.width.round(), size.height.round());
        self.0.size.set(self.0.clamped(size));
        if let Some(content) = self.content_view() {
            content.core().set_geometry(RectF::from_size(self.0.size.get()));
        }
        self.0.request_paint();
        // An embedded popup's host places it again.
        if let (true, true, Some(platform)) = (self.0.shown.get(), self.is_popup(), self.0.embedded()) {
            if previous != self.0.size.get() {
                platform.repositioned(&self.0);
            }
        }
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
    /// background without one. A colour with alpha makes the window
    /// translucent.
    pub fn set_background_color(&self, color: Option<ColorRecipe>) {
        self.0.background.set(color);
        self.0.request_paint();
    }

    /// The window's rounded body, which the compositor blurs behind,
    /// outlines and shadows; an empty rect for none.
    pub fn set_background_blur(&self, rect: RectF, radius: f64) {
        self.0.blur.set(Some((rect, radius)));
        if let Some(platform) = self.0.embedded() {
            platform.set_blur(&self.0, rect, radius);
        } else if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_blur(rect, radius);
        }
        self.0.request_paint();
    }

    pub fn set_content_view(&self, view: Rc<dyn View>) {
        self.0.hovered.borrow_mut().take();
        for hovered in self.0.hover_chain.borrow_mut().drain(..) {
            hovered.core().hover_tracked.set(false);
        }
        self.0.pressed.borrow_mut().take();
        view.core().set_window(&Rc::downgrade(&self.0));
        // Placed at once (the toolkit places it at the next layout, so
        // input before a window's first frame finds nothing there).
        view.core().set_geometry(RectF::from_size(self.0.size.get()));
        view.core().request_layout();
        *self.0.content.borrow_mut() = Some(view);
        self.0.request_paint();
    }

    pub fn content_view(&self) -> Option<Rc<dyn View>> {
        self.0.content.borrow().clone()
    }

    /// Views over the content: each child covers the window and places its
    /// own views, painted above the content, taking the pointer where one of
    /// them accepts it and leaving it to the content elsewhere.
    pub fn overlay(&self) -> Rc<dyn View> {
        if let Some(overlay) = self.0.overlay.borrow().clone() {
            return overlay;
        }
        let overlay: Rc<dyn View> = view::new_view(|core| OverlayView { core });
        overlay.core().set_window(&Rc::downgrade(&self.0));
        overlay.core().set_geometry(RectF::from_size(self.0.size.get()));
        *self.0.overlay.borrow_mut() = Some(overlay.clone());
        self.0.request_paint();
        overlay
    }

    pub fn show(&self) {
        let inner = &self.0;
        inner.show_requested.set(true);
        if !inner.hidden.replace(false) {
            return;
        }
        let first = !inner.shown.replace(true);
        // Headless: shown, drawn when grabbed.
        let Some(app) = Application::instance() else {
            if first {
                inner.fit_content_height();
            }
            return;
        };
        if let Some(platform) = inner.embedded() {
            // Its popups go back to the parent's grabbing list when mapped
            // again; the host hears of it once it is sized.
            if let Some(parent) = inner.parent.borrow().upgrade() {
                if inner.grab.get() && !parent.grabbing_popups.borrow().iter().any(|p| std::ptr::eq(p.as_ptr(), Rc::as_ptr(inner))) {
                    parent.grabbing_popups.borrow_mut().push(Rc::downgrade(inner));
                }
            }
            if first {
                inner.restore_size();
                inner.fit_content_height();
            }
            let size = inner.size.get();
            inner.handle_configure(size.width.ceil() as i32, size.height.ceil() as i32, inner.states.get());
            platform.shown(inner);
            app.window_shown(inner);
            return;
        }
        let Some(side) = &inner.wayland else {
            inner.hidden.set(true);
            return;
        };
        let connection = side.connection.clone();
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
            let (rect, radius) = inner.blur.get().unwrap_or_default();
            popup.set_blur(rect, radius);
            if !inner.blur_shape.borrow().is_empty() {
                popup.set_blur_shape(&inner.blur_shape.borrow());
            }
            let (rect, radius) = inner.subsurface_blur.get();
            if rect.width > 0.0 && rect.height > 0.0 {
                popup.set_subsurface_blur(rect, radius);
            }
            if !inner.subsurface_blur_shape.borrow().is_empty() {
                popup.set_subsurface_blur_shape(&inner.subsurface_blur_shape.borrow());
            }
            if inner.subsurface_blur_fill.get().blend != BackdropBlend::None {
                popup.set_subsurface_blur_fill(&inner.subsurface_blur_fill.get());
            }
            if let Some(glass) = inner.glass.get() {
                popup.set_glass(Some(&glass));
            }
            if inner.opacity.get() < 1.0 {
                popup.set_opacity(inner.opacity.get());
            }
            if inner.input_transparent.get() {
                popup.set_input_transparent(true);
            }
            popup.map();
            *inner.toplevel.borrow_mut() = Some(popup);
            inner.configured.set(false);
            app.window_shown(inner);
            connection.flush();
            return;
        }
        // Shown again after a hide: a new surface, told again what the old
        // one was.
        if inner.toplevel.borrow().is_none() {
            inner.make_surface_again(&app, &connection);
        }
        if first {
            inner.restore_size();
        }
        inner.fit_content_height();
        if let Some(toplevel) = inner.toplevel.borrow().as_ref() {
            toplevel.map();
        }
        inner.configured.set(false);
        app.window_shown(inner);
        // A modal dialog takes the pointer from its parent, which it blocks.
        let parent = inner.transient_parent.borrow().clone();
        if let Some((parent, true)) = parent {
            if let Some(parent) = parent.upgrade() {
                if parent.pointer_inside.get() {
                    parent.pointer_leave();
                }
            }
        }
        connection.flush();
    }

    /// Off screen at once: the window's surface goes (an embedded window's
    /// host stops drawing it), and [`Window::show`] maps it again.
    pub fn hide(&self) {
        self.0.hide();
    }

    /// Whether the person can resize the window by its edges (the
    /// default); off, the compositor offers no resize edges or cursors.
    pub fn set_user_resizable(&self, resizable: bool) {
        self.0.user_resizable.set(resizable);
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_server_resize(resizable);
        }
    }

    /// Keeps the window as tall as its content is at its width, measured
    /// at the window's scale, and that size fixed.
    pub fn set_fits_content_height(&self, fits: bool) {
        self.0.fits_content_height.set(fits);
        self.0.fitted_size.set(SizeF::default());
        self.0.request_paint();
    }

    /// Off, text lays out unrounded at every scale, so lines wrap where they
    /// always do; on (the default), advances and line metrics sit on whole
    /// pixels where the scale allows.
    pub fn set_hinted_text_layout(&self, hinted: bool) {
        if self.0.hinted_text_layout.replace(hinted) == hinted {
            return;
        }
        self.0.invalidate_trees();
        self.0.damage_all();
    }

    pub fn hinted_text_layout(&self) -> bool {
        self.0.hinted_text_layout.get()
    }

    /// Kept out of the dock and the window switcher, as tool windows are.
    pub fn set_skip_taskbar(&self, skip: bool) {
        self.0.skip_taskbar.set(Some(skip));
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_skip_taskbar(skip);
        }
    }

    /// Above ordinary windows.
    pub fn set_always_on_top(&self, on_top: bool) {
        self.0.always_on_top.set(Some(on_top));
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_always_on_top(on_top);
        }
    }

    /// A window above the dock may also reach over the area the dock keeps.
    pub fn set_level(&self, level: WindowLevel) {
        self.0.level.set(Some(level));
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_level(level);
        }
    }

    /// A size the window picks itself keeps its centre where it was,
    /// instead of its top left corner.
    pub fn set_resize_around_center(&self, around_center: bool) {
        self.0.resize_around_center.set(Some(around_center));
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_resize_around_center(around_center);
        }
    }

    /// The compositor reopens the window where the last window of this
    /// application with the same id was closed. Before show().
    pub fn set_restore_id(&self, id: &str) {
        *self.0.restore_id_hint.borrow_mut() = Some(id.to_owned());
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_restore_id(id);
        }
    }

    /// Opens next to a rectangle on the screen that came from the
    /// compositor, each time it is shown; the compositor keeps it inside
    /// the work area. Before show(). Unset by default.
    pub fn set_placement_anchor(&self, anchor: Option<PlacementAnchor>) {
        self.0.placement_anchor.set(Some(anchor));
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_placement_anchor(anchor.as_ref());
        }
    }

    /// The outline a window draws its body in, inside a transparent window,
    /// such as a bubble with an arrow; window coordinates, empty for the
    /// window's rectangle. At once.
    pub fn set_body_shape(&self, path: &Path) {
        *self.0.body_shape.borrow_mut() = Some(path.clone());
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_body_shape(path);
        }
    }

    /// Whether the compositor casts the window's shadow (the default). At
    /// once.
    pub fn set_casts_shadow(&self, casts_shadow: bool) {
        self.0.casts_shadow.set(Some(casts_shadow));
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_casts_shadow(casts_shadow);
        }
    }

    /// The whole window, frame and shadow included, at this opacity from 0
    /// to 1. At 0 it is unseen but still takes the pointer. At once.
    pub fn set_opacity(&self, opacity: f64) {
        self.0.opacity.set(opacity);
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_opacity(opacity);
        }
    }

    /// Whether the pointer passes through the window to what is below it.
    /// With the next frame.
    pub fn set_input_transparent(&self, transparent: bool) {
        self.0.input_transparent.set(transparent);
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_input_transparent(transparent);
        }
        self.0.schedule_frame();
    }

    /// While full screen: the bars the window draws along its top, `height`
    /// logical pixels tall; with `push` the compositor moves the whole
    /// window down under the panel. At once.
    pub fn set_full_screen_bars(&self, height: i32, push: bool) {
        self.0.full_screen_bars.set(Some((height, push)));
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_full_screen_bars(height, push);
        }
    }

    /// While full screen: called as the panel along the top of the screen
    /// starts to slide over the window, reaching `offset` logical pixels
    /// into it, or away when 0; the slide takes the milliseconds given.
    pub fn set_full_screen_reveal_handler(&self, handler: impl Fn(i32, i32) + 'static) {
        *self.0.full_screen_reveal_handler.borrow_mut() = Some(Rc::new(handler));
    }

    /// Called for every frame the window renders, after its frame clients
    /// ticked and before it lays out.
    pub fn set_prepare_frame_handler(&self, handler: impl Fn() + 'static) {
        *self.0.prepare_frame_handler.borrow_mut() = Some(Rc::new(handler));
    }

    /// While held, the window presents nothing new, so a change made in
    /// steps shows in one frame. A hold lapses after a second; releasing it
    /// draws what changed meanwhile.
    pub fn hold_presentation(&self) {
        if self.0.hold_since.get().is_none() {
            self.0.hold_since.set(Some(crate::animation::monotonic_ns()));
        }
    }

    pub fn release_presentation(&self) {
        if self.0.hold_since.take().is_some() {
            self.0.schedule_frame();
        }
    }

    /// Puts the window's top left at a point in the compositor's global
    /// logical coordinates: before show() it opens there, afterwards it
    /// moves there. False where the compositor places windows itself.
    pub fn set_screen_position(&self, position: PointF) -> bool {
        self.0.toplevel.borrow().as_ref().is_some_and(|toplevel| toplevel.set_screen_position(position))
    }

    /// Where the window's top left is on the screen, where the compositor
    /// tells.
    pub fn screen_position(&self) -> Option<PointF> {
        self.0.screen_position.get()
    }

    /// After [`Window::screen_position`] changed.
    pub fn screen_position_changed(&self) -> &Signal<()> {
        &self.0.screen_position_changed
    }

    /// On a trusted connection: the desktop role on the output (its
    /// wl_output name), normal focus; before show(). False without the
    /// shell interface.
    pub fn set_desktop_role(&self, output_name: &str) -> bool {
        self.0.toplevel.borrow().as_ref().is_some_and(|toplevel| toplevel.set_desktop(output_name))
    }

    /// Moves a desktop window to another output.
    pub fn set_desktop_output(&self, output_name: &str) {
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_shell_output(output_name);
        }
    }

    /// Gives a desktop window the keyboard, as the shell's activate.
    pub fn activate_desktop(&self) {
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.activate_shell_surface();
            toplevel.connection().flush();
        }
    }

    /// A desktop window's work area, in its coordinates: the output less
    /// the panels and reserved edges. Empty until the compositor tells.
    pub fn work_area(&self) -> RectF {
        self.0.work_area.get()
    }

    pub fn work_area_changed(&self) -> &Signal<()> {
        &self.0.work_area_changed
    }

    /// Opens at the size the person last left a window of this id at, and
    /// maximized when it was left maximized. Kept in
    /// ~/.config/danphe/<name>.conf; windows of one id share it. Before
    /// show().
    pub fn set_restores_size(&self, window_id: &str) {
        *self.0.restore_id.borrow_mut() = window_id.to_owned();
    }

    /// The person is dragging an edge of the window.
    pub fn is_interactively_resized(&self) -> bool {
        self.0.interactive_resize.get()
    }

    /// When a drag of the window's edge starts and when it ends.
    pub fn interactive_resize_changed(&self) -> &Signal<()> {
        &self.0.interactive_resize_changed
    }

    /// Asks the compositor to focus the window and raise it, through
    /// xdg-activation, with the last input.
    pub fn activate(&self) {
        if let Some(platform) = self.0.embedded() {
            platform.activate(&self.0);
            return;
        }
        let Some(app) = Application::instance() else { return };
        if let (Some(side), Some(toplevel)) = (&self.0.wayland, self.0.toplevel.borrow().as_ref()) {
            side.connection.activate(toplevel.surface(), &app.application_id());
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
        if let (Some(side), Some(toplevel)) = (&self.0.wayland, self.0.toplevel.borrow().as_ref()) {
            side.connection.activate_with_token(toplevel.surface(), token);
        }
    }

    /// Asks the compositor for an xdg-activation token for another process
    /// to activate its window with, from the last input on this window;
    /// `done` gets it, empty when there is none to be had.
    pub fn request_activation_token(&self, done: impl FnOnce(String) + 'static) {
        let Some(side) = &self.0.wayland else {
            done(String::new());
            return;
        };
        let surface = self.0.toplevel.borrow().as_ref().map(|toplevel| toplevel.surface().clone());
        side.connection.request_activation_token(surface.as_ref(), Box::new(done));
    }

    /// The window's identifier for another process's dialog to be parented
    /// to, as portals take it: "wayland:<handle>" through xdg-foreign, or
    /// empty when the window cannot be exported.
    pub fn export_handle(&self, done: impl FnOnce(String) + 'static) {
        let toplevel = self.0.toplevel.borrow();
        match (&self.0.wayland, toplevel.as_ref(), self.is_popup()) {
            (Some(side), Some(toplevel), false) => {
                side.connection.export_toplevel(toplevel.key(), toplevel.surface(), Box::new(done));
            }
            _ => {
                drop(toplevel);
                done(String::new());
            }
        }
    }

    /// Makes the window a dialog of another program's window, by the handle
    /// that window exported ("wayland:<handle>", as portals pass it),
    /// through xdg-foreign; an empty handle unsets it.
    pub fn set_transient_for_foreign(&self, handle: &str, modal: bool) {
        *self.0.foreign_parent.borrow_mut() = Some((handle.to_owned(), modal));
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_foreign_parent(handle, modal);
            toplevel.connection().flush();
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

    /// Makes the window a dialog of `parent`, kept above it and opened over
    /// it; a modal one blocks it.
    pub fn set_transient_parent(&self, parent: Option<&Window>, modal: bool) {
        *self.0.transient_parent.borrow_mut() = parent.map(|parent| (Rc::downgrade(&parent.0), modal));
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            let parent_toplevel = parent.map(|parent| parent.0.toplevel.borrow());
            toplevel.set_parent(parent_toplevel.as_ref().and_then(|shell| shell.as_ref()), modal);
        }
        self.0.update_main_menu();
        self.0.active.set(self.0.family_activated());
        // Opened over the parent, it most likely shows at the parent's scale.
        if let (Some(parent), false) = (parent, self.0.configured.get()) {
            self.0.scale_changed(parent.0.scale.get());
        }
    }

    /// The menu the menu bar shows while this window is active, in place
    /// of its dialog parent's or the application's; none goes back to those.
    pub fn set_main_menu(&self, menu: Option<&Menu>) {
        *self.0.main_menu.borrow_mut() = menu.cloned();
        self.0.update_main_menu();
    }

    /// The window's own main menu, else its dialog parent's, else the
    /// application's; none for a popup.
    pub fn main_menu(&self) -> Option<Menu> {
        self.0.effective_main_menu()
    }

    /// Hides all the application's windows, as its menu's Hide does.
    pub fn hide_application(&self) {
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.hide_application();
            toplevel.connection().flush();
        }
    }

    pub fn is_hidden(&self) -> bool {
        self.0.hidden.get()
    }

    /// Shown and not hidden since, as a program sees it: also without a
    /// compositor, where nothing maps, as for tests.
    pub fn is_open(&self) -> bool {
        self.0.show_requested.get()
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

    /// Every press in the window, in its logical coordinates, before a view
    /// gets it; for closing what the pointer pressed outside of.
    pub fn set_on_pointer_pressed(&self, handler: impl Fn(PointF, MouseButton) + 'static) {
        *self.0.on_pointer_pressed.borrow_mut() = Some(Rc::new(handler));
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

    /// Headless and embedded windows only; on screen the compositor sets
    /// the scale.
    pub fn set_scale(&self, scale: f64) {
        if self.0.wayland.is_none() {
            self.0.scale_changed(scale);
        }
    }

    /// Whether text over translucent parts stays subpixel, blended per
    /// channel; on at first, off for glass.
    pub fn set_translucent_subpixel_text(&self, subpixel: bool) {
        if self.0.translucent_subpixel.replace(subpixel) == subpixel {
            return;
        }
        self.0.damage_all();
    }

    pub fn minimize(&self) {
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.minimize();
        }
    }

    pub fn set_maximized(&self, maximized: bool) {
        if self.0.wayland.is_none() && self.0.embedded.is_none() {
            // Headless, as a compositor that grants it would answer.
            let mut states = self.0.states.get();
            states.maximized = maximized;
            self.0.handle_configure(0, 0, states);
            return;
        }
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_maximized(maximized);
        }
    }

    pub fn set_full_screen(&self, full_screen: bool) {
        if self.0.wayland.is_none() && self.0.embedded.is_none() {
            let mut states = self.0.states.get();
            states.fullscreen = full_screen;
            self.0.handle_configure(0, 0, states);
            return;
        }
        if let Some(toplevel) = self.0.toplevel.borrow().as_ref() {
            toplevel.set_full_screen(full_screen);
        }
    }

    /// Hands the pointer to a drag of `source`, from the press in
    /// progress; false when the platform cannot drag.
    pub fn start_drag(&self, source: DragSource) -> bool {
        self.0.start_drag(source)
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

    /// Every view lays out again, keeping its measurements: for state that
    /// views read as they lay out, such as whether the window is active.
    pub fn request_layout(&self) {
        self.0.invalidate_trees();
        self.0.schedule_layout();
    }

    /// The window drawn whole at `frame_time_ns` (or now when 0), ticking
    /// animations and laying out first.
    pub fn grab(&self, frame_time_ns: u64) -> Option<skia_safe::Image> {
        self.0.grab_at(frame_time_ns)
    }

    /// The window's background colour, resolved.
    pub fn background_color(&self) -> Color {
        self.0.background_color()
    }

    /// Where the pointer is in the window, while it is inside.
    pub fn pointer_inside(&self) -> bool {
        self.0.pointer_inside.get()
    }

    pub fn pointer_position(&self) -> PointF {
        self.0.pointer.get()
    }

    /// While a frame is drawn: its time (CLOCK_MONOTONIC); the time between
    /// the output's refreshes.
    pub fn frame_time_ns(&self) -> u64 {
        self.0.frame_time_ns.get()
    }

    pub fn refresh_ns(&self) -> u64 {
        self.0.refresh_ns.get()
    }

    pub fn is_rendering(&self) -> bool {
        self.0.rendering.get()
    }

    pub fn frame_statistics(&self) -> FrameStatistics {
        self.0.statistics.get()
    }

    /// Every view with its logical and device geometry, one per line.
    pub fn layout_dump(&self) -> String {
        let mut dump = String::new();
        let scale = self.0.scale.get();
        fn walk(view: &Rc<dyn View>, origin: PointF, depth: usize, scale: f64, dump: &mut String) {
            let core = view.core();
            let geometry = core.geometry();
            let position = PointF::new(origin.x + geometry.x, origin.y + geometry.y);
            let device = |logical: f64| (logical * scale).round() as i64;
            let (left, top) = (device(position.x), device(position.y));
            let name = core.name();
            let type_name = std::any::type_name_of_val(&**view).rsplit("::").next().unwrap_or("View").to_owned();
            dump.push_str(&format!(
                "{:indent$}{}{} logical {} {} {} {} device {} {} {} {}{}\n",
                "",
                type_name,
                if name.is_empty() { String::new() } else { format!(" \"{name}\"") },
                geometry.x,
                geometry.y,
                geometry.width,
                geometry.height,
                left,
                top,
                device(position.x + geometry.width) - left,
                device(position.y + geometry.height) - top,
                if core.is_visible() { "" } else { " hidden" },
                indent = depth * 2
            ));
            for child in core.children() {
                walk(&child, position, depth + 1, scale, dump);
            }
        }
        if let Some(content) = self.content_view() {
            walk(&content, PointF::default(), 0, scale, &mut dump);
        }
        dump
    }

    pub fn same(&self, other: &Window) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl WindowInner {
    pub(crate) fn embedded(&self) -> Option<Rc<EmbeddedPlatform>> {
        self.embedded.clone()
    }

    fn connection(&self) -> Option<&Rc<Connection>> {
        self.wayland.as_ref().map(|side| &side.connection)
    }

    fn invalidate_trees(&self) {
        if let Some(content) = self.content.borrow().clone() {
            content.core().invalidate_tree();
        }
        if let Some(overlay) = self.overlay.borrow().clone() {
            overlay.core().invalidate_tree();
        }
    }

    // A new surface for a window shown again after a hide, told again what
    // the old one was.
    fn make_surface_again(&self, app: &Application, connection: &Rc<Connection>) {
        let Some(this) = self.this.upgrade() else { return };
        let handler: Weak<dyn SurfaceHandler> = Rc::downgrade(&this) as Weak<WindowInner>;
        let key = connection.register(handler);
        let toplevel = Toplevel::new(connection, key);
        toplevel.set_app_id(&app.application_id());
        toplevel.set_title(&self.title.borrow());
        if let Some(skip) = self.skip_taskbar.get() {
            toplevel.set_skip_taskbar(skip);
        }
        if let Some(on_top) = self.always_on_top.get() {
            toplevel.set_always_on_top(on_top);
        }
        if let Some(level) = self.level.get() {
            toplevel.set_level(level);
        }
        if let Some(around_center) = self.resize_around_center.get() {
            toplevel.set_resize_around_center(around_center);
        }
        if let Some(id) = self.restore_id_hint.borrow().as_ref() {
            toplevel.set_restore_id(id);
        }
        if let Some(anchor) = self.placement_anchor.get() {
            toplevel.set_placement_anchor(anchor.as_ref());
        }
        if let Some(shape) = self.body_shape.borrow().as_ref() {
            toplevel.set_body_shape(shape);
        }
        if let Some(casts) = self.casts_shadow.get() {
            toplevel.set_casts_shadow(casts);
        }
        if self.opacity.get() < 1.0 {
            toplevel.set_opacity(self.opacity.get());
        }
        if self.input_transparent.get() {
            toplevel.set_input_transparent(true);
        }
        if let Some((height, push)) = self.full_screen_bars.get() {
            toplevel.set_full_screen_bars(height, push);
        }
        let (min, max) = (self.minimum_size.get(), self.maximum_size.get());
        if min.width > 0.0 || min.height > 0.0 {
            toplevel.set_minimum_size(min.width.ceil() as i32, min.height.ceil() as i32);
        }
        if max.width > 0.0 || max.height > 0.0 {
            toplevel.set_maximum_size(max.width.floor() as i32, max.height.floor() as i32);
        }
        if !self.user_resizable.get() {
            toplevel.set_server_resize(false);
        }
        if let Some((rect, radius)) = self.blur.get() {
            toplevel.set_blur(rect, radius);
        }
        if !self.blur_shape.borrow().is_empty() {
            toplevel.set_blur_shape(&self.blur_shape.borrow());
        }
        if let Some(glass) = self.glass.get() {
            toplevel.set_glass(Some(&glass));
        }
        let parent = self.transient_parent.borrow().clone();
        if let Some((parent, modal)) = parent {
            if let Some(parent) = parent.upgrade() {
                toplevel.set_parent(parent.toplevel.borrow().as_ref(), modal);
            }
        }
        if let Some((handle, modal)) = self.foreign_parent.borrow().clone() {
            toplevel.set_foreign_parent(&handle, modal);
        }
        *self.toplevel.borrow_mut() = Some(toplevel);
        self.menu_mirror.borrow_mut().take();
        self.update_main_menu();
    }

    // The window its dialog parents and popup parents lead to.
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

    // From the compositor's activation states as they stand.
    fn family_activated(&self) -> bool {
        let Some(app) = Application::instance() else {
            return self.states.get().activated;
        };
        let windows = app.window_list();
        let root = self.family_root();
        windows.iter().any(|member| {
            member.states.get().activated
                && match (member.family_root(), &root) {
                    (Some(a), Some(b)) => Rc::ptr_eq(&a, b),
                    _ => false,
                }
        })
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

    fn effective_main_menu(&self) -> Option<Menu> {
        if self.parent.borrow().upgrade().is_some() {
            return None;
        }
        if let Some(menu) = self.main_menu.borrow().clone() {
            return Some(menu);
        }
        let parent = self.transient_parent.borrow().as_ref().and_then(|(parent, _)| parent.upgrade());
        match parent {
            Some(parent) => parent.effective_main_menu(),
            None => Application::instance().and_then(|app| app.main_menu()),
        }
    }

    /// Hands the main menu to the compositor, here and in the dialogs
    /// without a menu of their own.
    fn update_main_menu(&self) {
        if self.parent.borrow().upgrade().is_some() {
            return;
        }
        if let (Some(side), Some(toplevel)) = (&self.wayland, self.toplevel.borrow().as_ref()) {
            if let Some(manager) = &side.connection.globals().main_menu {
                let mirror = self.effective_main_menu().and_then(|menu| side.connection.main_menu(&menu));
                let same = match (&*self.menu_mirror.borrow(), &mirror) {
                    (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                };
                if !same {
                    manager.set_main_menu(toplevel.surface(), mirror.as_ref().map(|mirror| mirror.proxy()));
                    *self.menu_mirror.borrow_mut() = mirror;
                    side.connection.flush();
                }
            }
        }
        let Some(app) = Application::instance() else { return };
        for window in app.window_list() {
            let is_child = window
                .transient_parent
                .borrow()
                .as_ref()
                .is_some_and(|(parent, _)| std::ptr::eq(parent.as_ptr(), self as *const WindowInner));
            if is_child && window.main_menu.borrow().is_none() {
                window.update_main_menu();
            }
        }
    }

    /// The application's main menu changed.
    pub(crate) fn main_menu_changed(&self) {
        self.update_main_menu();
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
        self.show_requested.set(false);
        // Keys a closed popup would still take go back to its parent.
        if let Some(parent) = self.parent.borrow().upgrade() {
            parent.grabbing_popups.borrow_mut().retain(|popup| popup.strong_count() > 0 && !std::ptr::eq(popup.as_ptr(), self));
        }
        if self.hidden.replace(true) {
            return;
        }
        self.hide_tool_tip();
        // Its popups go first, as xdg_popups are dismissed innermost first.
        let popups: Vec<Rc<WindowInner>> = self.popups.borrow().iter().filter_map(Weak::upgrade).collect();
        for popup in popups {
            popup.hide();
        }
        let app = Application::instance();
        if let Some(platform) = self.embedded() {
            if let Some(this) = self.this.upgrade() {
                platform.hidden(&this);
            }
        }
        self.stop_configure_timer();
        let surface = self.surface.borrow_mut().take();
        if let (Some(side), Some(surface)) = (&self.wayland, surface) {
            side.gpu.destroy_surface(surface);
        }
        let toplevel = self.toplevel.borrow_mut().take();
        if let Some(toplevel) = toplevel {
            self.notify_subsurfaces_gone();
            if let Some(side) = &self.wayland {
                side.connection.unregister(toplevel.key());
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
        self.frame_pending_unchanged.set(false);
        self.pressed.borrow_mut().take();
        self.hovered.borrow_mut().take();
        self.hover_chain.borrow_mut().clear();
        if let Some(app) = app {
            app.window_hidden(self);
            if let Some(side) = &self.wayland {
                side.connection.flush();
            }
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
        let view = self.focus_view();
        let state = match view {
            Some(view) if self.keyboard_focus.get() && view.core().is_enabled() && view.accepts_text_input() => {
                Some(view.text_input_state())
            }
            _ => None,
        };
        if let Some(platform) = self.embedded() {
            if let Some(this) = self.this.upgrade() {
                platform.set_text_input(&this, state.as_ref());
            }
            return;
        }
        let Some(key) = self.toplevel.borrow().as_ref().map(Toplevel::key) else { return };
        if let Some(connection) = self.connection() {
            connection.set_text_input(key, state.as_ref());
        }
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
        if let Some(overlay) = self.overlay.borrow().clone() {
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
        self.schedule_frame();
    }

    pub(crate) fn request_paint(&self) {
        self.damage_whole();
        self.schedule_frame();
    }

    // A frame for state the next commit carries, or after per-view damage.
    pub(crate) fn schedule_frame(&self) {
        self.needs_frame.set(true);
        self.schedule_render();
    }

    // A paint asked for while rendering is drawn on the next frame. One
    // asked for while only a frame that drew nothing is pending renders at
    // once, and its commit takes over that frame's callback.
    fn schedule_render(&self) {
        if !self.configured.get()
            || (self.frame_pending.get() && !self.frame_pending_unchanged.get())
            || self.rendering.get()
        {
            return;
        }
        // The host renders when it composites next.
        if let Some(platform) = self.embedded() {
            if platform.owned.get() {
                platform.request_render();
            }
            return;
        }
        if self.hidden.get() || self.wayland.is_none() {
            return;
        }
        self.post_render();
    }

    fn post_render(&self) {
        if self.render_scheduled.replace(true) {
            return;
        }
        let weak = self.this.clone();
        danphe_base::event_loop::post(move || {
            if let Some(inner) = weak.upgrade() {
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
        self.size.set(size);
        if size == self.fitted_size.get() {
            return;
        }
        self.fitted_size.set(size);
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

    fn layout_if_needed(&self) -> bool {
        self.fit_content_height();
        let Some(content) = self.content.borrow().clone() else { return false };
        let overlay = self.overlay.borrow().clone();
        let mut laid_out = self.size.get();
        content.core().set_geometry(RectF::from_size(laid_out));
        if let Some(overlay) = &overlay {
            overlay.core().set_geometry(RectF::from_size(laid_out));
        }
        let pending = || view::tree_needs_layout(&content) || overlay.as_ref().is_some_and(view::tree_needs_layout);
        let mut any = false;
        // Laying out may ask for more layout; a few rounds settle it.
        for _ in 0..8 {
            if !pending() {
                break;
            }
            any = true;
            view::layout_tree(&content);
            if let Some(overlay) = &overlay {
                view::layout_tree(overlay);
            }
            // A view resizing the window from its own layout leaves the tree
            // at the old size.
            if self.size.get() != laid_out {
                laid_out = self.size.get();
                content.core().set_geometry(RectF::from_size(laid_out));
                if let Some(overlay) = &overlay {
                    overlay.core().set_geometry(RectF::from_size(laid_out));
                }
            }
        }
        any
    }

    /// Whether the window draws frames itself, so animations can wait
    /// for them rather than for a timer.
    pub(crate) fn draws_frames(&self) -> bool {
        if let Some(platform) = self.embedded() {
            return platform.owned.get() && self.configured.get();
        }
        self.configured.get() && !self.hidden.get() && self.wayland.is_some()
    }

    /// Asks for a frame for animations, even with nothing new to paint.
    pub(crate) fn request_animation_frame(&self) {
        self.schedule_render();
    }

    fn hover_stale(&self) -> bool {
        self.this.upgrade().is_some_and(|inner| crate::animation::hover_stale(&Window::from_inner(inner)))
    }

    fn ticking(&self) -> bool {
        self.this.upgrade().is_some_and(|inner| crate::animation::has_ticking_clients(&Window::from_inner(inner)))
    }

    // Frames step by whole refreshes and drift slowly towards the clock,
    // since rendering starts early or late around a steady refresh.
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

    // The frame clients tick at the frame time, the handler runs, and the
    // views lay out; false when the window went in the ticks.
    pub(crate) fn prepare_frame(&self, frame_time_ns: u64) -> bool {
        let Some(this) = self.this.upgrade() else { return false };
        let window = Window::from_inner(this.clone());
        self.frame_time_ns.set(frame_time_ns);
        let mut deferred = false;
        if self.ticking() {
            deferred = !crate::animation::tick_clients(&window, frame_time_ns);
        }
        let handler = self.prepare_frame_handler.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
        // Hover follows what moved under the pointer in this frame, right
        // after the layout: unless a client deferred it, as a fast scroll
        // does, which keeps it stale until a frame that does not.
        let laid_out = self.layout_if_needed();
        if deferred {
            // Stale; frames keep coming until one makes it.
        } else if laid_out || crate::animation::hover_stale(&window) {
            crate::animation::clear_hover_stale(&window);
            self.update_hover();
        // A scroll or an animation may have moved a view under the pointer.
        } else if self.pointer_inside.get() {
            self.update_hover_chain();
        }
        self.collect_all_damage();
        true
    }

    fn render(&self) {
        self.render_scheduled.set(false);
        if !self.configured.get() || self.content.borrow().is_none() || self.hidden.get() {
            return;
        }
        let time = self.next_frame_time(crate::animation::monotonic_ns());
        self.render_frame(time);
    }

    // True when a frame went out, drawn or unchanged.
    pub(crate) fn render_frame(&self, frame_time_ns: u64) -> bool {
        if let Some(since) = self.hold_since.get() {
            if crate::animation::monotonic_ns().saturating_sub(since) < PRESENTATION_HOLD_LIMIT_NS {
                self.needs_frame.set(true);
                return false;
            }
            self.hold_since.set(None);
        }
        self.rendering.set(true);
        if !self.prepare_frame(frame_time_ns) {
            self.rendering.set(false);
            return false;
        }
        // Whatever asked for a paint until here is drawn by this frame.
        self.needs_frame.set(false);
        let background = self.background_color();
        let opaque = background.a == 255;
        let size = self.size.get();
        let scale = self.scale.get();
        let (width, height) = ((size.width * scale).round() as i32, (size.height * scale).round() as i32);
        // A frame that changes nothing, such as one an animation without
        // visible progress ticks, keeps the frame callbacks coming without
        // drawing.
        if !self.has_pending_damage() {
            let can_unchanged = {
                let toplevel = self.toplevel.borrow();
                let surface = self.surface.borrow();
                match (toplevel.as_ref(), surface.as_ref()) {
                    (Some(toplevel), Some(surface)) => {
                        surface.size() == (width.max(1), height.max(1))
                            && toplevel.can_commit_unchanged(size.width as i32, size.height as i32, opaque)
                    }
                    _ => false,
                }
            };
            if can_unchanged {
                self.notify_subsurfaces_committing();
                if let Some(toplevel) = self.toplevel.borrow().as_ref() {
                    toplevel.commit_unchanged();
                    toplevel.connection().flush();
                }
                self.notify_subsurfaces_committed();
                self.rendering.set(false);
                self.frame_pending.set(true);
                self.frame_pending_unchanged.set(true);
                return true;
            }
        }
        let presented = self.present(width, height, opaque);
        self.rendering.set(false);
        if !presented {
            self.needs_frame.set(true);
            return false;
        }
        self.frame_pending.set(self.wayland.is_some());
        self.frame_pending_unchanged.set(false);
        if self.configure_unanswered.replace(false) {
            self.configure_answered.set(true);
        }
        let mut statistics = self.statistics.get();
        statistics.rendered += 1;
        if statistics.first_swap_ns == 0 {
            statistics.first_swap_ns = crate::animation::monotonic_ns();
        }
        self.statistics.set(statistics);
        true
    }

    // Draws the frame on the GPU into the window's buffer (or into the
    // headless buffer chain) and commits it.
    fn present(&self, width: i32, height: i32, opaque: bool) -> bool {
        let Some(side) = &self.wayland else {
            return self.present_headless(width, height);
        };
        let size = self.size.get();
        {
            let toplevel = self.toplevel.borrow();
            let Some(toplevel) = toplevel.as_ref() else { return false };
            if self.surface.borrow().is_none() {
                match side.gpu.create_surface(toplevel.surface(), width, height) {
                    Ok(surface) => *self.surface.borrow_mut() = Some(surface),
                    Err(error) => {
                        eprintln!("A window can't draw: {error}");
                        return false;
                    }
                }
            }
        }
        self.apply_text_target();
        let props = crate::text::TextContext::current().surface_props(true);
        let offscreen = compositing::window_has_backdrop(self);
        let mut surface = self.surface.borrow_mut();
        let Some(surface) = surface.as_mut() else { return false };
        let result = side.gpu.render(
            surface,
            width,
            height,
            &props,
            offscreen,
            |target, age| self.paint_frame(target.canvas(), age),
            || {
                self.notify_subsurfaces_committing();
                if let Some(toplevel) = self.toplevel.borrow().as_ref() {
                    toplevel.prepare_commit(size.width as i32, size.height as i32, opaque);
                }
            },
        );
        if let Err(error) = result {
            eprintln!("A window couldn't draw a frame: {error}");
            return false;
        }
        self.notify_subsurfaces_committed();
        true
    }

    pub(crate) fn wayland_side(&self) -> Option<(&Rc<Connection>, &Rc<Gpu>)> {
        self.wayland.as_ref().map(|side| (&side.connection, &side.gpu))
    }

    pub(crate) fn scale(&self) -> f64 {
        self.scale.get()
    }

    pub(crate) fn toplevel_surface(&self) -> Option<wayland_client::protocol::wl_surface::WlSurface> {
        self.toplevel.borrow().as_ref().map(|toplevel| toplevel.surface().clone())
    }

    pub(crate) fn add_subsurface(&self, shared: &std::sync::Arc<crate::subsurface::SubsurfaceShared>) {
        let mut list = self.subsurfaces.borrow_mut();
        list.retain(|entry| entry.strong_count() > 0);
        list.push(std::sync::Arc::downgrade(shared));
    }

    pub(crate) fn remove_subsurface(&self, shared: &std::sync::Arc<crate::subsurface::SubsurfaceShared>) {
        self.subsurfaces
            .borrow_mut()
            .retain(|entry| entry.strong_count() > 0 && !std::ptr::eq(entry.as_ptr(), std::sync::Arc::as_ptr(shared)));
    }

    fn live_subsurfaces(&self) -> Vec<std::sync::Arc<crate::subsurface::SubsurfaceShared>> {
        let mut list = self.subsurfaces.borrow_mut();
        list.retain(|entry| entry.strong_count() > 0);
        list.iter().filter_map(std::sync::Weak::upgrade).collect()
    }

    fn notify_subsurfaces_committing(&self) {
        let scale = self.scale.get();
        for sub in self.live_subsurfaces() {
            sub.parent_committing(scale);
        }
    }

    fn notify_subsurfaces_committed(&self) {
        for sub in self.live_subsurfaces() {
            sub.parent_committed();
        }
    }

    fn notify_subsurfaces_gone(&self) {
        for sub in self.live_subsurfaces() {
            sub.parent_gone();
        }
        self.subsurfaces.borrow_mut().clear();
    }

    // How text draws into this window's canvas, before it is painted.
    fn apply_text_target(&self) {
        let background = self.background_color();
        crate::text::TextContext::current().set_target(crate::text::TextTarget {
            // Embedded windows already draw into canvases without a pixel
            // geometry when they are not opaque.
            transparent_window: self.background.get().is_some() && background.a == 0 && self.embedded.is_none(),
            translucent_subpixel: self.translucent_subpixel.get(),
        });
    }

    fn start_move(&self) {
        self.move_requests.set(self.move_requests.get() + 1);
        // The compositor takes the pointer for the move and sends no release.
        self.pressed.borrow_mut().take();
        if let (Some(side), Some(toplevel)) = (&self.wayland, self.toplevel.borrow().as_ref()) {
            toplevel.start_move(side.connection.button_serial());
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
        if contains(&self.gesture_view) {
            self.gesture_view.borrow_mut().take();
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
            device: self.pointer_device.get(),
            button: self.pressed_button.get(),
            modifiers: self.modifiers.get(),
            click_count: self.click_count.get().max(1),
        }
    }

    pub(crate) fn overlay_view(&self) -> Option<Rc<dyn View>> {
        self.overlay.borrow().clone()
    }

    // The content, then the overlay, then the tool tip, as a frame paints
    // them over the background.
    pub(crate) fn paint_views(&self, painter: &mut Painter) {
        let content = self.content.borrow().clone();
        let overlay = self.overlay.borrow().clone();
        let tip = self.tool_tip_view();
        for view in [content, overlay, tip].into_iter().flatten() {
            view::paint_tree(&view, painter);
        }
    }

    // The overlay's views first, then the content's: only views that take
    // the pointer stop it in the overlay.
    pub(crate) fn view_at(&self, point: PointF, input: bool) -> Option<Rc<dyn View>> {
        if let Some(overlay) = self.overlay.borrow().clone() {
            if view::view_at(&overlay, point, true).is_some() {
                return if input { view::view_at(&overlay, point, true) } else { view::view_at(&overlay, point, false) };
            }
        }
        let content = self.content.borrow().clone()?;
        view::view_at(&content, point, input)
    }

    // The views tracking hover that the pointer is within, deepest first,
    // told when they come and go and as the pointer moves over them.
    fn update_hover_chain(&self) {
        let inside = self.pointer_inside.get();
        let point = self.pointer.get();
        let has_content = self.content.borrow().is_some();
        // The views that track hover under the pointer, innermost first.
        let mut chain = Vec::new();
        if has_content && inside {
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
    }

    fn update_hover(&self) {
        self.update_hover_chain();
        let inside = self.pointer_inside.get();
        let point = self.pointer.get();
        let has_content = self.content.borrow().is_some();
        let target = if has_content && inside { self.view_at(point, true) } else { None };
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
        let mut owner = if has_content && inside && self.pressed.borrow().is_none() { self.view_at(point, false) } else { None };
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
        if let Some(old) = self.tool_tip.borrow().as_ref() {
            let old_view: Rc<dyn View> = old.clone();
            self.damage_now(&old_view);
        }
        *self.tool_tip.borrow_mut() = Some(tip);
        *self.tool_tip_owner.borrow_mut() = Some(Rc::downgrade(view));
        as_view.core().invalidate();
    }

    pub(crate) fn hide_tool_tip(&self) {
        self.stop_tool_tip_timer();
        self.tool_tip_owner.borrow_mut().take();
        self.tool_tip_pinned.set(false);
        if let Some(old) = self.tool_tip.borrow_mut().take() {
            let old_view: Rc<dyn View> = old;
            self.damage_now(&old_view);
            self.schedule_frame();
        }
    }

    /// The window drawn off screen as a frame draws it: at its scale, with
    /// its surface's text settings, into premultiplied BGRA.
    pub(crate) fn grab_frame(&self) -> Option<skia_safe::Image> {
        self.layout_if_needed();
        let size = self.size.get();
        let scale = self.scale.get();
        let (width, height) = ((size.width * scale).round() as i32, (size.height * scale).round() as i32);
        self.apply_text_target();
        let props = crate::text::TextContext::current().surface_props(true);
        let info = skia_safe::ImageInfo::new(
            (width.max(1), height.max(1)),
            skia_safe::ColorType::BGRA8888,
            skia_safe::AlphaType::Premul,
            None,
        );
        let mut surface = skia_safe::surfaces::raster(&info, None, Some(&props))?;
        if self.content.borrow().is_some() {
            self.paint_window_content(surface.canvas(), None);
        } else {
            let background = self.background_color();
            surface.canvas().clear(skia_safe::Color::from_argb(background.a, background.r, background.g, background.b));
        }
        Some(surface.image_snapshot())
    }

    pub(crate) fn grab_at(&self, frame_time_ns: u64) -> Option<skia_safe::Image> {
        if self.content.borrow().is_none() {
            return None;
        }
        let time = if frame_time_ns != 0 { frame_time_ns } else { crate::animation::monotonic_ns() };
        if !self.prepare_frame(time) {
            return None;
        }
        self.grab_frame()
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
        let mut current = pressed.or_else(|| self.view_at(self.pointer.get(), false));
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
        if let Some(platform) = self.embedded() {
            platform.set_cursor_shape(shape);
            return;
        }
        let surface = self.toplevel.borrow().as_ref().map(|toplevel| toplevel.key());
        if let (Some(connection), Some(surface)) = (self.connection(), surface) {
            connection.set_cursor_shape(surface, shape);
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

    // A shown modal dialog of this window blocks its pointer.
    fn blocked_by_modal(&self) -> bool {
        let Some(app) = Application::instance() else { return false };
        app.window_list().iter().any(|window| {
            !std::ptr::eq(Rc::as_ptr(window), self)
                && !window.hidden.get()
                && window
                    .transient_parent
                    .borrow()
                    .as_ref()
                    .is_some_and(|(parent, modal)| *modal && std::ptr::eq(parent.as_ptr(), self as *const WindowInner))
        })
    }

    fn pointer_enter(&self, point: PointF) {
        if self.blocked_by_modal() {
            return;
        }
        self.pointer.set(point);
        self.pointer_inside.set(true);
        self.cursor_shape.set(None);
        self.update_hover();
    }

    fn pointer_leave(&self) {
        self.pointer_inside.set(false);
        self.hide_tool_tip();
        // A press doesn't outlive the pointer leaving: the release may never
        // come (a drag taken by the compositor, say).
        self.pressed.borrow_mut().take();
        self.update_hover();
    }

    fn pointer_button(&self, button: MouseButton, pressed: bool, serial: u32) {
        let Some(content) = self.content.borrow().clone() else { return };
        let _ = content;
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
        let handler = self.on_pointer_pressed.borrow().clone();
        if let Some(handler) = handler {
            handler(self.pointer.get(), button);
        }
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
        if self.blocked_by_modal() {
            if self.pointer_inside.get() {
                self.pointer_leave();
            }
            return;
        }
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
        self.modifiers.set(event.modifiers);
        self.hide_tool_tip();
        if self.content.borrow().is_none() {
            return;
        }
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

    fn hold(&self) {
        self.interrupt(crate::animation::Interruption::FingersDown);
    }

    fn gesture(&self, event: &GestureEvent) {
        self.modifiers.set(event.modifiers);
        let begin = matches!(event.kind, GestureType::SwipeBegin | GestureType::PinchBegin | GestureType::HoldBegin);
        let end = matches!(event.kind, GestureType::SwipeEnd | GestureType::PinchEnd | GestureType::HoldEnd);
        // Fingers resting on the touchpad stop what coasts, as on Wayland.
        if event.kind == GestureType::HoldBegin {
            self.hold();
        }
        if begin {
            self.hide_tool_tip();
            self.gesture_view.replace(None);
            if self.content.borrow().is_none() || !self.pointer_inside.get() {
                return;
            }
            let mut current = self.view_at(self.pointer.get(), false);
            while let Some(view) = current {
                if view.core().is_enabled() && view.gesture(event) {
                    self.gesture_view.replace(Some(view));
                    return;
                }
                current = view.core().parent();
            }
            return;
        }
        let target = self.gesture_view.borrow().clone();
        if end {
            self.gesture_view.replace(None);
        }
        if let Some(target) = target {
            target.gesture(event);
        }
    }

    // The first touch point drives the pointer as synthesized mouse events;
    // the others are not taken.
    fn touch_down(&self, id: i32, point: PointF) {
        if self.touch_id.get().is_some() {
            return;
        }
        self.touch_id.set(Some(id));
        self.pointer_device.set(PointerDevice::TouchScreen);
        self.pointer_enter(point);
        self.pointer_button(MouseButton::Left, true, self.press_serial.get());
    }

    fn touch_motion(&self, id: i32, point: PointF) {
        if self.touch_id.get() == Some(id) {
            self.pointer_motion(point);
        }
    }

    fn touch_up(&self, id: i32) {
        if self.touch_id.get() != Some(id) {
            return;
        }
        self.pointer_button(MouseButton::Left, false, self.press_serial.get());
        // A finger leaves no hover behind.
        self.pointer_leave();
        self.touch_id.set(None);
        self.pointer_device.set(PointerDevice::TouchPad);
    }

    fn touch_cancel(&self) {
        if self.touch_id.get().is_none() {
            return;
        }
        // As an ungrab: the release lands nowhere, so nothing is clicked.
        self.pointer.set(PointF::new(-1e9, -1e9));
        self.pointer_button(MouseButton::Left, false, self.press_serial.get());
        self.pointer_leave();
        self.touch_id.set(None);
        self.pointer_device.set(PointerDevice::TouchPad);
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

    fn scale_changed(&self, scale: f64) {
        if self.scale.replace(scale) == scale {
            return;
        }
        crate::text::lines::clear_subpixel_coverage();
        // Text is shaped at the device size: everything measures and lays
        // out again.
        self.invalidate_trees();
        self.damage_all();
    }

    fn stop_configure_timer(&self) {
        if let (Some(timer), Some(event_loop)) = (self.configure_timer.take(), danphe_base::EventLoop::current()) {
            event_loop.stop_timer(timer);
        }
    }

    // A window the compositor shows nowhere hears of no frame callbacks; its
    // configures are answered a little later instead.
    fn answer_configure_later(&self) {
        if self.configure_timer.get().is_some() {
            return;
        }
        let Some(event_loop) = danphe_base::EventLoop::current() else { return };
        let weak = self.this.clone();
        let wait = Duration::from_nanos(2 * self.refresh_ns.get());
        let timer = event_loop.start_timer(wait, false, move || {
            if let Some(inner) = weak.upgrade() {
                inner.configure_timer.set(None);
                if inner.configure_unanswered.get() {
                    inner.post_render();
                }
            }
        });
        self.configure_timer.set(Some(timer));
    }

    fn handle_configure(&self, width: i32, height: i32, states: WindowStates) {
        let (mut width, mut height) = (width, height);
        let old = self.states.get();
        let constrained = states.maximized || states.fullscreen || states.tiled;
        let was_constrained = old.maximized || old.fullscreen || old.tiled;
        if constrained && !was_constrained {
            self.normal_size.set(self.size.get());
        }
        let normal = self.normal_size.get();
        if (width <= 0 || height <= 0) && !constrained && was_constrained && normal.width > 0.0 && normal.height > 0.0 {
            width = normal.width as i32;
            height = normal.height as i32;
        }
        // A floating window's size suggestion may predate limits the window
        // set since and the compositor has not seen yet; the limits win, and
        // a maximum of 0 on an axis is no limit there, as it is to the
        // compositor.
        if width > 0 && height > 0 && !constrained {
            let limit = |size: i32, minimum: f64, maximum: f64| {
                let least = minimum.ceil() as i32;
                let most = maximum.floor() as i32;
                if most > 0 { size.clamp(least, least.max(most)) } else { size.max(least) }
            };
            let (min, max) = (self.minimum_size.get(), self.maximum_size.get());
            width = limit(width, min.width, max.width);
            height = limit(height, min.height, max.height);
        }
        let size = self.size.get();
        if width > 0 && height > 0 && (f64::from(width) != size.width || f64::from(height) != size.height) {
            self.size.set(SizeF::new(f64::from(width), f64::from(height)));
            self.damage_whole();
            self.needs_frame.set(true);
            if self.interactive_resize.get() {
                self.resized.set(true);
            }
        } else if (width <= 0 || height <= 0) && !self.bounds_applied.get() && !self.restore_id.borrow().is_empty() {
            // The first configure leaves the size to the window, which keeps
            // a restored size inside the work area.
            let bounds = self.bounds.get();
            if bounds.width > 0.0 && bounds.height > 0.0 {
                self.bounds_applied.set(true);
                self.size.set(SizeF::new(size.width.min(bounds.width), size.height.min(bounds.height)));
            }
        }
        let maximized_changed = states.maximized != old.maximized || states.fullscreen != old.fullscreen;
        let changed = states != old;
        let activation_changed = states.activated != old.activated;
        self.states.set(states);
        let others_changed = WindowStates { activated: old.activated, ..states } != old;
        self.configured.set(true);
        if others_changed {
            self.damage_whole();
        }
        if others_changed || !self.shown_frame() {
            self.needs_frame.set(true);
        }
        // Focus rings and title colours follow the activation once the whole
        // batch of configures is in: focus passing to a dialog leaves the
        // family active.
        if activation_changed {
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
        if maximized_changed {
            self.save_maximized();
        }
        if changed {
            self.states_changed.fire();
        }
        self.configure_unanswered.set(true);
        if self.embedded.is_some() {
            self.schedule_render();
        } else if self.wayland.is_some() {
            // Answered without waiting for a frame callback, as the
            // compositor waits for the commit that acks it; once per frame,
            // as a pointer resizing the window moves more often than the
            // screen refreshes.
            if !self.frame_pending.get() || !self.configure_answered.get() {
                self.post_render();
            } else {
                self.answer_configure_later();
            }
        }
    }

    // Whether a frame was presented since the window was configured.
    fn shown_frame(&self) -> bool {
        self.statistics.get().rendered > 0
    }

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

    fn frame_done(&self) {
        if let Some(toplevel) = self.toplevel.borrow().as_ref() {
            toplevel.frame_done();
        }
        self.frame_pending.set(false);
        self.configure_answered.set(false);
        if self.needs_frame.get() || self.has_pending_damage() || self.ticking() || self.hover_stale() {
            self.post_render();
        }
    }

    fn presented(&self, timestamp_ns: u64, refresh_ns: u32) {
        if refresh_ns > 0 {
            self.refresh_ns.set(u64::from(refresh_ns));
        }
        let mut statistics = self.statistics.get();
        statistics.presented += 1;
        if statistics.first_presented_ns == 0 {
            statistics.first_presented_ns = timestamp_ns;
        }
        self.statistics.set(statistics);
    }

    fn interactive_resize(&self, active: bool) {
        let changed = active != self.interactive_resize.replace(active);
        if active {
            self.resized.set(false);
        }
        if changed {
            self.interactive_resize_changed.fire();
        }
        if active || !self.resized.get() || self.restore_id.borrow().is_empty() {
            return;
        }
        let Some(event_loop) = danphe_base::EventLoop::current() else { return };
        if let Some(timer) = self.save_timer.take() {
            event_loop.stop_timer(timer);
        }
        let weak = self.this.clone();
        let timer = event_loop.start_timer(SAVE_DELAY, false, move || {
            if let Some(inner) = weak.upgrade() {
                inner.save_timer.set(None);
                inner.save_size();
            }
        });
        self.save_timer.set(Some(timer));
    }
}

// Drags over the window and drags from it.
impl WindowInner {
    pub(crate) fn drag_enter(&self, point: PointF, offer: Rc<dyn DropOffer>, modifiers: Modifiers) -> u32 {
        self.drag_leave();
        *self.drop_offer.borrow_mut() = Some(offer);
        self.hide_tool_tip();
        self.drag_motion(point, modifiers)
    }

    pub(crate) fn drag_motion(&self, point: PointF, modifiers: Modifiers) -> u32 {
        let Some(offer) = self.drop_offer.borrow().clone() else { return NO_ACTION };
        self.drop_position.set(point);
        self.drop_modifiers.set(modifiers);
        let mut target = None;
        if self.content.borrow().is_some() {
            let mut current = self.view_at(point, false);
            while let Some(view) = current {
                if view.core().is_enabled() && view.can_drop(&*offer) {
                    target = Some(view);
                    break;
                }
                current = view.core().parent();
            }
        }
        let event = |view: &Rc<dyn View>| DragEvent {
            position: view.core().map_from_window(point),
            offer: Some(offer.clone()),
            modifiers,
        };
        let changed = match (&*self.drop_target.borrow(), &target) {
            (Some(a), Some(b)) => !Rc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        if changed {
            let previous = self.drop_target.replace(target.clone());
            self.drop_action.set(NO_ACTION);
            if let Some(previous) = previous {
                previous.drag_leave();
            }
            // The leave may have moved the drag on.
            let still = match (&*self.drop_target.borrow(), &target) {
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                _ => false,
            };
            if let (Some(target), true) = (&target, still) {
                target.drag_enter(&event(target));
            }
        }
        let target = self.drop_target.borrow().clone();
        let action = target.map_or(NO_ACTION, |target| target.drag_update(&event(&target)));
        self.drop_action.set(action);
        action
    }

    pub(crate) fn drag_leave(&self) {
        let target = self.drop_target.borrow_mut().take();
        self.drop_offer.borrow_mut().take();
        self.drop_action.set(NO_ACTION);
        if let Some(target) = target {
            target.drag_leave();
        }
    }

    pub(crate) fn drop_here(&self) -> u32 {
        let target = self.drop_target.borrow_mut().take();
        let action = self.drop_action.replace(NO_ACTION);
        let offer = self.drop_offer.borrow_mut().take();
        let Some(target) = target else { return NO_ACTION };
        // A target that would take nothing hears a leave.
        if action == NO_ACTION {
            target.drag_leave();
            return NO_ACTION;
        }
        View::drop(&*target, &DragEvent {
            position: target.core().map_from_window(self.drop_position.get()),
            offer,
            modifiers: self.drop_modifiers.get(),
        })
    }

    pub(crate) fn start_drag(&self, source: DragSource) -> bool {
        let started = if let Some(platform) = self.embedded() {
            match self.this.upgrade() {
                Some(this) => platform.start_drag(&this, source),
                None => false,
            }
        } else if let (Some(side), Some(toplevel)) = (&self.wayland, self.toplevel.borrow().as_ref()) {
            let attached = source.attached_window.clone();
            let attached = attached.as_ref().map(|window| window.0.toplevel.borrow());
            side.connection.start_drag(toplevel, source, attached.as_ref().and_then(|shell| shell.as_ref()))
        } else {
            false
        };
        if started {
            // The drag takes the pointer and sends no release.
            self.pressed.borrow_mut().take();
            self.hide_tool_tip();
        }
        started
    }
}

/// The one action a drop finishes with, never ask: a target that left the
/// choice open gets the source's copy, else its move.
pub(crate) fn finished_drop_action(action: u32, allowed: u32) -> u32 {
    if action != ASK_ACTION {
        return action;
    }
    if allowed & COPY_ACTION != 0 {
        COPY_ACTION
    } else if allowed & MOVE_ACTION != 0 {
        MOVE_ACTION
    } else {
        NO_ACTION
    }
}

impl SurfaceHandler for WindowInner {
    fn drag_enter(&self, point: PointF, offer: Rc<dyn DropOffer>, modifiers: Modifiers) -> u32 {
        WindowInner::drag_enter(self, point, offer, modifiers)
    }

    fn drag_motion(&self, point: PointF, modifiers: Modifiers) -> u32 {
        WindowInner::drag_motion(self, point, modifiers)
    }

    fn drag_leave(&self) {
        WindowInner::drag_leave(self);
    }

    fn drop(&self) -> u32 {
        self.drop_here()
    }

    fn surface_event(&self, event: SurfaceEvent) {
        match event {
            SurfaceEvent::ConfigureSerial(serial) => {
                if let Some(toplevel) = self.toplevel.borrow().as_ref() {
                    toplevel.configured(serial);
                }
            }
            SurfaceEvent::Configure { width, height, states } => self.handle_configure(width, height, states),
            SurfaceEvent::ConfigureBounds { width, height } => {
                self.bounds.set(SizeF::new(f64::from(width), f64::from(height)));
            }
            SurfaceEvent::CloseRequested => self.close_requested(),
            SurfaceEvent::Scale(scale) => self.scale_changed(scale),
            SurfaceEvent::FrameDone => self.frame_done(),
            SurfaceEvent::Presented { timestamp_ns, refresh_ns } => self.presented(timestamp_ns, refresh_ns),
            SurfaceEvent::Discarded => {
                let mut statistics = self.statistics.get();
                statistics.discarded += 1;
                self.statistics.set(statistics);
            }
            SurfaceEvent::PointerEnter(point) => self.pointer_enter(point),
            SurfaceEvent::PointerLeave => self.pointer_leave(),
            SurfaceEvent::PointerMotion(point) => self.pointer_motion(point),
            SurfaceEvent::PointerModifiers(modifiers) => self.modifiers.set(modifiers),
            SurfaceEvent::PointerButton { button, pressed, serial } => self.pointer_button(button, pressed, serial),
            SurfaceEvent::Scroll(event) => self.scroll(&event),
            SurfaceEvent::Hold => self.hold(),
            SurfaceEvent::Gesture(event) => self.gesture(&event),
            SurfaceEvent::TouchDown { id, position } => self.touch_down(id, position),
            SurfaceEvent::TouchMotion { id, position } => self.touch_motion(id, position),
            SurfaceEvent::TouchUp { id } => self.touch_up(id),
            SurfaceEvent::TouchCancel => self.touch_cancel(),
            SurfaceEvent::KeyboardEnter => self.keyboard_focus_changed(true),
            SurfaceEvent::KeyboardLeave => self.keyboard_focus_changed(false),
            SurfaceEvent::Key { event, pressed } => self.key(&event, pressed),
            SurfaceEvent::TextInput(event) => self.handle_text_input(&event),
            SurfaceEvent::InteractiveResize(active) => self.interactive_resize(active),
            SurfaceEvent::FullScreenReveal { offset, duration_ms } => {
                let handler = self.full_screen_reveal_handler.borrow().clone();
                if let Some(handler) = handler {
                    handler(offset, duration_ms);
                }
            }
            SurfaceEvent::ScreenPosition(position) => {
                if self.screen_position.replace(Some(position)) != Some(position) {
                    self.screen_position_changed.fire();
                }
            }
            SurfaceEvent::WorkArea(area) => {
                if self.work_area.replace(area) != area {
                    self.work_area_changed.fire();
                }
            }
            _ => {}
        }
    }
}

// What embedded windows do through their window.
impl WindowInner {
    pub(crate) fn embedded_frame(&self) -> Ref<'_, Frame> {
        crate::embedded_window::frame_of(self.embedded.as_deref().expect("an embedded window"))
    }

    pub(crate) fn embedded_set_size(&self, size: SizeF) {
        self.shown.set(true);
        self.hidden.set(false);
        self.configured.set(true);
        if size == self.size.get() {
            return;
        }
        self.size.set(size);
        self.damage_whole();
        self.schedule_frame();
    }

    pub(crate) fn embedded_set_keyboard_focus(&self, focused: bool) {
        if focused != self.keyboard_focus.get() {
            self.keyboard_focus_changed(focused);
        }
    }

    pub(crate) fn embedded_set_active(&self, active: bool) {
        let mut states = self.states.get();
        if states.activated == active {
            return;
        }
        states.activated = active;
        self.states.set(states);
        match Application::instance() {
            Some(app) => app.schedule_active_update(),
            None => {
                if let Some(this) = self.this.upgrade() {
                    self.update_active(&[this]);
                }
            }
        }
        self.states_changed.fire();
    }

    pub(crate) fn embedded_close_popups(&self) {
        let popups: Vec<Rc<WindowInner>> = self.popups.borrow().iter().filter_map(Weak::upgrade).collect();
        for popup in popups.iter().rev() {
            // Closing one may have closed or dropped others.
            if popup.hidden.get() {
                continue;
            }
            popup.embedded_close_popups();
            popup.close_requested();
            // Off screen whatever its owner did, as a compositor unmaps a
            // dismissed popup.
            popup.hide();
        }
    }

    pub(crate) fn embedded_update_layout(&self) {
        if self.layout_if_needed() && self.pointer_inside.get() {
            self.update_hover();
        }
    }

    pub(crate) fn embedded_needs_render(&self) -> bool {
        self.configured.get()
            && self.content.borrow().is_some()
            && (self.has_pending_damage() || self.needs_frame.get() || self.ticking() || self.hover_stale())
    }

    pub(crate) fn embedded_renderable(&self) -> bool {
        self.configured.get() && self.content.borrow().is_some()
    }

    pub(crate) fn embedded_wants_another_frame(&self) -> bool {
        self.has_pending_damage() || self.needs_frame.get() || self.ticking() || self.hover_stale()
    }

    // Ticks and lays out for a frame at that time; false when nothing is
    // there to render.
    pub(crate) fn embedded_begin_frame(&self, frame_time_ns: u64) -> bool {
        if !self.embedded_renderable() {
            return false;
        }
        self.rendering.set(true);
        let prepared = self.prepare_frame(frame_time_ns);
        self.rendering.set(false);
        prepared
    }

    /// Renders a frame at the time; none when nothing was rendered, else
    /// whether anything was painted.
    pub(crate) fn embedded_render(
        &self,
        frame_time_ns: u64,
        prepared: bool,
        gpu: Option<&crate::embedded_gpu::GpuTarget>,
    ) -> Option<bool> {
        if !self.embedded_renderable() {
            return None;
        }
        let platform = self.embedded()?;
        if let Some(since) = self.hold_since.get() {
            if crate::animation::monotonic_ns().saturating_sub(since) < PRESENTATION_HOLD_LIMIT_NS {
                self.needs_frame.set(true);
                return Some(false);
            }
            self.hold_since.set(None);
        }
        self.rendering.set(true);
        if !prepared && !self.prepare_frame(frame_time_ns) {
            self.rendering.set(false);
            return None;
        }
        let size = self.size.get();
        let scale = self.scale.get();
        let (width, height) = ((size.width * scale).round() as i32, (size.height * scale).round() as i32);
        let resized = {
            let frame = crate::embedded_window::frame_of(&platform);
            frame.width != width || frame.height != height
        };
        if resized || gpu.is_some_and(|target| !target.keeps_last_frame) {
            self.damage_whole();
        }
        self.needs_frame.set(false);
        if !self.has_pending_damage() {
            self.rendering.set(false);
            return Some(false);
        }
        self.apply_text_target();
        let opaque = self.background_color().a == 255;
        let drawn = platform.present(width, height, opaque, gpu, |canvas, holds_frame| {
            self.paint_frame(canvas, i32::from(holds_frame));
        });
        self.rendering.set(false);
        if !drawn {
            self.needs_frame.set(true);
            return None;
        }
        let mut statistics = self.statistics.get();
        statistics.rendered += 1;
        if statistics.first_swap_ns == 0 {
            statistics.first_swap_ns = crate::animation::monotonic_ns();
        }
        self.statistics.set(statistics);
        Some(true)
    }

    pub(crate) fn embedded_pointer_enter(&self, point: PointF) {
        self.pointer_enter(point);
    }

    pub(crate) fn embedded_pointer_move(&self, point: PointF) {
        if !self.pointer_inside.get() {
            self.pointer_enter(point);
        } else {
            self.pointer_motion(point);
        }
    }

    // False when the pointer was not inside.
    pub(crate) fn embedded_pointer_leave(&self) -> bool {
        if !self.pointer_inside.get() {
            return false;
        }
        self.pointer_leave();
        self.cursor_shape.set(Some(CursorShape::Default));
        true
    }

    pub(crate) fn embedded_pointer_button(&self, button: MouseButton, pressed: bool, modifiers: Modifiers) {
        self.modifiers.set(modifiers);
        self.pointer_button(button, pressed, 0);
    }

    pub(crate) fn embedded_scroll(&self, event: &ScrollEvent) {
        self.scroll(event);
    }

    pub(crate) fn embedded_key(&self, event: &KeyEvent, pressed: bool) {
        self.key(event, pressed);
    }

    pub(crate) fn embedded_text_input(&self, event: &TextInputEvent) {
        self.handle_text_input(event);
    }

    pub(crate) fn embedded_touch_down(&self, id: i32, point: PointF) {
        self.touch_down(id, point);
    }

    pub(crate) fn embedded_touch_motion(&self, id: i32, point: PointF) {
        self.touch_motion(id, point);
    }

    pub(crate) fn embedded_touch_up(&self, id: i32) {
        self.touch_up(id);
    }

    pub(crate) fn embedded_touch_cancel(&self) {
        self.touch_cancel();
    }

    pub(crate) fn embedded_gesture(&self, event: &GestureEvent) {
        self.gesture(event);
    }
}

// The size a window of an id was left at, kept between runs.
impl WindowInner {
    // ~/.config/danphe/<name>.conf, the application id without "danphe-"
    // being the name.
    fn store_path() -> Option<std::path::PathBuf> {
        let app = Application::instance()?;
        let id = app.application_id();
        let name = restore_store_name(&id);
        if name.is_empty() {
            return None;
        }
        Some(std::path::PathBuf::from(danphe_base::paths::danphe_config(&name)))
    }

    fn restore_size(&self) {
        let id = self.restore_id.borrow().clone();
        if id.is_empty() || self.parent.borrow().upgrade().is_some() {
            return;
        }
        let Some(path) = Self::store_path() else { return };
        let settings = danphe_base::settings_file::SettingsFile::new(path.to_string_lossy());
        let saved = settings.raw_value(&format!("WindowSize/{id}")).and_then(|raw| parse_size(&raw));
        if let Some((width, height)) = saved.filter(|(w, h)| *w > 0 && *h > 0) {
            let (min, max) = (self.minimum_size.get(), self.maximum_size.get());
            let max_width = if max.width > 0.0 { max.width } else { f64::from(i32::MAX) };
            let max_height = if max.height > 0.0 { max.height } else { f64::from(i32::MAX) };
            self.size.set(SizeF::new(
                f64::from(width).clamp(min.width, min.width.max(max_width)),
                f64::from(height).clamp(min.height, min.height.max(max_height)),
            ));
        }
        let size = self.size.get();
        // Where a window opened maximized returns to when it is restored.
        if let Some(toplevel) = self.toplevel.borrow().as_ref() {
            toplevel.set_restore_size(size.width.round() as i32, size.height.round() as i32);
        }
        // Maximized before it is shown, so its very first frame already is.
        let resizable = self.minimum_size.get() != self.maximum_size.get();
        if resizable && settings.bool_value(&format!("WindowMaximized/{id}"), false) {
            if let Some(toplevel) = self.toplevel.borrow().as_ref() {
                toplevel.set_maximized(true);
            } else if self.wayland.is_none() && self.embedded.is_none() {
                let mut states = self.states.get();
                states.maximized = true;
                self.handle_configure(0, 0, states);
            }
        }
    }

    fn save_size(&self) {
        let id = self.restore_id.borrow().clone();
        let states = self.states.get();
        if id.is_empty() || states.maximized || states.fullscreen {
            return;
        }
        let Some(path) = Self::store_path() else { return };
        let mut settings = danphe_base::settings_file::SettingsFile::new(path.to_string_lossy());
        let size = self.size.get();
        let raw = format!("@Size({} {})", size.width.round() as i64, size.height.round() as i64);
        settings.set_raw_value(&format!("WindowSize/{id}"), &raw);
    }

    // Full screen says nothing about how the window wants to reopen.
    fn save_maximized(&self) {
        let id = self.restore_id.borrow().clone();
        let states = self.states.get();
        if id.is_empty() || states.fullscreen {
            return;
        }
        let Some(path) = Self::store_path() else { return };
        let mut settings = danphe_base::settings_file::SettingsFile::new(path.to_string_lossy());
        let key = format!("WindowMaximized/{id}");
        if settings.bool_value(&key, false) == states.maximized {
            return;
        }
        if states.maximized {
            settings.set_bool(&key, true);
        } else {
            settings.remove(&key);
        }
    }
}

// "@Size(width height)", as the settings files keep sizes.
fn parse_size(raw: &str) -> Option<(i32, i32)> {
    let inner = raw.strip_prefix("@Size(")?.strip_suffix(')')?;
    let mut numbers = inner.split(' ').filter(|part| !part.is_empty()).map(|part| part.parse::<i32>().ok());
    let (width, height) = (numbers.next()??, numbers.next()??);
    numbers.next().is_none().then_some((width, height))
}

/// The name a window's sizes are kept under for an application id: the
/// toolkit took nine characters off ids starting "danphe-" (a prefix seven
/// long), and kept that, so the sizes people left their windows at are
/// found where the toolkit put them.
pub(crate) fn restore_store_name(application_id: &str) -> String {
    if application_id.starts_with("danphe-") {
        application_id.chars().skip(9).collect()
    } else {
        application_id.to_owned()
    }
}

impl Drop for WindowInner {
    fn drop(&mut self) {
        // A window closed right after a resize still keeps it.
        if let Some(timer) = self.save_timer.take() {
            if let Some(event_loop) = danphe_base::EventLoop::current() {
                event_loop.stop_timer(timer);
            }
            self.save_size();
        }
        self.hide();
        if let Some(parent) = self.parent.borrow().upgrade() {
            parent.popups.borrow_mut().retain(|popup| popup.strong_count() > 0 && !std::ptr::eq(popup.as_ptr(), self));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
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

    #[test]
    fn restored_sizes_are_kept_where_the_toolkit_kept_them() {
        assert_eq!(restore_store_name("danphe-files"), "les");
        assert_eq!(restore_store_name("danphe-text-editor"), "xt-editor");
        assert_eq!(restore_store_name("calculator"), "calculator");
    }

    fn states(maximized: bool, fullscreen: bool, tiled: bool, activated: bool) -> WindowStates {
        WindowStates { maximized, fullscreen, tiled, activated, ..WindowStates::default() }
    }

    fn plain() -> Rc<dyn View> {
        crate::view::Container::new()
    }

    // WindowTest.UnconstrainedConfigureWithoutSizeRestoresTheNormalSize
    #[test]
    fn unconstrained_configure_without_size_restores_the_normal_size() {
        for constrained in [states(true, false, false, false), states(false, true, false, false), states(false, false, true, false)] {
            let window = Window::new();
            window.set_content_view(plain());
            window.resize(SizeF::new(400.0, 300.0));
            window.show();
            TestInput::configure(&window, 0, 0, WindowStates::default());
            TestInput::configure(&window, 1280, 760, constrained);
            assert_eq!(window.size().width, 1280.0);
            TestInput::configure(&window, 0, 0, WindowStates::default());
            assert_eq!(window.size(), SizeF::new(400.0, 300.0));
        }
    }

    // WindowTest.FloatingConfigureKeepsTheWindowsLimits
    #[test]
    fn floating_configure_keeps_the_windows_limits() {
        let window = Window::new();
        window.set_content_view(plain());
        window.resize(SizeF::new(179.0, 254.0));
        window.set_minimum_size(SizeF::new(179.0, 254.0));
        window.set_maximum_size(SizeF::new(179.0, 254.0));
        window.show();
        TestInput::configure(&window, 179, 254, WindowStates::default());
        window.set_minimum_size(SizeF::new(179.0, 309.0));
        window.set_maximum_size(SizeF::new(179.0, 309.0));
        window.resize(SizeF::new(179.0, 309.0));
        TestInput::configure(&window, 179, 254, states(false, false, false, true));
        assert_eq!(window.size(), SizeF::new(179.0, 309.0));
        // Without limits the suggestion still sizes the window.
        window.set_minimum_size(SizeF::default());
        window.set_maximum_size(SizeF::new(16_777_215.0, 16_777_215.0));
        TestInput::configure(&window, 200, 260, states(false, false, false, true));
        assert_eq!(window.size(), SizeF::new(200.0, 260.0));
    }

    // WindowTest.FloatingConfigureTreatsAZeroMaximumAsNoLimit
    #[test]
    fn floating_configure_treats_a_zero_maximum_as_no_limit() {
        let window = Window::new();
        window.set_content_view(plain());
        window.resize(SizeF::new(300.0, 200.0));
        window.set_minimum_size(SizeF::new(300.0, 200.0));
        window.set_maximum_size(SizeF::new(0.0, 0.0));
        window.show();
        TestInput::configure(&window, 900, 600, WindowStates::default());
        assert_eq!(window.size(), SizeF::new(900.0, 600.0));
        window.set_maximum_size(SizeF::new(500.0, 0.0));
        TestInput::configure(&window, 800, 700, states(false, false, false, true));
        assert_eq!(window.size(), SizeF::new(500.0, 700.0));
        TestInput::configure(&window, 100, 100, states(false, false, false, true));
        assert_eq!(window.size(), SizeF::new(300.0, 200.0));
    }

    // WindowTest.HeadlessMaximizeKeepsTheStateAndTheSize
    #[test]
    fn headless_maximize_keeps_the_state_and_the_size() {
        let window = Window::new();
        window.set_content_view(plain());
        window.resize(SizeF::new(400.0, 300.0));
        window.show();
        window.set_maximized(true);
        assert!(window.states().maximized);
        window.set_full_screen(true);
        assert!(window.states().maximized && window.states().fullscreen);
        window.set_full_screen(false);
        assert!(window.states().maximized && !window.states().fullscreen);
        window.set_maximized(false);
        assert!(!window.states().maximized);
        assert_eq!(window.size(), SizeF::new(400.0, 300.0));
    }

    // WindowTest.ResizeFromLayoutLaysTheContentOutAtTheNewSize
    struct Resizing {
        core: ViewCore,
    }

    impl View for Resizing {
        fn core(&self) -> &ViewCore {
            &self.core
        }

        fn layout(&self) {
            if let Some(window) = self.core.window() {
                window.resize(SizeF::new(300.0, 200.0));
            }
        }
    }

    #[test]
    fn resize_from_layout_lays_the_content_out_at_the_new_size() {
        let window = Window::new();
        let content = new_view(|core| Resizing { core });
        window.resize(SizeF::new(480.0, 144.0));
        window.set_content_view(content.clone());
        window.show();
        TestInput::layout(&window);
        assert_eq!(window.size(), SizeF::new(300.0, 200.0));
        assert_eq!(content.core().geometry().size(), SizeF::new(300.0, 200.0));
    }

    // WindowTest.DialogShowsItsParentsMainMenu
    #[test]
    fn dialog_shows_its_parents_main_menu() {
        let parent = Window::new();
        let dialog = Window::new();
        dialog.set_transient_parent(Some(&parent), true);
        assert!(dialog.main_menu().is_none());
        let parent_menu = Menu::new();
        parent.set_main_menu(Some(&parent_menu));
        assert!(dialog.main_menu().is_some_and(|menu| menu.same(&parent_menu)));
        let dialog_menu = Menu::new();
        dialog.set_main_menu(Some(&dialog_menu));
        assert!(dialog.main_menu().is_some_and(|menu| menu.same(&dialog_menu)));
        dialog.set_main_menu(None);
        assert!(dialog.main_menu().is_some_and(|menu| menu.same(&parent_menu)));
        dialog.set_transient_parent(None, false);
        assert!(dialog.main_menu().is_none());
    }

    // An embedded application on this test's thread, for what needs one.
    fn embedded_application() -> Application {
        Application::instance().unwrap_or_else(|| Application::new_embedded().expect("an embedded application"))
    }

    fn settle(app: &Application) {
        for _ in 0..5 {
            app.event_loop().turn(Some(Duration::from_millis(1)));
        }
    }

    // WindowTest.ParentStaysActiveWhileItsDialogIsFocused
    #[test]
    fn parent_stays_active_while_its_dialog_is_focused() {
        let app = embedded_application();
        let parent = crate::embedded_window::EmbeddedWindow::new();
        parent.set_size(SizeF::new(200.0, 100.0));
        let dialog = crate::embedded_window::EmbeddedWindow::new();
        dialog.set_transient_parent(Some(&parent), true);
        dialog.set_size(SizeF::new(100.0, 50.0));
        let other = crate::embedded_window::EmbeddedWindow::new();
        other.set_size(SizeF::new(100.0, 50.0));
        parent.set_active(true);
        settle(&app);
        assert!(parent.is_active() && dialog.is_active() && !other.is_active());
        parent.set_active(false);
        dialog.set_active(true);
        settle(&app);
        assert!(parent.is_active() && dialog.is_active());
        dialog.set_active(false);
        other.set_active(true);
        settle(&app);
        assert!(!parent.is_active() && !dialog.is_active() && other.is_active());
    }

    // WindowTest.HeldPresentationShowsNothingNew, and
    // WindowTest.PrepareFrameHandlerRunsBeforeTheFrameLaysOut.
    #[test]
    fn held_presentation_shows_nothing_new_and_prepare_runs_before_layout() {
        let _app = embedded_application();
        let window = crate::embedded_window::EmbeddedWindow::new();
        let root = crate::view::Container::new();
        let child = crate::view::Container::new();
        root.core().add_child(child.clone());
        window.set_content_view(root);
        window.set_size(SizeF::new(40.0, 30.0));
        let start = crate::animation::monotonic_ns();
        assert!(!window.render(start).damage.is_empty());
        window.hold_presentation();
        window.request_paint();
        assert!(window.render(start + 16_000_000).damage.is_empty());
        window.release_presentation();
        window.request_paint();
        assert!(!window.render(start + 32_000_000).damage.is_empty());

        let prepared = Rc::new(Cell::new(0));
        let (count, moved) = (prepared.clone(), child.clone());
        window.set_prepare_frame_handler(move || {
            count.set(count.get() + 1);
            moved.core().set_geometry(RectF::new(10.0, 10.0, 50.0, 20.0));
        });
        child.core().request_paint();
        drop(window.render(start + 48_000_000));
        assert_eq!(prepared.get(), 1);
        assert_eq!(child.core().geometry().width, 50.0);
    }

    // WindowRestoreTest: the size the person left, kept where the toolkit
    // keeps it, and a resize right before closing still saved.
    #[test]
    fn keeps_the_size_the_person_left() {
        let app = embedded_application();
        let name = format!("danphe-kit-restore-test-{}", std::process::id());
        app.set_application_id(&name);
        let path = danphe_base::paths::danphe_config(&restore_store_name(&name));
        let _ = std::fs::remove_file(&path);
        {
            let window = crate::embedded_window::EmbeddedWindow::new();
            window.set_minimum_size(SizeF::new(300.0, 200.0));
            window.set_restores_size("Main");
            window.resize(SizeF::new(640.0, 480.0));
            window.show();
            assert_eq!(window.size(), SizeF::new(640.0, 480.0));
            // A size the window was given is not the person's choice.
            TestInput::configure(&window, 660, 490, window.states());
            settle(&app);
            assert!(!std::path::Path::new(&path).exists());
            TestInput::resize_interactively(&window, SizeF::new(700.0, 500.0));
            // Closed right after: still saved.
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[WindowSize]\nMain=@Size(700 500)\n");
        {
            let window = crate::embedded_window::EmbeddedWindow::new();
            window.set_minimum_size(SizeF::new(300.0, 200.0));
            window.set_restores_size("Main");
            window.show();
            assert_eq!(window.size(), SizeF::new(700.0, 500.0));
        }
        {
            // Another id has its own size.
            let window = crate::embedded_window::EmbeddedWindow::new();
            window.set_restores_size("Other");
            window.resize(SizeF::new(400.0, 300.0));
            window.show();
            assert_eq!(window.size(), SizeF::new(400.0, 300.0));
        }
        // Inside the work area the compositor bounds the window by.
        {
            let window = crate::embedded_window::EmbeddedWindow::new();
            window.set_minimum_size(SizeF::new(300.0, 200.0));
            window.set_restores_size("Main");
            window.show();
            TestInput::configure_bounds(&window, 640, 400);
        }
        let _ = std::fs::remove_file(&path);
    }

}
