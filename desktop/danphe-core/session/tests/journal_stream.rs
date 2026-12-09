// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A program's own journal stream. Without a journal the test says so and
//! passes.

mod support;

use std::cell::Cell;
use std::ffi::{CString, c_char, c_int};
use std::os::fd::RawFd;
use std::rc::Rc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_session::journal::start_with_own_journal_stream;
use danphe_session::process::Process;
use support::run_until;

#[link(name = "systemd")]
unsafe extern "C" {
    fn sd_journal_stream_fd(identifier: *const c_char, priority: c_int, level_prefix: c_int) -> c_int;
}

fn inode(fd: RawFd) -> u64 {
    // SAFETY: a zeroed stat for fstat to fill.
    let mut status: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: as above.
    if unsafe { libc::fstat(fd, &mut status) } == 0 { status.st_ino } else { 0 }
}

fn journal_lines(identifier: &str) -> String {
    let output = std::process::Command::new("journalctl")
        .args(["--quiet", "--output=cat", &format!("--identifier={identifier}")])
        .output();
    output.map(|output| String::from_utf8_lossy(&output.stdout).into_owned()).unwrap_or_default()
}

#[test]
fn a_child_writes_under_its_program_name() {
    let event_loop = EventLoop::new().unwrap();
    let identifier = CString::new("danphe-session-test").unwrap();
    // SAFETY: a NUL-terminated identifier; the descriptor is ours.
    let stream = unsafe { sd_journal_stream_fd(identifier.as_ptr(), 6, 1) };
    if stream < 0 {
        eprintln!("skipped: no journal");
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let name = format!("danphe-journal-stream-test-{}", std::process::id());
    let program = root.path().join(&name);
    std::os::unix::fs::symlink("/bin/sh", &program).unwrap();

    // SAFETY: plain descriptor calls on our own descriptors.
    let errors = unsafe { libc::dup(libc::STDERR_FILENO) };
    assert!(errors >= 0);
    assert_eq!(unsafe { libc::dup2(stream, libc::STDERR_FILENO) }, libc::STDERR_FILENO);
    let own_stream = inode(libc::STDERR_FILENO);

    let child = Process::new();
    let finished = Rc::new(Cell::new(false));
    let done = finished.clone();
    child.set_on_finished(move |_, _| done.set(true));
    let arguments = ["-c".to_owned(), "echo output; echo errors >&2".to_owned()];
    let started = start_with_own_journal_stream(&child, program.to_str().unwrap(), &arguments);
    let after_start = inode(libc::STDERR_FILENO);

    // SAFETY: as above.
    unsafe {
        libc::dup2(errors, libc::STDERR_FILENO);
        libc::close(errors);
        libc::close(stream);
    }

    assert!(started);
    assert_eq!(after_start, own_stream);
    assert!(run_until(&event_loop, || finished.get(), 5000));

    let mut lines = String::new();
    for _ in 0..50 {
        lines = journal_lines(&name);
        if lines == "output\nerrors\n" {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(lines, "output\nerrors\n");
}

#[test]
fn without_the_journal_nothing_moves() {
    // The tests' errors go to a pipe or a terminal, not to the journal.
    if danphe_session::journal::writes_to_journal() {
        return;
    }
    let before = inode(libc::STDOUT_FILENO);
    danphe_session::journal::use_own_journal_stream("danphe-session-test");
    assert_eq!(inode(libc::STDOUT_FILENO), before);
}
