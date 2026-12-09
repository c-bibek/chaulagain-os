// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Xwayland's readiness file. The tests change DISPLAY and XAUTHORITY, so
//! they run one at a time. With DANPHE_TEST_COMPOSITOR naming a compositor,
//! it is tried for real too.

mod support;

use std::cell::{Cell, RefCell};
use std::os::unix::fs::PermissionsExt;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::file::write_atomically;
use danphe_core_common::{environment_entries, process_environment};
use danphe_session::process::Process;
use danphe_session::xwayland::{XwaylandEnvironment, runtime_directory};
use support::{run_until, set_variable, variable};

static ENVIRONMENT: Mutex<()> = Mutex::new(());

fn publish(path: &str, display: &str, authority: &str) {
    // As the compositor writes it.
    let document = format!("{{\n    \"DISPLAY\": \"{display}\",\n    \"XAUTHORITY\": \"{authority}\"\n}}\n");
    write_atomically(path, document).unwrap();
}

fn is_empty_variable(name: &str) -> bool {
    std::env::var_os(name).is_none_or(|value| value.is_empty())
}

fn create_authority(path: &str, mode: u32) {
    support::write_file(path, "");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[derive(Default)]
struct Resolved {
    results: RefCell<Vec<bool>>,
    lost: Cell<i32>,
}

fn track(environment: &XwaylandEnvironment) -> Rc<Resolved> {
    let resolved = Rc::new(Resolved::default());
    let (results, lost) = (resolved.clone(), resolved.clone());
    environment.set_on_resolved(move |available| results.results.borrow_mut().push(available));
    environment.set_on_lost(move || lost.lost.set(lost.lost.get() + 1));
    resolved
}

fn folder() -> (tempfile::TempDir, String) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().to_str().unwrap().to_owned();
    (folder, path)
}

#[test]
fn arrival_orders_and_loss() {
    let _guard = ENVIRONMENT.lock().unwrap_or_else(|error| error.into_inner());
    for early in [false, true] {
        let event_loop = EventLoop::new().unwrap();
        let (_directory, directory) = folder();
        let authority = format!("{directory}/auth");
        create_authority(&authority, 0o600);
        let environment = XwaylandEnvironment::in_directory(&directory);
        let resolved = track(&environment);
        set_variable("DISPLAY", ":old");
        set_variable("XAUTHORITY", "/old");
        if early {
            publish(&environment.readiness_file(), ":123", &authority);
        }
        environment.wait_for_ready(1000);
        if !early {
            assert!(is_empty_variable("DISPLAY"));
            publish(&environment.readiness_file(), ":123", &authority);
        }
        assert!(run_until(&event_loop, || resolved.results.borrow().len() == 1, 1500));
        assert!(resolved.results.borrow()[0]);
        assert_eq!(variable("DISPLAY"), ":123");
        assert_eq!(variable("XAUTHORITY"), authority);
        std::fs::remove_file(environment.readiness_file()).unwrap();
        assert!(run_until(&event_loop, || resolved.lost.get() == 1, 1500));
        assert!(is_empty_variable("DISPLAY"));
        assert!(is_empty_variable("XAUTHORITY"));
    }
}

#[test]
fn malformed_and_timeout() {
    let _guard = ENVIRONMENT.lock().unwrap_or_else(|error| error.into_inner());
    let event_loop = EventLoop::new().unwrap();
    let (_directory, directory) = folder();
    let environment = XwaylandEnvironment::in_directory(&directory);
    let resolved = track(&environment);
    publish(&environment.readiness_file(), "remote:0", "/missing");
    environment.wait_for_ready(30);
    assert!(run_until(&event_loop, || resolved.results.borrow().len() == 1, 1000));
    assert!(!resolved.results.borrow()[0]);
    assert!(is_empty_variable("DISPLAY"));
}

#[test]
fn an_unsafe_authority() {
    let _guard = ENVIRONMENT.lock().unwrap_or_else(|error| error.into_inner());
    let event_loop = EventLoop::new().unwrap();
    let (_directory, directory) = folder();
    let authority = format!("{directory}/auth");
    create_authority(&authority, 0o604);
    let environment = XwaylandEnvironment::in_directory(&directory);
    let resolved = track(&environment);
    publish(&environment.readiness_file(), ":123", &authority);
    environment.wait_for_ready(30);
    assert!(run_until(&event_loop, || resolved.results.borrow().len() == 1, 1000));
    assert!(!resolved.results.borrow()[0]);
}

#[test]
fn documents_that_are_not_taken() {
    let _guard = ENVIRONMENT.lock().unwrap_or_else(|error| error.into_inner());
    let event_loop = EventLoop::new().unwrap();
    let (_directory, directory) = folder();
    let authority = format!("{directory}/auth");
    create_authority(&authority, 0o600);
    let link = format!("{directory}/link");
    std::os::unix::fs::symlink(&authority, &link).unwrap();
    let environment = XwaylandEnvironment::in_directory(&directory);
    let resolved = track(&environment);
    environment.wait_for_ready(400);
    let file = environment.readiness_file();
    for document in [
        format!("{{\"DISPLAY\": \":1\", \"XAUTHORITY\": \"{link}\"}}"),
        format!("{{\"DISPLAY\": \":1a\", \"XAUTHORITY\": \"{authority}\"}}"),
        format!("{{\"DISPLAY\": \":\", \"XAUTHORITY\": \"{authority}\"}}"),
        format!("{{\"DISPLAY\": 1, \"XAUTHORITY\": \"{authority}\"}}"),
        format!("[\":1\", \"{authority}\"]"),
        format!("{{\"DISPLAY\": \":1\", \"XAUTHORITY\": \"{authority}\"}} trailing"),
        format!("{{\"DISPLAY\": \":1\", \"XAUTHORITY\": \"{authority}\", \"pad\": \"{}\"}}", "x".repeat(4096)),
    ] {
        write_atomically(&file, document).unwrap();
        event_loop.turn(Some(Duration::from_millis(20)));
    }
    assert!(run_until(&event_loop, || resolved.results.borrow().len() == 1, 1000));
    assert!(!resolved.results.borrow()[0]);
    assert!(is_empty_variable("DISPLAY"));
}

#[test]
fn the_folder_is_the_sessions_own_and_goes_with_it() {
    let _guard = ENVIRONMENT.lock().unwrap_or_else(|error| error.into_inner());
    let _event_loop = EventLoop::new().unwrap();
    let (_directory, directory) = folder();
    let environment = XwaylandEnvironment::in_directory(&directory);
    let file = environment.readiness_file();
    let folder = std::path::Path::new(&file).parent().unwrap().to_owned();
    let name = folder.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("danphe-session-x11-") && name.len() == "danphe-session-x11-".len() + 6, "{name}");
    assert_eq!(std::fs::metadata(&folder).unwrap().permissions().mode() & 0o777, 0o700);
    drop(environment);
    assert!(!folder.exists());
    // In the user's runtime folder when there is one; without, no file.
    if std::path::Path::new(&runtime_directory()).is_dir() {
        assert!(XwaylandEnvironment::new().readiness_file().starts_with(&format!("{}/danphe-session-x11-", runtime_directory())));
    }
    assert_eq!(XwaylandEnvironment::in_directory("/nonexistent").readiness_file(), "");
}

#[test]
fn a_real_compositor() {
    let binary = variable("DANPHE_TEST_COMPOSITOR");
    if binary.is_empty() {
        eprintln!("skipped: set DANPHE_TEST_COMPOSITOR for real Xwayland integration");
        return;
    }
    let _guard = ENVIRONMENT.lock().unwrap_or_else(|error| error.into_inner());
    let event_loop = EventLoop::new().unwrap();
    let (_runtime, runtime) = folder();
    let environment = XwaylandEnvironment::new();
    let resolved = track(&environment);
    let compositor = Process::new();
    let mut child_environment = process_environment();
    child_environment.insert("XDG_RUNTIME_DIR".into(), runtime.clone().into());
    compositor.set_environment(Some(environment_entries(&child_environment)));
    let arguments: Vec<String> = ["--no-drm", "--socket", "session-test", "--xwayland-shm", "--xwayland-ready-file"]
        .iter()
        .map(|argument| (*argument).to_owned())
        .chain([environment.readiness_file()])
        .collect();
    assert!(compositor.start(&binary, &arguments));
    environment.wait_for_ready(10000);
    assert!(run_until(&event_loop, || resolved.results.borrow().len() == 1, 12000));
    assert!(resolved.results.borrow()[0]);
    let client = std::process::Command::new("xdpyinfo").status().unwrap();
    assert!(client.success());
    let code = Rc::new(Cell::new(-1));
    let seen = code.clone();
    compositor.set_on_finished(move |status, _| seen.set(status));
    compositor.terminate();
    assert!(compositor.wait_for_finished(Duration::from_secs(5)));
    assert_eq!(code.get(), 0);
}

#[test]
fn a_compositor_without_xwayland_stays_native() {
    let binary = variable("DANPHE_TEST_COMPOSITOR");
    if binary.is_empty() {
        eprintln!("skipped: set DANPHE_TEST_COMPOSITOR for real integration");
        return;
    }
    let _guard = ENVIRONMENT.lock().unwrap_or_else(|error| error.into_inner());
    let event_loop = EventLoop::new().unwrap();
    let (_runtime, runtime) = folder();
    let environment = XwaylandEnvironment::new();
    let resolved = track(&environment);
    let compositor = Process::new();
    let mut child_environment = process_environment();
    child_environment.insert("XDG_RUNTIME_DIR".into(), runtime.clone().into());
    compositor.set_environment(Some(environment_entries(&child_environment)));
    let arguments: Vec<String> = ["--no-drm", "--socket", "session-test", "--no-xwayland", "--xwayland-ready-file"]
        .iter()
        .map(|argument| (*argument).to_owned())
        .chain([environment.readiness_file()])
        .collect();
    assert!(compositor.start(&binary, &arguments));
    let socket = format!("{runtime}/session-test");
    assert!(run_until(&event_loop, || std::path::Path::new(&socket).exists(), 3000));
    environment.wait_for_ready(30);
    assert!(run_until(&event_loop, || resolved.results.borrow().len() == 1, 1000));
    assert!(!resolved.results.borrow()[0]);
    assert!(compositor.is_running());
    let code = Rc::new(Cell::new(-1));
    let seen = code.clone();
    compositor.set_on_finished(move |status, _| seen.set(status));
    compositor.terminate();
    assert!(compositor.wait_for_finished(Duration::from_secs(5)));
    assert_eq!(code.get(), 0);
}
