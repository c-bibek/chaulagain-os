// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Whether the session's keyboard settings use the Command convention, read
//! from the compositor's org.danphe.Keyboard1 on the session bus and
//! followed as it changes, and read again whenever the service comes. False
//! until known.

use std::cell::Cell;

use danphe_base::EventLoop;
use zbus::blocking::{Connection, MessageIterator, fdo::PropertiesProxy};
use zbus::names::InterfaceName;
use zbus::{MatchRule, message};

pub const SERVICE: &str = "org.danphe.Keyboard1";
pub const PATH: &str = "/org/danphe/Keyboard1";
pub const INTERFACE: &str = "org.danphe.Keyboard1";
/// A string: "command" or "pc".
pub const PROPERTY: &str = "shortcutConvention";
/// Without arguments.
pub const CHANGED: &str = "shortcutConventionChanged";

thread_local! {
    static COMMAND: Cell<bool> = const { Cell::new(false) };
    static STARTED: Cell<bool> = const { Cell::new(false) };
}

/// The Command convention is in use. The first call starts following the
/// setting on this thread's loop; until the answer comes, false.
pub fn command_keys() -> bool {
    if !STARTED.with(|started| started.replace(true)) {
        follow();
    }
    COMMAND.with(Cell::get)
}

/// For tests: the convention as if read, without the bus.
pub fn set_command_keys_for_test(command: bool) {
    STARTED.with(|started| started.set(true));
    COMMAND.with(|cell| cell.set(command));
}

/// Whether the setting names the Command convention.
fn is_command(value: &str) -> bool {
    value == "command"
}

/// Reads the setting; none while the service or the property is missing.
pub(crate) fn read(connection: &Connection) -> Option<bool> {
    let proxy = PropertiesProxy::builder(connection).destination(SERVICE).ok()?.path(PATH).ok()?.build().ok()?;
    let interface = InterfaceName::try_from(INTERFACE).ok()?;
    let value = proxy.get(interface, PROPERTY).ok()?;
    let text = String::try_from(value).ok()?;
    Some(is_command(&text))
}

fn follow() {
    let Some(event_loop) = EventLoop::current() else { return };
    let Ok(connection) = Connection::session() else { return };
    let rules = [
        MatchRule::builder()
            .msg_type(message::Type::Signal)
            .sender(SERVICE)
            .and_then(|rule| rule.path(PATH))
            .and_then(|rule| rule.interface(INTERFACE))
            .and_then(|rule| rule.member(CHANGED))
            .map(|rule| rule.build()),
        // The service coming, as the compositor starts again.
        MatchRule::builder()
            .msg_type(message::Type::Signal)
            .sender("org.freedesktop.DBus")
            .and_then(|rule| rule.interface("org.freedesktop.DBus"))
            .and_then(|rule| rule.member("NameOwnerChanged"))
            .and_then(|rule| rule.arg(0, SERVICE))
            .map(|rule| rule.build()),
    ];
    for (index, rule) in rules.into_iter().enumerate() {
        let Ok(rule) = rule else { continue };
        let (connection, handle) = (connection.clone(), event_loop.handle());
        std::thread::Builder::new()
            .name("shortcut-convention".into())
            .spawn(move || {
                let post = |command: bool| handle.post(move || COMMAND.with(|cell| cell.set(command)));
                // Once, for what the setting is now.
                if index == 0 {
                    if let Some(command) = read(&connection) {
                        if !post(command) {
                            return;
                        }
                    }
                }
                let Ok(messages) = MessageIterator::for_match_rule(rule, &connection, None) else { return };
                for message in messages {
                    if message.is_err() {
                        break;
                    }
                    let Some(command) = read(&connection) else { continue };
                    if !post(command) {
                        break;
                    }
                }
            })
            .ok();
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use super::*;

    // The compositor's keyboard settings, as the real service declares
    // them: the property a string, the change signal without arguments.
    struct Keyboard {
        convention: String,
    }

    #[zbus::interface(name = "org.danphe.Keyboard1")]
    impl Keyboard {
        #[zbus(property, name = "shortcutConvention")]
        fn shortcut_convention(&self) -> String {
            self.convention.clone()
        }

        #[zbus(signal, name = "shortcutConventionChanged")]
        async fn convention_changed(emitter: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;
    }

    // A connection to a stand-in service, without a bus.
    fn stand_in(convention: &str) -> Connection {
        let (service_end, client_end) = UnixStream::pair().unwrap();
        let keyboard = Keyboard { convention: convention.to_owned() };
        let server = std::thread::spawn(move || {
            zbus::block_on(async move {
                zbus::connection::Builder::unix_stream(service_end)
                    .server("0123456789abcdef0123456789abcdef")
                    .unwrap()
                    .p2p()
                    .serve_at(PATH, keyboard)
                    .unwrap()
                    .build()
                    .await
                    .unwrap()
            })
        });
        let client = zbus::block_on(zbus::connection::Builder::unix_stream(client_end).p2p().build()).unwrap();
        // Kept alive with the client for the test.
        std::mem::forget(server.join().unwrap());
        Connection::from(client)
    }

    #[test]
    fn reads_the_convention() {
        assert_eq!(read(&stand_in("command")), Some(true));
        assert_eq!(read(&stand_in("pc")), Some(false));
    }

    // The types as the real service declares them, read on the test laptop
    // with busctl --user introspect org.danphe.Keyboard1 /org/danphe/Keyboard1:
    // shortcutConvention property "s" (emits-change), shortcutConventionChanged
    // signal without arguments.
    #[test]
    fn the_stand_in_has_the_real_types() {
        let connection = stand_in("command");
        let proxy = zbus::blocking::fdo::IntrospectableProxy::builder(&connection)
            .destination(SERVICE)
            .unwrap()
            .path(PATH)
            .unwrap()
            .build()
            .unwrap();
        let xml = proxy.introspect().unwrap();
        assert!(xml.contains(r#"<property name="shortcutConvention" type="s" access="read"/>"#), "{xml}");
        assert!(xml.contains(r#"<signal name="shortcutConventionChanged">"#) && xml.contains("</signal>"), "{xml}");
        let signal = &xml[xml.find(r#"<signal name="shortcutConventionChanged">"#).unwrap()..];
        assert!(!signal[..signal.find("</signal>").unwrap()].contains("<arg"), "{xml}");
    }

    #[test]
    fn false_until_known() {
        // No loop on this thread: nothing is followed, and the answer stays.
        assert!(!command_keys());
        set_command_keys_for_test(true);
        assert!(command_keys());
        assert!(is_command("command"));
        assert!(!is_command("pc"));
    }
}
