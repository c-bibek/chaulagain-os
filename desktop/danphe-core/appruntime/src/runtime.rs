// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Owns every application start of the session: nothing else in the
//! desktop spawns applications, so the runtime is the one place that knows
//! which application a process belongs to and can therefore quit it again.
//!
//! start_process() is the only place that actually creates a process.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use async_io::Timer;
use danphe_base::application_bundle::bundle_path;
use danphe_base::application_registry::ApplicationRegistry;
use danphe_base::paths;
use event_listener::Event;
use zbus::Connection;

use crate::calls::call_detached;
use crate::engine_switches::with_browser_engine_switches;
use crate::environment::application_environment;
use crate::process::{self, is_alive, is_owned_by_user, parent_pid, start_time};
use crate::scope;

/// Where the runtime serves.
pub const BUS_NAME: &str = "org.danphe.AppRuntime";
pub const OBJECT_PATH: &str = "/AppRuntime";
pub const INTERFACE: &str = "org.danphe.AppRuntime";

const TERMINATE_TIMEOUT: Duration = Duration::from_millis(5000);
// Instances run in sessions of their own; their ends are polled for here.
const REAP_INTERVAL: Duration = Duration::from_millis(2000);

struct Instance {
    app_id: String,
    // Kernel start time of the process; a recycled pid has a different one.
    start_time: u64,
}

#[derive(Default)]
struct State {
    // By pid.
    instances: BTreeMap<u32, Instance>,
    reaper_active: bool,
}

/// The runtime's state; the bus interface calls into it.
pub struct AppRuntime {
    state: Mutex<State>,
    // The runtime's parent when it started: once the session is gone, the
    // runtime belongs to whatever adopted it.
    session_pid: u32,
    registry: OnceLock<ApplicationRegistry>,
    // Rung when the reaper starts.
    reaper_started: Event,
}

impl Default for AppRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl AppRuntime {
    pub fn new() -> Self {
        AppRuntime {
            state: Mutex::default(),
            session_pid: std::os::unix::process::parent_id(),
            registry: OnceLock::new(),
            reaper_started: Event::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    // The installed applications, read from the first time they are needed.
    // Deliberately as the runtime has always done it: that first reading
    // runs on a thread, so the launch that starts it, and any before it
    // arrives, find no entry; a desktop id then launches nothing and a
    // command gets no scope. Reading at start would change that.
    fn registry(&self, connection: &Connection) -> &ApplicationRegistry {
        self.registry.get_or_init(|| {
            let registry = ApplicationRegistry::system();
            connection.executor().spawn(registry.run(Some(connection.clone())), "applications").detach();
            registry
        })
    }

    fn start_reaper(&self, state: &mut State) {
        if !state.reaper_active {
            state.reaper_active = true;
            self.reaper_started.notify(usize::MAX);
        }
    }

    // Gets a bundle while nothing runs bundles.
    async fn offer_bundle_runner(&self, connection: &Connection, path: String, activation_token: String) {
        let caller = connection.clone();
        let body = (path.clone(), activation_token);
        let call = async move {
            caller
                .call_method(
                    Some("org.danphe.Services"),
                    "/org/danphe/Services/BundleRunner",
                    Some("org.danphe.Services.BundleRunner"),
                    "offer",
                    &body,
                )
                .await
        };
        call_detached(connection, call, move |reply| async move {
            if let Err(message) = reply {
                warning!("Cannot offer a program to run {path} {message}");
            }
        })
        .await;
    }

    /// Launches the application with this desktop entry id, or the path of
    /// its desktop file or bundle. 0 when the entry is unknown or could not
    /// be started.
    pub async fn launch_application(
        &self,
        connection: &Connection,
        app_id: &str,
        arguments: &[String],
        activation_token: &str,
    ) -> u32 {
        if app_id.is_empty() {
            return 0;
        }

        // Callers know an application either by its entry id or by the
        // path of the desktop file they read.
        let registry = self.registry(connection);
        let mut entry = registry.by_id(app_id);
        if entry.is_none() && app_id.contains('/') {
            entry = registry.by_path(app_id).or_else(|| registry.read_bundle(app_id)).or_else(|| {
                // The file name up to its last dot.
                let name = paths::file_name(app_id);
                registry.by_id(&name[..name.rfind('.').unwrap_or(name.len())])
            });
        }

        // While nothing runs bundles, a bundle has no command, or no entry
        // until read.
        let bundle = entry.as_ref().map_or_else(|| !bundle_path(app_id).is_empty(), |entry| entry.bundle);
        if bundle && !registry.runs_bundles() {
            let path = entry.as_ref().map_or_else(|| app_id.to_owned(), |entry| entry.path.clone());
            self.offer_bundle_runner(connection, path, activation_token.to_owned()).await;
            return 0;
        }

        let Some(entry) = entry else {
            warning!("AppRuntime: no desktop entry for {app_id}");
            return 0;
        };

        let mut command = entry.command_for_arguments(arguments);
        if command.is_empty() {
            return 0;
        }

        if entry.terminal {
            let mut terminal = paths::find_executable("x-terminal-emulator");
            if terminal.is_empty() {
                terminal = paths::find_executable("xterm");
            }
            if terminal.is_empty() {
                warning!("AppRuntime: no terminal emulator for {app_id}");
            } else {
                command.splice(0..0, [terminal, "-e".to_owned()]);
            }
        }

        self.start_process(connection, &entry.id, &command, &entry.working_directory, activation_token).await
    }

    /// Launches a command that has no desktop entry. `app_id` may be empty:
    /// it is only the key the runtime tracks the instance under, the
    /// program's name when there is none.
    pub async fn launch_command(
        &self,
        connection: &Connection,
        app_id: &str,
        command: &[String],
        working_directory: &str,
        activation_token: &str,
    ) -> u32 {
        let Some(program) = command.first().filter(|program| !program.is_empty()) else { return 0 };
        let id = if app_id.is_empty() { paths::file_name(program) } else { app_id };
        self.start_process(connection, id, command, working_directory, activation_token).await
    }

    async fn start_process(
        &self,
        connection: &Connection,
        app_id: &str,
        command: &[String],
        working_directory: &str,
        activation_token: &str,
    ) -> u32 {
        let mut environment = application_environment();
        let arguments = with_browser_engine_switches(command);
        if !activation_token.is_empty() {
            environment.insert("XDG_ACTIVATION_TOKEN".into(), OsString::from(activation_token));
        }

        let Some(pid) = process::start_detached(&arguments, working_directory, &environment, connection.executor())
        else {
            warning!("AppRuntime: failed to start {}", arguments.join(" "));
            return 0;
        };

        // Only an id the registry knows names the scope: portals read the
        // app id back from it, and a bare executable name would pass for one.
        if let Some(entry) = self.registry(connection).by_id(app_id) {
            scope::adopt(connection, &entry.id, pid).await;
        }
        {
            let mut state = self.lock();
            state.instances.insert(pid, Instance { app_id: app_id.to_owned(), start_time: start_time(pid) });
            self.start_reaper(&mut state);
        }

        let _ = emit(connection, "applicationLaunched", app_id, pid).await;
        pid
    }

    /// Quits every instance of the application.
    pub fn quit_application(&self, connection: &Connection, app_id: &str) -> bool {
        if app_id.is_empty() {
            return false;
        }
        let mut result = false;
        for pid in self.pids_for_application(app_id) {
            result |= self.terminate(connection, pid);
        }
        result
    }

    /// The logout path: one call instead of one per application.
    pub async fn quit_all(&self, connection: &Connection) -> bool {
        let pids: Vec<u32> = self.lock().instances.keys().copied().collect();
        let mut result = false;
        for pid in pids {
            result |= self.terminate(connection, pid);
        }
        // An application that moved to a scope of its own is no longer
        // tracked; the user manager stops every application scope, those
        // included.
        scope::stop_all(connection).await;
        result
    }

    pub fn quit_by_pid(&self, connection: &Connection, pid: u32) -> bool {
        self.terminate(connection, pid)
    }

    /// Force quit of an application that stopped responding. The compositor
    /// has already ended the process itself; what is left is the rest of
    /// its application, such as helpers it started.
    pub async fn force_quit_by_pid(&self, connection: &Connection, pid: u32) -> bool {
        if !self.is_safe_target(pid) {
            return false;
        }
        // By the scope's name, not the instances: a restarted runtime has
        // lost the applications started before it.
        scope::kill_all_of(connection, pid).await
    }

    fn terminate(&self, connection: &Connection, pid: u32) -> bool {
        if !self.is_safe_target(pid) || !is_alive(pid) || !is_owned_by_user(pid) {
            return false;
        }

        // Read before SIGTERM: an exited process reads as 0, which would let
        // the delayed SIGKILL hit whatever has recycled the pid.
        let started = start_time(pid);

        // Never signal a process group: the group is not ours to interpret,
        // and a wrong one takes down the whole login session.
        process::signal(pid, libc::SIGTERM);

        connection
            .executor()
            .spawn(async move {
                Timer::after(TERMINATE_TIMEOUT).await;
                if is_alive(pid) && is_owned_by_user(pid) && (started == 0 || start_time(pid) == started) {
                    process::signal(pid, libc::SIGKILL);
                }
            }, "terminate")
            .detach();

        self.start_reaper(&mut self.lock());
        true
    }

    pub fn is_running(&self, app_id: &str) -> bool {
        !self.pids_for_application(app_id).is_empty()
    }

    /// The ids of the applications running, each once, in the order of
    /// their lowest pid.
    pub fn running_applications(&self) -> Vec<String> {
        let mut result: Vec<String> = Vec::new();
        for instance in self.lock().instances.values() {
            if !result.contains(&instance.app_id) {
                result.push(instance.app_id.clone());
            }
        }
        result
    }

    pub fn pids_for_application(&self, app_id: &str) -> Vec<u32> {
        self.lock().instances.iter().filter(|(_, instance)| instance.app_id == app_id).map(|(&pid, _)| pid).collect()
    }

    fn is_safe_target(&self, pid: u32) -> bool {
        if pid <= 1 {
            return false;
        }
        // Refuse anything that would take the session down with the
        // application, including the session's own components: they are
        // its children, as the runtime is.
        // SAFETY: these calls take no pointers and cannot fail.
        let (own, group, session) = unsafe { (libc::getpid() as u32, libc::getpgrp() as u32, libc::getsid(0) as u32) };
        pid != own && pid != group && pid != session && parent_pid(pid) != self.session_pid
    }

    // The instances that ended, gone from the list, with their signals.
    async fn reap(&self, connection: &Connection) {
        let mut quit = Vec::new();
        {
            let mut state = self.lock();
            state.instances.retain(|&pid, instance| {
                // A live pid that no longer belongs to the process started
                // has been recycled: the instance is gone all the same. An
                // unknown start time only leaves liveness to go by.
                let running = is_alive(pid) && (instance.start_time == 0 || start_time(pid) == instance.start_time);
                if !running {
                    quit.push((std::mem::take(&mut instance.app_id), pid));
                }
                running
            });
            if state.instances.is_empty() {
                state.reaper_active = false;
            }
        }
        for (app_id, pid) in quit {
            let _ = emit(connection, "applicationQuit", &app_id, pid).await;
        }
    }

    /// Polls for the ends of the instances every two seconds while there are
    /// any; runs until dropped.
    pub async fn run_reaper(self: Arc<Self>, connection: Connection) {
        loop {
            loop {
                let started = self.reaper_started.listen();
                if self.lock().reaper_active {
                    break;
                }
                started.await;
            }
            while self.lock().reaper_active {
                Timer::after(REAP_INTERVAL).await;
                self.reap(&connection).await;
            }
        }
    }
}

async fn emit(connection: &Connection, signal: &str, app_id: &str, pid: u32) -> zbus::Result<()> {
    connection.emit_signal(None::<&str>, OBJECT_PATH, INTERFACE, signal, &(app_id, pid)).await
}
