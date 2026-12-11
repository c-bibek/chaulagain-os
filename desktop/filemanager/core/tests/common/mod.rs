// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What the model tests share: a folder of their own, the loop, a session bus
//! of their own and the operations daemon on it.
//!
//! Tests that need the daemon run it from the program named in
//! FILEMANAGER_DAEMON and are skipped, with a message, without one.

#![allow(dead_code)]

#[path = "../support/mod.rs"]
pub mod support;

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Once;
use std::time::{Duration, Instant};

use danphe_base::EventLoop;
use danphe_filemanager_core::config::set_settings_file;
use danphe_filemanager_core::folder_model::{FolderModel, Status};
use danphe_framework::bus::{self, Bus, Proxy};
use support::TestBus;

/// A folder of its own, removed with the object.
pub struct Directory {
    inner: tempfile::TempDir,
}

impl Directory {
    pub fn new() -> Directory {
        Directory { inner: tempfile::Builder::new().prefix("fmtest-").tempdir().expect("a temporary folder") }
    }

    pub fn path(&self) -> String {
        self.inner.path().to_string_lossy().into_owned()
    }

    pub fn file_path(&self, name: &str) -> String {
        format!("{}/{name}", self.path())
    }
}

pub fn write_file(path: &str, contents: &str) -> bool {
    std::fs::write(path, contents).is_ok()
}

pub fn url(path: &str) -> String {
    danphe_base::url::from_local_file(path)
}

static SETTINGS: Once = Once::new();

/// Nothing a test changes reaches the user's settings.
pub fn isolate_settings() {
    SETTINGS.call_once(|| {
        let directory = tempfile::Builder::new().prefix("fmtest-config-").tempdir().expect("a temporary folder");
        set_settings_file(&directory.path().join("filemanager.conf").to_string_lossy());
        // Kept for the whole run.
        std::mem::forget(directory);
        // Names sort as in a session, not by byte order as in the C locale.
        // SAFETY: before any test reads the locale: every test starts here.
        unsafe {
            std::env::set_var("LC_ALL", "en_US.UTF-8");
            std::env::remove_var("LANGUAGE");
        }
    });
}

/// A loop for the test's thread.
pub fn event_loop() -> EventLoop {
    isolate_settings();
    EventLoop::new().expect("an event loop")
}

pub fn run_until(event_loop: &EventLoop, mut condition: impl FnMut() -> bool, milliseconds: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(milliseconds);
    while !condition() {
        if Instant::now() >= deadline {
            return condition();
        }
        event_loop.turn(Some(Duration::from_millis(10)));
    }
    true
}

pub fn ready(model: &FolderModel) -> bool {
    model.status() == Status::Ready
}

pub fn names(model: &FolderModel) -> Vec<String> {
    (0..model.count()).map(|row| model.item(row).expect("a row").name.clone()).collect()
}

/// A private session bus, with the operations daemon on it when asked for.
pub struct Session {
    pub bus: TestBus,
    pub client: Bus,
    daemon: Option<Child>,
}

impl Session {
    /// The session bus alone, as the tests that need no daemon have it; none
    /// when there is no dbus-daemon to start.
    pub fn without_daemon(event_loop: &EventLoop) -> Option<Session> {
        let _ = event_loop;
        let bus = TestBus::start()?;
        let client = bus.client();
        Bus::set_session(Some(client.clone()));
        Some(Session { bus, client, daemon: None })
    }

    /// The bus with the daemon, up and answering; None, with a message, when
    /// one of them is missing.
    pub fn with_daemon(event_loop: &EventLoop) -> Option<Session> {
        let Some(program) = std::env::var_os("FILEMANAGER_DAEMON") else {
            eprintln!("skipped: FILEMANAGER_DAEMON names no operations daemon");
            return None;
        };
        let mut session = Session::without_daemon(event_loop)?;
        let child = Command::new(program)
            .env("DBUS_SESSION_BUS_ADDRESS", &session.bus.address)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        session.daemon = Some(child);
        let manager = Proxy::new(
            Some(&session.client),
            "org.danphe.FileOperations",
            "/org/danphe/FileOperations",
            "org.danphe.FileOperations.Manager1",
        );
        let up = run_until(event_loop, || bus::value::<bool>(&manager.call("CanUndo", &()), 0).is_some(), 15000);
        assert!(up, "the operations daemon answers");
        Some(session)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(mut daemon) = self.daemon.take() {
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
        Bus::set_session(None);
    }
}

pub fn exists(path: impl AsRef<Path>) -> bool {
    path.as_ref().exists()
}

/// Whether a program is installed.
pub fn have(program: &str) -> bool {
    danphe_base::paths::find_executable(program) != ""
}
