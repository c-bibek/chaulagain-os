// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The program's connection to the compositor.
//!
//! The compositor's events are handled in two steps. While the queue is
//! dispatched, the handlers below only record what happened, as
//! [`SurfaceEvent`]s for the surface concerned. Once dispatching is over,
//! the events go to the surfaces' handlers, which may then do anything,
//! the connection included, without running into a dispatch in progress.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::event_loop::{READABLE, TimerId};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_callback::{self, WlCallback},
    wl_data_device::{self, WlDataDevice},
    wl_data_device_manager::WlDataDeviceManager,
    wl_data_offer::{self, WlDataOffer},
    wl_data_source::{self, WlDataSource},
    wl_compositor::WlCompositor,
    wl_keyboard::{self, WlKeyboard},
    wl_pointer::{self, WlPointer},
    wl_registry::WlRegistry,
    wl_seat::{self, WlSeat},
    wl_surface::{self, WlSurface},
};
use wayland_client::{Connection as WlConnection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{self, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use wayland_protocols::xdg::dialog::v1::client::{xdg_dialog_v1::XdgDialogV1, xdg_wm_dialog_v1::XdgWmDialogV1};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};

use super::keyboard::Keyboard;
use super::protocols::main_menu::danphe_main_menu_manager_v1::DanpheMainMenuManagerV1;
use super::protocols::main_menu::danphe_menu_item_v1::{self, DanpheMenuItemV1};
use super::protocols::main_menu::danphe_menu_v1::{self, DanpheMenuV1};
use super::protocols::surface_blur::danphe_surface_blur_v1::DanpheSurfaceBlurV1;
use super::protocols::window_hints::danphe_window_hints_v1::DanpheWindowHintsV1;
use crate::event::{CursorShape, KeyEvent, Modifiers, MouseButton, ScrollEvent};
use crate::geometry::PointF;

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
    pub resizing: bool,
    pub tiled: bool,
}

/// What happened to a surface, in the order it happened.
#[derive(Clone, Debug)]
pub enum SurfaceEvent {
    /// A configure sequence ended; a zero size leaves the size to us.
    Configure { width: i32, height: i32, states: WindowStates },
    CloseRequested,
    /// The compositor's preferred scale for the surface.
    Scale(f64),
    FrameDone,
    PointerEnter(PointF),
    PointerLeave,
    PointerMotion(PointF),
    PointerButton { button: MouseButton, pressed: bool, serial: u32 },
    Scroll(ScrollEvent),
    KeyboardEnter,
    KeyboardLeave,
    Key { event: KeyEvent, pressed: bool },
    /// A mirrored menu is about to open; answer with ready(serial).
    MenuWillOpen { serial: u32 },
    MenuClosed,
    MenuItemActivated { row: usize, serial: u32 },
}

/// A mirrored menu item: its menu's key and its row.
#[derive(Copy, Clone, Debug)]
pub struct MenuItemData {
    pub menu: SurfaceKey,
    pub row: usize,
}

// The MIME types an offer of the clipboard has.
#[derive(Default)]
pub struct OfferData {
    types: std::sync::Mutex<Vec<String>>,
}

// What we put on the clipboard.
pub struct SourceData {
    text: String,
}

const TEXT_TYPES: [&str; 5] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "TEXT", "STRING"];

/// A surface's receiver of its events.
pub trait SurfaceHandler {
    fn surface_event(&self, event: SurfaceEvent);
}

/// The globals the toolkit uses; the optional ones a compositor may lack.
pub struct Globals {
    pub compositor: WlCompositor,
    pub wm_base: XdgWmBase,
    pub viewporter: Option<WpViewporter>,
    pub fractional_scale: Option<WpFractionalScaleManagerV1>,
    pub cursor_shape: Option<WpCursorShapeManagerV1>,
    pub blur: Option<DanpheSurfaceBlurV1>,
    pub window_hints: Option<DanpheWindowHintsV1>,
    pub main_menu: Option<DanpheMainMenuManagerV1>,
    pub data_device_manager: Option<WlDataDeviceManager>,
    pub dialog: Option<XdgWmDialogV1>,
    pub seat: Option<WlSeat>,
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

/// The dispatch state: what the handlers record into.
pub struct State {
    events: Vec<(SurfaceKey, SurfaceEvent)>,
    toplevel_pending: HashMap<SurfaceKey, (i32, i32, WindowStates)>,
    pointer: Option<WlPointer>,
    pointer_focus: Option<SurfaceKey>,
    pointer_serial: u32,
    cursor_device: Option<WpCursorShapeDeviceV1>,
    scroll: PendingScroll,
    keyboard: Option<WlKeyboard>,
    keyboard_focus: Option<SurfaceKey>,
    keys: Keyboard,
    // A key pressed (evdev code) for the repeat to start, or released.
    key_changes: Vec<(u32, bool)>,
    last_serial: u32,
    cursor_device_needed: bool,
    data_device: Option<WlDataDevice>,
    // The clipboard's current offer, and the offers announced for it.
    selection: Option<WlDataOffer>,
    syncs_done: Vec<u64>,
}

/// The connection: one per program, owned by the application.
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
    cursor: Cell<CursorShape>,
    syncs: RefCell<HashMap<u64, Box<dyn FnOnce()>>>,
    event_loop: EventLoop,
    this: Weak<Connection>,
}

impl Connection {
    /// Connects to the compositor $WAYLAND_DISPLAY names, and watches the
    /// connection on `event_loop`.
    pub fn connect(event_loop: &EventLoop) -> Result<Rc<Connection>, String> {
        let connection = WlConnection::connect_to_env().map_err(|e| format!("no compositor: {e}"))?;
        let (globals, queue) =
            registry_queue_init::<State>(&connection).map_err(|e| format!("compositor's globals: {e}"))?;
        let qh = queue.handle();
        let globals = bind_globals(&globals, &qh)?;
        let this = Rc::new_cyclic(|this| Connection {
            this: this.clone(),
            connection,
            queue: RefCell::new(queue),
            state: RefCell::new(State {
                events: Vec::new(),
                toplevel_pending: HashMap::new(),
                pointer: None,
                pointer_focus: None,
                pointer_serial: 0,
                cursor_device: None,
                scroll: PendingScroll::default(),
                keyboard: None,
                keyboard_focus: None,
                keys: Keyboard::default(),
                key_changes: Vec::new(),
                last_serial: 0,
                cursor_device_needed: globals.cursor_shape.is_some(),
                data_device: None,
                selection: None,
                syncs_done: Vec::new(),
            }),
            qh,
            globals,
            handlers: RefCell::new(HashMap::new()),
            next_key: Cell::new(1),
            lost: Cell::new(false),
            repeat: RefCell::new(None),
            cursor: Cell::new(CursorShape::Default),
            syncs: RefCell::new(HashMap::new()),
            event_loop: event_loop.clone(),
        });
        // The seat's capabilities and the keymap arrive in the first round trip.
        this.roundtrip()?;
        // Following the clipboard from the start, so what it holds is known
        // before anything asks (a menu's Paste, say).
        this.data_device();

        let fd = this.connection.backend().poll_fd().as_raw_fd();
        let weak = Rc::downgrade(&this);
        event_loop
            .watch(fd, READABLE, move |_| {
                if let Some(this) = weak.upgrade() {
                    this.read_and_dispatch();
                }
            })
            .map_err(|e| format!("watching the compositor: {e}"))?;
        // Before each wait: events another reader queued (EGL reads the
        // socket too), and requests made since, out.
        let weak = Rc::downgrade(&this);
        event_loop.add_prepare_hook(move || {
            if let Some(this) = weak.upgrade() {
                this.dispatch_queued();
                this.flush();
            }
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

    /// The compositor went away; nothing more will come.
    pub fn is_lost(&self) -> bool {
        self.lost.get()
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
        let mut state = self.state.borrow_mut();
        state.toplevel_pending.remove(&key);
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

    /// A serial the compositor handed us outside an input event, such as
    /// a menu item's activation, which counts as the latest input.
    pub fn set_last_serial(&self, serial: u32) {
        self.state.borrow_mut().last_serial = serial;
    }

    fn data_device(&self) -> Option<WlDataDevice> {
        let mut state = self.state.borrow_mut();
        if state.data_device.is_none() {
            if let (Some(manager), Some(seat)) = (&self.globals.data_device_manager, &self.globals.seat) {
                state.data_device = Some(manager.get_data_device(seat, &self.qh, ()));
            }
        }
        state.data_device.clone()
    }

    /// Puts `text` on the clipboard.
    pub fn set_clipboard_text(&self, text: &str) {
        let (Some(manager), Some(device)) = (&self.globals.data_device_manager, self.data_device()) else { return };
        let source = manager.create_data_source(&self.qh, SourceData { text: text.to_owned() });
        for mime in TEXT_TYPES {
            source.offer(mime.to_owned());
        }
        device.set_selection(Some(&source), self.last_serial());
        self.flush();
    }

    fn clipboard_text_type(&self) -> Option<String> {
        self.data_device();
        let state = self.state.borrow();
        let offer = state.selection.as_ref()?;
        let types = offer.data::<OfferData>()?.types.lock().ok()?.clone();
        TEXT_TYPES.iter().find(|wanted| types.iter().any(|t| t == *wanted)).map(|t| (*t).to_owned())
    }

    /// Whether the clipboard holds text.
    pub fn clipboard_has_text(&self) -> bool {
        self.clipboard_text_type().is_some()
    }

    /// Reads the clipboard's text and hands it to `done`, later; nothing
    /// is handed over when it holds no text.
    pub fn clipboard_text(&self, done: impl FnOnce(String) + 'static) {
        let Some(mime) = self.clipboard_text_type() else { return };
        let offer = self.state.borrow().selection.clone();
        let Some(offer) = offer else { return };
        let mut fds = [0; 2];
        // SAFETY: a plain system call filling the array.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return;
        }
        // SAFETY: pipe2 just made both descriptors, now owned here.
        let (read_end, write_end) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        offer.receive(mime, write_end.as_fd());
        self.flush();
        drop(write_end);
        let buffer = Rc::new(RefCell::new(Vec::new()));
        let watch: Rc<Cell<Option<danphe_base::event_loop::WatchId>>> = Rc::new(Cell::new(None));
        let done = RefCell::new(Some(done));
        let (event_loop, watch_slot) = (self.event_loop.clone(), watch.clone());
        let read_fd = read_end.as_raw_fd();
        let result = self.event_loop.watch(read_fd, READABLE, move |_| {
            let mut chunk = [0u8; 4096];
            loop {
                // SAFETY: reads into our own buffer from the pipe, kept open
                // by `read_end`, which this closure owns.
                let count = unsafe { libc::read(read_end.as_raw_fd(), chunk.as_mut_ptr().cast(), chunk.len()) };
                if count > 0 {
                    buffer.borrow_mut().extend_from_slice(&chunk[..count as usize]);
                    continue;
                }
                let again = count < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock;
                if again {
                    return;
                }
                break;
            }
            if let Some(id) = watch_slot.take() {
                event_loop.unwatch(id);
            }
            if let Some(done) = done.borrow_mut().take() {
                done(String::from_utf8_lossy(&buffer.borrow()).into_owned());
            }
        });
        if let Ok(id) = result {
            watch.set(Some(id));
        }
    }

    pub fn seat(&self) -> Option<&WlSeat> {
        self.globals.seat.as_ref()
    }

    pub fn modifiers(&self) -> Modifiers {
        self.state.borrow().keys.modifiers()
    }

    /// The pointer's look while over our surfaces.
    pub fn set_cursor_shape(&self, shape: CursorShape) {
        if self.cursor.replace(shape) == shape {
            return;
        }
        let state = self.state.borrow();
        if let Some(device) = &state.cursor_device {
            device.set_shape(state.pointer_serial, wire_shape(shape));
        }
    }

    pub fn flush(&self) {
        if let Err(error) = self.connection.flush() {
            self.connection_lost(&error.to_string());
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

    fn connection_lost(&self, why: &str) {
        if self.lost.replace(true) {
            return;
        }
        eprintln!("Lost the compositor: {why}");
        self.event_loop.quit(1);
    }

    // Hands the recorded events to their surfaces, outside the dispatch.
    fn deliver(&self) {
        let (events, key_changes) = {
            let mut state = self.state.borrow_mut();
            if state.cursor_device_needed {
                state.cursor_device_needed = false;
                if let (Some(manager), Some(pointer)) = (&self.globals.cursor_shape, state.pointer.clone()) {
                    state.cursor_device = Some(manager.get_pointer(&pointer, &self.qh, ()));
                }
            }
            (std::mem::take(&mut state.events), std::mem::take(&mut state.key_changes))
        };
        let syncs_done = std::mem::take(&mut self.state.borrow_mut().syncs_done);
        for (evdev, pressed) in key_changes {
            if pressed {
                self.start_repeat(evdev);
            } else if self.repeat.borrow().as_ref().is_some_and(|(key, _)| *key == evdev) {
                self.stop_repeat();
            }
        }
        for (key, event) in events {
            if matches!(event, SurfaceEvent::PointerEnter(_)) {
                // The surface entered keeps the look last asked for.
                let state = self.state.borrow();
                if let Some(device) = &state.cursor_device {
                    device.set_shape(state.pointer_serial, wire_shape(self.cursor.get()));
                }
            }
            if matches!(event, SurfaceEvent::KeyboardLeave) {
                self.stop_repeat();
            }
            let handler = self.handlers.borrow().get(&key).and_then(Weak::upgrade);
            if let Some(handler) = handler {
                handler.surface_event(event);
            }
        }
        for id in syncs_done {
            let done = self.syncs.borrow_mut().remove(&id);
            if let Some(done) = done {
                done();
            }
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
        let weak = self.self_weak();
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

    fn self_weak(&self) -> Weak<Connection> {
        self.this.clone()
    }
}

fn bind_globals(list: &GlobalList, qh: &QueueHandle<State>) -> Result<Globals, String> {
    let compositor: WlCompositor =
        list.bind(qh, 4..=6, ()).map_err(|e| format!("the compositor lacks wl_compositor: {e}"))?;
    let wm_base: XdgWmBase = list.bind(qh, 1..=6, ()).map_err(|e| format!("the compositor lacks xdg_wm_base: {e}"))?;
    Ok(Globals {
        compositor,
        wm_base,
        viewporter: list.bind(qh, 1..=1, ()).ok(),
        fractional_scale: list.bind(qh, 1..=1, ()).ok(),
        cursor_shape: list.bind(qh, 1..=1, ()).ok(),
        blur: list.bind(qh, 1..=1, ()).ok(),
        window_hints: list.bind(qh, 1..=1, ()).ok(),
        main_menu: list.bind(qh, 1..=1, ()).ok(),
        data_device_manager: list.bind(qh, 1..=3, ()).ok(),
        dialog: list.bind(qh, 1..=1, ()).ok(),
        seat: list.bind(qh, 1..=8, ()).ok(),
    })
}

fn wire_shape(shape: CursorShape) -> wp_cursor_shape_device_v1::Shape {
    use wp_cursor_shape_device_v1::Shape;
    match shape {
        CursorShape::Default => Shape::Default,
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
    }
}

fn surface_key(surface: &WlSurface) -> Option<SurfaceKey> {
    surface.data::<SurfaceKey>().copied()
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        // Globals that come and go later (outputs, mostly) aren't followed yet.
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
    fn event(_: &mut Self, _: &WlSurface, _: wl_surface::Event, _: &SurfaceKey, _: &WlConnection, _: &QueueHandle<Self>) {
        // Output enter and leave: the fractional scale says what matters.
    }
}

impl Dispatch<XdgSurface, SurfaceKey> for State {
    fn event(
        state: &mut Self,
        surface: &XdgSurface,
        event: xdg_surface::Event,
        key: &SurfaceKey,
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            let (width, height, states) = state.toplevel_pending.get(key).copied().unwrap_or_default();
            state.events.push((*key, SurfaceEvent::Configure { width, height, states }));
        }
    }
}

impl Dispatch<XdgToplevel, SurfaceKey> for State {
    fn event(
        state: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        key: &SurfaceKey,
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, states: raw } => {
                let mut states = WindowStates::default();
                for chunk in raw.chunks_exact(4) {
                    let value = u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    match xdg_toplevel::State::try_from(value) {
                        Ok(xdg_toplevel::State::Maximized) => states.maximized = true,
                        Ok(xdg_toplevel::State::Fullscreen) => states.fullscreen = true,
                        Ok(xdg_toplevel::State::Activated) => states.activated = true,
                        Ok(xdg_toplevel::State::Resizing) => states.resizing = true,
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
            state.events.push((*key, SurfaceEvent::Scale(scale as f64 / 120.0)));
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
                state.pointer = Some(seat.get_pointer(qh, ()));
                state.cursor_device_needed = true;
            }
        } else if let Some(pointer) = state.pointer.take() {
            if let Some(device) = state.cursor_device.take() {
                device.destroy();
            }
            if pointer.version() >= 3 {
                pointer.release();
            }
        }
        if capabilities.contains(wl_seat::Capability::Keyboard) {
            if state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        } else if let Some(keyboard) = state.keyboard.take() {
            if keyboard.version() >= 3 {
                keyboard.release();
            }
        }
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(state: &mut Self, _: &WlPointer, event: wl_pointer::Event, _: &(), _: &WlConnection, _: &QueueHandle<Self>) {
        match event {
            wl_pointer::Event::Enter { serial, surface, surface_x, surface_y } => {
                state.pointer_serial = serial;
                state.pointer_focus = surface_key(&surface);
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
                state.last_serial = serial;
                let button = match button {
                    0x110 => MouseButton::Left,
                    0x111 => MouseButton::Right,
                    0x112 => MouseButton::Middle,
                    0x113 | 0x116 => MouseButton::Back,
                    0x114 | 0x115 => MouseButton::Forward,
                    _ => return,
                };
                let pressed = matches!(button_state, WEnum::Value(wl_pointer::ButtonState::Pressed));
                if let Some(key) = state.pointer_focus {
                    state.events.push((key, SurfaceEvent::PointerButton { button, pressed, serial }));
                }
            }
            wl_pointer::Event::Axis { time, axis, value } => {
                state.scroll.any = true;
                state.scroll.time = time;
                match axis {
                    WEnum::Value(wl_pointer::Axis::VerticalScroll) => state.scroll.delta.1 += value,
                    WEnum::Value(wl_pointer::Axis::HorizontalScroll) => state.scroll.delta.0 += value,
                    _ => {}
                }
            }
            wl_pointer::Event::AxisSource { axis_source } => {
                state.scroll.precise = matches!(axis_source, WEnum::Value(wl_pointer::AxisSource::Finger | wl_pointer::AxisSource::Continuous));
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
                    WEnum::Value(wl_pointer::Axis::HorizontalScroll) => state.scroll.value120.0 += value120,
                    _ => {}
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
                            modifiers: state.keys.modifiers(),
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

impl Dispatch<WlKeyboard, ()> for State {
    fn event(state: &mut Self, _: &WlKeyboard, event: wl_keyboard::Event, _: &(), _: &WlConnection, _: &QueueHandle<Self>) {
        match event {
            wl_keyboard::Event::Keymap { format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1), fd, size } => {
                state.keys.set_keymap(fd, size);
            }
            wl_keyboard::Event::Enter { serial, surface, .. } => {
                state.last_serial = serial;
                state.keyboard_focus = surface_key(&surface);
                if let Some(key) = state.keyboard_focus {
                    state.events.push((key, SurfaceEvent::KeyboardEnter));
                }
            }
            wl_keyboard::Event::Leave { .. } => {
                if let Some(key) = state.keyboard_focus.take() {
                    state.events.push((key, SurfaceEvent::KeyboardLeave));
                }
            }
            wl_keyboard::Event::Key { serial, key: evdev, state: key_state, .. } => {
                state.last_serial = serial;
                let pressed = matches!(key_state, WEnum::Value(wl_keyboard::KeyState::Pressed));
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
            }
            _ => {}
        }
    }
}

delegate_noop!(State: WlCompositor);
delegate_noop!(State: WpViewporter);
delegate_noop!(State: WpViewport);
delegate_noop!(State: WpFractionalScaleManagerV1);
delegate_noop!(State: WpCursorShapeManagerV1);
delegate_noop!(State: WpCursorShapeDeviceV1);
delegate_noop!(State: DanpheSurfaceBlurV1);
delegate_noop!(State: ignore DanpheWindowHintsV1);
delegate_noop!(State: DanpheMainMenuManagerV1);
delegate_noop!(State: WlDataDeviceManager);
delegate_noop!(State: XdgWmDialogV1);
delegate_noop!(State: XdgDialogV1);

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
                if let Some(old) = state.selection.take() {
                    old.destroy();
                }
                state.selection = id;
            }
            wl_data_device::Event::Leave => {}
            _ => {}
        }
    }

    wayland_client::event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, OfferData::default())
    ]);
}

impl Dispatch<WlDataOffer, OfferData> for State {
    fn event(_: &mut Self, _: &WlDataOffer, event: wl_data_offer::Event, data: &OfferData, _: &WlConnection, _: &QueueHandle<Self>) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            if let Ok(mut types) = data.types.lock() {
                types.push(mime_type);
            }
        }
    }
}

impl Dispatch<WlDataSource, SourceData> for State {
    fn event(_: &mut Self, source: &WlDataSource, event: wl_data_source::Event, data: &SourceData, _: &WlConnection, _: &QueueHandle<Self>) {
        match event {
            wl_data_source::Event::Send { fd, .. } => {
                // Written on a thread of its own: the reader may be this
                // program, which reads only once the dispatch is over.
                let text = data.text.clone();
                std::thread::spawn(move || {
                    use std::io::Write;
                    let mut file = std::fs::File::from(fd);
                    let _ = file.write_all(text.as_bytes());
                });
            }
            wl_data_source::Event::Cancelled => source.destroy(),
            _ => {}
        }
    }
}
