// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The whole program on buses of the test's own: it takes its name once
//! every object is there, and each object is what the installed program
//! served, member for member (tests/xml, introspected on a Danphe machine),
//! since that is what the other programs call.

mod support;

use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::application_registry::ApplicationRegistry;
use danphe_services::appearance::Folders;
use danphe_services::application::{Environment, Parts, SERVICE, Services};
use danphe_services::battery::Battery;
use danphe_services::brightness::Roots;

use support::*;

fn installed(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/xml/{name}.xml", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn assert_same(name: &str, served: &str) {
    let interface = format!("org.danphe.Services.{name}");
    let expected = shape(&installed(name), &interface);
    assert!(!expected.is_empty(), "{name}: nothing installed to compare with");
    assert_eq!(shape(served, &interface), expected, "{name} differs from the installed program's");
}

#[test]
fn every_object_is_what_the_installed_program_served() {
    let _guard = serial();
    let home = Home::new();
    let Some(session_bus) = TestBus::start(home.directory.path()) else {
        eprintln!("skipped: no dbus-daemon to run a bus");
        return;
    };
    let system_directory = tempfile::tempdir().unwrap();
    let system_bus = TestBus::start(system_directory.path()).unwrap();
    let event_loop = EventLoop::new().unwrap();
    let parts = Parts::new(&event_loop.handle());
    let session = session_bus.services_with(&event_loop, |builder| parts.serve(builder));
    let system = system_bus.services(&event_loop);
    let roots = Roots { sys: home.path("sys"), dev: home.path("dev") };
    let folders = Folders { config: home.path("config"), data: home.path("data") };
    // The trash goes in a data folder that is there, as ~/.local/share is.
    std::fs::create_dir_all(&folders.data).unwrap();
    let environment = Environment { roots, wayland: false, registry: ApplicationRegistry::new(Vec::new(), Vec::new()), folders };
    let settings = danphe_services::settings::open(&home.path("services.conf"));
    let services = Services::new(&parts, Some(session.clone()), Some(system), settings.clone(), environment);
    assert!(services.request_name());

    // The battery's object comes and goes with the battery.
    let battery = Battery::new(None, settings);
    let added = std::rc::Rc::new(std::cell::Cell::new(None));
    let result = added.clone();
    battery.publish(&session, move |ok| result.set(Some(ok)));
    assert!(wait_for(&event_loop, || added.get().is_some()));
    assert_eq!(added.get(), Some(true));

    let client = session_bus.connect();
    for name in ["Appearance", "Battery", "Brightness", "BundleRunner", "Language", "NightLight", "Permissions", "Power", "SoftwareUpdate"] {
        let reader = client.clone();
        let path = format!("/org/danphe/Services/{name}");
        let xml = answer(&event_loop, call_in_thread(move || introspect(&reader, SERVICE, &path)));
        assert_same(name, &xml);
    }

    // The trash is made where the data goes.
    for folder in ["data/Trash/info", "data/Trash/files"] {
        assert!(std::path::Path::new(&home.path(folder)).is_dir(), "{folder}");
    }

    // And their properties read through the name, as programs read them.
    let reader = client.clone();
    let values = answer(
        &event_loop,
        call_in_thread(move || {
            let proxy = zbus::blocking::fdo::PropertiesProxy::builder(&reader)
                .destination(SERVICE)
                .unwrap()
                .path("/org/danphe/Services/Appearance")
                .unwrap()
                .build()
                .unwrap();
            proxy.get_all(zbus::names::InterfaceName::try_from("org.danphe.Services.Appearance").unwrap()).unwrap()
        }),
    );
    assert_eq!(values.len(), 17);
    assert_eq!(String::try_from(values["systemFont"].try_clone().unwrap()).unwrap(), "Inter");
    assert_eq!(i32::try_from(&values["cursorSize"]).unwrap(), 24);
    settle(&event_loop, Duration::from_millis(20));
    drop(services);
}
