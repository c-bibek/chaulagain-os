// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The daemon on a bus of the test's own, with the types the real services
//! and clients use, as `busctl introspect` shows them on Danphe:
//!
//! - org.danphe.DisplayManager, which danphe-session and danphe-services
//!   call: SwitchToGreeter (), SetBackgroundPicture (h),
//!   SetBackgroundColor (s), SetLanguage (a{ss}), none answering a value;
//! - org.freedesktop.login1.Manager.ActivateSession (s), answering nothing;
//! - org.freedesktop.DBus.GetConnectionUnixUser (s), answering u, and
//!   RequestName (su), answering u.
//!
//! The stand-in for logind takes ActivateSession only with exactly "s".
//! Skipped where there is no dbus-daemon.

use std::collections::HashMap;
use std::os::fd::{AsFd, OwnedFd};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use danphe_base::EventLoop;
use danphe_base::file::TemporaryDirectory;
use danphe_dm::bus::{self, Call, Request, SystemBus};
use zbus::message::Header;
use zbus::{Connection, interface};

struct Bus {
    daemon: Child,
    address: String,
    _directory: TemporaryDirectory,
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

// A bus of the test's own, where anyone may own and call anything.
fn private_bus() -> Option<Bus> {
    let directory = TemporaryDirectory::new(std::env::temp_dir(), "dm-bus-").ok()?;
    let socket = directory.path().join("bus");
    let config = directory.path().join("bus.conf");
    std::fs::write(
        &config,
        format!(
            "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\"\n \
             \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n<busconfig>\n  <type>system</type>\n  \
             <listen>unix:path={}</listen>\n  <auth>EXTERNAL</auth>\n  <policy context=\"default\">\n    \
             <allow user=\"*\"/>\n    <allow own=\"*\"/>\n    <allow send_destination=\"*\" eavesdrop=\"true\"/>\n    \
             <allow eavesdrop=\"true\"/>\n  </policy>\n</busconfig>\n",
            socket.display()
        ),
    )
    .ok()?;
    let daemon = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", config.display()))
        .arg("--nofork")
        .stdout(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !socket.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    Some(Bus { daemon, address: format!("unix:path={}", socket.display()), _directory: directory })
}

// logind as the daemon uses it: ActivateSession (s).
#[derive(Default)]
struct Login1 {
    activated: Arc<Mutex<Vec<(String, String)>>>,
}

#[interface(name = "org.freedesktop.login1.Manager")]
impl Login1 {
    async fn activate_session(&self, #[zbus(header)] header: Header<'_>, session_id: String) -> zbus::fdo::Result<()> {
        let signature = header.signature().to_string();
        self.activated.lock().unwrap().push((signature.clone(), session_id.clone()));
        if signature != "s" {
            return Err(zbus::fdo::Error::InvalidArgs(format!("expected s, got {signature}")));
        }
        if session_id == "missing" {
            return Err(zbus::fdo::Error::Failed("No session 'missing' known".into()));
        }
        Ok(())
    }
}

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    async_io::block_on(future)
}

fn connect(address: &str) -> Connection {
    block_on(async { zbus::connection::Builder::address(address)?.build().await }).unwrap()
}

// Turns the loop until done() holds.
fn run_until(event_loop: &EventLoop, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        if Instant::now() >= deadline {
            return false;
        }
        event_loop.turn(Some(Duration::from_millis(5)));
    }
    true
}

fn call_error(result: zbus::Result<zbus::Message>) -> (String, String) {
    match result {
        Err(zbus::Error::MethodError(name, message, _)) => (name.to_string(), message.unwrap_or_default()),
        other => panic!("expected an error, got {other:?}"),
    }
}

#[test]
fn the_bus_calls_take_the_real_types() {
    let Some(private) = private_bus() else {
        eprintln!("skipped: no dbus-daemon");
        return;
    };
    // SAFETY: the only test of this binary; set before any thread reads it.
    unsafe { std::env::set_var("DBUS_SYSTEM_BUS_ADDRESS", &private.address) };

    // The stand-in for logind.
    let activated = Arc::new(Mutex::new(Vec::new()));
    let logind = block_on(async {
        zbus::connection::Builder::address(private.address.as_str())?
            .serve_at("/org/freedesktop/login1", Login1 { activated: activated.clone() })?
            .name("org.freedesktop.login1")?
            .build()
            .await
    })
    .unwrap();

    let event_loop = EventLoop::new().unwrap();
    // Each call, as the loop takes it, answered at once.
    let seen: Rc<std::cell::RefCell<Vec<(String, String)>>> = Rc::default();
    let s = seen.clone();
    let receiver: Rc<dyn Fn(Call)> = Rc::new(move |call: Call| {
        let description = match &call.request {
            Request::SwitchToGreeter => "SwitchToGreeter".to_owned(),
            Request::SetBackgroundPicture(fd) => {
                let path = format!("/proc/self/fd/{}", std::os::fd::AsRawFd::as_raw_fd(fd));
                format!("SetBackgroundPicture {}", std::fs::metadata(path).is_ok_and(|m| m.is_file()))
            }
            Request::SetBackgroundColor(color) => format!("SetBackgroundColor {color}"),
            Request::SetLanguage(environment) => format!("SetLanguage {environment:?}"),
        };
        s.borrow_mut().push((call.sender().unwrap_or_default(), description));
        if matches!(call.request, Request::SwitchToGreeter) {
            call.reply_error("org.freedesktop.DBus.Error.AccessDenied", "Only the session's own user can end it");
        } else {
            call.reply();
        }
    });
    let id = bus::add_receiver(&receiver);
    let system = SystemBus::new();
    assert!(system.serve(event_loop.handle(), id));

    // A second daemon does not take the name over, nor wait for it.
    let other = SystemBus::new();
    assert!(!other.serve(event_loop.handle(), id));

    // The clients' calls, made on a thread of their own while the loop runs.
    let address = private.address.clone();
    let client = std::thread::spawn(move || {
        let connection = connect(&address);
        let unique = connection.unique_name().unwrap().to_string();
        let call = |method: &str, body: &dyn Fn(&Connection, &str) -> zbus::Result<zbus::Message>| {
            let _ = method;
            body(&connection, method)
        };
        let destination = Some(bus::BUS_NAME);
        let path = bus::OBJECT_PATH;
        let interface = Some(bus::INTERFACE);
        let mut results = HashMap::new();

        results.insert(
            "SwitchToGreeter",
            call("SwitchToGreeter", &|c, m| block_on(c.call_method(destination, path, interface, m, &()))),
        );
        let picture = std::fs::File::open("/proc/self/exe").unwrap();
        let fd: OwnedFd = picture.into();
        results.insert(
            "SetBackgroundPicture",
            call("SetBackgroundPicture", &|c, m| {
                block_on(c.call_method(destination, path, interface, m, &(zbus::zvariant::Fd::from(fd.as_fd()),)))
            }),
        );
        results.insert(
            "SetBackgroundColor",
            call("SetBackgroundColor", &|c, m| block_on(c.call_method(destination, path, interface, m, &("#2B8ADA",)))),
        );
        let language: HashMap<&str, &str> = HashMap::from([("LANG", "de_DE.UTF-8")]);
        results.insert(
            "SetLanguage",
            call("SetLanguage", &|c, m| block_on(c.call_method(destination, path, interface, m, &(language.clone(),)))),
        );
        // The wrong signature, and a method there is not.
        let wrong = block_on(connection.call_method(destination, path, interface, "SetBackgroundColor", &(7u32,)));
        let unknown = block_on(connection.call_method(destination, path, interface, "Reboot", &()));
        let xml: String = block_on(async {
            connection
                .call_method(destination, path, Some("org.freedesktop.DBus.Introspectable"), "Introspect", &())
                .await?
                .body()
                .deserialize()
        })
        .unwrap();
        (unique, results, wrong, unknown, xml)
    });

    // Each call reaches the loop, in order, with its arguments, and is
    // answered from there.
    assert!(run_until(&event_loop, || client.is_finished()));
    let seen = seen.borrow().clone();
    let sender = seen[0].0.clone();
    assert!(seen.iter().all(|(caller, _)| *caller == sender));
    let descriptions: Vec<&str> = seen.iter().map(|(_, description)| description.as_str()).collect();
    assert_eq!(
        descriptions,
        [
            "SwitchToGreeter",
            "SetBackgroundPicture true",
            "SetBackgroundColor #2B8ADA",
            "SetLanguage {\"LANG\": \"de_DE.UTF-8\"}"
        ]
    );

    let (unique, results, wrong, unknown, xml) = client.join().unwrap();
    assert_eq!(sender, unique);
    assert_eq!(
        call_error(results["SwitchToGreeter"].clone()),
        ("org.freedesktop.DBus.Error.AccessDenied".into(), "Only the session's own user can end it".into())
    );
    for method in ["SetBackgroundPicture", "SetBackgroundColor", "SetLanguage"] {
        let reply = results[method].as_ref().unwrap();
        assert_eq!(reply.body().signature().to_string(), "", "{method}");
    }
    assert_eq!(
        call_error(wrong),
        (
            "org.freedesktop.DBus.Error.InvalidArgs".into(),
            "Invalid arguments 'u' to call org.danphe.DisplayManager.SetBackgroundColor(), expecting 's'.".into()
        )
    );
    assert_eq!(
        call_error(unknown),
        (
            "org.freedesktop.DBus.Error.UnknownMethod".into(),
            "Unknown method Reboot or interface org.danphe.DisplayManager.".into()
        )
    );
    let interface = xml.split("<interface name=\"org.danphe.DisplayManager\">").nth(1).unwrap();
    let interface = interface.split("</interface>").next().unwrap();
    let lines: Vec<&str> = interface.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    assert_eq!(
        lines,
        [
            "<method name=\"SetBackgroundColor\">",
            "<arg type=\"s\" direction=\"in\"/>",
            "</method>",
            "<method name=\"SetBackgroundPicture\">",
            "<arg type=\"h\" direction=\"in\"/>",
            "</method>",
            "<method name=\"SetLanguage\">",
            "<arg type=\"a{ss}\" direction=\"in\"/>",
            "</method>",
            "<method name=\"SwitchToGreeter\">",
            "</method>",
        ]
    );

    // GetConnectionUnixUser (s) -> u, for a caller still connected; none
    // for one that is gone, as the client above is by now.
    let live = logind.unique_name().unwrap().to_string();
    assert_eq!(system.caller_uid(&live), Some(danphe_base::users::current_uid()));
    assert_eq!(system.caller_uid(&sender), None);

    // ActivateSession (s), and logind's message when it refuses.
    assert_eq!(system.activate_session("42"), Ok(()));
    assert_eq!(system.activate_session("missing"), Err("No session 'missing' known".to_owned()));
    assert_eq!(
        *activated.lock().unwrap(),
        [("s".to_owned(), "42".to_owned()), ("s".to_owned(), "missing".to_owned())]
    );

    bus::remove_receiver(id);
}
