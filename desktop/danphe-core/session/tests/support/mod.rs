// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What the session's tests share.

#![allow(dead_code)]

use std::path::Path;
use std::time::{Duration, Instant};

use danphe_base::EventLoop;

/// Runs the loop until the condition holds or the time is up; the
/// condition's last answer.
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

/// Runs the loop for a while, whatever happens.
pub fn run_for(event_loop: &EventLoop, milliseconds: u64) {
    run_until(event_loop, || false, milliseconds);
}

pub fn write_file(path: impl AsRef<Path>, contents: &str) {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, contents).unwrap();
}

pub fn read_file(path: impl AsRef<Path>) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// A variable of this process's environment, empty when unset.
pub fn variable(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

pub fn set_variable(name: &str, value: &str) {
    // SAFETY: the tests that change the environment run one at a time.
    unsafe { std::env::set_var(name, value) };
}
