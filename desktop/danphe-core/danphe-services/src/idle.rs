// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! How long the person has been away, from the compositor's idle
//! notifications (ext-idle-notify-v1), on a Wayland connection of their
//! own. A lost compositor counts as the person's return; the connection is
//! tried again every second.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::os::fd::AsRawFd;
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::event_loop::{READABLE, WRITABLE, WatchId};
use danphe_base::{EventLoop, Signal};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::{ext_idle_notification_v1, ext_idle_notifier_v1};

use crate::timer::Timer;

const RETRY: Duration = Duration::from_secs(1);

// What the compositor said during a dispatch, handed on after it.
enum Event {
    Global { name: u32, interface: String },
    GlobalRemoved(u32),
    Idled(i32),
    Resumed,
}

#[derive(Default)]
struct State {
    events: Vec<Event>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, .. } => state.events.push(Event::Global { name, interface }),
            wl_registry::Event::GlobalRemove { name } => state.events.push(Event::GlobalRemoved(name)),
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ext_idle_notifier_v1::ExtIdleNotifierV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ext_idle_notifier_v1::ExtIdleNotifierV1,
        _: ext_idle_notifier_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, i32> for State {
    fn event(
        state: &mut Self,
        _: &ext_idle_notification_v1::ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        id: &i32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => state.events.push(Event::Idled(*id)),
            ext_idle_notification_v1::Event::Resumed => state.events.push(Event::Resumed),
            _ => {}
        }
    }
}

struct Wayland {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    watch: WatchId,
    _registry: wl_registry::WlRegistry,
    seat: Option<(u32, wl_seat::WlSeat)>,
    manager: Option<(u32, ext_idle_notifier_v1::ExtIdleNotifierV1)>,
}

struct Timeout {
    milliseconds: i32,
    proxy: Option<ext_idle_notification_v1::ExtIdleNotificationV1>,
}

struct Inner {
    this: Weak<Inner>,
    retry: Timer,
    timeouts: RefCell<BTreeMap<i32, Timeout>>,
    next_id: Cell<i32>,
    wayland: RefCell<Option<Wayland>>,
    failing: Cell<bool>,
    timeout_reached: Signal<(i32, i32)>,
    resumed: Signal,
}

/// The idle notifications; timeouts added stay across reconnections.
#[derive(Clone)]
pub struct WaylandIdle(Rc<Inner>);

impl Default for WaylandIdle {
    fn default() -> Self {
        WaylandIdle::new()
    }
}

impl WaylandIdle {
    pub fn new() -> WaylandIdle {
        let inner = Rc::new_cyclic(|this| Inner {
            this: this.clone(),
            retry: Timer::new(),
            timeouts: RefCell::new(BTreeMap::new()),
            next_id: Cell::new(0),
            wayland: RefCell::new(None),
            failing: Cell::new(false),
            timeout_reached: Signal::new(),
            resumed: Signal::new(),
        });
        inner.retry.set_single_shot(true);
        inner.retry.set_interval(RETRY);
        let weak = inner.this.clone();
        inner.retry.set_callback(move || {
            if let Some(inner) = weak.upgrade() {
                inner.start();
            }
        });
        let weak = inner.this.clone();
        danphe_base::event_loop::post(move || {
            if let Some(inner) = weak.upgrade() {
                inner.start();
            }
        });
        WaylandIdle(inner)
    }

    /// Notified with (id, milliseconds) once the person has been away that long.
    pub fn timeout_reached(&self) -> &Signal<(i32, i32)> {
        &self.0.timeout_reached
    }

    /// The person came back, or the compositor went away.
    pub fn resumed(&self) -> &Signal {
        &self.0.resumed
    }

    pub fn add_timeout(&self, milliseconds: i32) -> i32 {
        let id = self.0.next_id.get() + 1;
        self.0.next_id.set(id);
        self.0.timeouts.borrow_mut().insert(id, Timeout { milliseconds: milliseconds.max(0), proxy: None });
        self.0.bind_timeout(id);
        self.0.flush();
        id
    }

    pub fn remove_timeout(&self, id: i32) {
        let Some(timeout) = self.0.timeouts.borrow_mut().remove(&id) else { return };
        if let Some(proxy) = timeout.proxy {
            proxy.destroy();
        }
        self.0.flush();
    }
}

impl Inner {
    fn reset(&self) {
        let Some(wayland) = self.wayland.borrow_mut().take() else { return };
        if let Some(event_loop) = EventLoop::current() {
            event_loop.unwatch(wayland.watch);
        }
        for timeout in self.timeouts.borrow_mut().values_mut() {
            if let Some(proxy) = timeout.proxy.take() {
                proxy.destroy();
            }
        }
        if let Some((_, manager)) = &wayland.manager {
            manager.destroy();
        }
        let _ = wayland.connection.flush();
    }

    fn failed(&self) {
        if self.failing.replace(true) {
            return;
        }
        if let (Some(wayland), Some(event_loop)) = (&*self.wayland.borrow(), EventLoop::current()) {
            event_loop.set_watch_events(wayland.watch, 0);
        }
        let weak = self.this.clone();
        danphe_base::event_loop::post(move || {
            let Some(inner) = weak.upgrade() else { return };
            inner.reset();
            inner.failing.set(false);
            inner.resumed.fire();
            inner.retry.start();
        });
    }

    fn flush(&self) {
        if self.failing.get() {
            return;
        }
        let result = {
            let wayland = self.wayland.borrow();
            let Some(wayland) = &*wayland else { return };
            let result = wayland.connection.flush();
            let events = match &result {
                Err(wayland_client::backend::WaylandError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    READABLE | WRITABLE
                }
                _ => READABLE,
            };
            if let Some(event_loop) = EventLoop::current() {
                event_loop.set_watch_events(wayland.watch, events);
            }
            result
        };
        match result {
            Err(wayland_client::backend::WaylandError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => self.failed(),
            Ok(()) => {}
        }
    }

    fn bind_timeout(&self, id: i32) {
        if self.failing.get() {
            return;
        }
        let wayland = self.wayland.borrow();
        let Some(wayland) = &*wayland else { return };
        let (Some((_, seat)), Some((_, manager))) = (&wayland.seat, &wayland.manager) else { return };
        let mut timeouts = self.timeouts.borrow_mut();
        let Some(timeout) = timeouts.get_mut(&id) else { return };
        if timeout.proxy.is_some() {
            return;
        }
        timeout.proxy = Some(manager.get_idle_notification(timeout.milliseconds as u32, seat, &wayland.queue.handle(), id));
    }

    fn start(&self) {
        // WAYLAND_DISPLAY, else wayland-0.
        let Ok(connection) = Connection::connect_to_env() else {
            self.retry.start();
            return;
        };
        let Some(event_loop) = EventLoop::current() else { return };
        let queue = connection.new_event_queue::<State>();
        let registry = connection.display().get_registry(&queue.handle(), ());
        let fd = connection.backend().poll_fd().as_raw_fd();
        let weak = self.this.clone();
        let watch = event_loop.watch(fd, READABLE, move |ready| {
            if let Some(inner) = weak.upgrade() {
                inner.ready(ready);
            }
        });
        let Ok(watch) = watch else {
            self.retry.start();
            return;
        };
        *self.wayland.borrow_mut() =
            Some(Wayland { connection, queue, state: State::default(), watch, _registry: registry, seat: None, manager: None });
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
            if lost {
                drop(events);
                None
            } else {
                Some(events)
            }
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
            Event::Global { name, interface } => {
                {
                    let mut wayland = self.wayland.borrow_mut();
                    let Some(wayland) = &mut *wayland else { return };
                    let handle = wayland.queue.handle();
                    if interface == "wl_seat" && wayland.seat.is_none() {
                        let seat = wayland._registry.bind::<wl_seat::WlSeat, _, _>(name, 1, &handle, ());
                        wayland.seat = Some((name, seat));
                    } else if interface == "ext_idle_notifier_v1" && wayland.manager.is_none() {
                        let manager =
                            wayland._registry.bind::<ext_idle_notifier_v1::ExtIdleNotifierV1, _, _>(name, 1, &handle, ());
                        wayland.manager = Some((name, manager));
                    }
                }
                let ids: Vec<i32> = self.timeouts.borrow().keys().copied().collect();
                for id in ids {
                    self.bind_timeout(id);
                }
            }
            Event::GlobalRemoved(name) => {
                let ours = self.wayland.borrow().as_ref().is_some_and(|wayland| {
                    wayland.seat.as_ref().is_some_and(|(seat, _)| *seat == name)
                        || wayland.manager.as_ref().is_some_and(|(manager, _)| *manager == name)
                });
                if ours {
                    self.failed();
                }
            }
            Event::Idled(id) => {
                let milliseconds = self.timeouts.borrow().get(&id).map(|timeout| timeout.milliseconds);
                if let Some(milliseconds) = milliseconds {
                    self.timeout_reached.emit(&(id, milliseconds));
                }
            }
            Event::Resumed => self.resumed.fire(),
        }
    }
}
