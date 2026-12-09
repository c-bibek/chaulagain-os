// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The proxy handed to the environment of what the session's bus and
//! systemd start, against a systemd of the test's own.

mod support;

use std::sync::{Arc, Mutex};

use danphe_base::EventLoop;
use danphe_services::proxy::ProxyService;
use zbus::interface;

use support::*;

type Calls = Arc<Mutex<Vec<(Vec<String>, Vec<String>)>>>;

struct Systemd {
    calls: Calls,
}

// Takes what systemd's manager takes: (asas).
#[interface(name = "org.freedesktop.systemd1.Manager")]
impl Systemd {
    #[zbus(name = "UnsetAndSetEnvironment")]
    fn unset_and_set_environment(&self, names: Vec<String>, assignments: Vec<String>) {
        self.calls.lock().unwrap().push((names, assignments));
    }
}

#[test]
fn the_proxy_reaches_the_environment_and_follows_its_settings() {
    let _guard = serial();
    let directory = tempfile::tempdir().unwrap();
    let Some(bus) = TestBus::start(directory.path()) else {
        eprintln!("skipped: no dbus-daemon to run a bus");
        return;
    };
    let calls = Calls::default();
    let systemd = bus.connect();
    systemd.object_server().at("/org/freedesktop/systemd1", Systemd { calls: calls.clone() }).unwrap();
    systemd.request_name("org.freedesktop.systemd1").unwrap();
    let event_loop = EventLoop::new().unwrap();
    let services = bus.services(&event_loop);
    let keyfile = directory.path().join("glib-2.0/settings/keyfile").to_string_lossy().into_owned();

    let _service = ProxyService::with_keyfile(Some(services), &keyfile);
    // The first pass always goes out: everything unset.
    assert!(wait_for(&event_loop, || calls.lock().unwrap().len() == 1));
    let (unset, assignments) = calls.lock().unwrap()[0].clone();
    assert_eq!(unset.len(), 10);
    assert!(unset.contains(&"HTTP_PROXY".to_owned()));
    assert!(assignments.is_empty());

    std::fs::write(
        &keyfile,
        "[system/proxy]\nmode='manual'\nignore-hosts=['localhost']\n\n[system/proxy/http]\nhost='proxy.example.com'\nport=3128\n",
    )
    .unwrap();
    assert!(wait_for(&event_loop, || calls.lock().unwrap().len() == 2));
    let (unset, assignments) = calls.lock().unwrap()[1].clone();
    assert_eq!(unset, ["ftp_proxy", "FTP_PROXY", "all_proxy", "ALL_PROXY"]);
    assert_eq!(
        assignments,
        [
            "http_proxy=http://proxy.example.com:3128",
            "HTTP_PROXY=http://proxy.example.com:3128",
            "https_proxy=http://proxy.example.com:3128",
            "HTTPS_PROXY=http://proxy.example.com:3128",
            "no_proxy=localhost",
            "NO_PROXY=localhost",
        ]
    );

    // A write that changes nothing the variables say goes nowhere.
    std::fs::write(
        &keyfile,
        "[system/proxy]\nmode='manual'\nignore-hosts=['localhost']\nautoconfig-url=''\n\n[system/proxy/http]\nhost='proxy.example.com'\nport=3128\n",
    )
    .unwrap();
    settle(&event_loop, std::time::Duration::from_millis(300));
    assert_eq!(calls.lock().unwrap().len(), 2);
}
