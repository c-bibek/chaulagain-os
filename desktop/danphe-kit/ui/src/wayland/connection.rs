// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The program's connection to the compositor.
//!
//! The compositor's events are handled in two steps. While the queue is
//! dispatched, the handlers below only record what happened, as
//! [`SurfaceEvent`]s for the surface concerned. Once dispatching is over,
//! the events go to the surfaces' handlers, which may then do anything,
//! the connection included, without running into a dispatch in progress.
//!
//! Globals are bound in the order the compositor announces them, at the
//! versions the C library toolkit bound, so both say the same on the wire.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::{EventLoop, Signal};
use danphe_base::event_loop::{READABLE, TimerId, WatchId};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer::WlBuffer,
    wl_callback::{self, WlCallback},
    wl_compositor::WlCompositor,
    wl_data_device::{self, WlDataDevice},
    wl_data_device_manager::WlDataDeviceManager,
    wl_data_offer::{self, WlDataOffer},
    wl_data_source::{self, WlDataSource},
    wl_keyboard::{self, WlKeyboard},
    wl_output::{self, WlOutput},
    wl_pointer::{self, WlPointer},
    wl_region::WlRegion,
    wl_registry::{self, WlRegistry},
    wl_seat::{self, WlSeat},
    wl_shm::{self, WlShm},
    wl_shm_pool::WlShmPool,
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface,
    wl_surface::{self, WlSurface},
    wl_touch::{self, WlTouch},
};
use wayland_client::backend::ObjectId;
use wayland_client::{Connection as WlConnection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{self, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use wayland_protocols::wp::pointer_gestures::zv1::client::{
    zwp_pointer_gesture_hold_v1::{self, ZwpPointerGestureHoldV1},
    zwp_pointer_gesture_pinch_v1::{self, ZwpPointerGesturePinchV1},
    zwp_pointer_gestures_v1::ZwpPointerGesturesV1,
};
use wayland_protocols::wp::presentation_time::client::{
    wp_presentation::WpPresentation,
    wp_presentation_feedback::{self, WpPresentationFeedback},
};
use wayland_protocols::wp::primary_selection::zv1::client::{
    zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1,
    zwp_primary_selection_device_v1::{self, ZwpPrimarySelectionDeviceV1},
    zwp_primary_selection_offer_v1::{self, ZwpPrimarySelectionOfferV1},
    zwp_primary_selection_source_v1::{self, ZwpPrimarySelectionSourceV1},
};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    zwp_text_input_v3::{self, ZwpTextInputV3},
};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use wayland_protocols::xdg::activation::v1::client::{
    xdg_activation_token_v1::{self, XdgActivationTokenV1},
    xdg_activation_v1::XdgActivationV1,
};
use wayland_protocols::xdg::dialog::v1::client::{xdg_dialog_v1::XdgDialogV1, xdg_wm_dialog_v1::XdgWmDialogV1};
use wayland_protocols::xdg::foreign::zv2::client::{
    zxdg_exported_v2::{self, ZxdgExportedV2},
    zxdg_exporter_v2::ZxdgExporterV2,
    zxdg_imported_v2::ZxdgImportedV2,
    zxdg_importer_v2::ZxdgImporterV2,
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup::{self, XdgPopup},
    xdg_positioner::XdgPositioner,
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};
use wayland_protocols::xdg::toplevel_drag::v1::client::xdg_toplevel_drag_manager_v1::XdgToplevelDragManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};

use super::keyboard::Keyboard;
use super::main_menu::MainMenuMirror;
use super::protocols::main_menu::danphe_main_menu_manager_v1::DanpheMainMenuManagerV1;
use super::protocols::main_menu::danphe_menu_item_v1::{self, DanpheMenuItemV1};
use super::protocols::main_menu::danphe_menu_v1::{self, DanpheMenuV1};
use super::protocols::shell::danphe_shell_surface_v1::{self, DanpheShellSurfaceV1};
use super::protocols::shell::danphe_shell_v1::DanpheShellV1;
use super::protocols::status_item::danphe_status_item_manager_v1::DanpheStatusItemManagerV1;
use super::protocols::surface_blur::danphe_surface_blur_v1::DanpheSurfaceBlurV1;
use super::protocols::window_hints::danphe_window_hints_v1::{self, DanpheWindowHintsV1};
use super::protocols::window_placement::danphe_window_placement_v1::{self, DanpheWindowPlacementV1};
use super::selection::{OfferData, SourceData, read_from_pipe, write_to_pipe};
use crate::clipboard::MimeData;
use crate::event::{
    CursorShape, GestureEvent, GestureType, KeyEvent, Modifiers, MouseButton, NO_MODIFIER, ScrollEvent, TextInputEvent,
    TextInputState, TextPurpose,
};
use crate::geometry::{PointF, RectF, SizeF};
use crate::menu::Menu;
use crate::drag::{
    DragSource, DropAction, DropOffer, NO_ACTION, accepted_drop_actions, drop_actions, preferred_drop_action,
};
use wayland_protocols::xdg::toplevel_drag::v1::client::xdg_toplevel_drag_v1::XdgToplevelDragV1;

/// A surface of ours, as the compositor's events name it.
pub type SurfaceKey = u64;

// A round trip asked for with Connection::sync.
#[derive(Copy, Clone, Debug)]
pub struct SyncToken(u64);

/// The states a toplevel's configure carries.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowStates {
    pub maximized: bool,
    pub fullscreen: bool,
    pub activated: bool,
    /// Not reported: the window hints' interactive resize says when the
    /// person drags an edge.
    pub resizing: bool,
    /// Snapped to a side; the edges that touch others are square.
    pub tiled: bool,
}

/// What happened to a surface, in the order it happened.
#[derive(Clone, Debug)]
pub enum SurfaceEvent {
    /// A configure sequence ended; a zero size leaves the size to us.
    Configure { width: i32, height: i32, states: WindowStates },
    /// The serial of the configure that follows, acked with the buffer
    /// that answers it.
    ConfigureSerial(u32),
    /// The largest size the window should take, the work area's; before
    /// the configure it belongs to.
    ConfigureBounds { width: i32, height: i32 },
    CloseRequested,
    /// The compositor's preferred scale for the surface.
    Scale(f64),
    FrameDone,
    /// A frame showed, at this time (CLOCK_MONOTONIC), with the output's
    /// refresh interval; or it never showed.
    Presented { timestamp_ns: u64, refresh_ns: u32 },
    Discarded,
    PointerEnter(PointF),
    PointerLeave,
    PointerMotion(PointF),
    /// The keyboard's modifiers as a button goes down or up.
    PointerModifiers(Modifiers),
    PointerButton { button: MouseButton, pressed: bool, serial: u32 },
    Scroll(ScrollEvent),
    /// Fingers came to rest on the touchpad.
    Hold,
    /// A touchpad pinch, from its begin to its end.
    Gesture(GestureEvent),
    TouchDown { id: i32, position: PointF },
    TouchMotion { id: i32, position: PointF },
    TouchUp { id: i32 },
    TouchCancel,
    KeyboardEnter,
    KeyboardLeave,
    Key { event: KeyEvent, pressed: bool },
    /// The person started or ended resizing the window by an edge.
    InteractiveResize(bool),
    /// The panel along the screen's top starts to slide over the full
    /// screen window, reaching `offset` down, or away when 0.
    FullScreenReveal { offset: i32, duration_ms: i32 },
    /// A toplevel's top left in the compositor's global logical
    /// coordinates; only where it may place itself.
    ScreenPosition(PointF),
    /// A desktop surface's work area, surface-local logical pixels.
    WorkArea(RectF),
    /// A mirrored menu is about to open; answer with ready(serial).
    MenuWillOpen { serial: u32 },
    MenuClosed,
    MenuItemActivated { row: usize, serial: u32 },
    /// What the input method sent to the surface's focused text view.
    TextInput(TextInputEvent),
    // The text input's own events, which the connection handles.
    #[doc(hidden)]
    TextInputEnter,
    #[doc(hidden)]
    TextInputLeave,
    #[doc(hidden)]
    TextInputDone(TextInputEvent),
}

/// Which selection: the clipboard, or the primary selection that selecting
/// text sets and a middle click pastes.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum ClipboardMode {
    #[default]
    Clipboard,
    Selection,
}

/// An output as programs see it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Screen {
    /// The wl_output name.
    pub name: String,
    /// In the compositor's global logical coordinates.
    pub geometry: RectF,
    /// What windows are laid out in: the screen less the desktop's panels
    /// and dock; the whole screen until the compositor tells.
    pub work_area: RectF,
    /// Device pixels per logical pixel.
    pub scale: f64,
    /// The one with the menu bar.
    pub primary: bool,
}

// The seat's text-input-v3 object: enabled only while the surface the
// compositor sent it to has a text view with focus, so the input method
// knows when typing is text and when it is a shortcut.
#[derive(Default)]
struct TextInputTracker {
    entered: Option<SurfaceKey>,
    wanted: HashMap<SurfaceKey, TextInputState>,
    sent: Option<TextInputState>,
    enabled: bool,
    // The next state follows from what the input method sent.
    input_method_cause: bool,
}

// What an activation token is for: the surface to activate once it comes,
// or the request of the program's that waits for it.
pub struct ActivationData {
    activation: XdgActivationV1,
    surface: std::sync::Mutex<Option<WlSurface>>,
    request: Option<u64>,
}

/// A mirrored menu item: its menu's key and its row.
#[derive(Copy, Clone, Debug)]
pub struct MenuItemData {
    pub menu: SurfaceKey,
    pub row: usize,
}

/// A surface's receiver of its events.
pub trait SurfaceHandler {
    fn surface_event(&self, event: SurfaceEvent);

    /// A drag over the surface; enter and motion return the action the
    /// window would take (a drop_actions answer), drop the one it took.
    fn drag_enter(&self, _point: PointF, _offer: Rc<dyn DropOffer>, _modifiers: Modifiers) -> u32 {
        0
    }
    fn drag_motion(&self, _point: PointF, _modifiers: Modifiers) -> u32 {
        0
    }
    fn drag_leave(&self) {}
    fn drop(&self) -> u32 {
        0
    }
}

// What the data device said of a drag over one of our surfaces.
enum DragWire {
    Enter { serial: u32, surface: Option<SurfaceKey>, point: PointF, offer: Option<WlDataOffer> },
    Motion(PointF),
    Leave,
    Drop,
}

// What the compositor said to the source of a drag this program runs.
enum DragSourceWire {
    Send(String, OwnedFd),
    Cancelled,
    DropPerformed,
    Finished,
    Action(u32),
}

/// A wl_data_offer of a drag, as views read it.
pub struct WaylandDropOffer {
    connection: Weak<Connection>,
    offer: WlDataOffer,
    types: Vec<String>,
    local: Option<Rc<DragSource>>,
}

impl WaylandDropOffer {
    fn data(&self) -> Option<&OfferData> {
        self.offer.data::<OfferData>()
    }
}

impl DropOffer for WaylandDropOffer {
    fn mime_types(&self) -> &[String] {
        &self.types
    }

    fn source_actions(&self) -> u32 {
        self.data().map_or(0, |data| data.source_actions.load(std::sync::atomic::Ordering::Relaxed))
    }

    fn action(&self) -> u32 {
        self.data().map_or(NO_ACTION, |data| data.action.load(std::sync::atomic::Ordering::Relaxed))
    }

    fn local_source(&self) -> Option<&DragSource> {
        self.local.as_deref()
    }

    fn read(&self, mime_type: &str, done: Box<dyn FnOnce(Vec<u8>)>) {
        let Some(connection) = self.connection.upgrade() else { return };
        let ends = if self.types.iter().any(|offered| offered == mime_type) { pipe() } else { None };
        let Some((read_end, write_end)) = ends else {
            connection.event_loop.post(move || done(Vec::new()));
            return;
        };
        self.offer.receive(mime_type.to_owned(), write_end.as_fd());
        drop(write_end);
        connection.flush();
        read_from_pipe(&connection.event_loop, read_end, Box::new(move |data| done(data.unwrap_or_default())));
    }
}

impl Drop for WaylandDropOffer {
    fn drop(&mut self) {
        self.offer.destroy();
    }
}

// The drag over one of our surfaces, as the data device answers it.
#[derive(Default)]
struct DropState {
    offer: Option<Rc<WaylandDropOffer>>,
    surface: Option<SurfaceKey>,
    serial: u32,
    accepted: bool,
    // The answer last told the compositor; !0 for none yet.
    accepted_action: u32,
}

// A drag this program runs.
struct DragRun {
    source: WlDataSource,
    drag: Rc<DragSource>,
    on_finished: Option<Box<dyn FnOnce(DropAction)>>,
    on_ended: Option<Box<dyn FnOnce(DropAction, bool)>>,
    toplevel_drag: Option<XdgToplevelDragV1>,
    icon: Option<(WlSurface, Option<WpViewport>, WlBuffer)>,
    action: u32,
    drop_performed: bool,
}

/// What a target's answer tells the compositor, out of what the source
/// allows: the actions it accepts and the one it prefers, which the
/// compositor picks among by the keys held.
pub(crate) fn target_actions(answer: u32, source_actions: u32) -> (u32, u32) {
    let allowed = if source_actions != 0 { source_actions } else { !0 };
    let mut preferred = preferred_drop_action(answer) & allowed;
    // Its lowest bit alone.
    preferred &= preferred.wrapping_neg();
    let accepted = (accepted_drop_actions(answer) & allowed) | preferred;
    (accepted, preferred)
}

/// The globals the kit uses; the optional ones a compositor may lack.
pub struct Globals {
    pub compositor: WlCompositor,
    pub subcompositor: Option<WlSubcompositor>,
    pub shm: Option<WlShm>,
    pub wm_base: XdgWmBase,
    pub viewporter: Option<WpViewporter>,
    pub fractional_scale: Option<WpFractionalScaleManagerV1>,
    pub presentation: Option<WpPresentation>,
    pub cursor_shape: Option<WpCursorShapeManagerV1>,
    pub pointer_gestures: Option<ZwpPointerGesturesV1>,
    pub blur: Option<DanpheSurfaceBlurV1>,
    pub window_hints: Option<DanpheWindowHintsV1>,
    pub window_placement: Option<DanpheWindowPlacementV1>,
    pub main_menu: Option<DanpheMainMenuManagerV1>,
    pub status_items: Option<DanpheStatusItemManagerV1>,
    pub shell: Option<DanpheShellV1>,
    pub data_device_manager: Option<WlDataDeviceManager>,
    pub dialog: Option<XdgWmDialogV1>,
    pub seat: Option<WlSeat>,
    pub activation: Option<XdgActivationV1>,
    pub exporter: Option<ZxdgExporterV2>,
    pub importer: Option<ZxdgImporterV2>,
    pub text_input_manager: Option<ZwpTextInputManagerV3>,
    pub primary_selection_manager: Option<ZwpPrimarySelectionDeviceManagerV1>,
    pub output_manager: Option<ZxdgOutputManagerV1>,
    pub toplevel_drag_manager: Option<XdgToplevelDragManagerV1>,
}

// An output and what the compositor says of it.
struct Output {
    // The registry name, for its removal.
    global: u32,
    output: WlOutput,
    xdg: Option<ZxdgOutputV1>,
    // Its name, from xdg-output, as the window hints' work areas name it.
    name: String,
    position: PointF,
    logical: SizeF,
    // From wl_output: the current mode.
    mode: (i32, i32),
}

// The axis values of one pointer frame, sent as one scroll event.
#[derive(Default)]
struct PendingScroll {
    delta: (f64, f64),
    value120: (i32, i32),
    precise: bool,
    stop: bool,
    time: u32,
    any: bool,
}

// One of the seat's selections: the offer the compositor says is held, and
// the source this program set, if it holds it.
struct SelectionState<Offer, Source> {
    offer: Option<Offer>,
    source: Option<Source>,
}

impl<Offer, Source> Default for SelectionState<Offer, Source> {
    fn default() -> Self {
        SelectionState { offer: None, source: None }
    }
}

/// The dispatch state: what the handlers record into.
pub struct State {
    events: Vec<(SurfaceKey, SurfaceEvent)>,
    toplevel_pending: HashMap<SurfaceKey, (i32, i32, WindowStates)>,
    cursor_shape: Option<WpCursorShapeManagerV1>,
    pointer_gestures: Option<ZwpPointerGesturesV1>,
    pointer: Option<WlPointer>,
    pointer_focus: Option<SurfaceKey>,
    // The serial of the pointer's enter, which cursor requests name.
    enter_serial: u32,
    cursor_device: Option<WpCursorShapeDeviceV1>,
    hold: Option<ZwpPointerGestureHoldV1>,
    pinch: Option<ZwpPointerGesturePinchV1>,
    touch: Option<WlTouch>,
    touch_focus: Vec<(i32, SurfaceKey)>,
    scroll: PendingScroll,
    keyboard: Option<WlKeyboard>,
    keyboard_focus: Option<SurfaceKey>,
    keyboard_focus_surface: Option<WlSurface>,
    // The latest press of a button (moves and drags name it), and of a key
    // or a button (activation and the selections name it).
    button_serial: u32,
    input_serial: u32,
    text_input: Option<ZwpTextInputV3>,
    text_pending: TextInputEvent,
    data_device: Option<WlDataDevice>,
    primary_device: Option<ZwpPrimarySelectionDeviceV1>,
    clipboard: SelectionState<WlDataOffer, WlDataSource>,
    primary: SelectionState<ZwpPrimarySelectionOfferV1, ZwpPrimarySelectionSourceV1>,
    drag_events: Vec<DragWire>,
    drag_source_events: Vec<DragSourceWire>,
    selection_changes: Vec<ClipboardMode>,
    // What sources were asked to send, to write from the loop.
    pending_writes: Vec<(OwnedFd, Vec<u8>)>,
    outputs: Vec<Output>,
    outputs_changed: bool,
    // The outputs each surface is on, the first entered first.
    surface_outputs: HashMap<SurfaceKey, Vec<ObjectId>>,
    keys: Keyboard,
    // A key pressed (evdev code) for the repeat to start, or released.
    key_changes: Vec<(u32, bool)>,
    repeat_stopped: bool,
    last_serial: u32,
    syncs_done: Vec<u64>,
    // Activation tokens that came for requests, with their names.
    tokens_done: Vec<(u64, String)>,
    // Handles of exported toplevels, by surface.
    exported: Vec<(SurfaceKey, String)>,
    // Each output's work area and whether it is the primary one, by name,
    // as the window hints say.
    work_areas: HashMap<String, (RectF, bool)>,
}

/// The connection: one per program (and one more for the desktop on the
/// trusted connection), owned by the application.
pub struct Connection {
    connection: WlConnection,
    queue: RefCell<EventQueue<State>>,
    state: RefCell<State>,
    qh: QueueHandle<State>,
    globals: Globals,
    handlers: RefCell<HashMap<SurfaceKey, Weak<dyn SurfaceHandler>>>,
    next_key: Cell<SurfaceKey>,
    lost: Cell<bool>,
    repeat: RefCell<Option<(u32, TimerId)>>,
    syncs: RefCell<HashMap<u64, Box<dyn FnOnce()>>>,
    token_requests: RefCell<HashMap<u64, Box<dyn FnOnce(String)>>>,
    // Exports by surface: the object, the handle once it came, and who waits.
    exports: RefCell<Vec<(SurfaceKey, ZxdgExportedV2, Option<String>, Vec<Box<dyn FnOnce(String)>>)>>,
    text_input: RefCell<TextInputTracker>,
    // One mirror for every window showing the same menu.
    main_menus: RefCell<Vec<(Menu, Weak<MainMenuMirror>)>>,
    // The cursor picture's surface and buffer.
    cursor_image: RefCell<Option<(WlSurface, Option<WlBuffer>)>>,
    outputs_changed: Signal<()>,
    drop_state: RefCell<DropState>,
    drag: RefCell<Option<DragRun>>,
    event_loop: EventLoop,
    watch: Cell<Option<WatchId>>,
    this: Weak<Connection>,
}

thread_local! {
    // Every connection of the thread, for the one holding the keyboard.
    static CONNECTIONS: RefCell<Vec<Weak<Connection>>> = const { RefCell::new(Vec::new()) };
}

/// The connection one of whose surfaces has the keyboard, if any: the
/// selections go through it.
pub fn with_keyboard_focus() -> Option<Rc<Connection>> {
    CONNECTIONS.with(|connections| {
        connections
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .find(|connection| connection.state.borrow().keyboard_focus.is_some())
    })
}

impl Connection {
    /// Connects to the compositor $WAYLAND_DISPLAY names, and watches the
    /// connection on `event_loop`.
    pub fn connect(event_loop: &EventLoop) -> Result<Rc<Connection>, String> {
        let connection = WlConnection::connect_to_env().map_err(|e| format!("cannot connect to the Wayland compositor: {e}"))?;
        Self::open(event_loop, connection)
    }

    /// Connects over a socket descriptor handed over, such as the trusted
    /// connection the session gives the desktop. A program this one starts
    /// does not inherit it.
    pub fn connect_fd(event_loop: &EventLoop, fd: OwnedFd) -> Result<Rc<Connection>, String> {
        // SAFETY: plain fcntl calls on a descriptor we own.
        unsafe {
            let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFD);
            libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, flags | libc::FD_CLOEXEC);
        }
        let stream = std::os::unix::net::UnixStream::from(fd);
        let connection =
            WlConnection::from_socket(stream).map_err(|e| format!("cannot connect over the descriptor given: {e}"))?;
        Self::open(event_loop, connection)
    }

    fn open(event_loop: &EventLoop, connection: WlConnection) -> Result<Rc<Connection>, String> {
        // The first round trip brings the globals, which are bound in their
        // order; the second brings the seat's capabilities.
        let (list, queue) =
            registry_queue_init::<State>(&connection).map_err(|e| format!("the compositor's globals: {e}"))?;
        let qh = queue.handle();
        let (globals, outputs) = bind_globals(&list, &qh)?;
        let this = Rc::new_cyclic(|this| Connection {
            this: this.clone(),
            connection,
            queue: RefCell::new(queue),
            state: RefCell::new(State {
                events: Vec::new(),
                toplevel_pending: HashMap::new(),
                cursor_shape: globals.cursor_shape.clone(),
                pointer_gestures: globals.pointer_gestures.clone(),
                pointer: None,
                pointer_focus: None,
                enter_serial: 0,
                cursor_device: None,
                hold: None,
                pinch: None,
                touch: None,
                touch_focus: Vec::new(),
                scroll: PendingScroll::default(),
                keyboard: None,
                keyboard_focus: None,
                keyboard_focus_surface: None,
                button_serial: 0,
                input_serial: 0,
                text_input: None,
                text_pending: TextInputEvent::default(),
                data_device: None,
                primary_device: None,
                clipboard: SelectionState::default(),
                primary: SelectionState::default(),
                drag_events: Vec::new(),
                drag_source_events: Vec::new(),
                selection_changes: Vec::new(),
                pending_writes: Vec::new(),
                outputs,
                outputs_changed: false,
                surface_outputs: HashMap::new(),
                keys: Keyboard::default(),
                key_changes: Vec::new(),
                repeat_stopped: false,
                last_serial: 0,
                syncs_done: Vec::new(),
                tokens_done: Vec::new(),
                exported: Vec::new(),
                work_areas: HashMap::new(),
            }),
            qh,
            globals,
            handlers: RefCell::new(HashMap::new()),
            next_key: Cell::new(1),
            lost: Cell::new(false),
            repeat: RefCell::new(None),
            syncs: RefCell::new(HashMap::new()),
            token_requests: RefCell::new(HashMap::new()),
            exports: RefCell::new(Vec::new()),
            text_input: RefCell::new(TextInputTracker::default()),
            main_menus: RefCell::new(Vec::new()),
            cursor_image: RefCell::new(None),
            outputs_changed: Signal::new(),
            drop_state: RefCell::new(DropState::default()),
            drag: RefCell::new(None),
            event_loop: event_loop.clone(),
            watch: Cell::new(None),
        });
        this.roundtrip()?;
        if this.globals.viewporter.is_none() || this.globals.fractional_scale.is_none() {
            return Err("the compositor lacks a required global".to_owned());
        }
        // The seat's devices: the clipboard, the primary selection and the
        // input method, in that order.
        if let Some(seat) = &this.globals.seat {
            let mut state = this.state.borrow_mut();
            if let Some(manager) = &this.globals.data_device_manager {
                state.data_device = Some(manager.get_data_device(seat, &this.qh, ()));
            }
            if let Some(manager) = &this.globals.primary_selection_manager {
                state.primary_device = Some(manager.get_device(seat, &this.qh, ()));
            }
            if let Some(manager) = &this.globals.text_input_manager {
                state.text_input = Some(manager.get_text_input(seat, &this.qh, ()));
            }
        }

        let fd = this.connection.backend().poll_fd().as_raw_fd();
        let weak = Rc::downgrade(&this);
        let watch = event_loop
            .watch(fd, READABLE, move |_| {
                if let Some(this) = weak.upgrade() {
                    this.read_and_dispatch();
                }
            })
            .map_err(|e| format!("watching the compositor: {e}"))?;
        this.watch.set(Some(watch));
        // Before each wait: events another reader queued (EGL reads the
        // socket too), and requests made since, out.
        let weak = Rc::downgrade(&this);
        event_loop.add_prepare_hook(move || {
            if let Some(this) = weak.upgrade() {
                this.dispatch_queued();
                this.flush();
            }
        });
        CONNECTIONS.with(|connections| {
            let mut connections = connections.borrow_mut();
            connections.retain(|connection| connection.strong_count() > 0);
            connections.push(Rc::downgrade(&this));
        });
        Ok(this)
    }

    pub fn globals(&self) -> &Globals {
        &self.globals
    }

    pub fn qh(&self) -> &QueueHandle<State> {
        &self.qh
    }

    pub fn wayland(&self) -> &WlConnection {
        &self.connection
    }

    pub fn event_loop(&self) -> &EventLoop {
        &self.event_loop
    }

    /// The compositor went away; nothing more will come.
    pub fn is_lost(&self) -> bool {
        self.lost.get()
    }

    /// After an output came, went or changed.
    pub fn outputs_changed(&self) -> &Signal<()> {
        &self.outputs_changed
    }

    /// A new key for a surface, with its handler.
    pub fn register(&self, handler: Weak<dyn SurfaceHandler>) -> SurfaceKey {
        let key = self.next_key.get();
        self.next_key.set(key + 1);
        self.handlers.borrow_mut().insert(key, handler);
        key
    }

    pub fn unregister(&self, key: SurfaceKey) {
        self.handlers.borrow_mut().remove(&key);
        self.forget_surface(key);
    }

    /// The surface `key` names is going: nothing of it stays.
    pub fn forget_surface(&self, key: SurfaceKey) {
        self.forget_text_input(key);
        // A window going away is no drop target any more.
        {
            let mut drop_state = self.drop_state.borrow_mut();
            if drop_state.surface == Some(key) {
                drop_state.surface = None;
            }
        }
        let exports: Vec<ZxdgExportedV2> = {
            let mut exports = self.exports.borrow_mut();
            let (gone, kept): (Vec<_>, Vec<_>) = exports.drain(..).partition(|(surface, ..)| *surface == key);
            *exports = kept;
            gone.into_iter().map(|(_, exported, ..)| exported).collect()
        };
        for exported in exports {
            exported.destroy();
        }
        let mut state = self.state.borrow_mut();
        state.surface_outputs.remove(&key);
        state.toplevel_pending.remove(&key);
        state.touch_focus.retain(|(_, surface)| *surface != key);
        if state.pointer_focus == Some(key) {
            state.pointer_focus = None;
        }
        if state.keyboard_focus == Some(key) {
            state.keyboard_focus = None;
            drop(state);
            self.stop_repeat();
        }
    }

    /// Runs `done` once the compositor has handled every request made so
    /// far, and the events those brought are in.
    pub fn sync(&self, done: impl FnOnce() + 'static) {
        let id = self.next_key.get();
        self.next_key.set(id + 1);
        self.syncs.borrow_mut().insert(id, Box::new(done));
        self.connection.display().sync(&self.qh, SyncToken(id));
        self.flush();
    }

    /// The serial of the latest input event, for requests that need one.
    pub fn last_serial(&self) -> u32 {
        self.state.borrow().last_serial
    }

    /// The serial of the latest press of a key or a button, as popup grabs,
    /// the selections and activation name it.
    pub fn input_serial(&self) -> u32 {
        self.state.borrow().input_serial
    }

    /// The serial of the latest button press, as moves and drags name it.
    pub fn button_serial(&self) -> u32 {
        self.state.borrow().button_serial
    }

    /// The logical size of the output the surface is on; none while the
    /// compositor hasn't said.
    pub fn surface_output_size(&self, key: SurfaceKey) -> Option<SizeF> {
        let state = self.state.borrow();
        let ids = state.surface_outputs.get(&key)?;
        ids.iter()
            .filter_map(|id| state.outputs.iter().find(|output| output.output.id() == *id))
            .map(|output| output.logical)
            .find(|size| size.width > 0.0)
    }

    /// What a new window on screen most likely shows at, until the
    /// compositor tells it its own scale: the primary output's scale, else
    /// the first output's, else 1.
    pub fn expected_scale(&self) -> f64 {
        let outputs: Vec<(f64, bool)> = self.screens().iter().map(|screen| (screen.scale, screen.primary)).collect();
        expected_scale(&outputs)
    }

    /// The first output's logical size; empty without one.
    pub fn primary_output_size(&self) -> SizeF {
        self.state.borrow().outputs.first().map(|output| output.logical).unwrap_or_default()
    }

    /// The outputs as the compositor describes them.
    pub fn screens(&self) -> Vec<Screen> {
        let state = self.state.borrow();
        state
            .outputs
            .iter()
            .map(|output| {
                let geometry = RectF::new(output.position.x, output.position.y, output.logical.width, output.logical.height);
                let mut screen =
                    Screen { name: output.name.clone(), geometry, work_area: geometry, scale: output.device_scale(), primary: false };
                if let Some((area, primary)) = state.work_areas.get(&output.name) {
                    screen.work_area = *area;
                    screen.primary = *primary;
                }
                screen
            })
            .collect()
    }

    /// A serial the compositor handed us outside an input event, such as a
    /// menu item's activation, which counts as the latest input.
    pub fn set_last_serial(&self, serial: u32) {
        let mut state = self.state.borrow_mut();
        state.last_serial = serial;
        state.input_serial = serial;
    }

    /// The menu as a danphe_menu_v1, one for all the windows showing it;
    /// none without a menu bar.
    pub fn main_menu(&self, menu: &Menu) -> Option<Rc<MainMenuMirror>> {
        self.globals.main_menu.as_ref()?;
        let mut mirrors = self.main_menus.borrow_mut();
        mirrors.retain(|(_, mirror)| mirror.strong_count() > 0);
        if let Some(mirror) = mirrors.iter().find(|(shown, _)| shown.same(menu)).and_then(|(_, mirror)| mirror.upgrade()) {
            return Some(mirror);
        }
        drop(mirrors);
        let this = self.this.upgrade()?;
        let mirror = MainMenuMirror::new(&this, menu)?;
        self.main_menus.borrow_mut().push((menu.clone(), Rc::downgrade(&mirror)));
        Some(mirror)
    }

    /// The surface's focused text view's state for the input method, or
    /// none, which turns the input method off for it.
    pub fn set_text_input(&self, key: SurfaceKey, state: Option<&TextInputState>) {
        {
            let mut tracker = self.text_input.borrow_mut();
            match state {
                Some(state) => {
                    tracker.wanted.insert(key, state.clone());
                }
                None => {
                    tracker.wanted.remove(&key);
                }
            }
            if tracker.entered != Some(key) {
                return;
            }
        }
        self.apply_text_input();
    }

    fn forget_text_input(&self, key: SurfaceKey) {
        let mut tracker = self.text_input.borrow_mut();
        tracker.wanted.remove(&key);
        if tracker.entered == Some(key) {
            tracker.entered = None;
            tracker.enabled = false;
            tracker.sent = None;
        }
    }

    fn apply_text_input(&self) {
        let Some(input) = self.state.borrow().text_input.clone() else { return };
        let mut tracker = self.text_input.borrow_mut();
        let Some(entered) = tracker.entered else { return };
        let Some(state) = tracker.wanted.get(&entered).cloned() else {
            if tracker.enabled {
                input.disable();
                input.commit();
                tracker.enabled = false;
                tracker.sent = None;
            }
            return;
        };
        if !tracker.enabled {
            input.enable();
            tracker.enabled = true;
            tracker.sent = None;
        }
        let sent = tracker.sent.clone();
        let text_changed = sent.as_ref().is_none_or(|sent| {
            sent.surrounding_text != state.surrounding_text || sent.cursor != state.cursor || sent.anchor != state.anchor
        });
        let purpose_changed =
            sent.as_ref().is_none_or(|sent| sent.purpose != state.purpose || sent.hints != state.hints);
        let rectangle_changed = sent.as_ref().is_none_or(|sent| sent.cursor_rectangle != state.cursor_rectangle);
        // Every commit is a new state for the input method to work on.
        if !text_changed && !purpose_changed && !rectangle_changed {
            return;
        }
        if text_changed {
            input.set_surrounding_text(state.surrounding_text.clone(), state.cursor as i32, state.anchor as i32);
            input.set_text_change_cause(if tracker.input_method_cause {
                zwp_text_input_v3::ChangeCause::InputMethod
            } else {
                zwp_text_input_v3::ChangeCause::Other
            });
        }
        if purpose_changed {
            input.set_content_type(
                zwp_text_input_v3::ContentHint::from_bits_truncate(state.hints),
                wire_purpose(state.purpose),
            );
        }
        if rectangle_changed {
            let rect = state.cursor_rectangle;
            input.set_cursor_rectangle(
                rect.x.floor() as i32,
                rect.y.floor() as i32,
                rect.width.ceil() as i32,
                rect.height.ceil() as i32,
            );
        }
        input.commit();
        tracker.sent = Some(state);
        tracker.input_method_cause = false;
    }

    /// Asks the compositor to focus and raise the surface, through
    /// xdg-activation, with the last input.
    pub fn activate(&self, surface: &WlSurface, app_id: &str) {
        let Some(activation) = &self.globals.activation else { return };
        let (serial, focus) = {
            let state = self.state.borrow();
            (state.input_serial, state.keyboard_focus_surface.clone())
        };
        let token = activation.get_activation_token(&self.qh, ActivationData {
            activation: activation.clone(),
            surface: std::sync::Mutex::new(Some(surface.clone())),
            request: None,
        });
        if let (true, Some(seat)) = (serial != 0, &self.globals.seat) {
            token.set_serial(serial, seat);
        }
        if let Some(focus) = focus {
            token.set_surface(&focus);
        }
        if !app_id.is_empty() {
            token.set_app_id(app_id.to_owned());
        }
        token.commit();
        self.flush();
    }

    /// Focuses and raises the surface with a token another process was
    /// given for it.
    pub fn activate_with_token(&self, surface: &WlSurface, token: &str) {
        let Some(activation) = &self.globals.activation else { return };
        activation.activate(token.to_owned(), surface);
        self.flush();
    }

    /// A token for another process to activate its window with, from the
    /// last input on `surface`; `done` gets it, empty without xdg-activation.
    pub fn request_activation_token(&self, surface: Option<&WlSurface>, done: Box<dyn FnOnce(String)>) {
        let Some(activation) = &self.globals.activation else {
            done(String::new());
            return;
        };
        let id = self.next_key.get();
        self.next_key.set(id + 1);
        self.token_requests.borrow_mut().insert(id, done);
        let serial = self.state.borrow().input_serial;
        let token = activation.get_activation_token(&self.qh, ActivationData {
            activation: activation.clone(),
            surface: std::sync::Mutex::new(None),
            request: Some(id),
        });
        if let (true, Some(seat)) = (serial != 0, &self.globals.seat) {
            token.set_serial(serial, seat);
        }
        if let Some(surface) = surface {
            token.set_surface(surface);
        }
        token.commit();
        self.flush();
    }

    /// The toplevel's handle for another process's dialog to be parented
    /// to ("wayland:<handle>"), through xdg-foreign; empty without it.
    pub fn export_toplevel(&self, key: SurfaceKey, surface: &WlSurface, done: Box<dyn FnOnce(String)>) {
        let Some(exporter) = &self.globals.exporter else {
            done(String::new());
            return;
        };
        let mut exports = self.exports.borrow_mut();
        if let Some(export) = exports.iter_mut().find(|(surface_key, ..)| *surface_key == key) {
            match &export.2 {
                Some(handle) => {
                    let handle = handle.clone();
                    drop(exports);
                    done(handle);
                }
                None => export.3.push(done),
            }
            return;
        }
        let exported = exporter.export_toplevel(surface, &self.qh, key);
        exports.push((key, exported, None, vec![done]));
        drop(exports);
        self.flush();
    }

    /// Makes this program the owner of the selection; empty data gives it
    /// up.
    pub fn set_selection(&self, mode: ClipboardMode, data: &MimeData) {
        let serial = self.state.borrow().input_serial;
        match mode {
            ClipboardMode::Clipboard => {
                let (Some(manager), Some(device)) = (&self.globals.data_device_manager, self.state.borrow().data_device.clone())
                else {
                    return;
                };
                if let Some(old) = self.state.borrow_mut().clipboard.source.take() {
                    old.destroy();
                }
                if data.is_empty() {
                    device.set_selection(None, serial);
                } else {
                    let source_data = SourceData::from_mime_data(data);
                    let types = source_data.types();
                    let source = manager.create_data_source(&self.qh, source_data);
                    for mime in types {
                        source.offer(mime);
                    }
                    device.set_selection(Some(&source), serial);
                    self.state.borrow_mut().clipboard.source = Some(source);
                }
            }
            ClipboardMode::Selection => {
                let (Some(manager), Some(device)) =
                    (&self.globals.primary_selection_manager, self.state.borrow().primary_device.clone())
                else {
                    return;
                };
                if let Some(old) = self.state.borrow_mut().primary.source.take() {
                    old.destroy();
                }
                if data.is_empty() {
                    device.set_selection(None, serial);
                } else {
                    let source_data = SourceData::from_mime_data(data);
                    let types = source_data.types();
                    let source = manager.create_source(&self.qh, source_data);
                    for mime in types {
                        source.offer(mime);
                    }
                    device.set_selection(Some(&source), serial);
                    self.state.borrow_mut().primary.source = Some(source);
                }
            }
        }
        self.flush();
        crate::clipboard::Clipboard::emit_changed(mode);
    }

    /// The types the selection holds now: this program's own, or the
    /// offer's.
    pub fn selection_types(&self, mode: ClipboardMode) -> Vec<String> {
        let state = self.state.borrow();
        match mode {
            ClipboardMode::Clipboard => match (&state.clipboard.source, &state.clipboard.offer) {
                (Some(source), _) => source.data::<SourceData>().map(SourceData::types).unwrap_or_default(),
                (None, Some(offer)) => offer.data::<OfferData>().map(OfferData::types).unwrap_or_default(),
                (None, None) => Vec::new(),
            },
            ClipboardMode::Selection => match (&state.primary.source, &state.primary.offer) {
                (Some(source), _) => source.data::<SourceData>().map(SourceData::types).unwrap_or_default(),
                (None, Some(offer)) => offer.data::<OfferData>().map(OfferData::types).unwrap_or_default(),
                (None, None) => Vec::new(),
            },
        }
    }

    pub fn owns_selection(&self, mode: ClipboardMode) -> bool {
        let state = self.state.borrow();
        match mode {
            ClipboardMode::Clipboard => state.clipboard.source.is_some(),
            ClipboardMode::Selection => state.primary.source.is_some(),
        }
    }

    /// The selection's bytes in one type, from the loop; nothing when it
    /// holds no such type or the owner failed. Our own data needs no round
    /// trip through the compositor.
    pub fn request_selection(&self, mode: ClipboardMode, mime: &str, done: Box<dyn FnOnce(Option<Vec<u8>>)>) {
        enum Target {
            Own(Option<Vec<u8>>),
            Clipboard(WlDataOffer),
            Primary(ZwpPrimarySelectionOfferV1),
            Nothing,
        }
        let target = {
            let state = self.state.borrow();
            let own = |data: Option<&SourceData>| Target::Own(data.and_then(|data| data.bytes(mime)).map(<[u8]>::to_vec));
            let offered = |types: Vec<String>| types.iter().any(|offered| offered == mime);
            match mode {
                ClipboardMode::Clipboard => match (&state.clipboard.source, &state.clipboard.offer) {
                    (Some(source), _) => own(source.data::<SourceData>()),
                    (None, Some(offer)) if offered(offer.data::<OfferData>().map(OfferData::types).unwrap_or_default()) => {
                        Target::Clipboard(offer.clone())
                    }
                    _ => Target::Nothing,
                },
                ClipboardMode::Selection => match (&state.primary.source, &state.primary.offer) {
                    (Some(source), _) => own(source.data::<SourceData>()),
                    (None, Some(offer)) if offered(offer.data::<OfferData>().map(OfferData::types).unwrap_or_default()) => {
                        Target::Primary(offer.clone())
                    }
                    _ => Target::Nothing,
                },
            }
        };
        let (read_end, write_end) = match target {
            Target::Own(bytes) => {
                self.event_loop.post(move || done(bytes));
                return;
            }
            Target::Nothing => {
                self.event_loop.post(move || done(None));
                return;
            }
            _ => match pipe() {
                Some(ends) => ends,
                None => {
                    self.event_loop.post(move || done(None));
                    return;
                }
            },
        };
        match &target {
            Target::Clipboard(offer) => offer.receive(mime.to_owned(), write_end.as_fd()),
            Target::Primary(offer) => offer.receive(mime.to_owned(), write_end.as_fd()),
            _ => {}
        }
        drop(write_end);
        self.flush();
        read_from_pipe(&self.event_loop, read_end, done);
    }

    // Kept for the kit's text views: text only.

    /// Puts `text` in the primary selection, which a middle click pastes.
    pub fn set_primary_selection_text(&self, text: &str) {
        let mut data = MimeData::new();
        data.set_text(text);
        self.set_selection(ClipboardMode::Selection, &data);
    }

    /// Puts `text` on the clipboard.
    pub fn set_clipboard_text(&self, text: &str) {
        let mut data = MimeData::new();
        data.set_text(text);
        self.set_selection(ClipboardMode::Clipboard, &data);
    }

    /// Whether the clipboard holds text.
    pub fn clipboard_has_text(&self) -> bool {
        super::selection::text_mime_type(&self.selection_types(ClipboardMode::Clipboard)).is_some()
    }

    /// Reads the clipboard's text and hands it to `done`, later; nothing
    /// is handed over when it holds no text.
    pub fn clipboard_text(&self, done: impl FnOnce(String) + 'static) {
        self.selection_text(ClipboardMode::Clipboard, done);
    }

    /// Reads the primary selection's text and hands it to `done`, later;
    /// nothing is handed over when it holds no text.
    pub fn primary_selection_text(&self, done: impl FnOnce(String) + 'static) {
        self.selection_text(ClipboardMode::Selection, done);
    }

    fn selection_text(&self, mode: ClipboardMode, done: impl FnOnce(String) + 'static) {
        let Some(mime) = super::selection::text_mime_type(&self.selection_types(mode)) else { return };
        self.request_selection(mode, &mime, Box::new(move |bytes| {
            if let Some(bytes) = bytes {
                done(String::from_utf8_lossy(&bytes).into_owned());
            }
        }));
    }

    pub fn seat(&self) -> Option<&WlSeat> {
        self.globals.seat.as_ref()
    }

    pub fn modifiers(&self) -> Modifiers {
        self.state.borrow().keys.modifiers()
    }

    /// The pointer's look over `surface`. Only the surface the pointer is in
    /// sets it: a popup's look doesn't reach its parent under the pointer.
    pub fn set_cursor_shape(&self, surface: SurfaceKey, shape: CursorShape) {
        let state = self.state.borrow();
        if state.pointer_focus != Some(surface) {
            return;
        }
        // No surface hides the pointer over the window.
        if shape == CursorShape::Blank {
            if let Some(pointer) = &state.pointer {
                pointer.set_cursor(state.enter_serial, None, 0, 0);
            }
            return;
        }
        if shape == CursorShape::Image {
            return;
        }
        if let Some(device) = &state.cursor_device {
            device.set_shape(state.enter_serial, wire_shape(shape));
        }
    }

    /// The pointer shows `pixels` (premultiplied ARGB, `width` × `height`
    /// device pixels at `scale` per point) over `surface`, its hot spot
    /// `hot` points from the top left.
    pub fn set_cursor_image(&self, surface: SurfaceKey, pixels: &[u8], width: i32, height: i32, scale: i32, hot: PointF) {
        let (pointer, serial) = {
            let state = self.state.borrow();
            if state.pointer_focus != Some(surface) {
                return;
            }
            let Some(pointer) = state.pointer.clone() else { return };
            (pointer, state.enter_serial)
        };
        let Some(shm) = &self.globals.shm else { return };
        if width <= 0 || height <= 0 {
            return;
        }
        let stride = width as usize * 4;
        let size = stride * height as usize;
        if pixels.len() < size {
            return;
        }
        // SAFETY: a new memory file, owned at once.
        let fd = unsafe { libc::memfd_create(c"danphe-cursor".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return;
        }
        // SAFETY: memfd_create just made it.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let mut file = std::fs::File::from(fd);
        if std::io::Write::write_all(&mut file, &pixels[..size]).is_err() {
            return;
        }
        let fd = OwnedFd::from(file);
        let pool: WlShmPool = shm.create_pool(fd.as_fd(), size as i32, &self.qh, ());
        let buffer = pool.create_buffer(0, width, height, stride as i32, wl_shm::Format::Argb8888, &self.qh, ());
        pool.destroy();
        drop(fd);
        let mut image = self.cursor_image.borrow_mut();
        let (cursor_surface, old) = image.get_or_insert_with(|| (self.globals.compositor.create_surface(&self.qh, 0), None));
        cursor_surface.set_buffer_scale(scale.max(1));
        cursor_surface.attach(Some(&buffer), 0, 0);
        cursor_surface.damage_buffer(0, 0, width, height);
        cursor_surface.commit();
        // The surface keeps its buffer until the next one is attached.
        if let Some(old) = old.replace(buffer) {
            old.destroy();
        }
        pointer.set_cursor(serial, Some(cursor_surface), hot.x.round() as i32, hot.y.round() as i32);
    }

    pub fn flush(&self) {
        if let Err(error) = self.connection.flush() {
            if !matches!(error, wayland_client::backend::WaylandError::Io(ref e) if e.kind() == std::io::ErrorKind::WouldBlock) {
                self.connection_lost(&error.to_string());
            }
        }
    }

    pub fn roundtrip(&self) -> Result<(), String> {
        let mut queue = self.queue.borrow_mut();
        let mut state = self.state.borrow_mut();
        queue.roundtrip(&mut state).map_err(|e| format!("compositor round trip: {e}"))?;
        drop(state);
        drop(queue);
        self.deliver();
        Ok(())
    }

    fn read_and_dispatch(&self) {
        if self.lost.get() {
            return;
        }
        let guard = self.queue.borrow().prepare_read();
        if let Some(guard) = guard {
            if let Err(error) = guard.read() {
                if !matches!(error, wayland_client::backend::WaylandError::Io(ref e) if e.kind() == std::io::ErrorKind::WouldBlock)
                {
                    self.connection_lost(&error.to_string());
                    return;
                }
            }
        }
        self.dispatch_queued();
    }

    fn dispatch_queued(&self) {
        if self.lost.get() {
            return;
        }
        let result = {
            let mut queue = self.queue.borrow_mut();
            let mut state = self.state.borrow_mut();
            queue.dispatch_pending(&mut state)
        };
        if let Err(error) = result {
            self.connection_lost(&error.to_string());
            return;
        }
        self.deliver();
    }

    // The descriptor of a closed connection stays readable for good: the
    // loop stops watching it, so the loss is reported once, and is asked to
    // end.
    fn connection_lost(&self, why: &str) {
        if self.lost.replace(true) {
            return;
        }
        if let Some(watch) = self.watch.take() {
            self.event_loop.unwatch(watch);
        }
        eprintln!("Lost the Wayland connection: {why}");
        self.event_loop.quit(1);
    }

    // Hands the recorded events to their surfaces, outside the dispatch.
    fn deliver(&self) {
        let (events, key_changes, repeat_stopped, writes, selection_changes, outputs_changed) = {
            let mut state = self.state.borrow_mut();
            let outputs_changed = std::mem::take(&mut state.outputs_changed);
            (
                std::mem::take(&mut state.events),
                std::mem::take(&mut state.key_changes),
                std::mem::take(&mut state.repeat_stopped),
                std::mem::take(&mut state.pending_writes),
                std::mem::take(&mut state.selection_changes),
                outputs_changed,
            )
        };
        let syncs_done = std::mem::take(&mut self.state.borrow_mut().syncs_done);
        let tokens_done = std::mem::take(&mut self.state.borrow_mut().tokens_done);
        let exported = std::mem::take(&mut self.state.borrow_mut().exported);
        let drag_events = std::mem::take(&mut self.state.borrow_mut().drag_events);
        let drag_source_events = std::mem::take(&mut self.state.borrow_mut().drag_source_events);
        for (fd, bytes) in writes {
            write_to_pipe(&self.event_loop, fd, bytes);
        }
        if repeat_stopped {
            self.stop_repeat();
        }
        for (evdev, pressed) in key_changes {
            if pressed {
                self.start_repeat(evdev);
            } else if self.repeat.borrow().as_ref().is_some_and(|(key, _)| *key == evdev) {
                self.stop_repeat();
            }
        }
        for (key, event) in events {
            match event {
                SurfaceEvent::TextInputEnter => {
                    {
                        let mut tracker = self.text_input.borrow_mut();
                        tracker.entered = Some(key);
                        tracker.enabled = false;
                        tracker.sent = None;
                    }
                    self.apply_text_input();
                    continue;
                }
                // Requests until the next enter are ignored, so it is
                // disabled implicitly.
                SurfaceEvent::TextInputLeave => {
                    let mut tracker = self.text_input.borrow_mut();
                    tracker.entered = None;
                    tracker.enabled = false;
                    tracker.sent = None;
                    continue;
                }
                SurfaceEvent::TextInputDone(text) => {
                    let entered = {
                        let mut tracker = self.text_input.borrow_mut();
                        match (tracker.entered, tracker.enabled) {
                            (Some(entered), true) => {
                                tracker.input_method_cause = true;
                                Some(entered)
                            }
                            _ => None,
                        }
                    };
                    let handler = entered.and_then(|entered| self.handlers.borrow().get(&entered).and_then(Weak::upgrade));
                    if let Some(handler) = handler {
                        handler.surface_event(SurfaceEvent::TextInput(text));
                    }
                    continue;
                }
                _ => {}
            }
            if matches!(event, SurfaceEvent::KeyboardLeave) {
                self.stop_repeat();
            }
            let handler = self.handlers.borrow().get(&key).and_then(Weak::upgrade);
            if let Some(handler) = handler {
                handler.surface_event(event);
            }
        }
        for mode in selection_changes {
            crate::clipboard::Clipboard::emit_changed(mode);
        }
        for event in drag_source_events {
            self.drag_source_event(event);
        }
        for event in drag_events {
            self.drag_event(event);
        }
        for (key, handle) in exported {
            let waiting = {
                let mut exports = self.exports.borrow_mut();
                let Some(export) = exports.iter_mut().find(|(surface, ..)| *surface == key) else { continue };
                export.2 = Some(handle.clone());
                std::mem::take(&mut export.3)
            };
            for done in waiting {
                done(handle.clone());
            }
        }
        if outputs_changed {
            self.outputs_changed.fire();
        }
        for id in syncs_done {
            let done = self.syncs.borrow_mut().remove(&id);
            if let Some(done) = done {
                done();
            }
        }
        for (id, token) in tokens_done {
            let done = self.token_requests.borrow_mut().remove(&id);
            if let Some(done) = done {
                done(token);
            }
        }
    }

    fn handler(&self, key: Option<SurfaceKey>) -> Option<Rc<dyn SurfaceHandler>> {
        key.and_then(|key| self.handlers.borrow().get(&key).and_then(Weak::upgrade))
    }

    fn drag_event(&self, event: DragWire) {
        match event {
            DragWire::Enter { serial, surface, point, offer } => {
                self.end_target();
                let Some(offer) = offer else { return };
                let types = offer.data::<OfferData>().map(OfferData::types).unwrap_or_default();
                let local = self.drag.borrow().as_ref().map(|run| run.drag.clone());
                let offer = Rc::new(WaylandDropOffer { connection: self.this.clone(), offer, types, local });
                {
                    let mut state = self.drop_state.borrow_mut();
                    state.offer = Some(offer.clone());
                    state.serial = serial;
                    state.surface = surface;
                    state.accepted = false;
                    state.accepted_action = !0;
                }
                let modifiers = self.modifiers();
                let action = self.handler(surface).map_or(0, |handler| handler.drag_enter(point, offer, modifiers));
                self.update_target(action);
            }
            DragWire::Motion(point) => {
                let (has_offer, surface) = {
                    let state = self.drop_state.borrow();
                    (state.offer.is_some(), state.surface)
                };
                let Some(handler) = self.handler(surface).filter(|_| has_offer) else { return };
                let action = handler.drag_motion(point, self.modifiers());
                self.update_target(action);
            }
            DragWire::Leave => {
                let surface = self.drop_state.borrow_mut().surface.take();
                if let Some(handler) = self.handler(surface) {
                    handler.drag_leave();
                }
                self.end_target();
            }
            DragWire::Drop => {
                let (offer, surface, accepted) = {
                    let mut state = self.drop_state.borrow_mut();
                    (state.offer.clone(), state.surface.take(), state.accepted)
                };
                // Kept alive through the handler, which may read from it.
                let Some(offer) = offer else { return };
                let handler = self.handler(surface).filter(|_| accepted);
                let mut action = handler.map_or(0, |handler| SurfaceHandler::drop(&*handler));
                action = crate::window::finished_drop_action(action, offer.source_actions());
                if action != 0 && offer.offer.version() >= 3 {
                    // The source hears the final action, the one picked
                    // after an ask included.
                    if action != offer.action() {
                        let action = wayland_client::protocol::wl_data_device_manager::DndAction::from_bits_truncate(action);
                        offer.offer.set_actions(action, action);
                    }
                    offer.offer.finish();
                }
                self.end_target();
                self.flush();
            }
        }
    }

    // Tells the compositor what the target window takes.
    fn update_target(&self, answer: u32) {
        let mut state = self.drop_state.borrow_mut();
        let Some(offer) = state.offer.clone() else { return };
        let (accepted, preferred) = target_actions(answer, offer.source_actions());
        let target = drop_actions(accepted, preferred);
        if target == state.accepted_action {
            return;
        }
        state.accepted_action = target;
        state.accepted = accepted != 0;
        let mime = (state.accepted && !offer.types.is_empty()).then(|| offer.types[0].clone());
        offer.offer.accept(state.serial, mime);
        if offer.offer.version() >= 3 {
            offer.offer.set_actions(
                wayland_client::protocol::wl_data_device_manager::DndAction::from_bits_truncate(accepted),
                wayland_client::protocol::wl_data_device_manager::DndAction::from_bits_truncate(preferred),
            );
        }
        drop(state);
        self.flush();
    }

    // Lets go of the offer; one still read keeps it for its reader.
    fn end_target(&self) {
        let mut state = self.drop_state.borrow_mut();
        state.offer = None;
        state.accepted = false;
        state.accepted_action = 0;
    }

    /// Starts a drag from the last button press on `origin`; `attached` is
    /// a toplevel the compositor moves with the pointer. False when a drag
    /// already runs or the compositor takes none.
    pub fn start_drag(&self, origin: &super::toplevel::Toplevel, mut source: DragSource, attached: Option<&super::toplevel::Toplevel>) -> bool {
        if self.drag.borrow().is_some() {
            return false;
        }
        let (Some(manager), Some(device)) = (&self.globals.data_device_manager, self.state.borrow().data_device.clone()) else {
            return false;
        };
        let on_finished = source.on_finished.take();
        let on_ended = source.on_ended.take();
        let wire = manager.create_data_source(&self.qh, SourceData { entries: Vec::new(), drag: true });
        for mime in &source.mime_types {
            wire.offer(mime.clone());
        }
        if wire.version() >= 3 {
            wire.set_actions(wayland_client::protocol::wl_data_device_manager::DndAction::from_bits_truncate(source.actions));
        }
        let mut toplevel_drag = None;
        if let (Some(attached), Some(manager)) = (attached.and_then(|shell| shell.xdg_toplevel()), &self.globals.toplevel_drag_manager) {
            let drag = manager.get_xdg_toplevel_drag(&wire, &self.qh, ());
            drag.attach(attached, source.attached_offset.x.round() as i32, source.attached_offset.y.round() as i32);
            toplevel_drag = Some(drag);
        }
        let icon = self.drag_icon(&source);
        device.start_drag(Some(&wire), origin.surface(), icon.as_ref().map(|(surface, _)| surface), self.button_serial());
        let icon = icon.map(|(surface, buffer)| {
            let scale = if source.icon_scale > 0.0 { source.icon_scale } else { 1.0 };
            let (width, height) = (source.icon.width(), source.icon.height());
            // Kept with the surface: destroying it would drop the destination.
            let viewport = self.globals.viewporter.as_ref().map(|viewporter| {
                let viewport = viewporter.get_viewport(&surface, &self.qh, ());
                viewport.set_destination(
                    ((f64::from(width) / scale).round() as i32).max(1),
                    ((f64::from(height) / scale).round() as i32).max(1),
                );
                viewport
            });
            // The hot spot sits under the pointer.
            surface.attach(Some(&buffer), -(source.hot_spot.x.round() as i32), -(source.hot_spot.y.round() as i32));
            surface.damage_buffer(0, 0, width, height);
            surface.commit();
            (surface, viewport, buffer)
        });
        *self.drag.borrow_mut() = Some(DragRun {
            source: wire,
            drag: Rc::new(source),
            on_finished,
            on_ended,
            toplevel_drag,
            icon,
            action: 0,
            drop_performed: false,
        });
        self.flush();
        true
    }

    // The drag's icon as a surface with its buffer; none without one.
    fn drag_icon(&self, source: &DragSource) -> Option<(WlSurface, WlBuffer)> {
        let shm = self.globals.shm.as_ref()?;
        if source.icon.is_null() {
            return None;
        }
        let pixels = source.icon.converted(crate::bitmap::Format::Argb32Premultiplied);
        let (width, height) = (pixels.width(), pixels.height());
        let stride = width as usize * 4;
        let size = stride * height as usize;
        // SAFETY: a new memory file, owned at once.
        let fd = unsafe { libc::memfd_create(c"danphe-drag-icon".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        // SAFETY: memfd_create just made it.
        let mut file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
        for y in 0..height {
            std::io::Write::write_all(&mut file, &pixels.const_scan_line(y)[..stride]).ok()?;
        }
        let fd = OwnedFd::from(file);
        let pool: WlShmPool = shm.create_pool(fd.as_fd(), size as i32, &self.qh, ());
        let buffer = pool.create_buffer(0, width, height, stride as i32, wl_shm::Format::Argb8888, &self.qh, ());
        pool.destroy();
        let surface = self.globals.compositor.create_surface(&self.qh, 0);
        Some((surface, buffer))
    }

    fn drag_source_event(&self, event: DragSourceWire) {
        match event {
            DragSourceWire::Send(mime, fd) => {
                let drag = self.drag.borrow().as_ref().map(|run| run.drag.clone());
                let Some(drag) = drag else { return };
                if !drag.mime_types.iter().any(|offered| *offered == mime) {
                    return;
                }
                let Some(data) = &drag.data else { return };
                write_to_pipe(&self.event_loop, fd, data(&mime));
            }
            DragSourceWire::Cancelled => self.end_source(NO_ACTION),
            DragSourceWire::DropPerformed => {
                if let Some(run) = self.drag.borrow_mut().as_mut() {
                    run.drop_performed = true;
                }
            }
            DragSourceWire::Finished => {
                let action = self.drag.borrow().as_ref().map_or(NO_ACTION, |run| run.action);
                self.end_source(action);
            }
            DragSourceWire::Action(action) => {
                if let Some(run) = self.drag.borrow_mut().as_mut() {
                    run.action = action;
                }
            }
        }
    }

    fn end_source(&self, action: DropAction) {
        let Some(run) = self.drag.borrow_mut().take() else { return };
        if let Some(drag) = &run.toplevel_drag {
            drag.destroy();
        }
        run.source.destroy();
        if let Some((surface, viewport, buffer)) = &run.icon {
            if let Some(viewport) = viewport {
                viewport.destroy();
            }
            surface.destroy();
            buffer.destroy();
        }
        self.flush();
        // A cancel after the release is a drop nothing took.
        if let Some(ended) = run.on_ended {
            ended(action, run.drop_performed);
        } else if let Some(finished) = run.on_finished {
            finished(action);
        }
    }

    fn start_repeat(&self, evdev: u32) {
        self.stop_repeat();
        let (rate, delay) = {
            let state = self.state.borrow();
            if !state.keys.repeats(evdev) {
                return;
            }
            (state.keys.repeat_rate, state.keys.repeat_delay)
        };
        if rate <= 0 {
            return;
        }
        let weak = self.this.clone();
        let interval = Duration::from_nanos(1_000_000_000 / rate as u64);
        let timer = self.event_loop.start_timer(Duration::from_millis(delay.max(0) as u64), false, move || {
            let Some(this) = weak.upgrade() else { return };
            this.repeat_key(evdev);
            let weak = Rc::downgrade(&this);
            let timer = this.event_loop.start_timer(interval, true, move || {
                if let Some(this) = weak.upgrade() {
                    this.repeat_key(evdev);
                }
            });
            *this.repeat.borrow_mut() = Some((evdev, timer));
        });
        *self.repeat.borrow_mut() = Some((evdev, timer));
    }

    fn stop_repeat(&self) {
        if let Some((_, timer)) = self.repeat.borrow_mut().take() {
            self.event_loop.stop_timer(timer);
        }
    }

    fn repeat_key(&self, evdev: u32) {
        let (focus, event) = {
            let mut state = self.state.borrow_mut();
            let Some(focus) = state.keyboard_focus else { return };
            (focus, state.keys.translate(evdev, false))
        };
        let Some(mut event) = event else { return };
        event.repeat = true;
        let handler = self.handlers.borrow().get(&focus).and_then(Weak::upgrade);
        if let Some(handler) = handler {
            handler.surface_event(SurfaceEvent::Key { event, pressed: true });
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(watch) = self.watch.take() {
            self.event_loop.unwatch(watch);
        }
        self.stop_repeat();
    }
}

fn pipe() -> Option<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    // SAFETY: a plain system call filling the array.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
        return None;
    }
    // SAFETY: pipe2 just made both descriptors, now owned here.
    Some(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

// Binds the globals the kit uses, in the order the compositor announced
// them, each at the lower of its version and the one the kit speaks; the
// outputs come back apart.
fn bind_globals(list: &GlobalList, qh: &QueueHandle<State>) -> Result<(Globals, Vec<Output>), String> {
    let announced: Vec<(u32, String, u32)> = list.contents().with_list(|globals| {
        globals.iter().map(|global| (global.name, global.interface.clone(), global.version)).collect()
    });
    let registry = list.registry();
    let mut compositor = None;
    let mut subcompositor = None;
    let mut shm = None;
    let mut wm_base = None;
    let mut viewporter = None;
    let mut fractional_scale = None;
    let mut presentation = None;
    let mut cursor_shape = None;
    let mut pointer_gestures = None;
    let mut data_device_manager = None;
    let mut primary_selection_manager = None;
    let mut text_input_manager = None;
    let mut exporter = None;
    let mut importer = None;
    let mut activation = None;
    let mut dialog = None;
    let mut blur = None;
    let mut window_hints = None;
    let mut window_placement = None;
    let mut output_manager: Option<ZxdgOutputManagerV1> = None;
    let mut status_items = None;
    let mut main_menu = None;
    let mut shell = None;
    let mut toplevel_drag_manager = None;
    let mut seat = None;
    let mut outputs: Vec<Output> = Vec::new();
    for (name, interface, version) in announced {
        let at = |wanted: u32| version.min(wanted);
        match interface.as_str() {
            "wl_compositor" => compositor = Some(registry.bind::<WlCompositor, _, _>(name, at(4), qh, ())),
            "wl_subcompositor" => subcompositor = Some(registry.bind::<WlSubcompositor, _, _>(name, at(1), qh, ())),
            "xdg_wm_base" => wm_base = Some(registry.bind::<XdgWmBase, _, _>(name, at(5), qh, ())),
            "wp_viewporter" => viewporter = Some(registry.bind::<WpViewporter, _, _>(name, at(1), qh, ())),
            "wp_fractional_scale_manager_v1" => {
                fractional_scale = Some(registry.bind::<WpFractionalScaleManagerV1, _, _>(name, at(1), qh, ()))
            }
            "wp_presentation" => presentation = Some(registry.bind::<WpPresentation, _, _>(name, at(1), qh, ())),
            "wp_cursor_shape_manager_v1" => {
                cursor_shape = Some(registry.bind::<WpCursorShapeManagerV1, _, _>(name, at(1), qh, ()))
            }
            // Holds came with version 3.
            "zwp_pointer_gestures_v1" if version >= 3 => {
                pointer_gestures = Some(registry.bind::<ZwpPointerGesturesV1, _, _>(name, at(3), qh, ()))
            }
            "wl_data_device_manager" => {
                data_device_manager = Some(registry.bind::<WlDataDeviceManager, _, _>(name, at(3), qh, ()))
            }
            "zwp_primary_selection_device_manager_v1" => {
                primary_selection_manager =
                    Some(registry.bind::<ZwpPrimarySelectionDeviceManagerV1, _, _>(name, at(1), qh, ()))
            }
            "zwp_text_input_manager_v3" => {
                text_input_manager = Some(registry.bind::<ZwpTextInputManagerV3, _, _>(name, at(1), qh, ()))
            }
            "zxdg_exporter_v2" => exporter = Some(registry.bind::<ZxdgExporterV2, _, _>(name, at(1), qh, ())),
            "zxdg_importer_v2" => importer = Some(registry.bind::<ZxdgImporterV2, _, _>(name, at(1), qh, ())),
            "xdg_activation_v1" => activation = Some(registry.bind::<XdgActivationV1, _, _>(name, at(1), qh, ())),
            "xdg_wm_dialog_v1" => dialog = Some(registry.bind::<XdgWmDialogV1, _, _>(name, at(1), qh, ())),
            "danphe_surface_blur_v1" => blur = Some(registry.bind::<DanpheSurfaceBlurV1, _, _>(name, at(1), qh, ())),
            "danphe_window_hints_v1" => {
                window_hints = Some(registry.bind::<DanpheWindowHintsV1, _, _>(name, at(1), qh, ()))
            }
            "danphe_window_placement_v1" => {
                window_placement = Some(registry.bind::<DanpheWindowPlacementV1, _, _>(name, at(1), qh, ()))
            }
            "zxdg_output_manager_v1" => {
                let manager = registry.bind::<ZxdgOutputManagerV1, _, _>(name, at(3), qh, ());
                for output in &mut outputs {
                    if output.xdg.is_none() {
                        output.xdg = Some(manager.get_xdg_output(&output.output, qh, ()));
                    }
                }
                output_manager = Some(manager);
            }
            "wl_output" => {
                let output = registry.bind::<WlOutput, _, _>(name, at(3), qh, ());
                let xdg = output_manager.as_ref().map(|manager| manager.get_xdg_output(&output, qh, ()));
                outputs.push(Output {
                    global: name,
                    output,
                    xdg,
                    name: String::new(),
                    position: PointF::default(),
                    logical: SizeF::default(),
                    mode: (0, 0),
                });
            }
            "danphe_status_item_manager_v1" => {
                status_items = Some(registry.bind::<DanpheStatusItemManagerV1, _, _>(name, at(1), qh, ()))
            }
            "danphe_main_menu_manager_v1" => {
                main_menu = Some(registry.bind::<DanpheMainMenuManagerV1, _, _>(name, at(1), qh, ()))
            }
            "danphe_shell_v1" => shell = Some(registry.bind::<DanpheShellV1, _, _>(name, at(1), qh, ())),
            "wl_shm" => shm = Some(registry.bind::<WlShm, _, _>(name, at(1), qh, ())),
            "xdg_toplevel_drag_manager_v1" => {
                toplevel_drag_manager = Some(registry.bind::<XdgToplevelDragManagerV1, _, _>(name, at(1), qh, ()))
            }
            "wl_seat" if seat.is_none() => seat = Some(registry.bind::<WlSeat, _, _>(name, at(8), qh, ())),
            _ => {}
        }
    }
    let globals = Globals {
        compositor: compositor.ok_or("the compositor lacks a required global")?,
        subcompositor,
        shm,
        wm_base: wm_base.ok_or("the compositor lacks a required global")?,
        viewporter,
        fractional_scale,
        presentation,
        cursor_shape,
        pointer_gestures,
        blur,
        window_hints,
        window_placement,
        main_menu,
        status_items,
        shell,
        data_device_manager,
        dialog,
        seat,
        activation,
        exporter,
        importer,
        text_input_manager,
        primary_selection_manager,
        output_manager,
        toplevel_drag_manager,
    };
    Ok((globals, outputs))
}

/// The scale a new window expects from the outputs' scales, each with
/// whether it is the primary output: the primary one's, else the first's,
/// else 1.
pub fn expected_scale(outputs: &[(f64, bool)]) -> f64 {
    let Some(&(first, _)) = outputs.first() else { return 1.0 };
    outputs.iter().filter(|(_, primary)| *primary).map(|(scale, _)| *scale).last().unwrap_or(first)
}

impl Output {
    /// Device pixels per logical pixel: the current mode over the logical
    /// size, either side whichever way the output is turned, rounded back to
    /// the 120ths fractional scales come in; 1 until both are known.
    fn device_scale(&self) -> f64 {
        let logical = self.logical.width.max(self.logical.height);
        if logical > 0.0 && self.mode.0 > 0 {
            (f64::from(self.mode.0.max(self.mode.1)) / logical * 120.0).round() / 120.0
        } else {
            1.0
        }
    }
}

fn wire_purpose(purpose: TextPurpose) -> zwp_text_input_v3::ContentPurpose {
    use zwp_text_input_v3::ContentPurpose;
    match purpose {
        TextPurpose::Password => ContentPurpose::Password,
        TextPurpose::Number => ContentPurpose::Number,
        TextPurpose::Email => ContentPurpose::Email,
        TextPurpose::Url => ContentPurpose::Url,
        TextPurpose::Digits => ContentPurpose::Digits,
        TextPurpose::Normal => ContentPurpose::Normal,
    }
}

fn wire_shape(shape: CursorShape) -> wp_cursor_shape_device_v1::Shape {
    use wp_cursor_shape_device_v1::Shape;
    match shape {
        CursorShape::Default | CursorShape::Blank | CursorShape::Image => Shape::Default,
        CursorShape::Pointer => Shape::Pointer,
        CursorShape::Text => Shape::Text,
        CursorShape::Move => Shape::Move,
        CursorShape::Grab => Shape::Grab,
        CursorShape::Grabbing => Shape::Grabbing,
        CursorShape::NotAllowed => Shape::NotAllowed,
        CursorShape::ResizeHorizontal => Shape::EwResize,
        CursorShape::ResizeVertical => Shape::NsResize,
        CursorShape::Crosshair => Shape::Crosshair,
        CursorShape::Wait => Shape::Wait,
        CursorShape::Progress => Shape::Progress,
        CursorShape::ContextMenu => Shape::ContextMenu,
        CursorShape::Help => Shape::Help,
        CursorShape::Cell => Shape::Cell,
        CursorShape::VerticalText => Shape::VerticalText,
        CursorShape::Alias => Shape::Alias,
        CursorShape::Copy => Shape::Copy,
        CursorShape::NoDrop => Shape::NoDrop,
        CursorShape::AllScroll => Shape::AllScroll,
        CursorShape::ColumnResize => Shape::ColResize,
        CursorShape::RowResize => Shape::RowResize,
        CursorShape::ResizeNorth => Shape::NResize,
        CursorShape::ResizeEast => Shape::EResize,
        CursorShape::ResizeSouth => Shape::SResize,
        CursorShape::ResizeWest => Shape::WResize,
        CursorShape::ResizeNorthEast => Shape::NeResize,
        CursorShape::ResizeNorthWest => Shape::NwResize,
        CursorShape::ResizeSouthEast => Shape::SeResize,
        CursorShape::ResizeSouthWest => Shape::SwResize,
        CursorShape::ResizeNorthEastSouthWest => Shape::NeswResize,
        CursorShape::ResizeNorthWestSouthEast => Shape::NwseResize,
        CursorShape::ZoomIn => Shape::ZoomIn,
        CursorShape::ZoomOut => Shape::ZoomOut,
    }
}

fn surface_key(surface: &WlSurface) -> Option<SurfaceKey> {
    surface.data::<SurfaceKey>().copied().filter(|key| *key != 0)
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        _: &WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        // Outputs going away are let go; new globals are not followed yet.
        if let wl_registry::Event::GlobalRemove { name } = event {
            let before = state.outputs.len();
            state.outputs.retain(|output| {
                if output.global != name {
                    return true;
                }
                if let Some(xdg) = &output.xdg {
                    xdg.destroy();
                }
                if output.output.version() >= 3 {
                    output.output.release();
                }
                false
            });
            if state.outputs.len() != before {
                state.outputs_changed = true;
            }
        }
    }
}

impl Dispatch<XdgWmBase, ()> for State {
    fn event(_: &mut Self, wm_base: &XdgWmBase, event: xdg_wm_base::Event, _: &(), _: &WlConnection, _: &QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<WlSurface, SurfaceKey> for State {
    fn event(state: &mut Self, _: &WlSurface, event: wl_surface::Event, key: &SurfaceKey, _: &WlConnection, _: &QueueHandle<Self>) {
        // Which outputs the surface is on, for their sizes; the fractional
        // scale says the rest.
        match event {
            wl_surface::Event::Enter { output } => state.surface_outputs.entry(*key).or_default().push(output.id()),
            wl_surface::Event::Leave { output } => {
                if let Some(outputs) = state.surface_outputs.get_mut(key) {
                    outputs.retain(|id| *id != output.id());
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, ()> for State {
    fn event(state: &mut Self, proxy: &WlOutput, event: wl_output::Event, _: &(), _: &WlConnection, _: &QueueHandle<Self>) {
        // wl_output.done closes every update, xdg_output's included from
        // its version 3 on.
        if let wl_output::Event::Done = event {
            state.outputs_changed = true;
            return;
        }
        let Some(output) = state.outputs.iter_mut().find(|output| output.output == *proxy) else { return };
        match event {
            wl_output::Event::Mode { flags: WEnum::Value(flags), width, height, .. }
                if flags.contains(wl_output::Mode::Current) =>
            {
                output.mode = (width, height);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, ()> for State {
    fn event(state: &mut Self, proxy: &ZxdgOutputV1, event: zxdg_output_v1::Event, _: &(), _: &WlConnection, _: &QueueHandle<Self>) {
        // Below version 3 only, where wl_output.done may not follow.
        if let zxdg_output_v1::Event::Done = event {
            if proxy.version() < 3 {
                state.outputs_changed = true;
            }
            return;
        }
        let Some(output) = state.outputs.iter_mut().find(|output| output.xdg.as_ref() == Some(proxy)) else { return };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => output.position = PointF::new(f64::from(x), f64::from(y)),
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                output.logical = SizeF::new(f64::from(width), f64::from(height));
            }
            zxdg_output_v1::Event::Name { name } => output.name = name,
            _ => {}
        }
    }
}

impl Dispatch<XdgPopup, SurfaceKey> for State {
    fn event(state: &mut Self, _: &XdgPopup, event: xdg_popup::Event, key: &SurfaceKey, _: &WlConnection, _: &QueueHandle<Self>) {
        match event {
            // A popup is as active as the window the keyboard is with.
            xdg_popup::Event::Configure { width, height, .. } => {
                let states = WindowStates { activated: true, ..WindowStates::default() };
                state.toplevel_pending.insert(*key, (width, height, states));
            }
            xdg_popup::Event::PopupDone => state.events.push((*key, SurfaceEvent::CloseRequested)),
            _ => {}
        }
    }
}

impl Dispatch<XdgSurface, SurfaceKey> for State {
    fn event(state: &mut Self, _: &XdgSurface, event: xdg_surface::Event, key: &SurfaceKey, _: &WlConnection, _: &QueueHandle<Self>) {
        // Acked with the buffer that answers it.
        if let xdg_surface::Event::Configure { serial } = event {
            let (width, height, states) = state.toplevel_pending.get(key).copied().unwrap_or_default();
            state.events.push((*key, SurfaceEvent::ConfigureSerial(serial)));
            state.events.push((*key, SurfaceEvent::Configure { width, height, states }));
        }
    }
}

impl Dispatch<XdgToplevel, SurfaceKey> for State {
    fn event(state: &mut Self, _: &XdgToplevel, event: xdg_toplevel::Event, key: &SurfaceKey, _: &WlConnection, _: &QueueHandle<Self>) {
        match event {
            xdg_toplevel::Event::Configure { width, height, states: raw } => {
                let mut states = WindowStates::default();
                for chunk in raw.chunks_exact(4) {
                    let value = u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    match xdg_toplevel::State::try_from(value) {
                        Ok(xdg_toplevel::State::Maximized) => states.maximized = true,
                        Ok(xdg_toplevel::State::Fullscreen) => states.fullscreen = true,
                        Ok(xdg_toplevel::State::Activated) => states.activated = true,
                        Ok(
                            xdg_toplevel::State::TiledLeft
                            | xdg_toplevel::State::TiledRight
                            | xdg_toplevel::State::TiledTop
                            | xdg_toplevel::State::TiledBottom,
                        ) => states.tiled = true,
                        _ => {}
                    }
                }
                state.toplevel_pending.insert(*key, (width, height, states));
            }
            xdg_toplevel::Event::Close => state.events.push((*key, SurfaceEvent::CloseRequested)),
            xdg_toplevel::Event::ConfigureBounds { width, height } => {
                state.events.push((*key, SurfaceEvent::ConfigureBounds { width, height }));
            }
            _ => {}
        }
    }
}

impl Dispatch<WlCallback, SyncToken> for State {
    fn event(state: &mut Self, _: &WlCallback, event: wl_callback::Event, token: &SyncToken, _: &WlConnection, _: &QueueHandle<Self>) {
        if let wl_callback::Event::Done { .. } = event {
            state.syncs_done.push(token.0);
        }
    }
}

impl Dispatch<WlCallback, SurfaceKey> for State {
    fn event(state: &mut Self, _: &WlCallback, event: wl_callback::Event, key: &SurfaceKey, _: &WlConnection, _: &QueueHandle<Self>) {
        if let wl_callback::Event::Done { .. } = event {
            state.events.push((*key, SurfaceEvent::FrameDone));
        }
    }
}

impl Dispatch<WpPresentationFeedback, SurfaceKey> for State {
    fn event(
        state: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        key: &SurfaceKey,
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wp_presentation_feedback::Event::Presented { tv_sec_hi, tv_sec_lo, tv_nsec, refresh, .. } => {
                let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                let timestamp_ns = seconds * 1_000_000_000 + u64::from(tv_nsec);
                state.events.push((*key, SurfaceEvent::Presented { timestamp_ns, refresh_ns: refresh }));
            }
            wp_presentation_feedback::Event::Discarded => state.events.push((*key, SurfaceEvent::Discarded)),
            _ => {}
        }
    }
}

impl Dispatch<WpFractionalScaleV1, SurfaceKey> for State {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        key: &SurfaceKey,
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            state.events.push((*key, SurfaceEvent::Scale(f64::from(scale) / 120.0)));
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(state: &mut Self, seat: &WlSeat, event: wl_seat::Event, _: &(), _: &WlConnection, qh: &QueueHandle<Self>) {
        let wl_seat::Event::Capabilities { capabilities: WEnum::Value(capabilities) } = event else {
            return;
        };
        if capabilities.contains(wl_seat::Capability::Pointer) {
            if state.pointer.is_none() {
                let pointer = seat.get_pointer(qh, ());
                if let Some(manager) = &state.cursor_shape {
                    state.cursor_device = Some(manager.get_pointer(&pointer, qh, ()));
                }
                if let Some(gestures) = &state.pointer_gestures {
                    state.hold = Some(gestures.get_hold_gesture(&pointer, qh, ()));
                    state.pinch = Some(gestures.get_pinch_gesture(&pointer, qh, ()));
                }
                state.pointer = Some(pointer);
            }
        } else if let Some(pointer) = state.pointer.take() {
            if let Some(hold) = state.hold.take() {
                hold.destroy();
            }
            if let Some(pinch) = state.pinch.take() {
                pinch.destroy();
            }
            if let Some(device) = state.cursor_device.take() {
                device.destroy();
            }
            if pointer.version() >= 3 {
                pointer.release();
            }
            // The compositor need not send a leave for a pointer the seat lost.
            if let Some(focus) = state.pointer_focus.take() {
                state.events.push((focus, SurfaceEvent::PointerLeave));
            }
        }
        if capabilities.contains(wl_seat::Capability::Touch) {
            if state.touch.is_none() {
                state.touch = Some(seat.get_touch(qh, ()));
            }
        } else if let Some(touch) = state.touch.take() {
            if touch.version() >= 3 {
                touch.release();
            }
            cancel_touch(state);
        }
        if capabilities.contains(wl_seat::Capability::Keyboard) {
            if state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        } else if let Some(keyboard) = state.keyboard.take() {
            if keyboard.version() >= 3 {
                keyboard.release();
            }
            state.repeat_stopped = true;
            state.keyboard_focus_surface = None;
            if let Some(focus) = state.keyboard_focus.take() {
                state.events.push((focus, SurfaceEvent::KeyboardLeave));
            }
        }
    }
}

fn cancel_touch(state: &mut State) {
    let mut cancelled: Vec<SurfaceKey> = Vec::new();
    for (_, key) in state.touch_focus.drain(..) {
        if !cancelled.contains(&key) {
            cancelled.push(key);
        }
    }
    for key in cancelled {
        state.events.push((key, SurfaceEvent::TouchCancel));
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(state: &mut Self, _: &WlPointer, event: wl_pointer::Event, _: &(), _: &WlConnection, _: &QueueHandle<Self>) {
        match event {
            wl_pointer::Event::Enter { serial, surface, surface_x, surface_y } => {
                state.pointer_focus = surface_key(&surface);
                state.enter_serial = serial;
                // Without a cursor of its own the surface shows none.
                if let Some(device) = &state.cursor_device {
                    device.set_shape(serial, wp_cursor_shape_device_v1::Shape::Default);
                }
                if let Some(key) = state.pointer_focus {
                    state.events.push((key, SurfaceEvent::PointerEnter(PointF::new(surface_x, surface_y))));
                }
            }
            wl_pointer::Event::Leave { .. } => {
                if let Some(key) = state.pointer_focus.take() {
                    state.events.push((key, SurfaceEvent::PointerLeave));
                }
            }
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => {
                if let Some(key) = state.pointer_focus {
                    state.events.push((key, SurfaceEvent::PointerMotion(PointF::new(surface_x, surface_y))));
                }
            }
            wl_pointer::Event::Button { serial, button, state: button_state, .. } => {
                let pressed = matches!(button_state, WEnum::Value(wl_pointer::ButtonState::Pressed));
                state.last_serial = serial;
                if pressed {
                    state.button_serial = serial;
                    state.input_serial = serial;
                }
                let button = match button {
                    0x110 => MouseButton::Left,
                    0x111 => MouseButton::Right,
                    0x112 => MouseButton::Middle,
                    // The side and extra buttons go back and forward.
                    0x113 | 0x116 => MouseButton::Back,
                    0x114 | 0x115 => MouseButton::Forward,
                    _ => return,
                };
                if let Some(key) = state.pointer_focus {
                    let modifiers = if state.keyboard.is_some() { state.keys.modifiers() } else { NO_MODIFIER };
                    state.events.push((key, SurfaceEvent::PointerModifiers(modifiers)));
                    state.events.push((key, SurfaceEvent::PointerButton { button, pressed, serial }));
                }
            }
            wl_pointer::Event::Axis { time, axis, value } => {
                state.scroll.any = true;
                state.scroll.time = time;
                match axis {
                    WEnum::Value(wl_pointer::Axis::VerticalScroll) => state.scroll.delta.1 += value,
                    _ => state.scroll.delta.0 += value,
                }
            }
            wl_pointer::Event::AxisSource { axis_source } => {
                state.scroll.precise =
                    matches!(axis_source, WEnum::Value(wl_pointer::AxisSource::Finger | wl_pointer::AxisSource::Continuous));
            }
            wl_pointer::Event::AxisStop { time, .. } => {
                state.scroll.any = true;
                state.scroll.stop = true;
                state.scroll.time = time;
            }
            wl_pointer::Event::AxisValue120 { axis, value120 } => {
                state.scroll.any = true;
                match axis {
                    WEnum::Value(wl_pointer::Axis::VerticalScroll) => state.scroll.value120.1 += value120,
                    _ => state.scroll.value120.0 += value120,
                }
            }
            wl_pointer::Event::Frame => {
                let scroll = std::mem::take(&mut state.scroll);
                if scroll.any {
                    if let Some(key) = state.pointer_focus {
                        let event = ScrollEvent {
                            delta_x: scroll.delta.0,
                            delta_y: scroll.delta.1,
                            value120_x: scroll.value120.0,
                            value120_y: scroll.value120.1,
                            precise: scroll.precise,
                            stop: scroll.stop,
                            modifiers: if state.keyboard.is_some() { state.keys.modifiers() } else { NO_MODIFIER },
                            time: scroll.time,
                        };
                        state.events.push((key, SurfaceEvent::Scroll(event)));
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlTouch, ()> for State {
    fn event(state: &mut Self, _: &WlTouch, event: wl_touch::Event, _: &(), _: &WlConnection, _: &QueueHandle<Self>) {
        match event {
            wl_touch::Event::Down { serial, surface, id, x, y, .. } => {
                let Some(key) = surface_key(&surface) else { return };
                state.button_serial = serial;
                state.input_serial = serial;
                state.touch_focus.push((id, key));
                state.events.push((key, SurfaceEvent::TouchDown { id, position: PointF::new(x, y) }));
            }
            wl_touch::Event::Up { id, .. } => {
                let key = state.touch_focus.iter().find(|(point, _)| *point == id).map(|(_, key)| *key);
                state.touch_focus.retain(|(point, _)| *point != id);
                if let Some(key) = key {
                    state.events.push((key, SurfaceEvent::TouchUp { id }));
                }
            }
            wl_touch::Event::Motion { id, x, y, .. } => {
                if let Some(&(_, key)) = state.touch_focus.iter().find(|(point, _)| *point == id) {
                    state.events.push((key, SurfaceEvent::TouchMotion { id, position: PointF::new(x, y) }));
                }
            }
            wl_touch::Event::Cancel => cancel_touch(state),
            _ => {}
        }
    }
}

impl Dispatch<ZwpPointerGestureHoldV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwpPointerGestureHoldV1,
        event: zwp_pointer_gesture_hold_v1::Event,
        _: &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_pointer_gesture_hold_v1::Event::Begin { surface, .. } = event {
            if let Some(key) = surface_key(&surface) {
                state.events.push((key, SurfaceEvent::Hold));
            }
        }
    }
}

impl Dispatch<ZwpPointerGesturePinchV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwpPointerGesturePinchV1,
        event: zwp_pointer_gesture_pinch_v1::Event,
        _: &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        // Updates and the end name no surface: they go where the pointer
        // is, which is where the pinch began.
        let modifiers = if state.keyboard.is_some() { state.keys.modifiers() } else { NO_MODIFIER };
        let event = match event {
            zwp_pointer_gesture_pinch_v1::Event::Begin { time, fingers, .. } => {
                GestureEvent { kind: GestureType::PinchBegin, fingers, time, modifiers, ..GestureEvent::default() }
            }
            zwp_pointer_gesture_pinch_v1::Event::Update { time, dx, dy, scale, rotation } => GestureEvent {
                kind: GestureType::PinchUpdate,
                delta: PointF::new(dx, dy),
                scale,
                rotation,
                time,
                modifiers,
                ..GestureEvent::default()
            },
            zwp_pointer_gesture_pinch_v1::Event::End { time, cancelled, .. } => GestureEvent {
                kind: GestureType::PinchEnd,
                cancelled: cancelled != 0,
                time,
                modifiers,
                ..GestureEvent::default()
            },
            _ => return,
        };
        if let Some(key) = state.pointer_focus {
            state.events.push((key, SurfaceEvent::Gesture(event)));
        }
    }
}

impl Dispatch<WlKeyboard, ()> for State {
    fn event(state: &mut Self, _: &WlKeyboard, event: wl_keyboard::Event, _: &(), _: &WlConnection, _: &QueueHandle<Self>) {
        match event {
            wl_keyboard::Event::Keymap { format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1), fd, size } => {
                state.keys.set_keymap(fd, size);
            }
            wl_keyboard::Event::Enter { surface, .. } => {
                state.keyboard_focus = surface_key(&surface);
                state.keyboard_focus_surface = Some(surface.clone());
                if let Some(key) = state.keyboard_focus {
                    state.events.push((key, SurfaceEvent::KeyboardEnter));
                }
            }
            wl_keyboard::Event::Leave { .. } => {
                state.repeat_stopped = true;
                state.keyboard_focus_surface = None;
                if let Some(key) = state.keyboard_focus.take() {
                    state.events.push((key, SurfaceEvent::KeyboardLeave));
                }
            }
            wl_keyboard::Event::Key { serial, key: evdev, state: key_state, .. } => {
                state.last_serial = serial;
                let pressed = matches!(key_state, WEnum::Value(wl_keyboard::KeyState::Pressed));
                if pressed {
                    state.input_serial = serial;
                }
                let Some(focus) = state.keyboard_focus else { return };
                state.key_changes.push((evdev, pressed));
                if let Some(event) = state.keys.translate(evdev, pressed) {
                    state.events.push((focus, SurfaceEvent::Key { event, pressed }));
                }
            }
            wl_keyboard::Event::Modifiers { mods_depressed, mods_latched, mods_locked, group, .. } => {
                state.keys.update_modifiers(mods_depressed, mods_latched, mods_locked, group);
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                state.keys.repeat_rate = rate;
                state.keys.repeat_delay = delay;
                // A rate of zero turns repeating off, also for a key held now.
                if rate <= 0 {
                    state.repeat_stopped = true;
                }
            }
            _ => {}
        }
    }
}

delegate_noop!(State: WlCompositor);
delegate_noop!(State: WlSubcompositor);
delegate_noop!(State: ignore WlSubsurface);
delegate_noop!(State: WlRegion);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: WpViewporter);
delegate_noop!(State: WpViewport);
delegate_noop!(State: WpPresentation);
delegate_noop!(State: WpFractionalScaleManagerV1);
delegate_noop!(State: WpCursorShapeManagerV1);
delegate_noop!(State: WpCursorShapeDeviceV1);
delegate_noop!(State: ZwpPointerGesturesV1);
delegate_noop!(State: DanpheSurfaceBlurV1);
delegate_noop!(State: DanpheMainMenuManagerV1);
delegate_noop!(State: DanpheStatusItemManagerV1);
delegate_noop!(State: DanpheShellV1);
delegate_noop!(State: WlDataDeviceManager);
delegate_noop!(State: XdgWmDialogV1);
delegate_noop!(State: XdgDialogV1);
delegate_noop!(State: XdgActivationV1);
delegate_noop!(State: ZxdgExporterV2);
delegate_noop!(State: ZxdgImporterV2);
delegate_noop!(State: ignore ZxdgImportedV2);
delegate_noop!(State: XdgPositioner);
delegate_noop!(State: ZxdgOutputManagerV1);
delegate_noop!(State: ZwpTextInputManagerV3);
delegate_noop!(State: ZwpPrimarySelectionDeviceManagerV1);
delegate_noop!(State: XdgToplevelDragManagerV1);
delegate_noop!(State: XdgToplevelDragV1);

impl Dispatch<DanpheWindowHintsV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &DanpheWindowHintsV1,
        event: danphe_window_hints_v1::Event,
        _: &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        use danphe_window_hints_v1::Event;
        match event {
            Event::InteractiveResize { surface, active } => {
                if let Some(key) = surface_key(&surface) {
                    state.events.push((key, SurfaceEvent::InteractiveResize(active != 0)));
                }
            }
            Event::WorkArea { output, x, y, width, height, primary } => {
                let area = RectF::new(f64::from(x), f64::from(y), f64::from(width), f64::from(height));
                state.work_areas.insert(output, (area, primary != 0));
                state.outputs_changed = true;
            }
            Event::FullscreenReveal { surface, offset, duration } => {
                if let Some(key) = surface_key(&surface) {
                    state.events.push((key, SurfaceEvent::FullScreenReveal { offset, duration_ms: duration as i32 }));
                }
            }
        }
    }
}

impl Dispatch<DanpheWindowPlacementV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &DanpheWindowPlacementV1,
        event: danphe_window_placement_v1::Event,
        _: &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        let danphe_window_placement_v1::Event::Position { surface, x, y } = event;
        if let Some(key) = surface_key(&surface) {
            state.events.push((key, SurfaceEvent::ScreenPosition(PointF::new(f64::from(x), f64::from(y)))));
        }
    }
}

impl Dispatch<DanpheShellSurfaceV1, SurfaceKey> for State {
    fn event(
        state: &mut Self,
        _: &DanpheShellSurfaceV1,
        event: danphe_shell_surface_v1::Event,
        key: &SurfaceKey,
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        let danphe_shell_surface_v1::Event::WorkArea { x, y, width, height } = event;
        let area = RectF::new(f64::from(x), f64::from(y), f64::from(width), f64::from(height));
        state.events.push((*key, SurfaceEvent::WorkArea(area)));
    }
}

impl Dispatch<ZxdgExportedV2, SurfaceKey> for State {
    fn event(
        state: &mut Self,
        _: &ZxdgExportedV2,
        event: zxdg_exported_v2::Event,
        key: &SurfaceKey,
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        let zxdg_exported_v2::Event::Handle { handle } = event else { return };
        state.exported.push((*key, format!("wayland:{handle}")));
    }
}

impl Dispatch<XdgActivationTokenV1, ActivationData> for State {
    fn event(
        state: &mut Self,
        token: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        data: &ActivationData,
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token: name } = event {
            let surface = data.surface.lock().ok().and_then(|surface| surface.clone());
            if let Some(surface) = surface {
                data.activation.activate(name.clone(), &surface);
            }
            token.destroy();
            if let Some(request) = data.request {
                state.tokens_done.push((request, name));
            }
        }
    }
}

impl Dispatch<ZwpTextInputV3, ()> for State {
    fn event(state: &mut Self, _: &ZwpTextInputV3, event: zwp_text_input_v3::Event, _: &(), _: &WlConnection, _: &QueueHandle<Self>) {
        match event {
            zwp_text_input_v3::Event::Enter { surface } => {
                if let Some(key) = surface_key(&surface) {
                    state.events.push((key, SurfaceEvent::TextInputEnter));
                }
            }
            zwp_text_input_v3::Event::Leave { .. } => {
                state.text_pending = TextInputEvent::default();
                state.events.push((0, SurfaceEvent::TextInputLeave));
            }
            zwp_text_input_v3::Event::PreeditString { text, cursor_begin, cursor_end } => {
                state.text_pending.preedit = text.unwrap_or_default();
                state.text_pending.preedit_cursor_begin = cursor_begin;
                state.text_pending.preedit_cursor_end = cursor_end;
            }
            zwp_text_input_v3::Event::CommitString { text } => {
                state.text_pending.commit = text.unwrap_or_default();
            }
            zwp_text_input_v3::Event::DeleteSurroundingText { before_length, after_length } => {
                state.text_pending.delete_before = before_length;
                state.text_pending.delete_after = after_length;
            }
            zwp_text_input_v3::Event::Done { .. } => {
                let pending = std::mem::take(&mut state.text_pending);
                state.events.push((0, SurfaceEvent::TextInputDone(pending)));
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpPrimarySelectionDeviceV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwpPrimarySelectionDeviceV1,
        event: zwp_primary_selection_device_v1::Event,
        _: &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_primary_selection_device_v1::Event::Selection { id } = event {
            if let Some(old) = state.primary.offer.take() {
                if Some(&old) != id.as_ref() {
                    old.destroy();
                }
            }
            state.primary.offer = id;
            // Our own source coming back as an offer changes nothing.
            if state.primary.source.is_none() {
                state.selection_changes.push(ClipboardMode::Selection);
            }
        }
    }

    wayland_client::event_created_child!(State, ZwpPrimarySelectionDeviceV1, [
        zwp_primary_selection_device_v1::EVT_DATA_OFFER_OPCODE => (ZwpPrimarySelectionOfferV1, OfferData::default())
    ]);
}

impl Dispatch<ZwpPrimarySelectionOfferV1, OfferData> for State {
    fn event(
        _: &mut Self,
        _: &ZwpPrimarySelectionOfferV1,
        event: zwp_primary_selection_offer_v1::Event,
        data: &OfferData,
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_primary_selection_offer_v1::Event::Offer { mime_type } = event {
            if let Ok(mut types) = data.types.lock() {
                types.push(mime_type);
            }
        }
    }
}

impl Dispatch<ZwpPrimarySelectionSourceV1, SourceData> for State {
    fn event(
        state: &mut Self,
        source: &ZwpPrimarySelectionSourceV1,
        event: zwp_primary_selection_source_v1::Event,
        data: &SourceData,
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_primary_selection_source_v1::Event::Send { mime_type, fd } => {
                let current = state.primary.source.as_ref() == Some(source);
                if let (true, Some(bytes)) = (current, data.bytes(&mime_type)) {
                    state.pending_writes.push((fd, bytes.to_vec()));
                }
            }
            zwp_primary_selection_source_v1::Event::Cancelled => {
                source.destroy();
                if state.primary.source.as_ref() == Some(source) {
                    state.primary.source = None;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<DanpheMenuV1, SurfaceKey> for State {
    fn event(state: &mut Self, _: &DanpheMenuV1, event: danphe_menu_v1::Event, key: &SurfaceKey, _: &WlConnection, _: &QueueHandle<Self>) {
        match event {
            danphe_menu_v1::Event::WillOpen { serial } => state.events.push((*key, SurfaceEvent::MenuWillOpen { serial })),
            danphe_menu_v1::Event::Closed => state.events.push((*key, SurfaceEvent::MenuClosed)),
        }
    }
}

impl Dispatch<DanpheMenuItemV1, MenuItemData> for State {
    fn event(
        state: &mut Self,
        _: &DanpheMenuItemV1,
        event: danphe_menu_item_v1::Event,
        data: &MenuItemData,
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        let danphe_menu_item_v1::Event::Activated { serial } = event;
        state.events.push((data.menu, SurfaceEvent::MenuItemActivated { row: data.row, serial }));
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(state: &mut Self, _: &WlDataDevice, event: wl_data_device::Event, _: &(), _: &WlConnection, _: &QueueHandle<Self>) {
        match event {
            wl_data_device::Event::Selection { id } => {
                if let Some(old) = state.clipboard.offer.take() {
                    if Some(&old) != id.as_ref() {
                        old.destroy();
                    }
                }
                state.clipboard.offer = id;
                // Our own source coming back as an offer changes nothing.
                if state.clipboard.source.is_none() {
                    state.selection_changes.push(ClipboardMode::Clipboard);
                }
            }
            wl_data_device::Event::Enter { serial, surface, x, y, id } => {
                let surface = surface_key(&surface);
                state.drag_events.push(DragWire::Enter { serial, surface, point: PointF::new(x, y), offer: id });
            }
            wl_data_device::Event::Motion { x, y, .. } => state.drag_events.push(DragWire::Motion(PointF::new(x, y))),
            wl_data_device::Event::Leave => state.drag_events.push(DragWire::Leave),
            wl_data_device::Event::Drop => state.drag_events.push(DragWire::Drop),
            _ => {}
        }
    }

    wayland_client::event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, OfferData::default())
    ]);
}

impl Dispatch<WlDataOffer, OfferData> for State {
    fn event(_: &mut Self, _: &WlDataOffer, event: wl_data_offer::Event, data: &OfferData, _: &WlConnection, _: &QueueHandle<Self>) {
        match event {
            wl_data_offer::Event::Offer { mime_type } => {
                if let Ok(mut types) = data.types.lock() {
                    types.push(mime_type);
                }
            }
            wl_data_offer::Event::SourceActions { source_actions } => {
                let bits = match source_actions {
                    WEnum::Value(actions) => actions.bits(),
                    WEnum::Unknown(bits) => bits,
                };
                data.source_actions.store(bits, std::sync::atomic::Ordering::Relaxed);
            }
            wl_data_offer::Event::Action { dnd_action } => {
                let bits = match dnd_action {
                    WEnum::Value(action) => action.bits(),
                    WEnum::Unknown(bits) => bits,
                };
                data.action.store(bits, std::sync::atomic::Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlDataSource, SourceData> for State {
    fn event(state: &mut Self, source: &WlDataSource, event: wl_data_source::Event, data: &SourceData, _: &WlConnection, _: &QueueHandle<Self>) {
        if data.drag {
            let wire = match event {
                wl_data_source::Event::Send { mime_type, fd } => DragSourceWire::Send(mime_type, fd),
                wl_data_source::Event::Cancelled => DragSourceWire::Cancelled,
                wl_data_source::Event::DndDropPerformed => DragSourceWire::DropPerformed,
                wl_data_source::Event::DndFinished => DragSourceWire::Finished,
                wl_data_source::Event::Action { dnd_action } => DragSourceWire::Action(match dnd_action {
                    WEnum::Value(action) => action.bits(),
                    WEnum::Unknown(bits) => bits,
                }),
                _ => return,
            };
            state.drag_source_events.push(wire);
            return;
        }
        match event {
            wl_data_source::Event::Send { mime_type, fd } => {
                let current = state.clipboard.source.as_ref() == Some(source);
                if let (true, Some(bytes)) = (current, data.bytes(&mime_type)) {
                    state.pending_writes.push((fd, bytes.to_vec()));
                }
            }
            wl_data_source::Event::Cancelled => {
                source.destroy();
                if state.clipboard.source.as_ref() == Some(source) {
                    state.clipboard.source = None;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{expected_scale, target_actions};
    use crate::drag::{ASK_ACTION, COPY_ACTION, MOVE_ACTION, NO_ACTION, drop_actions};

    // A target taking a copy or a move tells the compositor both and its
    // preference; one action is both the mask and the preference; a
    // preference the source does not allow is dropped, the rest stays.
    #[test]
    fn targets_offer_every_action_they_take() {
        assert_eq!(target_actions(drop_actions(COPY_ACTION | MOVE_ACTION, MOVE_ACTION), 0), (COPY_ACTION | MOVE_ACTION, MOVE_ACTION));
        assert_eq!(target_actions(COPY_ACTION, 0), (COPY_ACTION, COPY_ACTION));
        assert_eq!(target_actions(drop_actions(COPY_ACTION | MOVE_ACTION, MOVE_ACTION), COPY_ACTION), (COPY_ACTION, NO_ACTION));
        assert_eq!(target_actions(NO_ACTION, COPY_ACTION | MOVE_ACTION), (NO_ACTION, NO_ACTION));
        // A drop finishes with one action, never ask.
        assert_eq!(crate::window::finished_drop_action(ASK_ACTION, COPY_ACTION | MOVE_ACTION), COPY_ACTION);
        assert_eq!(crate::window::finished_drop_action(ASK_ACTION, MOVE_ACTION), MOVE_ACTION);
        assert_eq!(crate::window::finished_drop_action(MOVE_ACTION, COPY_ACTION), MOVE_ACTION);
    }

    #[test]
    fn a_new_window_expects_the_primary_outputs_scale() {
        assert_eq!(expected_scale(&[]), 1.0);
        assert_eq!(expected_scale(&[(1.25, false)]), 1.25);
        assert_eq!(expected_scale(&[(1.0, false), (1.5, true)]), 1.5);
        assert_eq!(expected_scale(&[(2.0, false), (1.0, false)]), 2.0);
    }
}
