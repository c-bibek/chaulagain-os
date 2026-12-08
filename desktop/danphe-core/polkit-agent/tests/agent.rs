// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The agent on a private bus, with a polkit and a login manager of the
//! test's own, and a stand-in for polkit's helper that asks for a password
//! and says whether "right" was typed. The dialog is worked as its user
//! would, through the toolkit's test input, without a compositor.
//!
//! The bus is a dbus-daemon of the test's own; without one installed the
//! tests say so and pass.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use danphe_base::EventLoop;
use danphe_polkit_agent::auth_session::AuthSession;
use danphe_polkit_agent::dialog::Dialog;
use danphe_polkit_agent::{Listener, OBJECT_PATH};
use danphe_ui::clipboard::{Clipboard, ClipboardMode};
use danphe_ui::event::{CONTROL, MouseButton, NO_MODIFIER};
use danphe_ui::geometry::PointF;
use danphe_ui::test_input::TestInput;
use danphe_ui::{EchoMode, View, Window, keys};
use zbus::interface;
use zbus::message::Header;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const AGENT_INTERFACE: &str = "org.freedesktop.PolicyKit1.AuthenticationAgent";
const SESSION_PATH: &str = "/org/freedesktop/login1/session/c7";

// The tests share the helper's path, which is the process's.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// A bus of the test's own.
struct Bus {
    daemon: Child,
    address: String,
}

impl Bus {
    fn start(directory: &Path) -> Option<Bus> {
        let socket = directory.join("bus");
        let mut daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .arg(format!("--address=unix:path={}", socket.display()))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut line = String::new();
        BufReader::new(daemon.stdout.take()?).read_line(&mut line).ok()?;
        Some(Bus { daemon, address: line.trim().to_owned() })
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Registration {
    sender: String,
    kind: String,
    session_id: String,
    locale: String,
    path: String,
}

#[derive(Clone, Default)]
struct Record {
    registrations: Arc<Mutex<Vec<Registration>>>,
    pids: Arc<Mutex<Vec<u32>>>,
}

struct Manager {
    record: Record,
}

#[interface(name = "org.freedesktop.login1.Manager")]
impl Manager {
    #[zbus(name = "GetSessionByPID")]
    fn get_session_by_pid(&self, pid: u32) -> OwnedObjectPath {
        self.record.pids.lock().unwrap().push(pid);
        OwnedObjectPath::try_from(SESSION_PATH).unwrap()
    }
}

struct Session;

#[interface(name = "org.freedesktop.login1.Session")]
impl Session {
    #[zbus(property)]
    fn id(&self) -> String {
        "c7".into()
    }
}

struct Authority {
    record: Record,
}

// Its methods take exactly what polkitd's do, or a call the real one
// refuses would pass here: `polkit_stand_in_takes_what_polkitd_takes`.
#[interface(name = "org.freedesktop.PolicyKit1.Authority")]
impl Authority {
    fn register_authentication_agent(
        &self,
        #[zbus(header)] header: Header<'_>,
        subject: (String, HashMap<String, OwnedValue>),
        locale: String,
        object_path: String,
    ) {
        let session_id =
            subject.1.get("session-id").and_then(|value| String::try_from(value.try_clone().ok()?).ok()).unwrap_or_default();
        self.record.registrations.lock().unwrap().push(Registration {
            sender: header.sender().map(|sender| sender.to_string()).unwrap_or_default(),
            kind: subject.0,
            session_id,
            locale,
            path: object_path,
        });
    }
}

// The login manager, and polkit on a connection of its own, which a test
// may drop as polkitd goes away.
fn login_manager(bus: &Bus, record: &Record) -> zbus::blocking::Connection {
    zbus::blocking::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .name("org.freedesktop.login1")
        .unwrap()
        .serve_at("/org/freedesktop/login1", Manager { record: record.clone() })
        .unwrap()
        .serve_at(SESSION_PATH, Session)
        .unwrap()
        .build()
        .unwrap()
}

fn polkit(bus: &Bus, record: &Record) -> zbus::blocking::Connection {
    zbus::blocking::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .name("org.freedesktop.PolicyKit1")
        .unwrap()
        .serve_at("/org/freedesktop/PolicyKit1/Authority", Authority { record: record.clone() })
        .unwrap()
        .build()
        .unwrap()
}

/// What the helper heard, line by line, and how it answers: the shell
/// script stands in for the setuid binary.
const HELPER: &str = r#"#!/bin/sh
log="$(dirname "$0")/helper.log"
echo "user $1" >> "$log"
IFS= read -r cookie
echo "cookie $cookie" >> "$log"
if [ -e "$(dirname "$0")/notice" ]; then printf '%s\n' 'PAM_TEXT_INFO Touch\040the\040key'; fi
if [ -e "$(dirname "$0")/slow" ]; then sleep 0.5; fi
if [ -e "$(dirname "$0")/username" ]; then
    printf '%s\n' 'PAM_PROMPT_ECHO_ON Username: '
    IFS= read -r name
    echo "name $name" >> "$log"
fi
printf '%s\n' 'PAM_PROMPT_ECHO_OFF Password: '
IFS= read -r answer
echo "answer $answer" >> "$log"
if [ "$answer" = right ]; then
    echo SUCCESS
else
    printf '%s\n' 'PAM_ERROR_MSG Sorry,\040that\040didn\047t\040work.'
    echo FAILURE
fi
"#;

struct Fixture {
    _guard: MutexGuard<'static, ()>,
    directory: tempfile::TempDir,
    _bus: Bus,
    record: Record,
    _login: zbus::blocking::Connection,
    polkit: Option<zbus::blocking::Connection>,
    caller: zbus::blocking::Connection,
    event_loop: EventLoop,
    listener: Listener,
}

impl Fixture {
    fn new() -> Option<Fixture> {
        let guard = serial();
        let directory = tempfile::tempdir().unwrap();
        let Some(bus) = Bus::start(directory.path()) else {
            eprintln!("skipped: no dbus-daemon to run a bus");
            return None;
        };
        let helper = directory.path().join("helper");
        std::fs::write(&helper, HELPER).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        AuthSession::set_helper_for_testing(&helper, &directory.path().join("no-socket"));

        let record = Record::default();
        let login = login_manager(&bus, &record);
        let polkit = polkit(&bus, &record);
        let caller = zbus::blocking::connection::Builder::address(bus.address.as_str()).unwrap().build().unwrap();
        let event_loop = EventLoop::new().unwrap();
        let listener = Listener::new();
        let builder = zbus::connection::Builder::address(bus.address.as_str()).unwrap();
        assert!(listener.register_agent(builder, OBJECT_PATH));
        Some(Fixture {
            _guard: guard,
            directory,
            _bus: bus,
            record,
            _login: login,
            polkit: Some(polkit),
            caller,
            event_loop,
            listener,
        })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn touch(&self, name: &str) {
        std::fs::write(self.path(name), "").unwrap();
    }

    fn helper_log(&self) -> Vec<String> {
        std::fs::read_to_string(self.path("helper.log")).unwrap_or_default().lines().map(str::to_owned).collect()
    }

    fn agent(&self) -> String {
        self.record.registrations.lock().unwrap().last().expect("a registration").sender.clone()
    }

    /// polkit's BeginAuthentication, answered on a thread of its own.
    fn begin(&self, cookie: &str, identities: Vec<(&str, u32)>) -> JoinHandle<Result<(), (String, String)>> {
        let connection = self.caller.clone();
        let agent = self.agent();
        let cookie = cookie.to_owned();
        let identities: Vec<(String, HashMap<String, OwnedValue>)> = identities
            .into_iter()
            .map(|(kind, uid)| {
                let mut details = HashMap::new();
                details.insert("uid".to_owned(), OwnedValue::try_from(Value::from(uid)).unwrap());
                (kind.to_owned(), details)
            })
            .collect();
        std::thread::spawn(move || {
            let details: HashMap<String, String> = HashMap::new();
            let result = connection.call_method(
                Some(agent.as_str()),
                OBJECT_PATH,
                Some(AGENT_INTERFACE),
                "BeginAuthentication",
                &("org.danphe.test", "Do something on the test's behalf", "", details, cookie, identities),
            );
            match result {
                Ok(_) => Ok(()),
                Err(zbus::Error::MethodError(name, message, _)) => Err((name.to_string(), message.unwrap_or_default())),
                Err(other) => Err(("other".into(), other.to_string())),
            }
        })
    }

    // The agent answers once the loop has handled it: the call goes from a
    // thread of its own while the loop turns.
    fn cancel(&self, cookie: &str) {
        let (connection, agent, cookie) = (self.caller.clone(), self.agent(), cookie.to_owned());
        let call = std::thread::spawn(move || {
            connection
                .call_method(Some(agent.as_str()), OBJECT_PATH, Some(AGENT_INTERFACE), "CancelAuthentication", &(cookie,))
                .map(|_| ())
                .map_err(|error| error.to_string())
        });
        assert_eq!(self.answer(call), Ok(()));
    }

    /// Turns the loop until `done`, or fails after five seconds.
    fn until(&self, what: &str, mut done: impl FnMut(&Fixture) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.event_loop.turn(Some(Duration::from_millis(10)));
        }
    }

    fn settle(&self, time: Duration) {
        let deadline = Instant::now() + time;
        while Instant::now() < deadline {
            self.event_loop.turn(Some(Duration::from_millis(10)));
        }
    }

    fn answer<T>(&self, call: JoinHandle<T>) -> T {
        self.until("the call's answer", |_| call.is_finished());
        call.join().unwrap()
    }

    fn dialog(&self) -> Rc<Dialog> {
        self.until("a dialog", |fixture| fixture.listener.dialog().is_some());
        self.listener.dialog().unwrap()
    }

    // The dialog's window, shown and focused as the compositor would.
    fn window(&self, dialog: &Dialog) -> Window {
        let window = dialog.window().expect("a window");
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::set_keyboard_focus(&window, true);
        TestInput::layout(&window);
        window
    }

    fn asked(&self, dialog: &Dialog) {
        self.until("the helper's question", |_| dialog.password_field().is_some_and(|field| field.core().is_enabled()));
        self.until("the prompt", |fixture| fixture.helper_log().iter().any(|line| line.starts_with("cookie")));
    }

    fn type_password(&self, window: &Window, text: &str) {
        TestInput::type_text(window, text);
        TestInput::type_key(window, keys::RETURN, NO_MODIFIER, "");
    }
}

fn me() -> (u32, String) {
    let uid = danphe_base::users::current_uid();
    (uid, danphe_base::users::user_by_id(uid).map(|user| user.name).unwrap_or_default())
}

#[test]
fn registers_with_polkit_for_its_login_session() {
    let Some(fixture) = Fixture::new() else { return };
    assert_eq!(*fixture.record.pids.lock().unwrap(), vec![std::process::id()]);
    let registration = fixture.record.registrations.lock().unwrap()[0].clone();
    assert_eq!(registration.kind, "unix-session");
    assert_eq!(registration.session_id, "c7");
    assert_eq!(registration.path, OBJECT_PATH);
    assert!(registration.locale.ends_with(".UTF-8"), "{}", registration.locale);
}

/// The types a method takes, in order, from an object's introspection.
fn in_signature(xml: &str, method: &str) -> String {
    let start = xml.find(&format!("<method name=\"{method}\"")).unwrap_or_else(|| panic!("no {method} in {xml}"));
    let block = &xml[start..start + xml[start..].find("</method>").expect("the method's end")];
    let mut signature = String::new();
    for arg in block.split("<arg ").skip(1) {
        let tag = &arg[..arg.find('>').expect("the arg's end")];
        if tag.contains("direction=\"in\"") {
            let kind = &tag[tag.find("type=\"").expect("a type") + 6..];
            signature += &kind[..kind.find('"').unwrap()];
        }
    }
    signature
}

fn introspect(fixture: &Fixture, service: &str, path: &str) -> String {
    fixture
        .caller
        .call_method(Some(service), path, Some("org.freedesktop.DBus.Introspectable"), "Introspect", &())
        .unwrap()
        .body()
        .deserialize()
        .unwrap()
}

// polkitd (126) refuses a call whose types differ from its own; the
// stand-in must too. Its types, as `busctl introspect` shows them on Danphe.
#[test]
fn polkit_stand_in_takes_what_polkitd_takes() {
    let Some(fixture) = Fixture::new() else { return };
    let authority = introspect(&fixture, "org.freedesktop.PolicyKit1", "/org/freedesktop/PolicyKit1/Authority");
    assert_eq!(in_signature(&authority, "RegisterAuthenticationAgent"), "(sa{sv})ss");
}

// What polkitd calls on the agent, with the types it sends.
#[test]
fn the_agent_takes_what_polkitd_sends() {
    let Some(fixture) = Fixture::new() else { return };
    let agent = introspect(&fixture, &fixture.agent(), OBJECT_PATH);
    assert_eq!(in_signature(&agent, "BeginAuthentication"), "sssa{ss}sa(sa{sv})");
    assert_eq!(in_signature(&agent, "CancelAuthentication"), "s");
}

#[test]
fn the_right_password_completes_the_request() {
    let Some(fixture) = Fixture::new() else { return };
    let (uid, name) = me();
    let call = fixture.begin("cookie-1", vec![("unix-user", 0), ("unix-user", uid)]);
    let dialog = fixture.dialog();
    // The person at the keyboard, of the administrators polkit lists.
    assert_eq!(dialog.identity(), name);
    assert_eq!(dialog.message(), "Do something on the test's behalf");
    let window = fixture.window(&dialog);
    fixture.asked(&dialog);
    let field = dialog.password_field().unwrap();
    assert_eq!(field.echo_mode(), EchoMode::Password);
    assert_eq!(field.placeholder(), "Password");
    assert!(field.core().has_focus());
    fixture.type_password(&window, "right");
    assert_eq!(fixture.answer(call), Ok(()));
    assert_eq!(fixture.helper_log(), [format!("user {name}"), "cookie cookie-1".into(), "answer right".into()]);
    fixture.settle(Duration::from_millis(50));
    assert!(fixture.listener.dialog().is_none());
    assert!(window.is_hidden());
}

#[test]
fn a_wrong_password_empties_the_field_and_shows_pams_message() {
    let Some(fixture) = Fixture::new() else { return };
    let (uid, _) = me();
    let call = fixture.begin("cookie-2", vec![("unix-user", uid)]);
    let dialog = fixture.dialog();
    let window = fixture.window(&dialog);
    for attempt in 1..=3 {
        fixture.asked(&dialog);
        fixture.type_password(&window, "wrong");
        if attempt < 3 {
            fixture.until("PAM's message", |_| dialog.notice() == "Sorry, that didn't work.");
            assert!(dialog.notice_is_error());
            fixture.until("another try", |_| dialog.password_field().unwrap().core().is_enabled());
            assert!(dialog.password_field().unwrap().is_empty());
        }
    }
    // After three tries polkit hears the conversation ended; it knows it
    // failed.
    assert_eq!(fixture.answer(call), Ok(()));
    let answers = fixture.helper_log().iter().filter(|line| *line == "answer wrong").count();
    assert_eq!(answers, 3);
}

#[test]
fn cancel_and_escape_dismiss_the_dialog() {
    let Some(fixture) = Fixture::new() else { return };
    let (uid, _) = me();
    let dismissed = Err((
        "org.freedesktop.PolicyKit1.Error.Cancelled".to_owned(),
        "The authentication dialog was dismissed".to_owned(),
    ));

    let call = fixture.begin("cookie-3", vec![("unix-user", uid)]);
    let dialog = fixture.dialog();
    let window = fixture.window(&dialog);
    TestInput::type_key(&window, keys::ESCAPE, NO_MODIFIER, "");
    assert_eq!(fixture.answer(call), dismissed);

    let call = fixture.begin("cookie-4", vec![("unix-user", uid)]);
    fixture.until("the next dialog", |fixture| {
        fixture.listener.dialog().is_some_and(|next| !Rc::ptr_eq(&next, &dialog))
    });
    let dialog = fixture.listener.dialog().unwrap();
    let window = fixture.window(&dialog);
    TestInput::request_close(&window);
    assert_eq!(fixture.answer(call), dismissed);
}

#[test]
fn polkit_takes_requests_back_and_they_queue() {
    let Some(fixture) = Fixture::new() else { return };
    let (uid, _) = me();
    let first = fixture.begin("first", vec![("unix-user", uid)]);
    let dialog = fixture.dialog();
    let second = fixture.begin("second", vec![("unix-user", uid)]);
    let third = fixture.begin("third", vec![("unix-user", uid)]);
    fixture.until("three requests", |fixture| fixture.listener.queued() == 3);
    // One dialog at a time.
    assert!(Rc::ptr_eq(&fixture.listener.dialog().unwrap(), &dialog));

    let withdrawn = Err(("org.freedesktop.PolicyKit1.Error.Cancelled".to_owned(), "The request was cancelled".to_owned()));
    // A waiting one goes quietly.
    fixture.cancel("second");
    assert_eq!(fixture.answer(second), withdrawn);
    assert!(Rc::ptr_eq(&fixture.listener.dialog().unwrap(), &dialog));
    // The shown one goes with its dialog, and the next shows.
    fixture.cancel("first");
    assert_eq!(fixture.answer(first), withdrawn);
    let next = fixture.dialog();
    assert!(!Rc::ptr_eq(&next, &dialog));
    fixture.cancel("third");
    assert_eq!(fixture.answer(third), withdrawn);
    // An unknown cookie changes nothing.
    fixture.cancel("unknown");
}

#[test]
fn a_request_without_a_user_fails() {
    let Some(fixture) = Fixture::new() else { return };
    let call = fixture.begin("cookie-5", vec![("unix-group", 0)]);
    assert_eq!(
        fixture.answer(call),
        Err(("org.freedesktop.PolicyKit1.Error.Failed".to_owned(), "No user to authenticate as".to_owned()))
    );
    assert!(fixture.listener.dialog().is_none());
}

#[test]
fn a_password_typed_before_pam_asks_waits_for_the_question() {
    let Some(fixture) = Fixture::new() else { return };
    fixture.touch("slow");
    let (uid, _) = me();
    let call = fixture.begin("cookie-6", vec![("unix-user", uid)]);
    let dialog = fixture.dialog();
    let window = fixture.window(&dialog);
    fixture.type_password(&window, "right");
    // Waiting: the field and the button stay disabled.
    assert!(!dialog.password_field().unwrap().core().is_enabled());
    assert!(!dialog.authenticate_button().unwrap().core().is_enabled());
    assert_eq!(fixture.answer(call), Ok(()));
    assert!(fixture.helper_log().contains(&"answer right".to_owned()));
}

#[test]
fn notices_and_a_shown_answer_follow_pam() {
    let Some(fixture) = Fixture::new() else { return };
    fixture.touch("notice");
    fixture.touch("username");
    let (uid, name) = me();
    let call = fixture.begin("cookie-7", vec![("unix-user", uid)]);
    let dialog = fixture.dialog();
    let window = fixture.window(&dialog);
    fixture.until("PAM's notice", |_| dialog.notice() == "Touch the key");
    assert!(!dialog.notice_is_error());
    fixture.until("the user name question", |_| dialog.echo());
    let field = dialog.password_field().unwrap();
    assert_eq!(field.echo_mode(), EchoMode::Normal);
    assert_eq!(field.placeholder(), "Username");
    fixture.type_password(&window, &name);
    // A further question starts empty, hidden again.
    fixture.until("the password question", |_| !dialog.echo() && field.core().is_enabled());
    assert!(field.is_empty());
    assert_eq!(field.echo_mode(), EchoMode::Password);
    assert_eq!(field.placeholder(), "Password");
    // Accepting clears the notice.
    fixture.type_password(&window, "right");
    assert_eq!(dialog.notice(), "");
    assert_eq!(fixture.answer(call), Ok(()));
    assert!(fixture.helper_log().contains(&format!("name {name}")));
}

#[test]
fn the_password_never_reaches_the_clipboard() {
    let Some(fixture) = Fixture::new() else { return };
    let (uid, _) = me();
    let call = fixture.begin("cookie-8", vec![("unix-user", uid)]);
    let dialog = fixture.dialog();
    let window = fixture.window(&dialog);
    fixture.asked(&dialog);
    Clipboard::set_text_in("before", ClipboardMode::Clipboard);
    Clipboard::set_text_in("before", ClipboardMode::Selection);
    TestInput::type_text(&window, "hunter2");
    TestInput::type_key(&window, keys::letter('a'), CONTROL, "");
    TestInput::type_key(&window, keys::letter('c'), CONTROL, "");
    TestInput::type_key(&window, keys::letter('x'), CONTROL, "");
    let field = dialog.password_field().unwrap();
    let middle = field.core().map_to_window(PointF::new(40.0, 17.0));
    // A double click selects it all; the selection stays out of the
    // primary selection too.
    TestInput::click(&window, middle, MouseButton::Left);
    TestInput::click(&window, middle, MouseButton::Left);
    let read = |mode| {
        let text = Rc::new(std::cell::RefCell::new(String::new()));
        let into = text.clone();
        Clipboard::text_in(mode, move |got| *into.borrow_mut() = got);
        let got = text.borrow().clone();
        got
    };
    assert_eq!(read(ClipboardMode::Clipboard), "before");
    assert_eq!(read(ClipboardMode::Selection), "before");
    // Cut did nothing; undo brings nothing back.
    assert_eq!(field.text(), "hunter2");
    TestInput::type_key(&window, keys::letter('z'), CONTROL, "");
    assert_eq!(field.text(), "hunter2");
    // Pasting into it works.
    TestInput::type_key(&window, keys::END, NO_MODIFIER, "");
    TestInput::type_key(&window, keys::letter('v'), CONTROL, "");
    assert_eq!(field.text(), "hunter2before");
    TestInput::type_key(&window, keys::ESCAPE, NO_MODIFIER, "");
    assert!(fixture.answer(call).is_err());
}

#[test]
fn tab_reaches_the_buttons_once_the_field_waits() {
    let Some(fixture) = Fixture::new() else { return };
    fixture.touch("slow");
    let (uid, _) = me();
    let call = fixture.begin("cookie-9", vec![("unix-user", uid)]);
    let dialog = fixture.dialog();
    let window = fixture.window(&dialog);
    fixture.type_password(&window, "x");
    // The disabled field let go of the focus; Tab goes to Cancel, and
    // Space presses it.
    assert!(window.focus_view().is_none());
    TestInput::type_key(&window, keys::TAB, NO_MODIFIER, "");
    let focus = window.focus_view().expect("a focused view");
    assert!(focus.core().has_visible_focus());
    TestInput::type_key(&window, keys::SPACE, NO_MODIFIER, " ");
    assert_eq!(
        fixture.answer(call),
        Err((
            "org.freedesktop.PolicyKit1.Error.Cancelled".to_owned(),
            "The authentication dialog was dismissed".to_owned()
        ))
    );
}

#[test]
fn the_socket_service_comes_before_the_binary() {
    let Some(fixture) = Fixture::new() else { return };
    let socket = fixture.path("agent-helper.socket");
    let listener = UnixListener::bind(&socket).unwrap();
    AuthSession::set_helper_for_testing(&fixture.path("helper"), &socket);
    let service = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let mut lines = Vec::new();
        for _ in 0..2 {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            lines.push(line.trim_end().to_owned());
        }
        writer.write_all(b"polkit-agent-helper-1: from the service\nPAM_PROMPT_ECHO_OFF Password:\n").unwrap();
        let mut answer = String::new();
        reader.read_line(&mut answer).unwrap();
        lines.push(answer.trim_end().to_owned());
        writer.write_all(b"SUCCESS\n").unwrap();
        lines
    });
    let (uid, name) = me();
    let call = fixture.begin("cookie-10", vec![("unix-user", uid)]);
    let dialog = fixture.dialog();
    let window = fixture.window(&dialog);
    fixture.until("the question", |_| dialog.password_field().is_some_and(|field| field.core().is_enabled()));
    fixture.settle(Duration::from_millis(100));
    fixture.type_password(&window, "right");
    assert_eq!(fixture.answer(call), Ok(()));
    assert_eq!(service.join().unwrap(), [name, "cookie-10".to_owned(), "right".to_owned()]);
    // The binary wasn't run.
    assert!(fixture.helper_log().is_empty());
}

#[test]
fn a_restarted_polkit_takes_back_its_requests_and_hears_from_the_agent_again() {
    let Some(fixture) = Fixture::new() else { return };
    let (uid, _) = me();
    let call = fixture.begin("cookie-11", vec![("unix-user", uid)]);
    fixture.dialog();
    // polkitd goes away...
    let polkit = fixture.polkit.as_ref().unwrap();
    polkit.release_name("org.freedesktop.PolicyKit1").unwrap();
    assert_eq!(
        fixture.answer(call),
        Err(("org.freedesktop.PolicyKit1.Error.Cancelled".to_owned(), "The request was cancelled".to_owned()))
    );
    fixture.settle(Duration::from_millis(50));
    assert!(fixture.listener.dialog().is_none());
    // ... and comes back.
    polkit.request_name("org.freedesktop.PolicyKit1").unwrap();
    fixture.until("a second registration", |fixture| fixture.record.registrations.lock().unwrap().len() == 2);
}

#[test]
fn the_dialog_lays_out_as_one_card() {
    let Some(fixture) = Fixture::new() else { return };
    let (uid, _) = me();
    let call = fixture.begin("cookie-12", vec![("unix-user", uid)]);
    let dialog = fixture.dialog();
    let window = fixture.window(&dialog);
    // As wide as asked, as tall as the content.
    assert_eq!(window.size().width, 420.0);
    let content = window.content_view().unwrap();
    assert_eq!(window.size().height, (content.height_for_width(420.0) - 1e-6).ceil());
    assert!(window.hinted_text_layout() == false);
    let image = TestInput::grab(&window, 1.0);
    assert_eq!(image.width(), 420);
    // Transparent outside the rounded card, opaque inside.
    let pixels = image.peek_pixels().unwrap();
    assert_eq!(pixels.get_color((0, 0)).a(), 0);
    assert_eq!(pixels.get_color((210, 8)).a(), 255);
    TestInput::type_key(&window, keys::ESCAPE, NO_MODIFIER, "");
    assert!(fixture.answer(call).is_err());
}

#[test]
fn the_password_fields_text_menu_keeps_to_the_password_rules() {
    let Some(fixture) = Fixture::new() else { return };
    let (uid, _) = me();
    let call = fixture.begin("cookie-13", vec![("unix-user", uid)]);
    let dialog = fixture.dialog();
    let window = fixture.window(&dialog);
    fixture.asked(&dialog);
    TestInput::type_text(&window, "hunter2");
    TestInput::type_key(&window, keys::letter('a'), CONTROL, "");
    let field = dialog.password_field().unwrap();
    let middle = field.core().map_to_window(PointF::new(40.0, 17.0));
    TestInput::press(&window, middle, MouseButton::Right);
    TestInput::release(&window, middle, MouseButton::Right);
    let menu = field.context_menu().expect("the text menu");
    assert!(menu.is_open());
    let rows: Vec<(String, bool)> = (0..menu.len())
        .filter(|&i| menu.is_item_visible(i))
        .map(|i| (menu.item_text(i), menu.is_item_enabled(i)))
        .collect();
    // Undo is offered as the field's history allows, though it brings no
    // earlier password back.
    let expected: Vec<(String, bool)> = [
        ("Undo", true),
        ("Redo", false),
        ("", true),
        ("Cut", false),
        ("Copy", false),
        ("Paste", true),
        ("Delete", true),
        ("", true),
        ("Select All", true),
    ]
    .iter()
    .map(|(text, enabled)| (text.to_string(), *enabled))
    .collect();
    assert_eq!(rows, expected);
    // Keys go to the menu while it is open: Escape closes it, and the
    // dialog stays.
    TestInput::type_key(&window, keys::ESCAPE, NO_MODIFIER, "");
    assert!(!menu.is_open());
    assert!(fixture.listener.dialog().is_some());
    TestInput::type_key(&window, keys::ESCAPE, NO_MODIFIER, "");
    assert!(fixture.answer(call).is_err());
}

// Run by the test below in a process of its own, with a token in its
// environment: takes it as the agent's start does, then starts a program as
// the agent starts polkit's helper.
#[test]
#[ignore]
fn activation_token_child() {
    if std::env::var_os("DANPHE_TOKEN_CHILD").is_none() {
        return;
    }
    let taken = danphe_ui::application::take_activation_token_from_environment();
    let output = Command::new("/bin/sh").args(["-c", "echo \"helper=${XDG_ACTIVATION_TOKEN-none}\""]).output().unwrap();
    println!("taken={}", taken.unwrap_or_default());
    print!("{}", String::from_utf8_lossy(&output.stdout));
}

#[test]
fn the_helper_does_not_inherit_the_activation_token() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "activation_token_child", "--nocapture", "--test-threads=1"])
        .env("DANPHE_TOKEN_CHILD", "1")
        .env("XDG_ACTIVATION_TOKEN", "token-1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("taken=token-1"), "{stdout}");
    assert!(stdout.contains("helper=none"), "{stdout}");
}
