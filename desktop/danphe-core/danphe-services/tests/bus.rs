// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Calls whose answer arrives later: a detached one keeps its callback
//! until the answer or the timeout, and lets it go then; a dropped one
//! never calls back.

mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_services::bus::{CallOptions, Reply, Target};
use zbus::interface;

use support::*;

struct Test;

#[interface(name = "org.danphe.Test")]
impl Test {
    #[zbus(name = "Echo")]
    fn echo(&self, text: String) -> String {
        text
    }

    // Answers only after the callers stopped waiting.
    #[zbus(name = "Hold")]
    async fn hold(&self) {
        async_io::Timer::after(Duration::from_secs(3)).await;
    }
}

fn target(service: &str) -> Target {
    Target::new(service, "/test", "org.danphe.Test")
}

#[test]
fn the_answer_arrives_and_the_callback_goes() {
    let _guard = serial();
    let directory = tempfile::tempdir().unwrap();
    let Some(bus) = TestBus::start(directory.path()) else {
        eprintln!("skipped: no dbus-daemon to run a bus");
        return;
    };
    let service = bus.connect();
    service.object_server().at("/test", Test).unwrap();
    let name = service.unique_name().unwrap().to_string();
    let event_loop = EventLoop::new().unwrap();
    let client = bus.services(&event_loop);

    let alive = Rc::new(());
    let answer = Rc::new(RefCell::new(None));
    let (kept, slot) = (alive.clone(), answer.clone());
    client
        .call_async(&target(&name), "Echo", &("pong",), CallOptions::default(), move |reply: Reply| {
            let _kept = &kept;
            *slot.borrow_mut() = Some(reply.ok().and_then(|message| message.body().deserialize::<String>().ok()));
        })
        .detach();

    assert!(wait_for(&event_loop, || answer.borrow().is_some()));
    assert_eq!(answer.borrow().clone().unwrap().as_deref(), Some("pong"));
    assert_eq!(Rc::strong_count(&alive), 1);
}

#[test]
fn a_detached_call_without_an_answer_ends_at_its_timeout() {
    let _guard = serial();
    let directory = tempfile::tempdir().unwrap();
    let Some(bus) = TestBus::start(directory.path()) else {
        eprintln!("skipped: no dbus-daemon to run a bus");
        return;
    };
    let service = bus.connect();
    service.object_server().at("/test", Test).unwrap();
    let name = service.unique_name().unwrap().to_string();
    let event_loop = EventLoop::new().unwrap();
    let client = bus.services(&event_loop);

    let alive = Rc::new(());
    let failed = Rc::new(RefCell::new(None));
    let (kept, slot) = (alive.clone(), failed.clone());
    let options = CallOptions { timeout: Duration::from_millis(200), ..CallOptions::default() };
    client
        .call_async(&target(&name), "Hold", &(), options, move |reply: Reply| {
            let _kept = &kept;
            *slot.borrow_mut() = Some(reply.err().map(|error| error.name));
        })
        .detach();

    settle(&event_loop, Duration::from_millis(50));
    assert!(failed.borrow().is_none());
    assert_eq!(Rc::strong_count(&alive), 2);
    assert!(wait_for(&event_loop, || failed.borrow().is_some()));
    assert_eq!(failed.borrow().clone().unwrap().as_deref(), Some("org.freedesktop.DBus.Error.NoReply"));
    assert_eq!(Rc::strong_count(&alive), 1);
}

#[test]
fn a_dropped_call_never_calls_back() {
    let _guard = serial();
    let directory = tempfile::tempdir().unwrap();
    let Some(bus) = TestBus::start(directory.path()) else {
        eprintln!("skipped: no dbus-daemon to run a bus");
        return;
    };
    let service = bus.connect();
    service.object_server().at("/test", Test).unwrap();
    let name = service.unique_name().unwrap().to_string();
    let event_loop = EventLoop::new().unwrap();
    let client = bus.services(&event_loop);

    let alive = Rc::new(());
    let answered = Rc::new(RefCell::new(false));
    let (kept, slot) = (alive.clone(), answered.clone());
    let call = client.call_async(&target(&name), "Echo", &("pong",), CallOptions::default(), move |_| {
        let _kept = &kept;
        *slot.borrow_mut() = true;
    });
    assert!(call.is_pending());
    drop(call);
    assert_eq!(Rc::strong_count(&alive), 1);
    settle(&event_loop, Duration::from_millis(100));
    assert!(!*answered.borrow());
}
