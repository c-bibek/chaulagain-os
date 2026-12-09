// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The display and sleep policy against a screen saver, a logind and a
//! compositor display service of the test's own. The policy blocks on Lock,
//! so they answer on a connection of their own, from its thread; logind is
//! on the same bus, which stands in for the system bus.

mod support;

use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_services::bus::Bus;
use danphe_services::display::{LogicalDisplay, PhysicalDisplay, Placement};
use danphe_services::power::DisplayPolicy;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::Value;
use zbus::{fdo, interface};

use support::*;

const DISPLAY_SERVICE: &str = "org.danphe.DisplayConfig.PowerTest";
const BUSY: u32 = 3;
const NO_ENABLED_OUTPUT: u32 = 9;

// What the stand-ins were asked.
#[derive(Clone, Debug, Default)]
struct Log {
    locks: i32,
    suspends: i32,
    interactive: Vec<bool>,
    docked: Vec<bool>,
    power: Vec<u32>,
}

#[derive(Default)]
struct Shared {
    log: Log,
    lock_fails: bool,
    // Refuses Suspend as logind does while a sleep inhibitor is held.
    inhibited: bool,
    // logind's BlockInhibited: the blocked inhibitor types, colon-separated.
    block_inhibited: String,
    external: bool,
    busy_answers: i32,
    generation: u64,
    revision: u64,
    serial: i32,
    // The read end of the lid inhibitor handed out.
    lid_inhibitor: Option<OwnedFd>,
}

type State = Arc<Mutex<Shared>>;

struct ScreenSaver {
    state: State,
}

// Their members take and give exactly what the real services' do:
// `stand_ins_take_what_the_real_services_take`.
#[interface(name = "org.freedesktop.ScreenSaver")]
impl ScreenSaver {
    #[zbus(name = "Lock")]
    fn lock(&self) -> fdo::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.log.locks += 1;
        if state.lock_fails {
            return Err(fdo::Error::Failed("Session is not available".into()));
        }
        Ok(())
    }

    #[zbus(signal, name = "ActiveChanged")]
    async fn active_changed(emitter: &SignalEmitter<'_>, active: bool) -> zbus::Result<()>;
}

struct Logind {
    state: State,
}

#[interface(name = "org.freedesktop.login1.Manager")]
impl Logind {
    #[zbus(name = "Inhibit")]
    fn inhibit(&self, what: String, who: String, why: String, mode: String) -> fdo::Result<zbus::zvariant::OwnedFd> {
        let _ = (who, why, mode);
        let mut fds = [0; 2];
        if what != "handle-lid-switch" || unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return Err(fdo::Error::NotSupported(what));
        }
        let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        self.state.lock().unwrap().lid_inhibitor = Some(read);
        Ok(write.into())
    }

    #[zbus(name = "Suspend")]
    fn suspend(&self, interactive: bool) -> fdo::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.log.suspends += 1;
        state.log.interactive.push(interactive);
        if state.inhibited {
            return Err(fdo::Error::InteractiveAuthorizationRequired("Operation inhibited".into()));
        }
        Ok(())
    }

    #[zbus(property, name = "BlockInhibited")]
    fn block_inhibited(&self) -> String {
        self.state.lock().unwrap().block_inhibited.clone()
    }

    #[zbus(property, name = "BlockWeakInhibited")]
    fn block_weak_inhibited(&self) -> String {
        String::new()
    }

    #[zbus(signal, name = "PrepareForSleep")]
    async fn prepare_for_sleep(emitter: &SignalEmitter<'_>, start: bool) -> zbus::Result<()>;
}

struct DisplayConfig {
    state: State,
}

impl DisplayConfig {
    fn next_token(&self) -> (String, u64, u64) {
        let mut state = self.state.lock().unwrap();
        state.serial += 1;
        (format!("token-{}", state.serial), state.generation, state.revision)
    }

    async fn reject(&self, emitter: &SignalEmitter<'_>, error: u32) -> String {
        let (token, generation, revision) = self.next_token();
        let _ = Self::operation_finished(emitter, &token, false, false, error, "", Vec::new(), generation, revision).await;
        token
    }

    // Finished after the reply, as the compositor answers a change it made.
    fn succeed(&self, connection: &zbus::Connection) -> String {
        let (token, generation, revision) = self.next_token();
        let connection = connection.clone();
        let finished = token.clone();
        let executor = connection.executor().clone();
        executor
            .spawn(
                async move {
                    async_io::Timer::after(Duration::from_millis(5)).await;
                    let body = (finished.as_str(), true, false, 0u32, "", Vec::<String>::new(), generation, revision);
                    let _ = connection
                        .emit_signal(None::<&str>, "/org/danphe/DisplayConfig1", "org.danphe.DisplayConfig1", "OperationFinished", &body)
                        .await;
                },
                "finished",
            )
            .detach();
        token
    }
}

#[interface(name = "org.danphe.DisplayConfig1")]
impl DisplayConfig {
    #[zbus(name = "GetState")]
    fn get_state(&self) -> (String, String, u64, u64, Vec<PhysicalDisplay>, Vec<LogicalDisplay>, Vec<Placement>, String, u64) {
        let state = self.state.lock().unwrap();
        ("test-instance".into(), "seat0".into(), state.generation, state.revision, Vec::new(), Vec::new(), Vec::new(), String::new(), 0)
    }

    #[zbus(name = "SetDockedLidClosed")]
    async fn set_docked_lid_closed(
        &self,
        closed: bool,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> String {
        let (busy, external) = {
            let mut state = self.state.lock().unwrap();
            state.log.docked.push(closed);
            let busy = closed && state.busy_answers > 0;
            if busy {
                state.busy_answers -= 1;
            }
            (busy, state.external)
        };
        if busy {
            return self.reject(&emitter, BUSY).await;
        }
        if closed && !external {
            return self.reject(&emitter, NO_ENABLED_OUTPUT).await;
        }
        self.succeed(connection)
    }

    #[zbus(name = "SetDisplayPower")]
    fn set_display_power(&self, display_ids: Vec<String>, state: u32, #[zbus(connection)] connection: &zbus::Connection) -> String {
        let _ = display_ids;
        self.state.lock().unwrap().log.power.push(state);
        self.succeed(connection)
    }

    #[allow(clippy::too_many_arguments)]
    #[zbus(signal, name = "OperationFinished")]
    async fn operation_finished(
        emitter: &SignalEmitter<'_>,
        operation_token: &str,
        succeeded: bool,
        degraded: bool,
        error_code: u32,
        error_message: &str,
        affected_display_ids: Vec<String>,
        topology_generation: u64,
        applied_revision: u64,
    ) -> zbus::Result<()>;

    #[zbus(signal, name = "StateChanged")]
    async fn state_changed(emitter: &SignalEmitter<'_>, topology_generation: u64, applied_revision: u64) -> zbus::Result<()>;
}

struct Fixture {
    _guard: std::sync::MutexGuard<'static, ()>,
    _directory: tempfile::TempDir,
    _bus: TestBus,
    fakes: zbus::blocking::Connection,
    state: State,
    event_loop: EventLoop,
    services: Bus,
}

impl Fixture {
    fn new(prepare: impl FnOnce(&mut Shared)) -> Option<Fixture> {
        let guard = serial();
        let directory = tempfile::tempdir().unwrap();
        let Some(bus) = TestBus::start(directory.path()) else {
            eprintln!("skipped: no dbus-daemon to run a bus");
            return None;
        };
        let mut shared = Shared { generation: 1, revision: 1, ..Shared::default() };
        prepare(&mut shared);
        let state = Arc::new(Mutex::new(shared));
        let fakes = bus.connect();
        {
            let server = fakes.object_server();
            server.at("/ScreenSaver", ScreenSaver { state: state.clone() }).unwrap();
            server.at("/org/freedesktop/login1", Logind { state: state.clone() }).unwrap();
            server.at("/org/danphe/DisplayConfig1", DisplayConfig { state: state.clone() }).unwrap();
        }
        fakes.request_name("org.freedesktop.ScreenSaver").unwrap();
        fakes.request_name("org.freedesktop.login1").unwrap();
        fakes.request_name(DISPLAY_SERVICE).unwrap();
        let event_loop = EventLoop::new().unwrap();
        let services = bus.services(&event_loop);
        Some(Fixture { _guard: guard, _directory: directory, _bus: bus, fakes, state, event_loop, services })
    }

    fn start(&self) -> Rc<DisplayPolicy> {
        // No idle notifier: the tests report idleness themselves.
        let policy = DisplayPolicy::new(None, None, Some(self.services.clone()), Some(self.services.clone()), DISPLAY_SERVICE);
        // The policy's display client loads the compositor's state first.
        self.wait(100);
        policy
    }

    fn wait(&self, milliseconds: u64) {
        settle(&self.event_loop, Duration::from_millis(milliseconds));
    }

    fn until(&self, condition: impl FnMut() -> bool) -> bool {
        wait_for(&self.event_loop, condition)
    }

    fn until_within(&self, seconds: u64, condition: impl FnMut() -> bool) -> bool {
        wait_for_within(&self.event_loop, Duration::from_secs(seconds), condition)
    }

    fn log(&self) -> Log {
        self.state.lock().unwrap().log.clone()
    }

    fn set(&self, change: impl FnOnce(&mut Shared)) {
        change(&mut self.state.lock().unwrap());
    }

    fn holds_lid_inhibitor(&self) -> bool {
        let state = self.state.lock().unwrap();
        let Some(read) = &state.lid_inhibitor else { return false };
        // The holder closing its end hangs up the read end kept here.
        let mut fd = libc::pollfd { fd: read.as_raw_fd(), events: 0, revents: 0 };
        unsafe { libc::poll(&mut fd, 1, 0) == 0 }
    }

    fn emit(&self, path: &str, interface: &str, member: &str, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) {
        self.fakes.emit_signal(None::<&str>, path, interface, member, body).unwrap();
    }

    fn set_locked(&self, locked: bool) {
        self.emit("/ScreenSaver", "org.freedesktop.ScreenSaver", "ActiveChanged", &(locked,));
        self.wait(100);
    }

    fn sleep_and_wake(&self) {
        self.emit("/org/freedesktop/login1", "org.freedesktop.login1.Manager", "PrepareForSleep", &(true,));
        self.emit("/org/freedesktop/login1", "org.freedesktop.login1.Manager", "PrepareForSleep", &(false,));
    }

    fn set_block_inhibited(&self, types: &str) {
        self.set(|state| state.block_inhibited = types.into());
        let mut changed = HashMap::new();
        changed.insert("BlockInhibited", Value::from(types));
        self.emit(
            "/org/freedesktop/login1",
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &("org.freedesktop.login1.Manager", changed, Vec::<String>::new()),
        );
    }

    fn release_sleep_inhibitors(&self) {
        self.set(|state| state.inhibited = false);
        let mut changed = HashMap::new();
        changed.insert("BlockInhibited", Value::from(""));
        self.emit(
            "/org/freedesktop/login1",
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &("org.freedesktop.login1.Manager", changed, Vec::<String>::new()),
        );
    }

    fn change_topology(&self) {
        let (generation, revision) = {
            let mut state = self.state.lock().unwrap();
            state.generation += 1;
            state.revision += 1;
            (state.generation, state.revision)
        };
        self.emit("/org/danphe/DisplayConfig1", "org.danphe.DisplayConfig1", "StateChanged", &(generation, revision));
    }
}

#[test]
fn single_display_lid_locks_and_suspends() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    let policy = fixture.start();
    policy.set_lid_present(true);
    assert!(fixture.until(|| fixture.holds_lid_inhibitor()));

    policy.handle_lid_closed();
    assert!(fixture.until(|| fixture.log().suspends == 1));
    assert_eq!(fixture.log().interactive, [false]);
    assert_eq!(fixture.log().docked, [true]);
    assert_eq!(fixture.log().locks, 1);
    assert!(fixture.until(|| fixture.log().power == [1]));
    assert!(fixture.until(|| !fixture.holds_lid_inhibitor()));

    policy.handle_lid_opened();
    assert!(fixture.until(|| fixture.log().power == [1, 0]));
    assert!(fixture.until(|| fixture.holds_lid_inhibitor()));
}

#[test]
fn a_failed_lock_still_suspends() {
    let Some(fixture) = Fixture::new(|state| state.lock_fails = true) else { return };
    let policy = fixture.start();
    policy.set_lid_present(true);

    policy.handle_lid_closed();
    assert!(fixture.until(|| fixture.log().suspends == 1));
    assert_eq!(fixture.log().locks, 1);
    assert!(fixture.until(|| fixture.log().power == [1]));
}

#[test]
fn a_docked_lid_keeps_the_session_awake() {
    let Some(fixture) = Fixture::new(|state| state.external = true) else { return };
    let policy = fixture.start();
    policy.set_lid_present(true);

    policy.handle_lid_closed();
    assert!(fixture.until(|| fixture.log().docked == [true]));
    fixture.wait(200);
    assert_eq!(fixture.log().locks, 0);
    assert_eq!(fixture.log().suspends, 0);
    assert!(fixture.log().power.is_empty());

    policy.handle_lid_opened();
    assert!(fixture.until(|| fixture.log().docked == [true, false]));
    assert_eq!(fixture.log().suspends, 0);
    assert!(fixture.log().power.is_empty());
}

#[test]
fn losing_the_external_display_suspends() {
    let Some(fixture) = Fixture::new(|state| state.external = true) else { return };
    let policy = fixture.start();
    policy.set_lid_present(true);
    policy.handle_lid_closed();
    assert!(fixture.until(|| fixture.log().docked == [true]));
    fixture.wait(100);

    fixture.set(|state| state.external = false);
    fixture.change_topology();
    assert!(fixture.until(|| fixture.log().suspends == 1));
    assert_eq!(fixture.log().docked, [true, true]);
    // The panel is already off: the lock comes from powering everything off.
    assert_eq!(fixture.log().locks, 0);
    assert!(fixture.until(|| fixture.log().power == [1]));

    policy.handle_lid_opened();
    assert!(fixture.until(|| fixture.log().power == [1, 0]));
}

#[test]
fn keeping_another_external_display_stays_docked() {
    let Some(fixture) = Fixture::new(|state| state.external = true) else { return };
    let policy = fixture.start();
    policy.set_lid_present(true);
    policy.handle_lid_closed();
    assert!(fixture.until(|| fixture.log().docked == [true]));
    fixture.wait(100);

    fixture.change_topology();
    assert!(fixture.until(|| fixture.log().docked == [true, true]));
    fixture.wait(200);
    assert_eq!(fixture.log().suspends, 0);
}

#[test]
fn a_display_change_in_progress_is_waited_out() {
    let Some(fixture) = Fixture::new(|state| {
        state.external = true;
        state.busy_answers = 2;
    }) else {
        return;
    };
    let policy = fixture.start();
    policy.set_lid_present(true);

    policy.handle_lid_closed();
    assert!(fixture.until_within(3, || fixture.log().docked == [true, true, true]));
    fixture.wait(200);
    assert_eq!(fixture.log().suspends, 0);
    assert_eq!(fixture.log().locks, 0);
}

#[test]
fn a_display_change_that_never_settles_still_suspends() {
    let Some(fixture) = Fixture::new(|state| {
        state.external = true;
        state.busy_answers = 1000;
    }) else {
        return;
    };
    let policy = fixture.start();
    policy.set_lid_present(true);

    policy.handle_lid_closed();
    assert!(fixture.until_within(10, || fixture.log().suspends == 1));
    assert_eq!(fixture.log().docked.len(), 11);
}

#[test]
fn a_locked_screen_goes_dark_soon_and_sleeps_even_with_never() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    let policy = fixture.start();
    policy.set_policy(-1, 1);
    fixture.set_locked(true);

    policy.idle_for(30);
    assert!(fixture.until(|| fixture.log().power == [1]));
    assert!(fixture.until(|| fixture.log().suspends == 1));
}

#[test]
fn an_unlocked_screen_keeps_the_persons_timeout() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    let policy = fixture.start();
    policy.set_policy(1200, 1);

    policy.idle_for(30);
    fixture.wait(200);
    assert!(fixture.log().power.is_empty());
}

#[test]
fn locking_after_the_person_left_goes_dark_at_once() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    let policy = fixture.start();
    policy.set_policy(1200, 900);
    policy.idle_for(30);
    fixture.wait(100);
    assert!(fixture.log().power.is_empty());

    fixture.set_locked(true);
    assert!(fixture.until(|| fixture.log().power == [1]));
}

#[test]
fn waking_the_lock_screen_lights_it_again() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    let policy = fixture.start();
    policy.set_policy(1200, 900);
    fixture.set_locked(true);
    policy.idle_for(30);
    assert!(fixture.until(|| fixture.log().power == [1]));

    policy.user_returned();
    assert!(fixture.until(|| fixture.log().power == [1, 0]));
    policy.idle_for(30);
    assert!(fixture.until(|| fixture.log().power == [1, 0, 1]));
}

#[test]
fn waking_while_docked_lets_the_display_go_dark_again() {
    let Some(fixture) = Fixture::new(|state| state.external = true) else { return };
    let policy = fixture.start();
    policy.set_lid_present(true);
    policy.handle_lid_closed();
    assert!(fixture.until(|| fixture.log().docked == [true]));
    fixture.wait(100);

    policy.set_policy(1200, 900);
    policy.idle_for(1200);
    assert!(fixture.until(|| fixture.log().power == [1]));

    policy.user_returned();
    fixture.wait(100);
    policy.idle_for(1200);
    assert!(fixture.until(|| fixture.log().power == [1, 1]));
    // Powering every display on would light the closed panel.
    assert!(!fixture.log().power.contains(&0));
}

#[test]
fn preventing_sleep_keeps_the_system_awake() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    let policy = fixture.start();
    policy.set_policy(-1, 0);
    fixture.set_locked(true);

    policy.idle_for(30);
    assert!(fixture.until(|| fixture.log().power == [1]));
    fixture.wait(1500);
    assert_eq!(fixture.log().suspends, 0);
}

#[test]
fn an_inhibited_sleep_waits_without_a_prompt() {
    let Some(fixture) = Fixture::new(|state| state.inhibited = true) else { return };
    let policy = fixture.start();
    policy.set_policy(60, 1);

    policy.idle_for(60);
    assert!(fixture.until(|| fixture.log().suspends == 1));
    assert_eq!(fixture.log().interactive, [false]);
    fixture.wait(1500);
    assert_eq!(fixture.log().suspends, 1);

    fixture.release_sleep_inhibitors();
    assert!(fixture.until(|| fixture.log().suspends == 2));
    assert_eq!(fixture.log().interactive, [false, false]);
}

#[test]
fn an_idle_inhibitor_keeps_the_system_awake() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    fixture.set_block_inhibited("handle-lid-switch:idle");
    let policy = fixture.start();
    policy.set_policy(60, 1);

    policy.idle_for(60);
    assert!(fixture.until(|| fixture.log().power == [1]));
    fixture.wait(1500);
    assert_eq!(fixture.log().suspends, 0);

    fixture.set_block_inhibited("handle-lid-switch");
    assert!(fixture.until(|| fixture.log().suspends == 1));
    assert_eq!(fixture.log().interactive, [false]);
}

#[test]
fn an_idle_inhibitor_does_not_hold_a_closed_lid() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    fixture.set_block_inhibited("idle");
    let policy = fixture.start();
    policy.set_lid_present(true);
    assert!(fixture.until(|| fixture.holds_lid_inhibitor()));

    policy.handle_lid_closed();
    assert!(fixture.until(|| fixture.log().suspends == 1));
}

#[test]
fn an_inhibited_closed_lid_is_left_to_logind() {
    let Some(fixture) = Fixture::new(|state| state.inhibited = true) else { return };
    let policy = fixture.start();
    policy.set_lid_present(true);
    assert!(fixture.until(|| fixture.holds_lid_inhibitor()));

    // logind's own lid handling sleeps through the inhibitor that refused this.
    policy.handle_lid_closed();
    assert!(fixture.until(|| fixture.log().suspends == 1));
    assert!(fixture.until(|| !fixture.holds_lid_inhibitor()));

    // It also sleeps again after a wake with the lid still closed.
    fixture.sleep_and_wake();
    fixture.wait(200);
    assert!(!fixture.holds_lid_inhibitor());

    policy.handle_lid_opened();
    assert!(fixture.until(|| fixture.holds_lid_inhibitor()));
}

#[test]
fn a_docked_lid_still_sleeps_when_idle() {
    let Some(fixture) = Fixture::new(|state| state.external = true) else { return };
    let policy = fixture.start();
    policy.set_lid_present(true);
    policy.handle_lid_closed();
    assert!(fixture.until(|| fixture.log().docked == [true]));
    fixture.wait(100);

    policy.set_policy(1200, 1);
    policy.idle_for(1200);
    assert!(fixture.until(|| fixture.log().power == [1]));
    assert!(fixture.until(|| fixture.log().suspends == 1));
    // An external display is in use, so the lid stays Danphe's.
    assert!(fixture.holds_lid_inhibitor());
}

#[test]
fn a_wake_without_input_sleeps_again() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    let policy = fixture.start();
    policy.set_policy(60, 1);
    policy.idle_for(60);
    assert!(fixture.until(|| fixture.log().suspends == 1));

    fixture.sleep_and_wake();
    assert!(fixture.until(|| fixture.log().suspends == 2));

    fixture.sleep_and_wake();
    fixture.wait(200);
    policy.user_returned();
    fixture.wait(1500);
    assert_eq!(fixture.log().suspends, 2);
}

#[test]
fn stand_ins_take_what_the_real_services_take() {
    let Some(fixture) = Fixture::new(|_| {}) else { return };
    let reader = fixture.fakes.clone();
    // Read on the laptop with busctl introspect (systemd 257, the compositor
    // and its screen saver as installed).
    let xml = introspect(&reader, "org.freedesktop.login1", "/org/freedesktop/login1");
    let manager = "org.freedesktop.login1.Manager";
    assert_eq!(method_signature(&xml, manager, "Inhibit"), Some(("ssss".into(), "h".into())));
    assert_eq!(method_signature(&xml, manager, "Suspend"), Some(("b".into(), "".into())));
    assert_eq!(signal_signature(&xml, manager, "PrepareForSleep"), Some("b".into()));
    assert_eq!(property_signature(&xml, manager, "BlockInhibited"), Some(("s".into(), "read".into())));
    assert_eq!(property_signature(&xml, manager, "BlockWeakInhibited"), Some(("s".into(), "read".into())));
    let xml = introspect(&reader, DISPLAY_SERVICE, "/org/danphe/DisplayConfig1");
    let display = "org.danphe.DisplayConfig1";
    assert_eq!(
        method_signature(&xml, display, "GetState"),
        Some(("".into(), "sstta(sssssssasssiiuuua(iiiiiiubbs))a(ssasiiiiiiiiuub)a(ssui)st".into()))
    );
    assert_eq!(method_signature(&xml, display, "SetDockedLidClosed"), Some(("b".into(), "s".into())));
    assert_eq!(method_signature(&xml, display, "SetDisplayPower"), Some(("asu".into(), "s".into())));
    assert_eq!(signal_signature(&xml, display, "OperationFinished"), Some("sbbusastt".into()));
    assert_eq!(signal_signature(&xml, display, "StateChanged"), Some("tt".into()));
    let xml = introspect(&reader, "org.freedesktop.ScreenSaver", "/ScreenSaver");
    assert_eq!(method_signature(&xml, "org.freedesktop.ScreenSaver", "Lock"), Some(("".into(), "".into())));
    assert_eq!(signal_signature(&xml, "org.freedesktop.ScreenSaver", "ActiveChanged"), Some("b".into()));
}
