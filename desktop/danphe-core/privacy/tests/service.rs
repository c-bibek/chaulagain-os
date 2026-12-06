// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.danphe.Privacy over a connection without a bus, with a polkit of the
//! test's own on the other end, and scratch folders for the state, sysfs
//! and the sound cards' nodes.

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use danphe_privacy::{BUS_NAME, Config, OBJECT_PATH, PrivacyService};
use futures_lite::{FutureExt, StreamExt, future};
use zbus::zvariant::OwnedValue;
use zbus::{Connection, MatchRule, MessageStream, interface};

const INTERFACE: &str = "org.danphe.Privacy";
const TURN_OFF: &str = "org.danphe.privacy.switch-devices";
const TURN_ON: &str = "org.danphe.privacy.turn-on-devices";
const POLKIT_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";

#[derive(Clone, Debug, PartialEq)]
struct Check {
    subject_kind: String,
    subject_name: Option<String>,
    action: String,
    details: HashMap<String, String>,
    flags: u32,
    cancellation: String,
}

// polkit, answering every check after `delay`, as when the person types a
// password: authorized, except for the `refused` action.
#[derive(Clone)]
struct Polkit {
    delay: Duration,
    refused: Option<&'static str>,
    checks: Arc<Mutex<Vec<Check>>>,
}

impl Polkit {
    fn new(delay: Duration, refused: Option<&'static str>) -> Self {
        Polkit { delay, refused, checks: Arc::default() }
    }

    fn checks(&self) -> Vec<Check> {
        self.checks.lock().unwrap().clone()
    }
}

#[interface(name = "org.freedesktop.PolicyKit1.Authority")]
impl Polkit {
    async fn check_authorization(
        &self,
        subject: (String, HashMap<String, OwnedValue>),
        action_id: String,
        details: HashMap<String, String>,
        flags: u32,
        cancellation_id: String,
    ) -> (bool, bool, HashMap<String, String>) {
        let subject_name = subject.1.get("name").and_then(|name| <&str>::try_from(&**name).ok()).map(str::to_owned);
        self.checks.lock().unwrap().push(Check {
            subject_kind: subject.0,
            subject_name,
            action: action_id.clone(),
            details,
            flags,
            cancellation: cancellation_id,
        });
        async_io::Timer::after(self.delay).await;
        (self.refused != Some(action_id.as_str()), false, HashMap::new())
    }
}

// The service's end and the test's end of one connection; polkit is at the
// test's.
async fn connect(service: &PrivacyService, polkit: &Polkit) -> (Connection, Connection) {
    let (service_end, test_end) = UnixStream::pair().unwrap();
    let service_end = zbus::connection::Builder::unix_stream(service_end).server(zbus::Guid::generate()).unwrap().p2p();
    let service_end = service.serve_at(service_end).unwrap().build();
    let test_end = zbus::connection::Builder::unix_stream(test_end).p2p().serve_at(POLKIT_PATH, polkit.clone()).unwrap().build();
    let (service_end, test_end) = future::zip(service_end, test_end).await;
    (service_end.unwrap(), test_end.unwrap())
}

struct Scratch {
    state: tempfile::TempDir,
    sysfs: tempfile::TempDir,
    sound: tempfile::TempDir,
}

impl Scratch {
    // A camera with a control and a streaming interface, and a keyboard.
    fn new() -> Self {
        let scratch = Scratch {
            state: tempfile::tempdir().unwrap(),
            sysfs: tempfile::tempdir().unwrap(),
            sound: tempfile::tempdir().unwrap(),
        };
        let devices = scratch.sysfs.path().join("bus/usb/devices");
        for (name, class) in [("3-4:1.0", "0e"), ("3-4:1.1", "0e"), ("1-1:1.0", "03")] {
            fs::create_dir_all(devices.join(name)).unwrap();
            fs::write(devices.join(name).join("bInterfaceClass"), format!("{class}\n")).unwrap();
            fs::write(devices.join(name).join("authorized"), "1\n").unwrap();
        }
        fs::write(scratch.sysfs.path().join("bus/usb/drivers_probe"), "").unwrap();
        scratch
    }

    fn config(&self, idle_timeout: Duration) -> Config {
        Config {
            state_directory: self.state.path().join("danphe-privacy"),
            sysfs: self.sysfs.path().to_owned(),
            sound_devices: self.sound.path().to_owned(),
            idle_timeout,
        }
    }

    fn authorized(&self, interface: &str) -> String {
        read(&self.sysfs.path().join("bus/usb/devices").join(interface).join("authorized"))
    }

    fn probed(&self) -> String {
        read(&self.sysfs.path().join("bus/usb/drivers_probe"))
    }

    fn flag(&self, device: &str) -> bool {
        self.state.path().join("danphe-privacy").join(format!("{device}-off")).exists()
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap().trim().to_owned()
}

async fn within<T>(limit: Duration, work: impl Future<Output = T>) -> T {
    let late = async {
        async_io::Timer::after(limit).await;
        None
    };
    async { Some(work.await) }.or(late).await.expect("timed out")
}

// "ok" for a reply, the error's name otherwise.
async fn call(connection: &Connection, method: &str, enabled: bool) -> String {
    match connection.call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), method, &(enabled,)).await {
        Ok(_) => "ok".to_owned(),
        Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
        Err(error) => panic!("{method}: {error}"),
    }
}

async fn property(connection: &Connection, name: &str) -> bool {
    let reply = connection
        .call_method(Some(BUS_NAME), OBJECT_PATH, Some("org.freedesktop.DBus.Properties"), "Get", &(INTERFACE, name))
        .await
        .unwrap();
    let value: OwnedValue = reply.body().deserialize().unwrap();
    bool::try_from(value).unwrap()
}

// A service with polkit, run until `test` is done.
async fn with_service<T>(
    config: Config,
    polkit: &Polkit,
    test: impl AsyncFnOnce(&PrivacyService, &Connection) -> T,
) -> T {
    let service = PrivacyService::new(config);
    let (_service_end, test_end) = connect(&service, polkit).await;
    let test = async { Some(test(&service, &test_end).await) };
    let running = async {
        service.run_until_idle().await;
        None
    };
    within(Duration::from_secs(10), test.or(running)).await.expect("the service went idle during the test")
}

#[test]
fn stays_up_until_a_pending_authorization_is_answered() {
    let scratch = Scratch::new();
    let polkit = Polkit::new(Duration::from_millis(1000), None);
    async_io::block_on(async {
        // Turning the camera on while it is on changes no device.
        let service = PrivacyService::new(scratch.config(Duration::from_millis(200)));
        let (_service_end, test_end) = connect(&service, &polkit).await;

        let replied = AtomicBool::new(false);
        let answer = async {
            let answer = call(&test_end, "setCameraEnabled", true).await;
            replied.store(true, Ordering::SeqCst);
            answer
        };
        let idle = async {
            service.run_until_idle().await;
            replied.load(Ordering::SeqCst)
        };
        let (answer, replied_before_idle) = within(Duration::from_secs(10), future::zip(answer, idle)).await;
        assert_eq!(answer, "ok");
        assert!(replied_before_idle, "the service went idle before it answered");
        assert!(service.camera_enabled());
    });
}

// The answers to `calls`, in turn, with a polkit that refuses `refused`.
// Everything starts on, and nothing here is allowed to turn a device off.
fn answers_with_polkit_refusing(refused: &'static str, calls: &[(&str, bool)]) -> Vec<String> {
    let scratch = Scratch::new();
    let polkit = Polkit::new(Duration::from_millis(10), Some(refused));
    async_io::block_on(with_service(scratch.config(Duration::from_secs(10)), &polkit, async |_, connection| {
        let mut answers = Vec::new();
        for (method, enabled) in calls {
            answers.push(call(connection, method, *enabled).await);
        }
        answers
    }))
}

// Turning a device on is an action of its own, which polkit asks the
// person's password for; turning it off stays the one the session may take
// freely.
#[test]
fn turning_a_device_on_is_its_own_action() {
    let denied = "org.freedesktop.DBus.Error.AccessDenied";

    assert_eq!(
        answers_with_polkit_refusing(TURN_ON, &[("setCameraEnabled", true), ("setMicrophoneEnabled", true)]),
        [denied, denied]
    );
    assert_eq!(
        answers_with_polkit_refusing(
            TURN_OFF,
            &[
                ("setCameraEnabled", true),
                ("setMicrophoneEnabled", true),
                ("setCameraEnabled", false),
                ("setMicrophoneEnabled", false),
            ]
        ),
        ["ok", "ok", denied, denied]
    );
}

#[test]
fn asks_polkit_for_the_caller_with_interaction() {
    let scratch = Scratch::new();
    let polkit = Polkit::new(Duration::ZERO, Some(TURN_ON));
    async_io::block_on(with_service(scratch.config(Duration::from_secs(10)), &polkit, async |_, connection| {
        let refused = connection
            .call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), "setCameraEnabled", &(true,))
            .await
            .unwrap_err();
        let zbus::Error::MethodError(name, message, _) = refused else { panic!("{refused}") };
        assert_eq!(name.as_str(), "org.freedesktop.DBus.Error.AccessDenied");
        assert_eq!(message.as_deref(), Some("Not authorized to turn the camera or microphone on or off"));
    }));
    assert_eq!(
        polkit.checks(),
        [Check {
            subject_kind: "system-bus-name".into(),
            // A connection without a bus has no sender names.
            subject_name: Some(String::new()),
            action: TURN_ON.into(),
            details: HashMap::new(),
            flags: 1,
            cancellation: String::new(),
        }]
    );
}

// The signals the service sent, as (member, enabled).
async fn signals(stream: &mut MessageStream, count: usize) -> Vec<(String, bool)> {
    let mut signals = Vec::new();
    while signals.len() < count {
        let message = stream.next().await.unwrap().unwrap();
        let header = message.header();
        signals.push((header.member().unwrap().to_string(), message.body().deserialize::<bool>().unwrap()));
    }
    signals
}

#[test]
fn the_camera_switch_keeps_a_flag_and_the_interfaces() {
    let scratch = Scratch::new();
    let polkit = Polkit::new(Duration::ZERO, None);
    async_io::block_on(with_service(scratch.config(Duration::from_secs(10)), &polkit, async |service, connection| {
        let rule = MatchRule::builder().msg_type(zbus::message::Type::Signal).interface(INTERFACE).unwrap().build();
        let mut stream = MessageStream::for_match_rule(rule, connection, None).await.unwrap();

        assert!(property(connection, "cameraEnabled").await);
        assert_eq!(call(connection, "setCameraEnabled", false).await, "ok");
        assert!(scratch.flag("camera"));
        assert!(!service.camera_enabled());
        assert!(!property(connection, "cameraEnabled").await);
        assert_eq!(scratch.authorized("3-4:1.0"), "0");
        assert_eq!(scratch.authorized("3-4:1.1"), "0");
        assert_eq!(scratch.authorized("1-1:1.0"), "1");

        // Off again changes nothing and says nothing.
        assert_eq!(call(connection, "setCameraEnabled", false).await, "ok");
        assert_eq!(call(connection, "setCameraEnabled", true).await, "ok");
        assert!(!scratch.flag("camera"));
        assert!(property(connection, "cameraEnabled").await);
        assert_eq!(scratch.authorized("3-4:1.0"), "1");
        assert_eq!(scratch.probed(), "3-4:1.1");

        assert_eq!(
            signals(&mut stream, 2).await,
            [("cameraEnabledChanged".to_owned(), false), ("cameraEnabledChanged".to_owned(), true)]
        );
    }));
}

#[test]
fn a_microphone_turned_off_keeps_the_service_up() {
    let scratch = Scratch::new();
    let polkit = Polkit::new(Duration::ZERO, None);
    async_io::block_on(async {
        let service = PrivacyService::new(scratch.config(Duration::from_millis(100)));
        let (_service_end, test_end) = connect(&service, &polkit).await;

        let switched_on = AtomicBool::new(false);
        let switching = async {
            assert_eq!(call(&test_end, "setMicrophoneEnabled", false).await, "ok");
            assert!(scratch.flag("microphone"));
            assert!(!property(&test_end, "microphoneEnabled").await);
            // Well past the idle timeout, while locked.
            async_io::Timer::after(Duration::from_millis(500)).await;
            assert_eq!(call(&test_end, "setMicrophoneEnabled", true).await, "ok");
            switched_on.store(true, Ordering::SeqCst);
            assert!(!scratch.flag("microphone"));
            std::future::pending::<()>().await
        };
        within(Duration::from_secs(10), service.run_until_idle().or(switching)).await;
        assert!(switched_on.load(Ordering::SeqCst), "the service went idle while locked");
        assert!(service.microphone_enabled());
    });
}

#[test]
fn starts_with_the_switches_the_flags_keep() {
    let scratch = Scratch::new();
    let config = scratch.config(Duration::from_millis(100));
    fs::create_dir_all(&config.state_directory).unwrap();
    fs::write(config.state_directory.join("camera-off"), "").unwrap();
    fs::write(config.state_directory.join("microphone-off"), "").unwrap();

    let service = PrivacyService::new(config);
    assert!(!service.camera_enabled());
    assert!(!service.microphone_enabled());
    assert_eq!(scratch.authorized("3-4:1.0"), "0");
    assert_eq!(scratch.authorized("3-4:1.1"), "0");
    assert_eq!(scratch.authorized("1-1:1.0"), "1");

    // The microphone's locks keep it running.
    let stayed = async_io::block_on(async {
        let idle = async {
            service.run_until_idle().await;
            false
        };
        let later = async {
            async_io::Timer::after(Duration::from_millis(500)).await;
            true
        };
        idle.or(later).await
    });
    assert!(stayed);
}

#[test]
fn makes_its_state_directory() {
    let scratch = Scratch::new();
    let config = scratch.config(Duration::from_millis(10));
    let service = PrivacyService::new(config.clone());
    assert!(config.state_directory.is_dir());
    assert_eq!(service.state_directory(), config.state_directory);
    async_io::block_on(within(Duration::from_secs(5), service.run_until_idle()));
}
