// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Keeps the clipboard's contents once the application that copied them
//! quits: every new selection is read and offered again from this process,
//! through the compositor's data-control protocol (ext-data-control-v1) on
//! a Wayland connection of its own.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::event_loop::{READABLE, WRITABLE, WatchId};
use danphe_base::{EventLoop, Signal, Subscription};
use wayland_client::protocol::{wl_callback, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1 as device_v1, ext_data_control_manager_v1 as manager_v1,
    ext_data_control_offer_v1 as offer_v1, ext_data_control_source_v1 as source_v1,
};

use crate::timer::Timer;

const MAX_CLIPBOARD_BYTES: usize = 64 * 1024 * 1024;
const MAX_FORMATS: usize = 128;
const TRANSFER_TIMEOUT: Duration = Duration::from_millis(5000);
const MARKER: &str = "application/x-danphe-clipboard";

/// The selection's contents: each MIME type and its bytes, in the order
/// offered.
pub type ClipboardData = Vec<(String, Vec<u8>)>;

/// What to offer again for a selection read whole; None for one this
/// process offered itself, which carries the marker.
pub fn republished(data: &ClipboardData) -> Option<ClipboardData> {
    if data.is_empty() {
        return None;
    }
    if data.iter().find(|(format, _)| format == MARKER).is_some_and(|(_, bytes)| bytes == b"1") {
        return None;
    }
    let mut copy: ClipboardData = data.iter().filter(|(format, _)| format != MARKER).cloned().collect();
    copy.push((MARKER.to_owned(), b"1".to_vec()));
    Some(copy)
}

// Reads a pipe to its end, or writes bytes into one, without blocking.
struct PipeTransfer {
    this: Weak<PipeTransfer>,
    fd: RefCell<Option<OwnedFd>>,
    watch: Cell<Option<WatchId>>,
    writing: bool,
    valid: bool,
    bytes: RefCell<Vec<u8>>,
    limit: usize,
    offset: Cell<usize>,
    completion: RefCell<Option<Box<dyn FnOnce(bool, Vec<u8>)>>>,
    timeout: Timer,
}

impl PipeTransfer {
    fn new(fd: OwnedFd, writing: bool, bytes: Vec<u8>, limit: usize, completion: Option<Box<dyn FnOnce(bool, Vec<u8>)>>) -> Rc<PipeTransfer> {
        let raw = fd.as_raw_fd();
        // SAFETY: plain fcntl and fstat calls on a descriptor we own.
        let valid = unsafe {
            let flags = libc::fcntl(raw, libc::F_GETFL);
            let mut status: libc::stat = std::mem::zeroed();
            flags >= 0
                && libc::fstat(raw, &mut status) == 0
                && matches!(status.st_mode & libc::S_IFMT, libc::S_IFIFO | libc::S_IFSOCK)
                && libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK) == 0
        };
        let transfer = Rc::new_cyclic(|this| PipeTransfer {
            this: this.clone(),
            fd: RefCell::new(Some(fd)),
            watch: Cell::new(None),
            writing,
            valid,
            bytes: RefCell::new(bytes),
            limit,
            offset: Cell::new(0),
            completion: RefCell::new(completion),
            timeout: Timer::new(),
        });
        if let (true, Some(event_loop)) = (valid, EventLoop::current()) {
            let weak = transfer.this.clone();
            let watch = event_loop.watch(raw, if writing { WRITABLE } else { READABLE }, move |_| {
                if let Some(transfer) = weak.upgrade() {
                    transfer.pump();
                }
            });
            transfer.watch.set(watch.ok());
        }
        transfer.timeout.set_single_shot(true);
        let weak = transfer.this.clone();
        transfer.timeout.set_callback(move || {
            if let Some(transfer) = weak.upgrade() {
                transfer.finish(false);
            }
        });
        transfer.timeout.start_with(TRANSFER_TIMEOUT);
        let weak = transfer.this.clone();
        danphe_base::event_loop::post(move || {
            if let Some(transfer) = weak.upgrade() {
                transfer.pump();
            }
        });
        transfer
    }

    fn is_finished(&self) -> bool {
        self.fd.borrow().is_none()
    }

    fn pump(&self) {
        let Some(raw) = self.fd.borrow().as_ref().map(|fd| fd.as_raw_fd()) else { return };
        if !self.valid {
            self.finish(false);
            return;
        }
        for _ in 0..16 {
            let mut buffer = [0u8; 4096];
            let n = if self.writing {
                let bytes = self.bytes.borrow();
                let offset = self.offset.get();
                if offset == bytes.len() {
                    drop(bytes);
                    self.finish(true);
                    return;
                }
                let length = (bytes.len() - offset).min(4096);
                // SAFETY: writes from our own buffer. A reader that went
                // away makes it fail with EPIPE: Rust programs ignore SIGPIPE.
                unsafe { libc::write(raw, bytes[offset..].as_ptr().cast(), length) }
            } else {
                // SAFETY: reads into our own buffer.
                unsafe { libc::read(raw, buffer.as_mut_ptr().cast(), buffer.len()) }
            };
            let error = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if n > 0 {
                let n = n as usize;
                if self.writing {
                    self.offset.set(self.offset.get() + n);
                } else {
                    if n > self.limit - self.bytes.borrow().len() {
                        self.finish(false);
                        return;
                    }
                    self.bytes.borrow_mut().extend_from_slice(&buffer[..n]);
                }
            } else if !self.writing && n == 0 {
                self.finish(true);
                return;
            } else if n < 0 && (error == libc::EAGAIN || error == libc::EWOULDBLOCK) {
                return;
            } else if n < 0 && error == libc::EINTR {
                continue;
            } else {
                self.finish(false);
                return;
            }
        }
    }

    fn finish(&self, success: bool) {
        let Some(fd) = self.fd.borrow_mut().take() else { return };
        self.timeout.stop();
        if let (Some(watch), Some(event_loop)) = (self.watch.take(), EventLoop::current()) {
            event_loop.unwatch(watch);
        }
        drop(fd);
        let completion = self.completion.borrow_mut().take();
        let bytes = std::mem::take(&mut *self.bytes.borrow_mut());
        if let Some(completion) = completion {
            completion(success, bytes);
        }
    }
}

impl Drop for PipeTransfer {
    fn drop(&mut self) {
        if let (Some(watch), Some(event_loop)) = (self.watch.take(), EventLoop::current()) {
            event_loop.unwatch(watch);
        }
    }
}

// What the compositor said during a dispatch, handed on after it.
enum Event {
    Global { name: u32, interface: String, version: u32 },
    GlobalRemoved(u32),
    Synced,
    Offer(offer_v1::ExtDataControlOfferV1),
    Format(offer_v1::ExtDataControlOfferV1, String),
    Selection(Option<offer_v1::ExtDataControlOfferV1>),
    Finished,
    PrimarySelection(Option<offer_v1::ExtDataControlOfferV1>),
    Send(source_v1::ExtDataControlSourceV1, String, OwnedFd),
    Cancelled(source_v1::ExtDataControlSourceV1),
}

#[derive(Default)]
struct State {
    events: Vec<Event>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(state: &mut Self, _: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_registry::Event::Global { name, interface, version } => state.events.push(Event::Global { name, interface, version }),
            wl_registry::Event::GlobalRemove { name } => state.events.push(Event::GlobalRemoved(name)),
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(state: &mut Self, _: &wl_callback::WlCallback, event: wl_callback::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_callback::Event::Done { .. } = event {
            state.events.push(Event::Synced);
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<manager_v1::ExtDataControlManagerV1, ()> for State {
    fn event(_: &mut Self, _: &manager_v1::ExtDataControlManagerV1, _: manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<device_v1::ExtDataControlDeviceV1, ()> for State {
    fn event(state: &mut Self, _: &device_v1::ExtDataControlDeviceV1, event: device_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            device_v1::Event::DataOffer { id } => state.events.push(Event::Offer(id)),
            device_v1::Event::Selection { id } => state.events.push(Event::Selection(id)),
            device_v1::Event::Finished => state.events.push(Event::Finished),
            device_v1::Event::PrimarySelection { id } => state.events.push(Event::PrimarySelection(id)),
            _ => {}
        }
    }

    event_created_child!(State, device_v1::ExtDataControlDeviceV1, [
        device_v1::EVT_DATA_OFFER_OPCODE => (offer_v1::ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<offer_v1::ExtDataControlOfferV1, ()> for State {
    fn event(state: &mut Self, offer: &offer_v1::ExtDataControlOfferV1, event: offer_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let offer_v1::Event::Offer { mime_type } = event {
            state.events.push(Event::Format(offer.clone(), mime_type));
        }
    }
}

impl Dispatch<source_v1::ExtDataControlSourceV1, ()> for State {
    fn event(state: &mut Self, source: &source_v1::ExtDataControlSourceV1, event: source_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            source_v1::Event::Send { mime_type, fd } => state.events.push(Event::Send(source.clone(), mime_type, fd)),
            source_v1::Event::Cancelled => state.events.push(Event::Cancelled(source.clone())),
            _ => {}
        }
    }
}

#[derive(Default)]
struct Offer {
    proxy: Option<offer_v1::ExtDataControlOfferV1>,
    formats: Vec<String>,
    too_many_formats: bool,
}

impl Drop for Offer {
    fn drop(&mut self) {
        if let Some(proxy) = self.proxy.take() {
            proxy.destroy();
        }
    }
}

struct Source {
    proxy: source_v1::ExtDataControlSourceV1,
    bytes: HashMap<String, Vec<u8>>,
    writes: Vec<Rc<PipeTransfer>>,
}

impl Drop for Source {
    fn drop(&mut self) {
        self.proxy.destroy();
    }
}

struct Wayland {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    watch: WatchId,
    registry: wl_registry::WlRegistry,
    seat: Option<wl_seat::WlSeat>,
    manager_name: u32,
    manager_version: u32,
    manager: Option<manager_v1::ExtDataControlManagerV1>,
    device: Option<device_v1::ExtDataControlDeviceV1>,
}

impl Drop for Wayland {
    fn drop(&mut self) {
        if let Some(device) = self.device.take() {
            device.destroy();
        }
        if let Some(manager) = self.manager.take() {
            manager.destroy();
        }
        let _ = self.connection.flush();
        if let Some(event_loop) = EventLoop::current() {
            event_loop.unwatch(self.watch);
        }
    }
}

struct Inner {
    this: Weak<Inner>,
    wayland: RefCell<Option<Wayland>>,
    pending: RefCell<HashMap<wayland_client::backend::ObjectId, Offer>>,
    selection: RefCell<Option<Offer>>,
    source: RefCell<Option<Source>>,
    snapshot: RefCell<Option<ClipboardData>>,
    collecting: RefCell<Option<ClipboardData>>,
    reader: RefCell<Option<Rc<PipeTransfer>>>,
    collect_timeout: Timer,
    generation: Cell<u64>,
    total_bytes: Cell<usize>,
    format_index: Cell<usize>,
    availability_changed: Signal,
    data_changed: Signal,
}

/// The clipboard through data-control, on a Wayland connection of its own.
pub struct WaylandClipboard(Rc<Inner>);

impl WaylandClipboard {
    pub fn new() -> WaylandClipboard {
        let inner = Rc::new_cyclic(|this| Inner {
            this: this.clone(),
            wayland: RefCell::new(None),
            pending: RefCell::new(HashMap::new()),
            selection: RefCell::new(None),
            source: RefCell::new(None),
            snapshot: RefCell::new(None),
            collecting: RefCell::new(None),
            reader: RefCell::new(None),
            collect_timeout: Timer::new(),
            generation: Cell::new(0),
            total_bytes: Cell::new(0),
            format_index: Cell::new(0),
            availability_changed: Signal::new(),
            data_changed: Signal::new(),
        });
        let weak = inner.this.clone();
        danphe_base::event_loop::post(move || {
            if let Some(inner) = weak.upgrade() {
                inner.start();
            }
        });
        WaylandClipboard(inner)
    }

    pub fn is_available(&self) -> bool {
        self.0.wayland.borrow().as_ref().is_some_and(|wayland| wayland.device.is_some())
    }

    /// None until a selection has been read whole.
    pub fn data(&self) -> Option<ClipboardData> {
        self.0.snapshot.borrow().clone()
    }

    pub fn set_data(&self, data: ClipboardData) {
        self.0.publish(data);
    }

    pub fn availability_changed(&self) -> &Signal {
        &self.0.availability_changed
    }

    pub fn data_changed(&self) -> &Signal {
        &self.0.data_changed
    }
}

impl Default for WaylandClipboard {
    fn default() -> Self {
        WaylandClipboard::new()
    }
}

impl Inner {
    fn reset(&self) {
        self.generation.set(self.generation.get() + 1);
        self.reader.borrow_mut().take();
        self.selection.borrow_mut().take();
        self.pending.borrow_mut().clear();
        self.source.borrow_mut().take();
        self.snapshot.borrow_mut().take();
        self.collecting.borrow_mut().take();
        self.wayland.borrow_mut().take();
    }

    fn failed(&self) {
        if self.wayland.borrow().is_none() {
            return;
        }
        self.reset();
        self.availability_changed.fire();
    }

    // Protocol events must be handled before what they refer to goes.
    fn fail_later(&self) {
        let weak = self.this.clone();
        danphe_base::event_loop::post(move || {
            if let Some(inner) = weak.upgrade() {
                inner.failed();
            }
        });
    }

    fn flush(&self) {
        let result = {
            let wayland = self.wayland.borrow();
            let Some(wayland) = &*wayland else { return };
            let result = wayland.connection.flush();
            let blocked = matches!(&result, Err(wayland_client::backend::WaylandError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock);
            if let Some(event_loop) = EventLoop::current() {
                event_loop.set_watch_events(wayland.watch, if blocked { READABLE | WRITABLE } else { READABLE });
            }
            if blocked { Ok(()) } else { result }
        };
        if result.is_err() {
            self.fail_later();
        }
    }

    fn start(&self) {
        // WAYLAND_DISPLAY, else wayland-0.
        let Ok(connection) = Connection::connect_to_env() else { return };
        let Some(event_loop) = EventLoop::current() else { return };
        let queue = connection.new_event_queue::<State>();
        let handle = queue.handle();
        let registry = connection.display().get_registry(&handle, ());
        let fd = connection.backend().poll_fd().as_raw_fd();
        let weak = self.this.clone();
        let Ok(watch) = event_loop.watch(fd, READABLE, move |ready| {
            if let Some(inner) = weak.upgrade() {
                inner.ready(ready);
            }
        }) else {
            return;
        };
        connection.display().sync(&handle, ());
        *self.wayland.borrow_mut() = Some(Wayland {
            connection,
            queue,
            state: State::default(),
            watch,
            registry,
            seat: None,
            manager_name: 0,
            manager_version: 0,
            manager: None,
            device: None,
        });
        self.flush();
    }

    fn ready(&self, ready: u32) {
        if ready & WRITABLE != 0 {
            self.flush();
            if ready & (READABLE | danphe_base::event_loop::HANG_UP) == 0 {
                return;
            }
        }
        let events = {
            let mut wayland = self.wayland.borrow_mut();
            let Some(wayland) = &mut *wayland else { return };
            let mut lost = false;
            if let Some(guard) = wayland.queue.prepare_read() {
                match guard.read() {
                    Ok(_) => {}
                    Err(wayland_client::backend::WaylandError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(_) => lost = true,
                }
            }
            if !lost && wayland.queue.dispatch_pending(&mut wayland.state).is_err() {
                lost = true;
            }
            let events = std::mem::take(&mut wayland.state.events);
            if lost { None } else { Some(events) }
        };
        let Some(events) = events else {
            self.failed();
            return;
        };
        for event in events {
            self.handle(event);
        }
        self.flush();
    }

    fn handle(&self, event: Event) {
        match event {
            Event::Global { name, interface, version } => {
                let mut wayland = self.wayland.borrow_mut();
                let Some(wayland) = &mut *wayland else { return };
                if interface == "wl_seat" && wayland.seat.is_none() {
                    wayland.seat = Some(wayland.registry.bind::<wl_seat::WlSeat, _, _>(name, 1, &wayland.queue.handle(), ()));
                }
                if interface == "ext_data_control_manager_v1" {
                    wayland.manager_name = name;
                    wayland.manager_version = version.min(1);
                }
            }
            Event::GlobalRemoved(name) => {
                let ours = self.wayland.borrow().as_ref().is_some_and(|wayland| wayland.manager.is_some() && name == wayland.manager_name);
                if ours {
                    self.fail_later();
                }
            }
            Event::Synced => self.bind(),
            Event::Offer(proxy) => {
                self.pending.borrow_mut().insert(proxy.id(), Offer { proxy: Some(proxy), formats: Vec::new(), too_many_formats: false });
            }
            Event::Format(proxy, format) => {
                let mut pending = self.pending.borrow_mut();
                let Some(offer) = pending.get_mut(&proxy.id()) else { return };
                // SAVE_TARGETS is a clipboard manager's handshake, not a payload.
                if format == "SAVE_TARGETS" || offer.formats.contains(&format) {
                    return;
                }
                if offer.formats.len() >= MAX_FORMATS || format.len() > 1024 {
                    offer.too_many_formats = true;
                    return;
                }
                offer.formats.push(format);
            }
            Event::Selection(proxy) => self.select(proxy),
            Event::Finished => self.fail_later(),
            Event::PrimarySelection(proxy) => {
                if let Some(proxy) = proxy {
                    self.pending.borrow_mut().remove(&proxy.id());
                }
            }
            Event::Send(source, mime, fd) => {
                let mut current = self.source.borrow_mut();
                let Some(current) = current.as_mut().filter(|current| current.proxy == source) else { return };
                current.writes.retain(|write| !write.is_finished());
                let Some(bytes) = current.bytes.get(&mime).cloned() else { return };
                if current.writes.len() >= 16 {
                    return;
                }
                current.writes.push(PipeTransfer::new(fd, true, bytes, MAX_CLIPBOARD_BYTES, None));
            }
            Event::Cancelled(source) => {
                if let Some(current) = self.source.borrow_mut().as_mut().filter(|current| current.proxy == source) {
                    current.bytes.clear();
                }
            }
        }
    }

    fn bind(&self) {
        {
            let mut wayland = self.wayland.borrow_mut();
            let Some(wayland) = &mut *wayland else { return };
            let Some(seat) = wayland.seat.clone() else { return };
            if wayland.manager_name == 0 {
                return;
            }
            let handle = wayland.queue.handle();
            let manager = wayland.registry.bind::<manager_v1::ExtDataControlManagerV1, _, _>(
                wayland.manager_name,
                wayland.manager_version,
                &handle,
                (),
            );
            wayland.device = Some(manager.get_data_device(&seat, &handle, ()));
            wayland.manager = Some(manager);
        }
        self.flush();
        self.availability_changed.fire();
    }

    fn select(&self, proxy: Option<offer_v1::ExtDataControlOfferV1>) {
        self.generation.set(self.generation.get() + 1);
        self.reader.borrow_mut().take();
        self.collecting.borrow_mut().take();
        self.snapshot.borrow_mut().take();
        self.selection.borrow_mut().take();
        if let Some(proxy) = proxy {
            *self.selection.borrow_mut() = self.pending.borrow_mut().remove(&proxy.id());
        }
        let usable = self.selection.borrow().as_ref().is_some_and(|offer| !offer.too_many_formats);
        if !usable {
            self.data_changed.fire();
            return;
        }
        let expected = self.generation.get();
        self.collect_timeout.set_single_shot(true);
        let weak = self.this.clone();
        self.collect_timeout.set_callback(move || {
            let Some(inner) = weak.upgrade() else { return };
            if expected != inner.generation.get() || inner.collecting.borrow().is_none() {
                return;
            }
            inner.reader.borrow_mut().take();
            inner.collecting.borrow_mut().take();
        });
        self.collect_timeout.start_with(TRANSFER_TIMEOUT);
        *self.collecting.borrow_mut() = Some(Vec::new());
        self.format_index.set(0);
        self.total_bytes.set(0);
        self.read_next();
    }

    fn read_next(&self) {
        let index = self.format_index.get();
        let format = match &*self.selection.borrow() {
            None => return,
            Some(selection) => selection.formats.get(index).cloned(),
        };
        let Some(format) = format else {
            let collected = self.collecting.borrow_mut().take();
            *self.snapshot.borrow_mut() = collected;
            self.data_changed.fire();
            return;
        };
        self.format_index.set(index + 1);
        let mut fds = [0; 2];
        // SAFETY: pipe2 fills the two descriptors, owned below.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } < 0 {
            self.collecting.borrow_mut().take();
            return;
        }
        let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        if let Some(proxy) = self.selection.borrow().as_ref().and_then(|offer| offer.proxy.clone()) {
            proxy.receive(format.clone(), write.as_fd());
        }
        drop(write);
        let expected = self.generation.get();
        let weak = self.this.clone();
        let limit = MAX_CLIPBOARD_BYTES - self.total_bytes.get();
        let reader = PipeTransfer::new(
            read,
            false,
            Vec::new(),
            limit,
            Some(Box::new(move |complete, bytes| {
                let Some(inner) = weak.upgrade() else { return };
                // The finished reader goes on the next turn, outside its own call.
                let finished = inner.reader.borrow_mut().take();
                danphe_base::event_loop::post(move || drop(finished));
                if expected != inner.generation.get() {
                    return;
                }
                if !complete {
                    inner.collecting.borrow_mut().take();
                    return;
                }
                inner.total_bytes.set(inner.total_bytes.get() + bytes.len());
                if let Some(collecting) = inner.collecting.borrow_mut().as_mut() {
                    collecting.push((format, bytes));
                }
                inner.read_next();
            })),
        );
        *self.reader.borrow_mut() = Some(reader);
        self.flush();
    }

    fn publish(&self, data: ClipboardData) {
        {
            let wayland = self.wayland.borrow();
            let Some(wayland) = &*wayland else { return };
            let (Some(manager), Some(device)) = (&wayland.manager, &wayland.device) else { return };
            if data.len() > MAX_FORMATS {
                return;
            }
            let mut bytes = HashMap::new();
            let mut size = 0;
            for (format, content) in &data {
                size += content.len();
                if size > MAX_CLIPBOARD_BYTES {
                    return;
                }
                bytes.insert(format.clone(), content.clone());
            }
            let proxy = manager.create_data_source(&wayland.queue.handle(), ());
            // Offered in the order the selection had them.
            for (format, _) in &data {
                proxy.offer(format.clone());
            }
            device.set_selection(Some(&proxy));
            *self.source.borrow_mut() = Some(Source { proxy, bytes, writes: Vec::new() });
        }
        *self.snapshot.borrow_mut() = Some(data);
        self.flush();
    }
}

/// Keeps the clipboard: every selection read whole is offered again from
/// here, marked as this process's own.
pub struct Clipboard {
    clipboard: Rc<WaylandClipboard>,
    _subscriptions: Vec<Subscription>,
}

impl Clipboard {
    pub fn new() -> Clipboard {
        let clipboard = Rc::new(WaylandClipboard::new());
        let mut subscriptions = Vec::new();
        for signal in [clipboard.data_changed(), clipboard.availability_changed()] {
            let weak = Rc::downgrade(&clipboard);
            subscriptions.push(signal.connect(move |_| {
                let Some(clipboard) = weak.upgrade() else { return };
                if !clipboard.is_available() {
                    return;
                }
                let Some(data) = clipboard.data() else { return };
                if let Some(copy) = republished(&data) {
                    clipboard.set_data(copy);
                }
            }));
        }
        Clipboard { clipboard, _subscriptions: subscriptions }
    }

    pub fn wayland(&self) -> &WaylandClipboard {
        &self.clipboard
    }
}

impl Default for Clipboard {
    fn default() -> Self {
        Clipboard::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selection_is_offered_again_once_with_the_marker() {
        let data: ClipboardData = vec![("text/plain".into(), b"hello".to_vec()), (MARKER.into(), b"0".to_vec())];
        let copy = republished(&data).unwrap();
        assert_eq!(copy, vec![("text/plain".into(), b"hello".to_vec()), (MARKER.into(), b"1".to_vec())]);
        assert!(republished(&copy).is_none());
        assert!(republished(&Vec::new()).is_none());
    }
}
