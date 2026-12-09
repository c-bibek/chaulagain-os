// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The permission prompts' service and windows: asked over a bus of the
//! test's own, the windows worked as their person would, without a
//! compositor.

mod support;

use std::collections::HashMap;
use std::rc::Rc;
use std::thread::JoinHandle;

use danphe_base::EventLoop;
use danphe_services::bus::Bus;
use danphe_services::permissions::{PATH, PermissionManager, PermissionsInterface, PromptContent};
use danphe_services::served::Part;
use danphe_ui::event::{MouseButton, NO_MODIFIER};
use danphe_ui::geometry::PointF;
use danphe_ui::test_input::TestInput;
use danphe_ui::{View, Window, keys};
use zbus::zvariant::{OwnedValue, Value};

use support::*;

const INTERFACE: &str = "org.danphe.Services.Permissions";

type Options = HashMap<String, OwnedValue>;

#[derive(Debug)]
struct Answer {
    error: String,
    response: u32,
    results: Options,
}

struct Fixture {
    _guard: std::sync::MutexGuard<'static, ()>,
    _directory: tempfile::TempDir,
    bus: TestBus,
    event_loop: EventLoop,
    services: Bus,
    manager: std::cell::RefCell<Option<Rc<PermissionManager>>>,
    client: zbus::blocking::Connection,
}

fn owned(value: Value<'_>) -> OwnedValue {
    OwnedValue::try_from(value).unwrap()
}

impl Fixture {
    fn new() -> Option<Fixture> {
        let guard = serial();
        let directory = tempfile::tempdir().unwrap();
        let Some(bus) = TestBus::start(directory.path()) else {
            eprintln!("skipped: no dbus-daemon to run a bus");
            return None;
        };
        let event_loop = EventLoop::new().unwrap();
        let part = Part::new(event_loop.handle());
        let interface = PermissionsInterface { part: part.clone() };
        let services = bus.services_with(&event_loop, move |builder| builder.serve_at(PATH, interface).unwrap());
        let manager = PermissionManager::new(Some(services.clone()));
        part.attach(&manager);
        let client = bus.connect();
        Some(Fixture {
            _guard: guard,
            _directory: directory,
            bus,
            event_loop,
            services,
            manager: std::cell::RefCell::new(Some(manager)),
            client,
        })
    }

    fn manager(&self) -> Rc<PermissionManager> {
        self.manager.borrow().clone().unwrap()
    }

    // Prompt from `from`, on a thread of its own: the answer is its result.
    fn prompt_from(&self, from: &zbus::blocking::Connection, token: &str, kind: &str, options: Options) -> JoinHandle<Answer> {
        let (from, service, token, kind) = (from.clone(), self.services.unique_name(), token.to_owned(), kind.to_owned());
        std::thread::spawn(move || {
            let reply = from.call_method(
                Some(service.as_str()),
                PATH,
                Some(INTERFACE),
                "Prompt",
                &(token.as_str(), kind.as_str(), "danphe-system-monitor", "", options),
            );
            match reply {
                Ok(reply) => {
                    let (response, results): (u32, Options) = reply.body().deserialize().unwrap();
                    Answer { error: String::new(), response, results }
                }
                Err(zbus::Error::MethodError(name, _, _)) => Answer { error: name.to_string(), response: 0, results: Options::new() },
                Err(other) => Answer { error: other.to_string(), response: 0, results: Options::new() },
            }
        })
    }

    fn prompt(&self, token: &str, kind: &str, options: Options) -> JoinHandle<Answer> {
        self.prompt_from(&self.client, token, kind, options)
    }

    fn shown(&self, token: &str) -> Option<Window> {
        wait_for(&self.event_loop, || self.manager().prompt(token).is_some_and(|prompt| prompt.window().is_some()));
        let window = self.manager().prompt(token)?.window()?;
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::set_keyboard_focus(&window, true);
        TestInput::layout(&window);
        Some(window)
    }

    fn dismiss(&self, from: &zbus::blocking::Connection, token: &str) -> Result<(), String> {
        let (from, service, token) = (from.clone(), self.services.unique_name(), token.to_owned());
        let call = std::thread::spawn(move || {
            from.call_method(Some(service.as_str()), PATH, Some(INTERFACE), "Dismiss", &(token.as_str(),))
                .map(|_| ())
                .map_err(|error| match error {
                    zbus::Error::MethodError(name, _, _) => name.to_string(),
                    other => other.to_string(),
                })
        });
        answer(&self.event_loop, call)
    }

    fn answered(&self, call: JoinHandle<Answer>) -> Answer {
        answer(&self.event_loop, call)
    }

    fn screen_recording(windows: bool) -> Options {
        let monitor: HashMap<String, OwnedValue> = HashMap::from([
            ("name".to_owned(), owned(Value::from("eDP-1"))),
            ("description".to_owned(), owned(Value::from("Built-in Display"))),
            ("x".to_owned(), owned(Value::from(0i32))),
            ("y".to_owned(), owned(Value::from(0i32))),
            ("width".to_owned(), owned(Value::from(1440i32))),
            ("height".to_owned(), owned(Value::from(960i32))),
        ]);
        let mut options = Options::new();
        options.insert("types".into(), owned(Value::from(if windows { 3u32 } else { 1u32 })));
        options.insert("monitors".into(), owned(Value::from(vec![monitor])));
        if windows {
            let window: HashMap<String, OwnedValue> = HashMap::from([
                ("identifier".to_owned(), owned(Value::from("7"))),
                ("title".to_owned(), owned(Value::from("Files"))),
                ("app_id".to_owned(), owned(Value::from("danphe-filemanager"))),
            ]);
            options.insert("windows".into(), owned(Value::from(vec![window])));
        }
        options
    }
}

fn string_list(results: &Options, key: &str) -> Vec<String> {
    results.get(key).and_then(|value| value.try_clone().ok()).and_then(|value| Vec::<String>::try_from(value).ok()).unwrap_or_default()
}

#[test]
fn refuses_unknown_kinds_and_tokens_in_use() {
    let Some(fixture) = Fixture::new() else { return };
    let unknown = fixture.answered(fixture.prompt("a", "camera", Options::new()));
    assert_eq!(unknown.error, "org.freedesktop.DBus.Error.InvalidArgs");

    let empty = fixture.answered(fixture.prompt("", "computer-control", Options::new()));
    assert_eq!(empty.error, "org.freedesktop.DBus.Error.InvalidArgs");

    let first = fixture.prompt("b", "computer-control", Options::new());
    assert!(fixture.shown("b").is_some());
    let second = fixture.answered(fixture.prompt("b", "computer-control", Options::new()));
    assert_eq!(second.error, "org.freedesktop.DBus.Error.InvalidArgs");
    assert!(!first.is_finished());
    fixture.manager().prompt("b").unwrap().deny();
    fixture.answered(first);
}

#[test]
fn return_shares_the_first_display() {
    let Some(fixture) = Fixture::new() else { return };
    let call = fixture.prompt("t", "screen-recording", Fixture::screen_recording(true));
    let window = fixture.shown("t").unwrap();
    TestInput::type_key(&window, keys::RETURN, NO_MODIFIER, "");
    let answer = fixture.answered(call);
    assert!(answer.error.is_empty(), "{}", answer.error);
    assert_eq!(answer.response, 0);
    assert_eq!(string_list(&answer.results, "monitors"), ["eDP-1"]);
    assert!(!answer.results.contains_key("windows"));
    assert!(wait_for(&fixture.event_loop, || fixture.manager().prompt("t").is_none()));
}

#[test]
fn a_double_clicked_window_is_shared() {
    let Some(fixture) = Fixture::new() else { return };
    let call = fixture.prompt("t", "screen-recording", Fixture::screen_recording(true));
    let window = fixture.shown("t").unwrap();
    let prompt = fixture.manager().prompt("t").unwrap();
    let PromptContent::ScreenRecording(content) = prompt.content() else { panic!("not the screen-recording kind") };
    let rows = content.rows();
    assert_eq!(rows.len(), 2);
    // The second row is the window's.
    let top = rows[1].core().map_to_window(PointF::new(0.0, 0.0));
    let row = PointF::new(200.0, top.y + 26.0);
    TestInput::click(&window, row, MouseButton::Left);
    TestInput::press(&window, row, MouseButton::Left);
    TestInput::release(&window, row, MouseButton::Left);
    let answer = fixture.answered(call);
    assert_eq!(answer.response, 0);
    assert_eq!(string_list(&answer.results, "windows"), ["7"]);
    assert!(!answer.results.contains_key("monitors"));
}

#[test]
fn escape_denies() {
    let Some(fixture) = Fixture::new() else { return };
    let options = Options::from([("agent_name".to_owned(), owned(Value::from("Helper")))]);
    let call = fixture.prompt("t", "computer-control", options);
    let window = fixture.shown("t").unwrap();
    assert_eq!(fixture.manager().prompt("t").unwrap().content().title(), "Let “Helper” control this computer?");
    TestInput::type_key(&window, keys::ESCAPE, NO_MODIFIER, "");
    let answer = fixture.answered(call);
    assert_eq!(answer.response, 1);
    assert!(answer.results.is_empty());
}

#[test]
fn allowing_computer_control_chooses_nothing() {
    let Some(fixture) = Fixture::new() else { return };
    let call = fixture.prompt("t", "computer-control", Options::new());
    assert!(fixture.shown("t").is_some());
    let prompt = fixture.manager().prompt("t").unwrap();
    assert_eq!(prompt.content().title(), "Let “An app” control this computer?");
    prompt.allow();
    let answer = fixture.answered(call);
    assert_eq!(answer.response, 0);
    assert!(answer.results.is_empty());
}

#[test]
fn remembering_says_so_in_the_answer() {
    let Some(fixture) = Fixture::new() else { return };
    let options = Options::from([("rememberable".to_owned(), owned(Value::from(true)))]);
    let call = fixture.prompt("t", "computer-control", options);
    assert!(fixture.shown("t").is_some());
    let prompt = fixture.manager().prompt("t").unwrap();
    let PromptContent::ComputerControl(content) = prompt.content() else { panic!("not the computer-control kind") };
    content.remember().unwrap().set_checked(true);
    prompt.allow();
    let answer = fixture.answered(call);
    assert_eq!(answer.response, 0);
    assert_eq!(answer.results.get("remember").and_then(|value| bool::try_from(value).ok()), Some(true));
}

#[test]
fn only_the_caller_dismisses() {
    let Some(fixture) = Fixture::new() else { return };
    let call = fixture.prompt("t", "computer-control", Options::new());
    assert!(fixture.shown("t").is_some());

    let other = fixture.bus.connect();
    assert_eq!(fixture.dismiss(&other, "t"), Err("org.freedesktop.DBus.Error.AccessDenied".to_owned()));
    assert!(!call.is_finished());

    assert_eq!(fixture.dismiss(&fixture.client, "t"), Ok(()));
    let answer = fixture.answered(call);
    assert_eq!(answer.response, 1);
    assert!(wait_for(&fixture.event_loop, || fixture.manager().prompt("t").is_none()));
}

#[test]
fn a_caller_leaving_takes_its_prompt_with_it() {
    let Some(fixture) = Fixture::new() else { return };
    let caller = fixture.bus.connect();
    let message = zbus::Message::method_call(PATH, "Prompt")
        .unwrap()
        .destination(fixture.services.unique_name().as_str())
        .unwrap()
        .interface(INTERFACE)
        .unwrap()
        .build(&("t", "computer-control", "danphe-system-monitor", "", Options::new()))
        .unwrap();
    caller.send(&message).unwrap();
    assert!(fixture.shown("t").is_some());
    drop(caller);
    assert!(wait_for(&fixture.event_loop, || fixture.manager().prompt("t").is_none()));
}

#[test]
fn a_manager_that_goes_fails_its_prompts() {
    let Some(fixture) = Fixture::new() else { return };
    let call = fixture.prompt("t", "computer-control", Options::new());
    assert!(fixture.shown("t").is_some());
    fixture.manager.borrow_mut().take();
    let answer = fixture.answered(call);
    assert_eq!(answer.response, 2);
}

#[test]
fn the_published_interface_is_what_clients_read() {
    let Some(fixture) = Fixture::new() else { return };
    let (reader, service) = (fixture.client.clone(), fixture.services.unique_name());
    let xml = answer(&fixture.event_loop, call_in_thread(move || introspect(&reader, &service, PATH)));
    // As the installed program has it on the laptop.
    assert_eq!(method_signature(&xml, INTERFACE, "Prompt"), Some(("ssssa{sv}".into(), "ua{sv}".into())));
    assert_eq!(method_signature(&xml, INTERFACE, "Dismiss"), Some(("s".into(), "".into())));
    assert!(xml.contains("name=\"appId\"") && xml.contains("name=\"parentWindow\"") && xml.contains("name=\"results\""));
}

#[test]
fn empty_parts_of_the_prompt_move_it() {
    let Some(fixture) = Fixture::new() else { return };
    let call = fixture.prompt("t", "computer-control", Options::new());
    let window = fixture.shown("t").unwrap();
    TestInput::press(&window, PointF::new(5.0, 5.0), MouseButton::Left);
    TestInput::move_pointer(&window, PointF::new(30.0, 30.0));
    assert_eq!(TestInput::move_requests(&window), 1);
    TestInput::release(&window, PointF::new(30.0, 30.0), MouseButton::Left);
    fixture.manager().prompt("t").unwrap().deny();
    fixture.answered(call);
}

#[test]
fn a_prompt_is_a_modal_dialog_of_the_window_it_names() {
    let Some(fixture) = Fixture::new() else { return };
    let (from, service) = (fixture.client.clone(), fixture.services.unique_name());
    let call = std::thread::spawn(move || {
        from.call_method(
            Some(service.as_str()),
            PATH,
            Some(INTERFACE),
            "Prompt",
            &("t", "computer-control", "danphe-system-monitor", "wayland:4f2a", Options::new()),
        )
        .map(|_| ())
        .map_err(|error| error.to_string())
    });
    let window = fixture.shown("t").unwrap();
    assert_eq!(window.foreign_parent(), Some(("wayland:4f2a".to_owned(), true)));
    fixture.manager().prompt("t").unwrap().deny();
    assert_eq!(answer(&fixture.event_loop, call), Ok(()));
    // Without one it stands on its own.
    let call = fixture.prompt("u", "computer-control", Options::new());
    let window = fixture.shown("u").unwrap();
    assert_eq!(window.foreign_parent(), None);
    fixture.manager().prompt("u").unwrap().deny();
    fixture.answered(call);
}

#[test]
fn the_remember_box_lines_up_with_the_text_and_takes_clicks() {
    let Some(fixture) = Fixture::new() else { return };
    let options = Options::from([("rememberable".to_owned(), owned(Value::from(true)))]);
    let call = fixture.prompt("t", "computer-control", options);
    let window = fixture.shown("t").unwrap();
    let prompt = fixture.manager().prompt("t").unwrap();
    let PromptContent::ComputerControl(content) = prompt.content() else { panic!("not the computer-control kind") };
    let remember = content.remember().unwrap();
    // The box itself starts where the header's text does: 20 + 48 + 14.
    let indicator = remember.indicator_rect();
    let left = remember.core().map_to_window(PointF::new(indicator.x, indicator.y));
    assert_eq!(left.x, 20.0 + 48.0 + 14.0);
    TestInput::click(&window, PointF::new(left.x + 10.0, left.y + 10.0), MouseButton::Left);
    assert!(remember.is_checked());
    prompt.allow();
    let answer = fixture.answered(call);
    assert_eq!(answer.results.get("remember").and_then(|value| bool::try_from(value).ok()), Some(true));
}
