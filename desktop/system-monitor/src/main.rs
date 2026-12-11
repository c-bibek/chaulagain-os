// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Danphe System Monitor.

use std::cell::RefCell;

use danphe_base::LoopHandle;
use danphe_base::application_registry::ApplicationRegistry;
use danphe_base::i18n;
use danphe_system_monitor_engine::{Monitor, Preferences};
use danphe_ui::Application;
use zbus::fdo::RequestNameFlags;
use zbus::zvariant::ObjectPath;

use danphe_system_monitor::applications;
use danphe_system_monitor::main_window::MainWindow;
use danphe_system_monitor::register_assets;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const SERVICE_NAME: &str = "org.danphe.SystemMonitor";
const OBJECT_PATH: &str = "/SystemMonitor";

thread_local! {
    static ACTIVE_WINDOW: RefCell<Option<MainWindow>> = const { RefCell::new(None) };
    static ACTIVE_MONITOR: RefCell<Option<Monitor>> = const { RefCell::new(None) };
}

struct SystemMonitorService {
    handle: LoopHandle,
    on_activate: fn(),
}

#[zbus::interface(name = "org.danphe.SystemMonitor")]
impl SystemMonitorService {
    #[zbus(name = "activateWindow")]
    fn activate_window(&self) {
        let on_activate = self.on_activate;
        self.handle.post(move || on_activate());
    }
}

/// What the command line asks for: `Some(code)` to exit at once.
fn parse_arguments(program: &str, arguments: &[String]) -> Option<i32> {
    let argument = arguments.first()?;
    match argument.as_str() {
        "-h" | "--help" | "-?" => {
            print!(
                "Usage: {program} [options]\nDanphe System Monitor\n\nOptions:\n  -h, --help     Displays help on commandline options.\n  -v, --version  Displays version information.\n"
            );
            Some(0)
        }
        "-v" | "--version" => {
            println!("danphe-system-monitor {VERSION}");
            Some(0)
        }
        other => {
            eprintln!("Unknown option '{}'.", other.trim_start_matches('-'));
            Some(1)
        }
    }
}

enum SingleInstance {
    Primary(zbus::Connection),
    ActivatedExisting,
    Unavailable,
}

fn activate_active_window() {
    ACTIVE_WINDOW.with(|slot| {
        if let Some(window) = slot.borrow().as_ref() {
            window.activate();
        }
    });
}

fn acquire_single_instance(handle: LoopHandle) -> SingleInstance {
    zbus::block_on(async move {
        let Ok(connection) = zbus::Connection::session().await else {
            return SingleInstance::Unavailable;
        };
        let Ok(path) = ObjectPath::try_from(OBJECT_PATH) else {
            return SingleInstance::Unavailable;
        };
        if connection
            .object_server()
            .at(path, SystemMonitorService { handle, on_activate: activate_active_window })
            .await
            .is_err()
        {
            return SingleInstance::Unavailable;
        }
        let Ok(name) = zbus::names::WellKnownName::try_from(SERVICE_NAME) else {
            return SingleInstance::Unavailable;
        };
        match connection.request_name_with_flags(name, RequestNameFlags::DoNotQueue.into()).await {
            Ok(zbus::fdo::RequestNameReply::PrimaryOwner)
            | Ok(zbus::fdo::RequestNameReply::AlreadyOwner) => SingleInstance::Primary(connection),
            _ => {
                if let Ok(proxy) = zbus::Proxy::new(&connection, SERVICE_NAME, OBJECT_PATH, SERVICE_NAME).await {
                    let _: zbus::Result<()> = proxy.call_method("activateWindow", &()).await.map(|_| ());
                }
                SingleInstance::ActivatedExisting
            }
        }
    })
}

fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    let program = arguments.first().cloned().unwrap_or_else(|| "danphe-system-monitor".into());
    if let Some(code) = parse_arguments(&program, &arguments[1.min(arguments.len())..]) {
        std::process::exit(code);
    }

    let app = match Application::new() {
        Ok(app) => app,
        Err(error) => {
            eprintln!("danphe-system-monitor: {error}");
            std::process::exit(1);
        }
    };
    app.set_application_id("danphe-system-monitor");
    i18n::set_domain("danphe-system-monitor");
    register_assets();

    let _bus_guard = match acquire_single_instance(app.event_loop().handle()) {
        SingleInstance::ActivatedExisting => std::process::exit(0),
        SingleInstance::Primary(connection) => Some(connection),
        SingleInstance::Unavailable => None,
    };

    let registry = ApplicationRegistry::system();
    let bus_connection = zbus::block_on(async { zbus::Connection::session().await.ok() });
    app.event_loop().spawn_local(registry.clone().run(bus_connection));

    let monitor = Monitor::new(applications::lookup(registry.clone()), &Preferences::default_path(), None);
    ACTIVE_MONITOR.with(|slot| *slot.borrow_mut() = Some(monitor.clone()));
    let handle = app.event_loop().handle();
    let _registry_sub = registry.subscribe(move || {
        handle.post(|| {
            ACTIVE_MONITOR.with(|slot| {
                if let Some(monitor) = slot.borrow().as_ref() {
                    monitor.applications_changed();
                }
            });
        });
    });

    let window = MainWindow::new(&monitor);
    ACTIVE_WINDOW.with(|slot| *slot.borrow_mut() = Some(window.clone()));
    window.window().show();

    let code = app.run();
    ACTIVE_WINDOW.with(|slot| *slot.borrow_mut() = None);
    ACTIVE_MONITOR.with(|slot| *slot.borrow_mut() = None);
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn options_are_answered_or_refused() {
        assert_eq!(parse_arguments("danphe-system-monitor", &[]), None);
        assert_eq!(parse_arguments("danphe-system-monitor", &["--help".into()]), Some(0));
        assert_eq!(parse_arguments("danphe-system-monitor", &["-h".into()]), Some(0));
        assert_eq!(parse_arguments("danphe-system-monitor", &["-?".into()]), Some(0));
        assert_eq!(parse_arguments("danphe-system-monitor", &["--version".into()]), Some(0));
        assert_eq!(parse_arguments("danphe-system-monitor", &["-v".into()]), Some(0));
        assert_eq!(parse_arguments("danphe-system-monitor", &["--bogus".into()]), Some(1));
    }

    #[test]
    fn dbus_service_exposes_activate_window_and_posts_to_loop() {
        let (service_end, client_end) = UnixStream::pair().unwrap();
        let event_loop = danphe_base::EventLoop::new().unwrap();
        let handle = event_loop.handle();
        let activated = Arc::new(AtomicBool::new(false));
        thread_local! {
            static TEST_ACTIVATED: std::cell::RefCell<Option<Arc<AtomicBool>>> = const { std::cell::RefCell::new(None) };
        }
        TEST_ACTIVATED.with(|slot| *slot.borrow_mut() = Some(activated.clone()));
        fn test_activate() {
            TEST_ACTIVATED.with(|slot| {
                if let Some(flag) = slot.borrow().as_ref() {
                    flag.store(true, Ordering::Release);
                }
            });
        }

        let server = std::thread::spawn(move || {
            zbus::block_on(async move {
                zbus::connection::Builder::unix_stream(service_end)
                    .server("0123456789abcdef0123456789abcdef")
                    .unwrap()
                    .p2p()
                    .serve_at(OBJECT_PATH, SystemMonitorService { handle, on_activate: test_activate })
                    .unwrap()
                    .build()
                    .await
                    .unwrap()
            })
        });
        let client = zbus::block_on(zbus::connection::Builder::unix_stream(client_end).p2p().build()).unwrap();
        let _server = server.join().unwrap();
        let blocking = zbus::blocking::Connection::from(client);

        let introspectable = zbus::blocking::fdo::IntrospectableProxy::builder(&blocking)
            .destination(SERVICE_NAME)
            .unwrap()
            .path(OBJECT_PATH)
            .unwrap()
            .build()
            .unwrap();
        let xml = introspectable.introspect().unwrap();
        assert!(xml.contains(r#"<interface name="org.danphe.SystemMonitor">"#), "{xml}");
        assert!(xml.contains(r#"<method name="activateWindow">"#) && xml.contains("</method>"), "{xml}");

        let proxy = zbus::blocking::Proxy::new(&blocking, SERVICE_NAME, OBJECT_PATH, SERVICE_NAME).unwrap();
        let (): () = proxy.call("activateWindow", &()).unwrap();

        event_loop.turn(Some(std::time::Duration::from_millis(50)));
        assert!(activated.load(Ordering::Acquire));
    }
}
