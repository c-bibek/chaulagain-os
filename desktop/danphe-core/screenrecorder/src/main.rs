// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-screenrecorder, as the shell starts it: prints "started" at the
//! first frame; "stop" or the end of standard input ends the recording, and
//! the exit status says whether the file was completed (0), not (1), or the
//! command line was wrong (2, or 1 for an unknown option).
//!
//! The program starts at the C library's main, not through Rust's runtime,
//! which would open /dev/null for a closed standard input: closed, the
//! input cannot end, and the recording lasts until a signal, as it always
//! has.

#![cfg_attr(not(test), no_main)]

use std::cell::Cell;
use std::io::{self, Write};
use std::os::unix::ffi::OsStringExt;
use std::rc::Rc;

use danphe_base::EventLoop;
use danphe_screenrecorder::cli::Outcome;
use danphe_screenrecorder::options;
use danphe_screenrecorder::recorder::{RecorderHandle, watch};

#[cfg(not(test))]
#[unsafe(no_mangle)]
pub extern "C" fn main(_argc: libc::c_int, _argv: *const *const libc::c_char) -> libc::c_int {
    run()
}

#[cfg_attr(test, allow(dead_code))]
fn run() -> i32 {
    // Blocked before any thread exists, so every thread inherits it and the
    // signals arrive only through the signalfd.
    // SAFETY: plain system calls on a signal set of our own.
    let blocked = unsafe {
        let mut blocked: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut blocked);
        libc::sigaddset(&mut blocked, libc::SIGINT);
        libc::sigaddset(&mut blocked, libc::SIGTERM);
        libc::sigaddset(&mut blocked, libc::SIGHUP);
        libc::pthread_sigmask(libc::SIG_BLOCK, &blocked, std::ptr::null_mut());
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        blocked
    };

    let event_loop = match EventLoop::new() {
        Ok(event_loop) => event_loop,
        Err(error) => {
            let _ = writeln!(io::stderr(), "{}", danphe_base::file::error_text(&error));
            return 1;
        }
    };

    let arguments: Vec<Vec<u8>> = std::env::args_os().map(|argument| argument.into_vec()).collect();
    let options = match options::parse(&arguments) {
        Ok(options) => options,
        Err(Outcome::Exit { code, stdout, stderr }) => {
            let _ = io::stdout().write_all(&stdout);
            let _ = io::stdout().flush();
            let _ = io::stderr().write_all(&stderr);
            return code;
        }
        Err(Outcome::Run) => unreachable!(),
    };

    let recorder = RecorderHandle::new(options, &event_loop);
    recorder.on_started(|| {
        let mut stdout = io::stdout().lock();
        let _ = stdout.write_all(b"started\n");
        let _ = stdout.flush();
    });
    let quitting = event_loop.clone();
    recorder.on_finished(move |ok, error| {
        if !ok {
            let _ = writeln!(io::stderr(), "{error}");
        }
        quitting.quit(if ok { 0 } else { 1 });
    });

    if let Err(error) = recorder.start() {
        let _ = writeln!(io::stderr(), "{error}");
        return 1;
    }

    // SAFETY: a descriptor of our own for the signals blocked above.
    let signal_fd = unsafe { libc::signalfd(-1, &blocked, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK) };
    let stopping = recorder.downgrade();
    watch(&event_loop, signal_fd, move |_| {
        let mut info = std::mem::MaybeUninit::<libc::signalfd_siginfo>::uninit();
        let size = std::mem::size_of::<libc::signalfd_siginfo>();
        // SAFETY: reads whole records into a buffer of that size.
        while unsafe { libc::read(signal_fd, info.as_mut_ptr().cast(), size) } == size as isize {}
        stopping.stop();
    });

    let input = Rc::new(Cell::new(None));
    let stopping = recorder.downgrade();
    let watching = input.clone();
    let watched = watch(&event_loop, libc::STDIN_FILENO, move |_| {
        let mut buffer = [0u8; 64];
        // SAFETY: reads into a buffer of that size.
        let length = unsafe { libc::read(libc::STDIN_FILENO, buffer.as_mut_ptr().cast(), buffer.len()) };
        if length <= 0 || buffer[..length as usize].windows(4).any(|word| word == b"stop") {
            if let (Some(watch), Some(event_loop)) = (watching.take(), EventLoop::current()) {
                event_loop.unwatch(watch);
            }
            stopping.stop();
        }
    });
    input.set(watched);
    // A file or /dev/null cannot be watched; read, it would end at once.
    // SAFETY: asks whether the descriptor is open.
    if watched.is_none() && unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_GETFD) } >= 0 {
        recorder.stop();
    }

    let result = event_loop.run();
    // SAFETY: the descriptor made above.
    unsafe { libc::close(signal_fd) };
    drop(recorder);
    result
}
