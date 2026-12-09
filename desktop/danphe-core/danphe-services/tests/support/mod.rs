// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What the services' tests share: a bus of their own, the services' side
//! of it on the test's loop, and waiting on that loop.
//!
//! The bus is a dbus-daemon of the test's own; without one installed the
//! tests say so and pass.

#![allow(dead_code)]

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use danphe_base::EventLoop;
use danphe_services::bus::Bus;

// Tests that set the process's environment or share files run one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

pub fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// A bus of the test's own.
pub struct TestBus {
    daemon: Child,
    pub address: String,
}

impl TestBus {
    pub fn start(directory: &Path) -> Option<TestBus> {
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
        Some(TestBus { daemon, address: line.trim().to_owned() })
    }

    /// A connection for the test's stand-ins, answered on its own thread.
    pub fn connect(&self) -> zbus::blocking::Connection {
        zbus::blocking::connection::Builder::address(self.address.as_str()).unwrap().build().unwrap()
    }

    /// A connection of the services' own, on `event_loop`.
    pub fn services(&self, event_loop: &EventLoop) -> Bus {
        let connection =
            async_io::block_on(zbus::connection::Builder::address(self.address.as_str()).unwrap().build()).unwrap();
        // Answering from the start, as the program's connection does: calls
        // to objects not there yet are told so.
        let _ = connection.object_server();
        Bus::new(connection, event_loop.handle())
    }

    /// The services' connection, with objects served from the start.
    pub fn services_with(
        &self,
        event_loop: &EventLoop,
        serve: impl FnOnce(zbus::connection::Builder<'static>) -> zbus::connection::Builder<'static>,
    ) -> Bus {
        let builder = serve(zbus::connection::Builder::address(self.address.as_str()).unwrap());
        let connection = async_io::block_on(builder.build()).unwrap();
        Bus::new(connection, event_loop.handle())
    }
}

impl Drop for TestBus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

/// Turns the loop until `done`, or gives up after `timeout`; whether it held.
pub fn wait_for_within(event_loop: &EventLoop, timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while !done() {
        if Instant::now() >= deadline {
            return done();
        }
        event_loop.turn(Some(Duration::from_millis(5)));
    }
    true
}

pub fn wait_for(event_loop: &EventLoop, done: impl FnMut() -> bool) -> bool {
    wait_for_within(event_loop, Duration::from_secs(5), done)
}

/// Turns the loop for a while, so what should not happen has its chance.
pub fn settle(event_loop: &EventLoop, time: Duration) {
    let deadline = Instant::now() + time;
    while Instant::now() < deadline {
        event_loop.turn(Some(Duration::from_millis(5)));
    }
}

/// A call from a thread of its own, answered while the test's loop turns.
pub fn call_in_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> std::thread::JoinHandle<T> {
    std::thread::spawn(work)
}

pub fn answer<T>(event_loop: &EventLoop, call: std::thread::JoinHandle<T>) -> T {
    assert!(wait_for_within(event_loop, Duration::from_secs(10), || call.is_finished()), "no answer in time");
    call.join().unwrap()
}

/// An interface's introspection, from the object at `path` of `service`.
pub fn introspect(connection: &zbus::blocking::Connection, service: &str, path: &str) -> String {
    let reply = connection
        .call_method(Some(service), path, Some("org.freedesktop.DBus.Introspectable"), "Introspect", &())
        .unwrap();
    reply.body().deserialize::<String>().unwrap()
}

/// The (in, out) signatures of a method, from introspection XML.
pub fn method_signature(xml: &str, interface: &str, method: &str) -> Option<(String, String)> {
    let section = interface_section(xml, interface)?;
    let start = section.find(&format!("<method name=\"{method}\""))?;
    let end = section[start..].find("</method>").map(|end| start + end).unwrap_or(section.len());
    let block = &section[start..end];
    // Self-closing: no arguments.
    if block.lines().next().is_some_and(|line| line.trim_end().ends_with("/>")) {
        return Some((String::new(), String::new()));
    }
    let (mut inputs, mut outputs) = (String::new(), String::new());
    for line in block.lines().filter(|line| line.contains("<arg")) {
        let kind = attribute(line, "type")?;
        if attribute(line, "direction").as_deref() == Some("out") {
            outputs.push_str(&kind);
        } else {
            inputs.push_str(&kind);
        }
    }
    Some((inputs, outputs))
}

/// The signature of a signal's arguments.
pub fn signal_signature(xml: &str, interface: &str, signal: &str) -> Option<String> {
    let section = interface_section(xml, interface)?;
    let start = section.find(&format!("<signal name=\"{signal}\""))?;
    let first = section[start..].lines().next().unwrap_or("");
    if first.trim_end().ends_with("/>") {
        return Some(String::new());
    }
    let end = section[start..].find("</signal>").map(|end| start + end).unwrap_or(section.len());
    Some(section[start..end].lines().filter(|line| line.contains("<arg")).filter_map(|line| attribute(line, "type")).collect())
}

/// A property's type and access.
pub fn property_signature(xml: &str, interface: &str, property: &str) -> Option<(String, String)> {
    let section = interface_section(xml, interface)?;
    let line = section.lines().find(|line| line.contains("<property") && line.contains(&format!("name=\"{property}\"")))?;
    Some((attribute(line, "type")?, attribute(line, "access")?))
}

/// The names of an interface's members of a kind ("method", "signal", "property").
pub fn members(xml: &str, interface: &str, kind: &str) -> Vec<String> {
    let Some(section) = interface_section(xml, interface) else { return Vec::new() };
    let mut names: Vec<String> = section
        .lines()
        .filter(|line| line.trim_start().starts_with(&format!("<{kind} ")))
        .filter_map(|line| attribute(line, "name"))
        .collect();
    names.sort();
    names
}

/// An interface's members, one line each and sorted: a method with its
/// arguments' types, names and directions, a signal with its arguments'
/// types, a property with its type and access. Two programs serve the same
/// interface when these lines agree.
pub fn shape(xml: &str, interface: &str) -> Vec<String> {
    let Some(section) = interface_section(xml, interface) else { return Vec::new() };
    let mut members = Vec::new();
    let mut current: Option<(String, String, Vec<String>)> = None;
    let finish = |current: &mut Option<(String, String, Vec<String>)>, members: &mut Vec<String>| {
        if let Some((kind, name, arguments)) = current.take() {
            members.push(format!("{kind} {name}({})", arguments.join(", ")));
        }
    };
    for line in section.lines() {
        let line = line.trim();
        for kind in ["method", "signal"] {
            if line.starts_with(&format!("<{kind} ")) {
                finish(&mut current, &mut members);
                current = Some((kind.to_owned(), attribute(line, "name").unwrap_or_default(), Vec::new()));
            }
        }
        if line.starts_with("<property ") {
            finish(&mut current, &mut members);
            members.push(format!(
                "property {} {} {}",
                attribute(line, "name").unwrap_or_default(),
                attribute(line, "type").unwrap_or_default(),
                attribute(line, "access").unwrap_or_default()
            ));
        }
        if line.starts_with("<arg ") {
            if let Some((kind, _, arguments)) = current.as_mut() {
                let kind_of = attribute(line, "type").unwrap_or_default();
                // A signal's argument names are not part of what it sends.
                arguments.push(if kind == "signal" {
                    kind_of
                } else {
                    let direction = attribute(line, "direction").unwrap_or_else(|| "in".into());
                    format!("{direction} {kind_of} {}", attribute(line, "name").unwrap_or_default())
                });
            }
        }
    }
    finish(&mut current, &mut members);
    members.sort();
    members
}

fn interface_section<'a>(xml: &'a str, interface: &str) -> Option<&'a str> {
    let start = xml.find(&format!("<interface name=\"{interface}\""))?;
    let end = xml[start..].find("</interface>").map(|end| start + end)?;
    Some(&xml[start..end])
}

fn attribute(line: &str, name: &str) -> Option<String> {
    let key = format!("{name}=\"");
    let start = line.find(&key)? + key.len();
    let end = line[start..].find('"')? + start;
    Some(line[start..end].to_owned())
}

/// A test's private folder, set as the person's config and data homes.
pub struct Home {
    pub directory: tempfile::TempDir,
}

impl Home {
    pub fn new() -> Home {
        let directory = tempfile::tempdir().unwrap();
        // SAFETY: the tests that use it run one at a time (`serial`).
        unsafe {
            std::env::set_var("XDG_CONFIG_HOME", directory.path().join("config"));
            std::env::set_var("XDG_DATA_HOME", directory.path().join("data"));
            std::env::set_var("HOME", directory.path());
        }
        Home { directory }
    }

    pub fn path(&self, name: &str) -> String {
        self.directory.path().join(name).to_string_lossy().into_owned()
    }
}
