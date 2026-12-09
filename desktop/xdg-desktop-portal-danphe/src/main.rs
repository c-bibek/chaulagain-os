// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! xdg-desktop-portal-danphe, as the session bus or systemd starts it.

use std::io::Write;
use std::process::ExitCode;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::event_loop::READABLE;
use danphe_portal::bus::Bus;
use danphe_portal::cli::{self, Outcome};
use danphe_portal::{Portals, request_name};

static SIGNAL_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_signal(_: libc::c_int) {
    let byte = 0u8;
    // SAFETY: write(2) is safe in a signal handler; the socket stays open.
    unsafe { libc::write(SIGNAL_FD.load(Ordering::Relaxed), (&byte as *const u8).cast(), 1) };
}

// A termination signal ends the loop instead of the process, so the
// portals get their shutdown.
fn quit_on_signal(event_loop: &EventLoop) {
    let mut fds = [-1; 2];
    // SAFETY: a socket pair of our own, open for the program's life.
    if unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0, fds.as_mut_ptr()) } != 0 {
        return;
    }
    SIGNAL_FD.store(fds[0], Ordering::Relaxed);
    let reader = fds[1];
    let quitter = event_loop.clone();
    let _ = event_loop.watch(reader, READABLE, move |_| {
        let mut byte = 0u8;
        // SAFETY: reads one byte into a byte of ours.
        unsafe { libc::read(reader, (&mut byte as *mut u8).cast(), 1) };
        quitter.quit(0);
    });
    // SAFETY: installs a handler that only writes to the socket.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_signal as usize;
        libc::sigemptyset(&mut action.sa_mask);
        action.sa_flags = libc::SA_RESTART;
        libc::sigaction(libc::SIGTERM, &action, std::ptr::null_mut());
        libc::sigaction(libc::SIGINT, &action, std::ptr::null_mut());
    }
}

fn main() -> ExitCode {
    let Ok(event_loop) = EventLoop::new() else { return ExitCode::FAILURE };
    quit_on_signal(&event_loop);

    let arguments: Vec<String> = std::env::args_os().map(|argument| argument.to_string_lossy().into_owned()).collect();
    if let Outcome::Exit { code, stdout, stderr } = cli::process(&arguments) {
        let _ = std::io::stdout().write_all(stdout.as_bytes());
        let _ = std::io::stderr().write_all(stderr.as_bytes());
        return ExitCode::from(code as u8);
    }

    let connection = async_io::block_on(async { zbus::connection::Builder::session()?.build().await });
    let Ok(connection) = connection else {
        let _ = std::io::stderr().write_all(b"critical: Cannot connect to the session bus\n");
        return ExitCode::from(1);
    };
    let bus = Bus::new(connection, &event_loop);
    let quitter = event_loop.clone();
    bus.on_disconnected(move || quitter.quit(0));

    let portals = Portals::new(&bus, &event_loop, &danphe_base::paths::danphe_config("services"));
    if !portals.publish() {
        let _ = std::io::stderr().write_all(b"critical: Cannot export the portals\n");
        return ExitCode::from(1);
    }
    if !request_name(&bus, &event_loop) {
        let _ = std::io::stderr().write_all(b"critical: Cannot own the Danphe portal service\n");
        return ExitCode::from(1);
    }

    let code = event_loop.run();
    drop(portals);
    // What the portals sent on their way out leaves before the process.
    bus.flush(Duration::from_secs(1));
    ExitCode::from(code as u8)
}
