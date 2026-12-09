// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The helper process and the daemon, with fake helpers; the test is the
//! daemon's login screen.
//!
//! With DM_TEST_FAKE_HELPER set, this binary is the helper: it accepts the
//! password "right" for "alice", and its session runs until terminated, or,
//! set to "stubborn", ignores SIGTERM, or, set to "linger", ends half a
//! second after it. User "slow" is asked for a password only after a
//! second; a session command holding "--fail-open" fails to open after
//! 300 ms, as when pam_open_session does; one holding "--end-after=N" ends
//! by itself N milliseconds after it started.
//!
//! The binary has a main of its own for that, and runs its tests one after
//! another; arguments filter them by name.

use std::cell::{Cell, RefCell};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use danphe_base::EventLoop;
use danphe_base::file::TemporaryDirectory;
use danphe_dm::bus::SystemBus;
use danphe_dm::helper_process::HelperProcess;
use danphe_dm::terminal::Terminal;
use danphe_dm::{Config, Daemon, Platform};
use danphe_dm_wire::{FrameReader, Json, decode_line, encode_frame, encode_line};

const FAKE_HELPER: &str = "DM_TEST_FAKE_HELPER";

// ---- The fake helper ----

static TERMINATED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_terminate(_: libc::c_int) {
    TERMINATED.store(true, Ordering::SeqCst);
}

fn read_line() -> Vec<u8> {
    let mut line = Vec::new();
    let mut c = 0u8;
    // SAFETY: reads one byte into a live u8.
    while unsafe { libc::read(0, (&mut c as *mut u8).cast(), 1) } == 1 && c != b'\n' {
        line.push(c);
    }
    line
}

fn write_line(message: &Json) {
    let line = encode_line(message);
    // SAFETY: writes from a live buffer.
    let written = unsafe { libc::write(1, line.as_bytes().as_ptr().cast(), line.len()) };
    if written != line.len() as isize {
        // SAFETY: ends the process.
        unsafe { libc::_exit(3) };
    }
}

fn sleep(milliseconds: u64) {
    std::thread::sleep(Duration::from_millis(milliseconds));
}

fn fake_helper(mode: &str) -> i32 {
    let Some(login) = decode_line(&read_line()) else { return 2 };
    if login.get("authenticate").to_bool() {
        let user = login.get("user").to_text();
        if user != "alice" && user != "slow" {
            return 2;
        }
        if user == "slow" {
            sleep(1000);
        }
        write_line(&Json::object([("type", "question".into()), ("style", "secret".into()), ("text", "Password:".into())]));
        let answer = decode_line(&read_line());
        if answer.is_none_or(|answer| answer.get("response").to_bytes() != b"right") {
            write_line(&Json::object([
                ("type", "error".into()),
                ("auth", true.into()),
                ("message", "Authentication failure".into()),
            ]));
            return 1;
        }
    }

    write_line(&Json::object([("type", "authenticated".into())]));

    let Some(start) = decode_line(&read_line()) else { return 0 };
    if start.get("cmd").as_array().is_empty() {
        return 0;
    }
    let mut end_after = None;
    for argument in start.get("cmd").as_array() {
        let argument = argument.to_text();
        if let Some(milliseconds) = argument.strip_prefix("--end-after=") {
            end_after = milliseconds.parse::<u64>().ok();
        }
        if argument == "--fail-open" {
            sleep(300);
            write_line(&Json::object([
                ("type", "error".into()),
                ("auth", false.into()),
                ("message", "Cannot open session".into()),
            ]));
            return 1;
        }
    }

    // SAFETY: signal setup on the only thread; the handler only stores an atomic.
    unsafe {
        if mode == "stubborn" {
            libc::signal(libc::SIGTERM, libc::SIG_IGN);
        }
        if mode == "linger" {
            libc::signal(libc::SIGTERM, on_terminate as extern "C" fn(libc::c_int) as libc::sighandler_t);
        }
    }

    write_line(&Json::object([
        ("type", "started".into()),
        ("pid", i64::from(std::process::id()).into()),
        ("session", "42".into()),
    ]));

    if let Some(milliseconds) = end_after {
        sleep(milliseconds);
        return 0;
    }
    while !TERMINATED.load(Ordering::SeqCst) {
        // SAFETY: waits for a signal.
        unsafe { libc::pause() };
    }
    sleep(500);
    0
}

// ---- What the tests share ----

fn set_environment(name: &str, value: &str) {
    // SAFETY: the tests run one at a time on the main thread, and no other
    // thread reads the environment while they set it.
    unsafe { std::env::set_var(name, value) };
}

fn remove_environment(name: &str) {
    // SAFETY: as above.
    unsafe { std::env::remove_var(name) };
}

fn self_path() -> String {
    std::env::current_exe().unwrap().to_str().unwrap().to_owned()
}

fn current_user() -> String {
    danphe_dm::users::name_of(danphe_base::users::current_uid()).unwrap()
}

// Runs the loop until done() holds or the timeout passes; done().
fn run_until(event_loop: &EventLoop, timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while !done() {
        if Instant::now() >= deadline {
            return done();
        }
        event_loop.turn(Some(Duration::from_millis(5)));
    }
    true
}

fn run_for(event_loop: &EventLoop, duration: Duration) {
    run_until(event_loop, duration, || false);
}

const FIVE_SECONDS: Duration = Duration::from_secs(5);

// The daemon under test never touches a VT or logind: every VT is taken at
// once and every switch succeeds.
struct StubTerminal;

impl Terminal for StubTerminal {
    fn set_graphics_mode(&self, _: i32) -> bool {
        true
    }
    fn restore_text_mode(&self, _: i32) {}
    fn is_controlled(&self, _: i32) -> bool {
        true
    }
    fn active_vt(&self) -> i32 {
        0
    }
    fn activate_session(&self, _: &str) -> bool {
        true
    }
}

// ---- The helper process ----

struct Counts {
    questions: RefCell<Vec<Vec<u8>>>,
    authenticated: Cell<i32>,
    started: Cell<i32>,
    finished: Cell<i32>,
    failed: RefCell<Vec<(bool, String)>>,
}

fn watched(helper: &Rc<HelperProcess>) -> Rc<Counts> {
    let counts = Rc::new(Counts {
        questions: RefCell::new(Vec::new()),
        authenticated: Cell::new(0),
        started: Cell::new(0),
        finished: Cell::new(0),
        failed: RefCell::new(Vec::new()),
    });
    let c = counts.clone();
    helper.set_on_question(move |style, _| c.questions.borrow_mut().push(style.to_vec()));
    let c = counts.clone();
    helper.set_on_authenticated(move || c.authenticated.set(c.authenticated.get() + 1));
    let c = counts.clone();
    helper.set_on_started(move |_| c.started.set(c.started.get() + 1));
    let c = counts.clone();
    helper.set_on_finished(move || c.finished.set(c.finished.get() + 1));
    let c = counts.clone();
    helper.set_on_failed(move |authentication, message| c.failed.borrow_mut().push((authentication, message.to_owned())));
    counts
}

fn helper_protocol_runs_a_login() {
    let event_loop = EventLoop::new().unwrap();
    set_environment(FAKE_HELPER, "1");
    let helper = HelperProcess::new(&event_loop, &self_path());
    let counts = watched(&helper);
    helper.login("danphe-dm", b"alice", true, 2);
    assert!(run_until(&event_loop, FIVE_SECONDS, || counts.questions.borrow().len() == 1));
    assert_eq!(counts.questions.borrow()[0], b"secret");
    helper.answer(&Json::from("right"));
    assert!(run_until(&event_loop, FIVE_SECONDS, || counts.authenticated.get() == 1));
    assert!(helper.is_authenticated());
    helper.start(&["/bin/true"], &["XDG_VTNR=2"]);
    assert!(run_until(&event_loop, FIVE_SECONDS, || counts.started.get() == 1));
    assert_eq!(helper.session_id(), "42");
    assert!(helper.has_started());
    helper.terminate();
    assert!(run_until(&event_loop, FIVE_SECONDS, || counts.finished.get() == 1));
    assert!(counts.failed.borrow().is_empty());
}

fn a_helper_ignoring_termination_is_killed_at_the_deadline() {
    let event_loop = EventLoop::new().unwrap();
    set_environment(FAKE_HELPER, "stubborn");
    let helper = HelperProcess::new(&event_loop, &self_path());
    helper.set_stop_timeout(Duration::from_millis(300));
    let counts = watched(&helper);
    helper.login("danphe-dm", b"alice", true, 2);
    assert!(run_until(&event_loop, FIVE_SECONDS, || counts.questions.borrow().len() == 1));
    helper.answer(&Json::from("right"));
    assert!(run_until(&event_loop, FIVE_SECONDS, || counts.authenticated.get() == 1));
    helper.start(&["/bin/true"], &["XDG_VTNR=2"]);
    assert!(run_until(&event_loop, FIVE_SECONDS, || counts.started.get() == 1));
    helper.terminate();
    run_for(&event_loop, Duration::from_millis(150));
    assert_eq!(counts.finished.get(), 0);
    assert!(run_until(&event_loop, Duration::from_secs(2), || counts.finished.get() == 1));
}

fn helper_reports_a_wrong_password() {
    let event_loop = EventLoop::new().unwrap();
    set_environment(FAKE_HELPER, "1");
    let helper = HelperProcess::new(&event_loop, &self_path());
    let counts = watched(&helper);
    helper.login("danphe-dm", b"alice", true, 2);
    assert!(run_until(&event_loop, FIVE_SECONDS, || counts.questions.borrow().len() == 1));
    helper.answer(&Json::from("wrong"));
    assert!(run_until(&event_loop, FIVE_SECONDS, || counts.finished.get() == 1));
    assert_eq!(*counts.failed.borrow(), [(true, "Authentication failure".to_owned())]);
    assert!(!helper.is_authenticated());
}

fn a_helper_that_cannot_start_fails_and_finishes() {
    let event_loop = EventLoop::new().unwrap();
    let helper = HelperProcess::new(&event_loop, "/nonexistent/danphe-dm-helper");
    let counts = watched(&helper);
    helper.login("danphe-dm", b"alice", true, 2);
    assert!(counts.failed.borrow().is_empty());
    assert!(run_until(&event_loop, FIVE_SECONDS, || counts.finished.get() == 1));
    assert_eq!(*counts.failed.borrow(), [(false, "The login helper did not start".to_owned())]);
}

fn a_helper_that_exits_unasked_fails_with_its_exit() {
    let event_loop = EventLoop::new().unwrap();
    set_environment(FAKE_HELPER, "1");
    let helper = HelperProcess::new(&event_loop, &self_path());
    let counts = watched(&helper);
    // An unknown user: the fake helper exits without a word.
    helper.login("danphe-dm", b"mallory", true, 2);
    assert!(run_until(&event_loop, FIVE_SECONDS, || counts.finished.get() == 1));
    assert_eq!(*counts.failed.borrow(), [(false, "The login helper exited".to_owned())]);
}

fn a_dropped_helper_is_stopped_and_reports_nothing() {
    let event_loop = EventLoop::new().unwrap();
    set_environment(FAKE_HELPER, "linger");
    let helper = HelperProcess::new(&event_loop, &self_path());
    let counts = watched(&helper);
    helper.login("danphe-dm", b"alice", true, 2);
    assert!(run_until(&event_loop, FIVE_SECONDS, || counts.questions.borrow().len() == 1));
    helper.answer(&Json::from("right"));
    assert!(run_until(&event_loop, FIVE_SECONDS, || counts.authenticated.get() == 1));
    helper.start(&["/bin/true"], &[] as &[&str]);
    assert!(run_until(&event_loop, FIVE_SECONDS, || counts.started.get() == 1));
    let begun = Instant::now();
    drop(helper);
    // Dropping waited for the lingering session's half second, and said nothing.
    assert!(begun.elapsed() >= Duration::from_millis(400));
    assert_eq!(counts.finished.get(), 0);
}

// ---- The daemon, with fake helpers, the test as its login screen ----

struct Fixture {
    daemon: Option<Daemon>,
    greeter: Option<UnixStream>,
    reader: FrameReader,
    config: Config,
    directory: TemporaryDirectory,
    event_loop: EventLoop,
}

impl Fixture {
    fn new() -> Fixture {
        set_environment(FAKE_HELPER, "linger");
        // The daemon's own bus service is not under test.
        set_environment("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent/system_bus_socket");
        let event_loop = EventLoop::new().unwrap();
        let directory = TemporaryDirectory::new("/tmp", "dm-test").unwrap();
        let path = directory.path().to_str().unwrap().to_owned();
        let config = Config {
            greeter_user: current_user(),
            greeter_command: vec!["/bin/true".into()],
            session_directories: vec![path.clone()],
            state_path: format!("{path}/state.conf"),
            runtime_directory: format!("{path}/run"),
            ..Config::default()
        };
        let mut fixture =
            Fixture { daemon: None, greeter: None, reader: FrameReader::new(), config, directory, event_loop };
        fixture.restart();
        fixture.connect();
        fixture
    }

    // A new daemon with the configuration, as after a restart in the same boot.
    fn restart(&mut self) {
        self.daemon = None;
        let platform = Platform {
            helper_program: self_path(),
            session_wrapper: "/nonexistent/danphe-dm-session".into(),
            terminal: Rc::new(StubTerminal),
            bus: SystemBus::new(),
        };
        let daemon = Daemon::new(&self.event_loop, self.config.clone(), platform);
        assert!(daemon.start());
        self.daemon = Some(daemon);
    }

    fn connect(&mut self) {
        let stream = UnixStream::connect(format!("{}/greeter.sock", self.config.runtime_directory)).unwrap();
        stream.set_nonblocking(true).unwrap();
        self.greeter = Some(stream);
        self.reader = FrameReader::new();
    }

    fn path(&self, name: &str) -> String {
        format!("{}/{name}", self.directory.path().to_str().unwrap())
    }

    fn request(&mut self, message: Json) {
        let frame = encode_frame(&message);
        self.greeter.as_mut().unwrap().write_all(frame.as_bytes()).unwrap();
    }

    // The next response, or null when none comes in time.
    fn response(&mut self, timeout: Duration) -> Json {
        let mut next = None;
        let (greeter, reader) = (self.greeter.as_mut().unwrap(), &mut self.reader);
        run_until(&self.event_loop, timeout, || {
            let mut bytes = [0u8; 4096];
            if let Ok(count) = greeter.read(&mut bytes) {
                reader.append(&bytes[..count]);
            }
            next = reader.next();
            next.is_some()
        });
        next.unwrap_or_default()
    }

    fn response_type(&mut self) -> String {
        self.response(FIVE_SECONDS).get("type").to_text()
    }

    // create_session and the password, up to the success response.
    fn log_in(&mut self, user: &str) {
        self.request(Json::object([("type", "create_session".into()), ("username", user.into())]));
        assert_eq!(self.response_type(), "auth_message");
        self.request(Json::object([("type", "post_auth_message_response".into()), ("response", "right".into())]));
        assert_eq!(self.response_type(), "success");
    }

    fn start_session(&mut self, command: &[&str]) {
        self.request(Json::object([
            ("type", "start_session".into()),
            ("cmd", Json::strings(command)),
            ("env", Json::Array(vec![])),
        ]));
        assert_eq!(self.response_type(), "success");
    }

    fn run_for(&self, duration: Duration) {
        run_for(&self.event_loop, duration);
    }

    fn write(&self, name: &str, contents: &str) {
        danphe_base::file::write_atomically(self.path(name), contents).unwrap();
    }

    fn state(&self) -> String {
        std::fs::read_to_string(&self.config.state_path).unwrap_or_default()
    }

    // Whether the automatic login has logged in since the last call.
    fn logged_in(&self) -> bool {
        let written = self.state().contains("alice=danphe-wayland");
        if written {
            let _ = std::fs::remove_file(&self.config.state_path);
        }
        written
    }

    fn until_logged_in(&self, timeout: Duration) -> bool {
        run_until(&self.event_loop, timeout, || self.logged_in())
    }

    // An automatic login whose session ends by itself.
    fn start_autologin(&mut self, session_ms: u64, relogin: bool) {
        self.write(
            "danphe-wayland.desktop",
            &format!("[Desktop Entry]\nName=Danphe\nExec=/bin/sh --end-after={session_ms}\n"),
        );
        self.config.autologin_user = "alice".into();
        self.config.autologin_relogin = relogin;
        self.restart();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.daemon = None;
        remove_environment(FAKE_HELPER);
        remove_environment("DBUS_SYSTEM_BUS_ADDRESS");
    }
}

fn an_answer_after_authentication_is_refused_not_left_unanswered() {
    let mut f = Fixture::new();
    f.log_in("alice");
    f.request(Json::object([("type", "post_auth_message_response".into()), ("response", "right".into())]));
    let answer = f.response(Duration::from_secs(2));
    assert_eq!(answer.get("type").to_text(), "error");
    assert_eq!(answer.get("description").to_text(), "No authentication message is pending");
    // The login survives the stray answer.
    f.start_session(&["/bin/sh"]);
}

fn requests_without_a_login_are_refused() {
    let mut f = Fixture::new();
    f.request(Json::object([("type", "post_auth_message_response".into()), ("response", "right".into())]));
    assert_eq!(f.response(FIVE_SECONDS).get("description").to_text(), "No session is being created");
    f.request(Json::object([("type", "start_session".into()), ("cmd", Json::strings(&["/bin/sh"]))]));
    assert_eq!(f.response(FIVE_SECONDS).get("description").to_text(), "Not authenticated");
    f.log_in("alice");
    f.request(Json::object([("type", "start_session".into()), ("session", "missing".into())]));
    assert_eq!(f.response(FIVE_SECONDS).get("description").to_text(), "No such session");
    f.request(Json::object([("type", "start_session".into())]));
    assert_eq!(f.response(FIVE_SECONDS).get("description").to_text(), "Nothing to start");
    f.request(Json::object([("type", "cancel_session".into())]));
    assert_eq!(f.response_type(), "success");
    f.request(Json::object([("type", "start_session".into()), ("cmd", Json::strings(&["/bin/sh"]))]));
    assert_eq!(f.response(FIVE_SECONDS).get("description").to_text(), "Not authenticated");
}

fn a_wrong_password_is_an_authentication_error() {
    let mut f = Fixture::new();
    f.request(Json::object([("type", "create_session".into()), ("username", "alice".into())]));
    assert_eq!(f.response_type(), "auth_message");
    f.request(Json::object([("type", "post_auth_message_response".into()), ("response", "wrong".into())]));
    let answer = f.response(FIVE_SECONDS);
    assert_eq!(
        answer.serialize().as_bytes(),
        br#"{"type":"error","error_type":"auth_error","description":"Authentication failure"}"#
    );
    // A new attempt starts from scratch.
    f.log_in("alice");
}

fn a_named_session_is_remembered_for_the_login_screen() {
    let mut f = Fixture::new();
    f.write("danphe-wayland.desktop", "[Desktop Entry]\nName=Danphe\nExec=/bin/sh\n");
    f.log_in("alice");
    f.request(Json::object([
        ("type", "start_session".into()),
        ("cmd", Json::strings(&["danphe-session"])),
        ("env", Json::Array(vec![])),
        ("session", "danphe-wayland".into()),
    ]));
    assert_eq!(f.response_type(), "success");
    assert_eq!(f.state(), "[Last]\nUser=alice\n\n[Sessions]\nalice=danphe-wayland\n");
}

fn a_new_login_drops_the_start_waiting_for_the_previous_session() {
    let mut f = Fixture::new();
    f.log_in("alice");
    f.start_session(&["/bin/sh"]);

    // The first session takes half a second to end after the second login asks it to.
    f.log_in("alice");
    f.start_session(&["/bin/sh"]);

    // A third login replaces the second before the first session is gone.
    f.request(Json::object([("type", "create_session".into()), ("username", "alice".into())]));
    assert_eq!(f.response_type(), "auth_message");
    f.run_for(Duration::from_millis(1500));

    f.request(Json::object([("type", "post_auth_message_response".into()), ("response", "right".into())]));
    assert_eq!(f.response_type(), "success");
}

fn a_session_that_fails_to_open_answers_no_later_request() {
    let mut f = Fixture::new();
    f.log_in("alice");
    f.start_session(&["/bin/sh", "--fail-open"]);

    // In flight while the session fails; its answer is the password prompt a second later.
    f.request(Json::object([("type", "create_session".into()), ("username", "slow".into())]));
    assert_eq!(f.response_type(), "auth_message");
}

fn autologin_starts_the_session_once_per_boot() {
    let mut f = Fixture::new();
    f.write("danphe-wayland.desktop", "[Desktop Entry]\nName=Danphe\nExec=/bin/sh\n");
    f.config.autologin_user = "alice".into();
    f.restart();
    let logged_in = |f: &Fixture| f.state().contains("alice=danphe-wayland");
    assert!(run_until(&f.event_loop, FIVE_SECONDS, || logged_in(&f)));

    // The daemon came back in the same boot: the login screen, not another login.
    std::fs::remove_file(&f.config.state_path).unwrap();
    f.restart();
    f.run_for(Duration::from_secs(1));
    assert!(!logged_in(&f));
}

fn without_relogin_the_login_screen_follows_the_session() {
    let mut f = Fixture::new();
    f.start_autologin(6000, false);
    assert!(f.until_logged_in(FIVE_SECONDS));
    f.run_for(Duration::from_millis(7500));
    assert!(!f.logged_in());

    f.connect();
    f.log_in("alice");
}

fn with_relogin_the_user_is_logged_in_again_when_the_session_ends() {
    let mut f = Fixture::new();
    f.start_autologin(6000, true);
    assert!(f.until_logged_in(FIVE_SECONDS));
    assert!(f.until_logged_in(Duration::from_secs(9)));
}

fn a_session_that_ends_at_once_is_not_logged_in_again() {
    let mut f = Fixture::new();
    f.start_autologin(300, true);
    assert!(f.until_logged_in(FIVE_SECONDS));
    f.run_for(Duration::from_secs(2));
    assert!(!f.logged_in());

    f.connect();
    f.log_in("alice");
}

fn autologin_to_a_missing_session_leaves_the_login_screen() {
    let mut f = Fixture::new();
    f.config.autologin_user = "alice".into();
    f.config.autologin_session = "missing".into();
    f.restart();
    f.run_for(Duration::from_millis(500));
    assert!(!std::path::Path::new(&f.config.state_path).exists());

    f.connect();
    f.log_in("alice");
}

fn a_daemon_without_its_login_screen_user_does_not_start() {
    let event_loop = EventLoop::new().unwrap();
    let directory = TemporaryDirectory::new("/tmp", "dm-test").unwrap();
    let config = Config {
        greeter_user: "no-such-user-dm-test".into(),
        runtime_directory: format!("{}/run", directory.path().to_str().unwrap()),
        ..Config::default()
    };
    let platform = Platform {
        helper_program: self_path(),
        session_wrapper: "/nonexistent/danphe-dm-session".into(),
        terminal: Rc::new(StubTerminal),
        bus: SystemBus::new(),
    };
    let daemon = Daemon::new(&event_loop, config, platform);
    assert!(!daemon.start());
}

// ---- The runner ----

type Test = (&'static str, fn());

const TESTS: &[Test] = &[
    ("helper_protocol_runs_a_login", helper_protocol_runs_a_login),
    ("a_helper_ignoring_termination_is_killed_at_the_deadline", a_helper_ignoring_termination_is_killed_at_the_deadline),
    ("helper_reports_a_wrong_password", helper_reports_a_wrong_password),
    ("a_helper_that_cannot_start_fails_and_finishes", a_helper_that_cannot_start_fails_and_finishes),
    ("a_helper_that_exits_unasked_fails_with_its_exit", a_helper_that_exits_unasked_fails_with_its_exit),
    ("a_dropped_helper_is_stopped_and_reports_nothing", a_dropped_helper_is_stopped_and_reports_nothing),
    (
        "an_answer_after_authentication_is_refused_not_left_unanswered",
        an_answer_after_authentication_is_refused_not_left_unanswered,
    ),
    ("requests_without_a_login_are_refused", requests_without_a_login_are_refused),
    ("a_wrong_password_is_an_authentication_error", a_wrong_password_is_an_authentication_error),
    ("a_named_session_is_remembered_for_the_login_screen", a_named_session_is_remembered_for_the_login_screen),
    (
        "a_new_login_drops_the_start_waiting_for_the_previous_session",
        a_new_login_drops_the_start_waiting_for_the_previous_session,
    ),
    ("a_session_that_fails_to_open_answers_no_later_request", a_session_that_fails_to_open_answers_no_later_request),
    ("autologin_starts_the_session_once_per_boot", autologin_starts_the_session_once_per_boot),
    ("without_relogin_the_login_screen_follows_the_session", without_relogin_the_login_screen_follows_the_session),
    (
        "with_relogin_the_user_is_logged_in_again_when_the_session_ends",
        with_relogin_the_user_is_logged_in_again_when_the_session_ends,
    ),
    ("a_session_that_ends_at_once_is_not_logged_in_again", a_session_that_ends_at_once_is_not_logged_in_again),
    ("autologin_to_a_missing_session_leaves_the_login_screen", autologin_to_a_missing_session_leaves_the_login_screen),
    ("a_daemon_without_its_login_screen_user_does_not_start", a_daemon_without_its_login_screen_user_does_not_start),
];

fn main() {
    if let Ok(mode) = std::env::var(FAKE_HELPER) {
        std::process::exit(fake_helper(&mode));
    }

    // Options cargo passes to every test binary are not filters.
    let filters: Vec<String> = std::env::args().skip(1).filter(|argument| !argument.starts_with('-')).collect();
    let chosen: Vec<&Test> =
        TESTS.iter().filter(|(name, _)| filters.is_empty() || filters.iter().any(|f| name.contains(f.as_str()))).collect();
    println!("\nrunning {} tests", chosen.len());
    let mut failed = Vec::new();
    for (name, test) in chosen.iter().copied() {
        let outcome = std::panic::catch_unwind(*test);
        println!("test {name} ... {}", if outcome.is_ok() { "ok" } else { "FAILED" });
        if outcome.is_err() {
            failed.push(*name);
        }
    }
    println!(
        "\ntest result: {}. {} passed; {} failed\n",
        if failed.is_empty() { "ok" } else { "FAILED" },
        chosen.len() - failed.len(),
        failed.len()
    );
    if !failed.is_empty() {
        for name in failed {
            println!("failed: {name}");
        }
        std::process::exit(101);
    }
}
