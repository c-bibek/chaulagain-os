// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-dm, as systemd starts it.

use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use danphe_base::event_loop::READABLE;
use danphe_base::{EventLoop, i18n};
use danphe_dm::command_line::{self, Command};
use danphe_dm::{Config, Daemon, Platform};

fn main() {
    // SAFETY: called before anything else runs.
    unsafe {
        libc::setlocale(libc::LC_ALL, c"".as_ptr());
        libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr());
    }
    i18n::set_domain("danphe-dm");

    // Through signalfd, so SIGTERM runs the daemon's teardown. Blocked
    // before any thread starts, so every thread has them blocked.
    // SAFETY: plain system calls with our own structures.
    let signals = unsafe {
        let mut mask: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut mask);
        libc::sigaddset(&mut mask, libc::SIGTERM);
        libc::sigaddset(&mut mask, libc::SIGINT);
        libc::sigprocmask(libc::SIG_BLOCK, &mask, std::ptr::null_mut());
        let fd = libc::signalfd(-1, &mask, libc::SFD_NONBLOCK | libc::SFD_CLOEXEC);
        (fd >= 0).then(|| OwnedFd::from_raw_fd(fd))
    };

    let event_loop = match EventLoop::new() {
        Ok(event_loop) => event_loop,
        Err(_) => std::process::exit(1),
    };

    let arguments: Vec<String> = std::env::args_os().map(|argument| argument.to_string_lossy().into_owned()).collect();
    let config = match command_line::parse(&arguments) {
        Command::Run { config } => config,
        Command::Help(text) => {
            let _ = std::io::stdout().write_all(text.as_bytes());
            std::process::exit(0);
        }
        Command::Error(text) => {
            let _ = std::io::stderr().write_all(text.as_bytes());
            std::process::exit(1);
        }
    };

    if danphe_base::users::effective_uid() != 0 {
        let _ = std::io::stderr().write_all(b"critical: danphe-dm has to run as root\n");
        std::process::exit(1);
    }

    let daemon = Daemon::new(&event_loop, Config::load(&config), Platform::system());

    if let Some(signals) = &signals {
        let (fd, quitter) = (signals.as_raw_fd(), event_loop.clone());
        let _ = event_loop.watch(fd, READABLE, move |_| {
            let mut info = [0u8; std::mem::size_of::<libc::signalfd_siginfo>()];
            // SAFETY: reads whole records into our own buffer.
            while unsafe { libc::read(fd, info.as_mut_ptr().cast(), info.len()) } == info.len() as isize {}
            quitter.quit(0);
        });
    }

    if !daemon.start() {
        drop(daemon);
        std::process::exit(1);
    }

    let code = event_loop.run();
    drop(daemon);
    drop(signals);
    std::process::exit(code);
}
