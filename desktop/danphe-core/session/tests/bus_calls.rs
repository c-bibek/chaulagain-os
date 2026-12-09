// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The session's calls against stand-ins on a bus of their own. Each
//! stand-in takes and answers exactly the types its real service does on a
//! running system (busctl introspect):
//!
//! - user manager: Environment (as), ListUnitsByPatterns (asas) -> a(ssssssouso)
//! - compositor: org.danphe.Applications1 QuitAll () -> ss
//! - login screen: org.danphe.DisplayManager SwitchToGreeter ()
//! - logind: Reboot (b), PowerOff (b), Suspend (b)
//! - danphe-services: org.danphe.Services.Language environment (a{ss})
//! - notification server: Notify (susssasa{sv}i) -> u
//!
//! Without dbus-daemon the tests say so and pass.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use danphe_session::calls::{self, UnitInfo};
use danphe_session::task::NameOwners;
use futures_lite::StreamExt;
use zbus::message::Flags;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::{Connection, MessageStream, connection, fdo, interface};

struct Bus {
    daemon: Child,
    address: String,
    _folder: tempfile::TempDir,
}

impl Bus {
    fn start() -> Option<Bus> {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \
                 \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n<busconfig>\n<type>session</type>\n\
                 <listen>unix:path={}</listen>\n<auth>EXTERNAL</auth>\n<policy context=\"default\">\n\
                 <allow send_destination=\"*\" eavesdrop=\"true\"/>\n<allow eavesdrop=\"true\"/>\n<allow own=\"*\"/>\n\
                 </policy>\n</busconfig>\n",
                folder.path().join("bus").display()
            ),
        )
        .unwrap();
        let Ok(mut daemon) = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
        else {
            eprintln!("dbus-daemon is not installed: the calls are not tested on a bus");
            return None;
        };
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
        Some(Bus { daemon, address: address.trim().to_owned(), _folder: folder })
    }

    async fn connect(&self) -> Connection {
        connection::Builder::address(self.address.as_str()).unwrap().build().await.unwrap()
    }

    async fn serve<I: zbus::object_server::Interface>(&self, name: &str, path: &str, interface: I) -> Connection {
        connection::Builder::address(self.address.as_str())
            .unwrap()
            .serve_at(path, interface)
            .unwrap()
            .name(name.to_owned())
            .unwrap()
            .build()
            .await
            .unwrap()
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

type Calls = Arc<Mutex<Vec<String>>>;

struct UserManager {
    calls: Calls,
    units: usize,
}

#[interface(name = "org.freedesktop.systemd1.Manager")]
impl UserManager {
    #[zbus(name = "ListUnitsByPatterns")]
    fn list_units_by_patterns(&self, states: Vec<String>, patterns: Vec<String>) -> Vec<UnitInfo> {
        self.calls.lock().unwrap().push(format!("ListUnitsByPatterns {states:?} {patterns:?}"));
        let path = OwnedObjectPath::try_from("/org/freedesktop/systemd1/unit/x").unwrap();
        (0..self.units)
            .map(|i| {
                let name = format!("app-x-{i}.scope");
                (name, String::new(), "loaded".into(), "active".into(), "running".into(), String::new(), path.clone(), 0, String::new(), path.clone())
            })
            .collect()
    }

    #[zbus(property, name = "Environment")]
    fn environment(&self) -> Vec<String> {
        vec!["HOME=/home/test".into(), "LANG=de_DE.UTF-8".into()]
    }
}

// A user manager whose answers have other types.
struct WrongUserManager;

#[interface(name = "org.freedesktop.systemd1.Manager")]
impl WrongUserManager {
    #[zbus(name = "ListUnitsByPatterns")]
    fn list_units_by_patterns(&self, _states: Vec<String>, _patterns: Vec<String>) -> Vec<String> {
        vec!["app-x.scope".into()]
    }

    #[zbus(property, name = "Environment")]
    fn environment(&self) -> String {
        "HOME=/home/test".into()
    }
}

struct Applications {
    answer: (String, String),
}

#[interface(name = "org.danphe.Applications1")]
impl Applications {
    #[zbus(name = "QuitAll")]
    fn quit_all(&self) -> (String, String) {
        self.answer.clone()
    }
}

struct DisplayManager {
    calls: Calls,
}

#[interface(name = "org.danphe.DisplayManager")]
impl DisplayManager {
    #[zbus(name = "SwitchToGreeter")]
    fn switch_to_greeter(&self) {
        self.calls.lock().unwrap().push("SwitchToGreeter".into());
    }
}

struct Logind {
    calls: Calls,
}

#[interface(name = "org.freedesktop.login1.Manager")]
impl Logind {
    #[zbus(name = "Reboot")]
    fn reboot(&self, interactive: bool) -> fdo::Result<()> {
        self.calls.lock().unwrap().push(format!("Reboot {interactive}"));
        Err(fdo::Error::AccessDenied("Not allowed".into()))
    }

    #[zbus(name = "PowerOff")]
    fn power_off(&self, interactive: bool) {
        self.calls.lock().unwrap().push(format!("PowerOff {interactive}"));
    }

    #[zbus(name = "Suspend")]
    fn suspend(&self, interactive: bool) {
        self.calls.lock().unwrap().push(format!("Suspend {interactive}"));
    }
}

struct Language;

#[interface(name = "org.danphe.Services.Language")]
impl Language {
    #[zbus(property, name = "environment")]
    fn environment(&self) -> HashMap<String, String> {
        HashMap::from([("LANG".into(), "de_DE.UTF-8".into()), ("LC_ALL".into(), String::new())])
    }
}

struct Notifications {
    calls: Calls,
}

#[interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    #[zbus(name = "Notify")]
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        application: String,
        replaces: u32,
        icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        timeout: i32,
    ) -> u32 {
        let urgency = hints.get("urgency").and_then(|value| u8::try_from(value).ok());
        self.calls.lock().unwrap().push(format!(
            "Notify {application}|{replaces}|{icon}|{summary}|{body}|{actions:?}|{urgency:?}|{}|{timeout}",
            hints.len()
        ));
        1
    }
}

#[test]
fn the_user_manager_is_asked_with_its_types() {
    let Some(bus) = Bus::start() else { return };
    async_io::block_on(async {
        let calls = Calls::default();
        let _manager =
            bus.serve("org.freedesktop.systemd1", "/org/freedesktop/systemd1", UserManager { calls: calls.clone(), units: 2 }).await;
        let client = bus.connect().await;
        assert_eq!(calls::systemd_environment(&client).await.unwrap(), ["HOME=/home/test", "LANG=de_DE.UTF-8"]);
        let units = calls::application_units(&client).await.unwrap();
        assert_eq!(units.len(), 2);
        assert_eq!(units[1].0, "app-x-1.scope");
        assert_eq!(*calls.lock().unwrap(), ["ListUnitsByPatterns [\"active\", \"activating\", \"deactivating\"] [\"app-*.scope\"]"]);
    });
}

#[test]
fn answers_of_other_types_read_as_none() {
    let Some(bus) = Bus::start() else { return };
    async_io::block_on(async {
        let client = bus.connect().await;
        // Nobody there.
        assert!(calls::systemd_environment(&client).await.is_none());
        assert!(calls::application_units(&client).await.is_none());
        assert!(calls::quit_all_applications(&client).await.is_none());
        assert!(calls::language_environment(&client).await.is_none());
        let _manager = bus.serve("org.freedesktop.systemd1", "/org/freedesktop/systemd1", WrongUserManager).await;
        assert!(calls::systemd_environment(&client).await.is_none());
        assert!(calls::application_units(&client).await.is_none());
    });
}

#[test]
fn the_compositor_says_how_quitting_went() {
    let Some(bus) = Bus::start() else { return };
    async_io::block_on(async {
        let answer = ("cancelled".to_owned(), "editor.desktop".to_owned());
        let _compositor =
            bus.serve("org.danphe.Applications1", "/org/danphe/Applications1", Applications { answer: answer.clone() }).await;
        let client = bus.connect().await;
        assert_eq!(calls::quit_all_applications(&client).await, Some(answer));
    });
}

#[test]
fn logind_and_the_login_screen_are_asked_with_their_types() {
    let Some(bus) = Bus::start() else { return };
    async_io::block_on(async {
        let client = bus.connect().await;
        let missing = calls::switch_to_greeter(&client).await.unwrap_err();
        assert_eq!(missing.name, "org.freedesktop.DBus.Error.ServiceUnknown");

        let calls = Calls::default();
        let _display_manager =
            bus.serve("org.danphe.DisplayManager", "/org/danphe/DisplayManager", DisplayManager { calls: calls.clone() }).await;
        let _logind = bus.serve("org.freedesktop.login1", "/org/freedesktop/login1", Logind { calls: calls.clone() }).await;
        assert!(calls::switch_to_greeter(&client).await.is_ok());
        assert!(calls::logind(&client, "PowerOff").await.is_ok());
        assert!(calls::logind(&client, "Suspend").await.is_ok());
        let refused = calls::logind(&client, "Reboot").await.unwrap_err();
        assert_eq!(refused.name, "org.freedesktop.DBus.Error.AccessDenied");
        assert_eq!(refused.message, "Not allowed");
        assert_eq!(*calls.lock().unwrap(), ["SwitchToGreeter", "PowerOff true", "Suspend true", "Reboot true"]);
    });
}

#[test]
fn the_language_variables_come_from_the_services() {
    let Some(bus) = Bus::start() else { return };
    async_io::block_on(async {
        let _services = bus.serve("org.danphe.Services", "/org/danphe/Services/Language", Language).await;
        let client = bus.connect().await;
        let environment = calls::language_environment(&client).await.unwrap();
        assert_eq!(environment.get("LANG").map(String::as_str), Some("de_DE.UTF-8"));
        assert_eq!(environment.get("LC_ALL").map(String::as_str), Some(""));
    });
}

#[test]
fn a_notification_reaches_a_running_server_without_an_answer() {
    let Some(bus) = Bus::start() else { return };
    async_io::block_on(async {
        let message = calls::notification("System", "system-log-out", "Log out cancelled", "Editor cancelled it.").unwrap();
        assert_eq!(message.body().signature().to_string_no_parens(), "susssasa{sv}i");
        let flags = message.primary_header().flags();
        assert!(flags.contains(Flags::NoAutoStart) && flags.contains(Flags::NoReplyExpected));

        let calls = Calls::default();
        let _server =
            bus.serve("org.freedesktop.Notifications", "/org/freedesktop/Notifications", Notifications { calls: calls.clone() }).await;
        let client = bus.connect().await;
        client.send(&message).await.unwrap();
        for _ in 0..100 {
            if !calls.lock().unwrap().is_empty() {
                break;
            }
            async_io::Timer::after(Duration::from_millis(20)).await;
        }
        assert_eq!(
            *calls.lock().unwrap(),
            ["Notify System|0|system-log-out|Log out cancelled|Editor cancelled it.|[]|Some(1)|1|-1"]
        );
    });
}

#[test]
fn a_name_owner_is_followed() {
    let Some(bus) = Bus::start() else { return };
    async_io::block_on(async {
        let client = bus.connect().await;
        let mut owners = NameOwners::new(&client, "org.danphe.Services").await;
        // Nobody yet.
        assert_eq!(owners.next().await.as_deref(), Some(""));
        let services = bus.serve("org.danphe.Services", "/org/danphe/Services/Language", Language).await;
        let owner = services.unique_name().unwrap().to_string();
        assert_eq!(owners.next().await, Some(owner));
        drop(services);
        assert_eq!(owners.next().await.as_deref(), Some(""));
        // A name owned already is the first answer.
        let services = bus.serve("org.danphe.Services", "/org/danphe/Services/Language", Language).await;
        let mut owners = NameOwners::new(&client, "org.danphe.Services").await;
        assert_eq!(owners.next().await, Some(services.unique_name().unwrap().to_string()));
        let _ = MessageStream::from(&client).next();
    });
}
