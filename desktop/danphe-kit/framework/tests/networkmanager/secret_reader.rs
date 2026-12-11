// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

use std::cell::RefCell;
use std::rc::Rc;

use danphe_base::EventLoop;
use danphe_framework::networkmanager::SecretReader;
use danphe_framework::networkmanager::secret_reader::Secrets;
use danphe_framework::variant;

use crate::support::{Answer, StandIn, TestBus, wait_for};

const SERVICE: &str = "org.freedesktop.Secret.Service";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";
const SESSION: &str = "org.freedesktop.Secret.Session";

// A keyring whose only item is locked, and whose unlock prompt the user
// dismisses.
fn secret_service(bus: &TestBus) -> StandIn {
    let service = StandIn::new(bus);
    service.declare_real(&[SERVICE, PROMPT, SESSION]);
    service.with(|state| {
        state.flags.insert("any path".into(), true);
    });
    service.method(SERVICE, "OpenSession", |_, _| {
        Answer::Reply(vec![variant::wrapped(&variant::string("")), variant::object_path("/session/1")])
    });
    service.method(SERVICE, "SearchItems", |_, _| {
        Answer::Reply(vec![variant::object_path_list(&[]), variant::object_path_list(&["/item/1".into()])])
    });
    service.method(SERVICE, "Unlock", |_, _| Answer::Reply(vec![variant::object_path_list(&[]), variant::object_path("/prompt/1")]));
    service.method(PROMPT, "Prompt", |context, _| {
        context.emit("/prompt/1", PROMPT, "Completed", vec![
            zbus::zvariant::OwnedValue::from(true),
            variant::wrapped(&variant::object_path_list(&[])),
        ]);
        Answer::Reply(vec![])
    });
    service.method(SESSION, "Close", |_, _| Answer::Reply(vec![]));
    service
}

#[test]
fn dismissed_prompt_answers_with_nothing() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let service = secret_service(&bus);
    assert!(service.serve("org.freedesktop.secrets"));

    let loaded: Rc<RefCell<Option<Secrets>>> = Rc::new(RefCell::new(None));
    {
        let reader = SecretReader::with_bus(Some(bus.client()));
        let slot = loaded.clone();
        reader.load("uuid", "vpn", move |secrets| *slot.borrow_mut() = Some(secrets.clone()));
        assert!(wait_for(&event_loop, || loaded.borrow().is_some()));
    }
    assert_eq!(service.count("Prompt"), 1);
    assert!(loaded.borrow().as_ref().unwrap().is_empty());
    // The session it opened is closed again.
    assert!(wait_for(&event_loop, || service.count("Close") == 1));
    assert_eq!(service.last("Close").unwrap().path, "/session/1");
}
