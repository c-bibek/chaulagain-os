// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The idle notifications against a compositor of the test's own, with a
//! seat and the idle notifier, dispatched by the test's loop.

mod support;

use std::cell::RefCell;
use std::os::fd::AsRawFd;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::event_loop::{READABLE, WatchId};
use danphe_services::idle::WaylandIdle;
use wayland_protocols::ext::idle_notify::v1::server::{ext_idle_notification_v1, ext_idle_notifier_v1};
use wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use wayland_server::protocol::wl_seat;
use wayland_server::{Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, ListeningSocket, New, Resource};

use support::*;

#[derive(Default)]
struct ServerState {
    notifications: Vec<(ext_idle_notification_v1::ExtIdleNotificationV1, u32)>,
}

struct ClientState;

impl ClientData for ClientState {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

impl GlobalDispatch<wl_seat::WlSeat, ()> for ServerState {
    fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, resource: New<wl_seat::WlSeat>, _: &(), init: &mut DataInit<'_, Self>) {
        init.init(resource, ());
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for ServerState {
    fn request(_: &mut Self, _: &Client, _: &wl_seat::WlSeat, _: wl_seat::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
}

impl GlobalDispatch<ext_idle_notifier_v1::ExtIdleNotifierV1, ()> for ServerState {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ext_idle_notifier_v1::ExtIdleNotifierV1>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<ext_idle_notifier_v1::ExtIdleNotifierV1, ()> for ServerState {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ext_idle_notifier_v1::ExtIdleNotifierV1,
        request: ext_idle_notifier_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let ext_idle_notifier_v1::Request::GetIdleNotification { id, timeout, .. } = request {
            let notification = init.init(id, ());
            state.notifications.push((notification, timeout));
        }
    }
}

impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, ()> for ServerState {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ext_idle_notification_v1::ExtIdleNotificationV1,
        _: ext_idle_notification_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }

    fn destroyed(state: &mut Self, _: ClientId, resource: &ext_idle_notification_v1::ExtIdleNotificationV1, _: &()) {
        state.notifications.retain(|(notification, _)| notification.id() != resource.id());
    }
}

struct Server {
    display: Display<ServerState>,
    socket: ListeningSocket,
    state: ServerState,
}

impl Server {
    fn dispatch(&mut self) {
        while let Ok(Some(stream)) = self.socket.accept() {
            let _ = self.display.handle().insert_client(stream, Arc::new(ClientState));
        }
        let _ = self.display.dispatch_clients(&mut self.state);
        let _ = self.display.flush_clients();
    }
}

// The compositor and the loop's watches on it.
struct Compositor {
    server: Rc<RefCell<Option<Server>>>,
    watches: Vec<WatchId>,
}

impl Compositor {
    fn start(event_loop: &EventLoop) -> Compositor {
        let mut display = Display::<ServerState>::new().unwrap();
        let handle = display.handle();
        handle.create_global::<ServerState, wl_seat::WlSeat, ()>(1, ());
        handle.create_global::<ServerState, ext_idle_notifier_v1::ExtIdleNotifierV1, ()>(1, ());
        let socket = ListeningSocket::bind("idle-test").unwrap();
        let socket_fd = socket.as_raw_fd();
        let display_fd = display.backend().poll_fd().as_raw_fd();
        let server = Rc::new(RefCell::new(Some(Server { display, socket, state: ServerState::default() })));
        let mut watches = Vec::new();
        for fd in [socket_fd, display_fd] {
            let server = server.clone();
            watches.push(
                event_loop
                    .watch(fd, READABLE, move |_| {
                        if let Some(server) = &mut *server.borrow_mut() {
                            server.dispatch();
                        }
                    })
                    .unwrap(),
            );
        }
        Compositor { server, watches }
    }

    fn stop(self, event_loop: &EventLoop) {
        for watch in self.watches {
            event_loop.unwatch(watch);
        }
        self.server.borrow_mut().take();
    }

    fn notifications(&self) -> Vec<u32> {
        self.server.borrow().as_ref().map(|server| server.state.notifications.iter().map(|(_, timeout)| *timeout).collect()).unwrap_or_default()
    }

    fn send(&self, idled: bool) {
        let mut server = self.server.borrow_mut();
        let Some(server) = &mut *server else { return };
        if let Some((notification, _)) = server.state.notifications.first() {
            if idled {
                notification.idled();
            } else {
                notification.resumed();
            }
        }
        let _ = server.display.flush_clients();
    }
}

#[test]
fn dispatch_remove_and_reconnect() {
    let _guard = serial();
    let runtime = tempfile::tempdir().unwrap();
    // SAFETY: the tests of this file run one at a time.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", runtime.path());
        std::env::set_var("WAYLAND_DISPLAY", "idle-test");
    }
    let event_loop = EventLoop::new().unwrap();
    let mut compositor = Compositor::start(&event_loop);

    let idle = WaylandIdle::new();
    let timeouts = Rc::new(RefCell::new(Vec::new()));
    let resumes = Rc::new(RefCell::new(0));
    let recorded = timeouts.clone();
    let _timeouts = idle.timeout_reached().connect(move |reached| recorded.borrow_mut().push(*reached));
    let counted = resumes.clone();
    let _resumes = idle.resumed().connect(move |_| *counted.borrow_mut() += 1);

    let id = idle.add_timeout(250);
    assert!(wait_for(&event_loop, || compositor.notifications().len() == 1));
    assert_eq!(compositor.notifications(), [250]);
    compositor.send(true);
    assert!(wait_for(&event_loop, || timeouts.borrow().len() == 1));
    assert_eq!(timeouts.borrow()[0], (id, 250));
    compositor.send(false);
    assert!(wait_for(&event_loop, || *resumes.borrow() == 1));
    idle.remove_timeout(id);
    assert!(wait_for(&event_loop, || compositor.notifications().is_empty()));
    let retained = idle.add_timeout(700);
    assert!(wait_for(&event_loop, || compositor.notifications().len() == 1));

    compositor.stop(&event_loop);
    assert!(wait_for(&event_loop, || *resumes.borrow() == 2));
    compositor = Compositor::start(&event_loop);
    assert!(wait_for_within(&event_loop, Duration::from_secs(3), || compositor.notifications().len() == 1));
    assert_eq!(compositor.notifications(), [700]);
    compositor.send(true);
    assert!(wait_for(&event_loop, || timeouts.borrow().len() == 2));
    assert_eq!(*timeouts.borrow().last().unwrap(), (retained, 700));
    compositor.stop(&event_loop);
}
