// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The compositor's start, readiness, failure and stop. This test binary
//! also plays the compositor: started with SESSION_TEST_CHILD, it checks its
//! command line and confirms its start as the mode says.

mod support;

use std::cell::Cell;
use std::rc::Rc;

use danphe_base::EventLoop;
use danphe_session::compositor::CompositorProcess;
use support::{run_until, set_variable};

#[derive(Default)]
struct Counts {
    ready: Cell<i32>,
    failed: Cell<i32>,
    exited: Cell<i32>,
}

fn track(process: &CompositorProcess) -> Rc<Counts> {
    let counts = Rc::new(Counts::default());
    let (ready, failed, exited) = (counts.clone(), counts.clone(), counts.clone());
    process.set_on_ready(move || ready.ready.set(ready.ready.get() + 1));
    process.set_on_failed(move |_| failed.failed.set(failed.failed.get() + 1));
    process.set_on_exited(move |_| exited.exited.set(exited.exited.get() + 1));
    counts
}

fn self_path() -> String {
    std::env::current_exe().unwrap().to_string_lossy().into_owned()
}

fn ready_and_stop() {
    let event_loop = EventLoop::new().unwrap();
    set_variable("SESSION_TEST_CHILD", "ready");
    let process = CompositorProcess::new();
    let counts = track(&process);
    process.start(&self_path(), "test-socket", "test-control", 15000, "");
    assert!(run_until(&event_loop, || counts.ready.get() == 1, 5000));
    assert!(process.is_ready());
    process.stop();
    assert!(!process.is_ready());
    assert_eq!(counts.failed.get(), 0);
    assert_eq!(counts.exited.get(), 0);
}

fn forwards_the_xwayland_readiness_path() {
    let event_loop = EventLoop::new().unwrap();
    set_variable("SESSION_TEST_CHILD", "xwayland");
    let process = CompositorProcess::new();
    let counts = track(&process);
    process.start(&self_path(), "test-socket", "test-control", 1000, "/test-ready.json");
    assert!(run_until(&event_loop, || counts.ready.get() == 1, 5000));
    process.stop();
}

fn startup_failure() {
    let event_loop = EventLoop::new().unwrap();
    set_variable("SESSION_TEST_CHILD", "exit");
    let process = CompositorProcess::new();
    let counts = track(&process);
    process.start(&self_path(), "test-socket", "test-control", 15000, "");
    assert!(run_until(&event_loop, || counts.failed.get() == 1, 5000));
    assert!(!process.is_ready());
}

fn timeout() {
    let event_loop = EventLoop::new().unwrap();
    set_variable("SESSION_TEST_CHILD", "hang");
    let process = CompositorProcess::new();
    let counts = track(&process);
    process.start(&self_path(), "test-socket", "test-control", 30, "");
    assert!(run_until(&event_loop, || counts.failed.get() == 1, 5000));
    assert!(!process.is_ready());
}

fn missing_executable() {
    let _event_loop = EventLoop::new().unwrap();
    let process = CompositorProcess::new();
    let counts = track(&process);
    process.start("/does-not-exist/danphe-compositor", "test-socket", "test-control", 15000, "");
    assert_eq!(counts.failed.get(), 1);
}

fn exit_after_ready_ends_it() {
    let event_loop = EventLoop::new().unwrap();
    set_variable("SESSION_TEST_CHILD", "ready-then-exit");
    let process = CompositorProcess::new();
    let code = Rc::new(Cell::new(-1));
    let exited = code.clone();
    process.set_on_exited(move |status| exited.set(status));
    process.start(&self_path(), "test-socket", "test-control", 15000, "");
    assert!(run_until(&event_loop, || code.get() != -1, 5000));
    assert_eq!(code.get(), 7);
}

// Runs as the compositor: checks its command line and confirms its start.
fn run_child(mode: &str) -> i32 {
    if mode == "exit" {
        return 1;
    }
    // --socket <name> --ready-fd <fd> --shell-control-socket <path>
    let arguments: Vec<String> = std::env::args().collect();
    if arguments.len() != if mode == "xwayland" { 9 } else { 7 } || arguments[2] != "test-socket" || arguments[6] != "test-control" {
        return 2;
    }
    if mode == "xwayland" && (arguments[7] != "--xwayland-ready-file" || arguments[8] != "/test-ready.json") {
        return 4;
    }
    if matches!(mode, "ready" | "xwayland" | "ready-then-exit") {
        let fd: i32 = arguments[4].parse().unwrap_or(-1);
        // SAFETY: writes one byte to the descriptor named on the command line.
        if unsafe { libc::write(fd, b"R".as_ptr().cast(), 1) } != 1 {
            return 3;
        }
        // SAFETY: as above.
        unsafe { libc::close(fd) };
    }
    if mode == "ready-then-exit" {
        return 7;
    }
    // Until the session ends it.
    loop {
        // SAFETY: waits for a signal.
        unsafe { libc::pause() };
    }
}

fn main() {
    if let Ok(mode) = std::env::var("SESSION_TEST_CHILD") {
        if !mode.is_empty() {
            std::process::exit(run_child(&mode));
        }
    }
    let tests: [(&str, fn()); 6] = [
        ("ready_and_stop", ready_and_stop),
        ("forwards_the_xwayland_readiness_path", forwards_the_xwayland_readiness_path),
        ("startup_failure", startup_failure),
        ("timeout", timeout),
        ("missing_executable", missing_executable),
        ("exit_after_ready_ends_it", exit_after_ready_ends_it),
    ];
    for (name, test) in tests {
        test();
        println!("test {name} ... ok");
    }
}
