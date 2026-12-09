// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The file manager daemon, which draws the desktop.
//!
//! Its desktop window lives on a privileged Wayland connection the session
//! got from the compositor: the socketpair's end is inherited and named on
//! the command line as `--desktop-socket <fd>`. WAYLAND_DISPLAY names the
//! ordinary public socket, which its other windows and everything it
//! launches use.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::rc::Rc;
use std::time::Duration;

use danphe_core_common::{environment_entries, process_environment};

use crate::journal::start_with_own_journal_stream;
use crate::process::{INHERITED_FD, Process};
use crate::shell_connection::ShellConnection;
use crate::{info, warning};

type Finished = Rc<dyn Fn(i32, bool)>;

struct Inner {
    process: Process,
    program: RefCell<String>,
    on_finished: RefCell<Option<Finished>>,
}

pub struct ShellProcess {
    inner: Rc<Inner>,
}

impl Default for ShellProcess {
    fn default() -> Self {
        Self::new()
    }
}

impl ShellProcess {
    pub fn new() -> ShellProcess {
        let inner = Rc::new(Inner { process: Process::new(), program: RefCell::new(String::new()), on_finished: RefCell::new(None) });
        let weak = Rc::downgrade(&inner);
        inner.process.set_on_finished(move |code, crashed| {
            let Some(inner) = weak.upgrade() else { return };
            let program = inner.program.borrow().clone();
            info!(program, "exited:", code, if crashed { "(crashed)" } else { "(normally)" });
            let callback = inner.on_finished.borrow().clone();
            if let Some(callback) = callback {
                callback(code, crashed);
            }
        });
        ShellProcess { inner }
    }

    pub fn set_on_finished(&self, callback: impl Fn(i32, bool) + 'static) {
        *self.inner.on_finished.borrow_mut() = Some(Rc::new(callback));
    }

    /// Runs `program --daemon [--desktop-socket <fd>]` on the public
    /// `socket`. Without a connection the daemon runs without a desktop.
    /// False when it is running already or cannot be started.
    pub fn start_for_session(&self, program: &str, socket: &str, connection: Option<&ShellConnection>) -> bool {
        let process = &self.inner.process;
        if process.is_running() {
            return false;
        }

        let mut environment = process_environment();
        environment.insert("WAYLAND_DISPLAY".into(), socket.into());
        environment.remove(OsStr::new("WAYLAND_SOCKET"));

        let mut arguments = vec!["--daemon".to_owned()];
        let shell_fd = connection.map_or(-1, ShellConnection::create_shell_connection);
        if shell_fd >= 0 {
            // The session's copy is close-on-exec, so it cannot leak into
            // anything else the session starts; the daemon inherits it as its
            // only extra descriptor.
            arguments.push("--desktop-socket".to_owned());
            arguments.push(INHERITED_FD.to_string());
        } else {
            warning!("Starting", program, "without a privileged connection; there will be no desktop");
        }

        *self.inner.program.borrow_mut() = program.to_owned();
        process.set_inherited_fd(shell_fd);
        process.set_environment(Some(environment_entries(&environment)));
        let started = start_with_own_journal_stream(process, program, &arguments);
        if started {
            info!("Session started", program, "PID", process.pid());
        } else {
            warning!(program, "failed to start");
        }

        // The session's own copy is no longer needed once the daemon has it.
        if shell_fd >= 0 {
            // SAFETY: the descriptor create_shell_connection handed over.
            unsafe { libc::close(shell_fd) };
        }
        started
    }

    pub fn stop(&self) {
        let process = &self.inner.process;
        if !process.is_running() {
            return;
        }
        process.terminate();
        if !process.wait_for_finished(Duration::from_millis(3000)) {
            process.kill();
            process.wait_for_finished(Duration::from_millis(1000));
        }
    }

    pub fn is_running(&self) -> bool {
        self.inner.process.is_running()
    }
}

impl Drop for ShellProcess {
    fn drop(&mut self) {
        self.stop();
    }
}
