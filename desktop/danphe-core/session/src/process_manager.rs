// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What the session runs: the compositor first, then the application
//! runtime and danphe-services, then, once the services are on the bus,
//! the file manager daemon that draws the desktop, the password window's
//! agent and the autostart entries. The core processes and the file manager
//! are restarted by a bounded rule; the compositor's end ends the session.
//!
//! The session ends after the applications: the compositor asks each to
//! quit, the runtime has their scopes stopped, and the compositor goes last.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use danphe_base::EventLoop;
use danphe_base::application_registry::ApplicationRegistry;
use danphe_base::i18n::{format, tr};
use danphe_base::paths;
use danphe_core_common::runtime_client::blocking as runtime;

use crate::autostart::{autostart_entries, is_started_by_session, split_command};
use crate::compositor::CompositorProcess;
use crate::journal::start_with_own_journal_stream;
use crate::process::Process;
use crate::restart_policy::RestartPolicy;
use crate::shell_connection::ShellConnection;
use crate::shell_process::ShellProcess;
use crate::task::{self, Task, block_on};
use crate::timer::Timer;
use crate::xwayland::XwaylandEnvironment;
use crate::{bus, calls, critical, user_directories, warning};

pub const COMPOSITOR: &str = "/usr/bin/danphe-compositor";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    Logout,
    Restart,
    Shutdown,
}

// dbus-update-activation-environment telling the activation services about
// Xwayland, killed when it takes too long.
struct Publisher {
    process: Process,
    deadline: Timer,
}

/// A variable's value, or `fallback` when it is unset or empty.
pub fn environment_value(name: &str, fallback: &str) -> String {
    match std::env::var_os(name) {
        Some(value) if !value.is_empty() => value.to_string_lossy().into_owned(),
        _ => fallback.to_owned(),
    }
}

fn unset_variable(name: &str) {
    // SAFETY: the session changes its environment on its main thread only.
    unsafe { std::env::remove_var(name) };
}

thread_local! {
    // The installed applications, read once something needs their names;
    // followed from then on.
    static REGISTRY: RefCell<Option<(ApplicationRegistry, Task)>> = const { RefCell::new(None) };
}

fn registry() -> ApplicationRegistry {
    REGISTRY.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some((registry, _)) = slot.as_ref() {
            return registry.clone();
        }
        let registry = ApplicationRegistry::system();
        let driver = task::spawn(registry.run(bus::session()));
        *slot = Some((registry.clone(), driver));
        registry
    })
}

// Fields go in this order, the last made the first gone, as the session
// has always taken them down.
struct Inner {
    event_loop: EventLoop,
    restart_policies: RefCell<BTreeMap<String, Rc<RestartPolicy>>>,
    core_processes: RefCell<BTreeMap<String, Rc<Process>>>,
    control_socket: RefCell<String>,
    wayland_socket: RefCell<String>,
    ending: Cell<bool>,
    logging_out: Cell<bool>,
    desktop_started: Cell<bool>,
    compositor_ready: Cell<bool>,
    started: Cell<bool>,
    publishers: RefCell<Vec<Rc<Publisher>>>,
    exit_timer: Timer,
    autostart_timer: Timer,
    registry_wait: RefCell<Option<Task>>,
    applications_deadline: Cell<Instant>,
    applications_poll: Timer,
    applications_call: RefCell<Option<Task>>,
    quit_all_call: RefCell<Option<Task>>,
    services_timeout: Timer,
    services_watch: RefCell<Option<Task>>,
    shell_restart: RestartPolicy,
    shell_process: ShellProcess,
    shell_connection: ShellConnection,
    compositor: CompositorProcess,
    xwayland: RefCell<Option<XwaylandEnvironment>>,
}

/// Cheap to clone: clones are the same manager.
#[derive(Clone)]
pub struct ProcessManager {
    inner: Rc<Inner>,
}

impl ProcessManager {
    pub fn new() -> ProcessManager {
        let inner = Rc::new_cyclic(|weak: &Weak<Inner>| {
            let restart = weak.clone();
            Inner {
                event_loop: EventLoop::current().expect("the session runs on the thread's event loop"),
                restart_policies: RefCell::new(BTreeMap::new()),
                core_processes: RefCell::new(BTreeMap::new()),
                control_socket: RefCell::new(String::new()),
                wayland_socket: RefCell::new(String::new()),
                ending: Cell::new(false),
                logging_out: Cell::new(false),
                desktop_started: Cell::new(false),
                compositor_ready: Cell::new(false),
                started: Cell::new(false),
                publishers: RefCell::new(Vec::new()),
                exit_timer: Timer::new(),
                autostart_timer: Timer::new(),
                registry_wait: RefCell::new(None),
                applications_deadline: Cell::new(Instant::now()),
                applications_poll: Timer::new(),
                applications_call: RefCell::new(None),
                quit_all_call: RefCell::new(None),
                services_timeout: Timer::new(),
                services_watch: RefCell::new(None),
                shell_restart: RestartPolicy::new("danphe-filemanager", move || {
                    if let Some(manager) = upgrade(&restart) {
                        manager.start_shell();
                    }
                }),
                shell_process: ShellProcess::new(),
                shell_connection: ShellConnection::new(),
                compositor: CompositorProcess::new(),
                xwayland: RefCell::new(None),
            }
        });
        let manager = ProcessManager { inner };
        let weak = manager.weak();
        manager.inner.shell_process.set_on_finished(move |code, crashed| {
            if let Some(manager) = upgrade(&weak) {
                manager.on_shell_finished(code, crashed);
            }
        });
        let weak = manager.weak();
        manager.inner.autostart_timer.set_callback(move || {
            if let Some(manager) = upgrade(&weak) {
                manager.load_autostart_process();
            }
        });
        let weak = manager.weak();
        manager.inner.services_timeout.set_callback(move || {
            let Some(manager) = upgrade(&weak) else { return };
            manager.inner.services_watch.borrow_mut().take();
            if manager.inner.logging_out.get() {
                return;
            }
            warning!("danphe-services did not take its bus name; starting the desktop without it");
            manager.start_desktop_process();
        });
        manager
    }

    fn weak(&self) -> Weak<Inner> {
        Rc::downgrade(&self.inner)
    }

    /// Starts the compositor, once.
    pub fn start(&self) {
        let inner = &self.inner;
        if inner.started.replace(true) {
            return;
        }

        let wayland_socket = environment_value("WAYLAND_DISPLAY", "danphe-0");
        let runtime_directory = environment_value("XDG_RUNTIME_DIR", "/tmp");
        let control_socket = format!("{runtime_directory}/{wayland_socket}-shell.control");
        *inner.wayland_socket.borrow_mut() = wayland_socket.clone();
        *inner.control_socket.borrow_mut() = control_socket.clone();

        unset_variable("DISPLAY");
        unset_variable("XAUTHORITY");
        let xwayland = XwaylandEnvironment::new();
        let weak = self.weak();
        xwayland.set_on_resolved(move |_| {
            if let Some(manager) = upgrade(&weak) {
                manager.publish_xwayland_environment(true);
            }
        });
        let weak = self.weak();
        xwayland.set_on_lost(move || {
            if let Some(manager) = upgrade(&weak) {
                manager.publish_xwayland_environment(false);
            }
        });
        let readiness_file = xwayland.readiness_file();
        *inner.xwayland.borrow_mut() = Some(xwayland);

        let weak = self.weak();
        inner.compositor.set_on_ready(move || {
            let Some(manager) = upgrade(&weak) else { return };
            let xwayland = manager.inner.xwayland.borrow().clone();
            if let Some(xwayland) = xwayland {
                xwayland.wait_for_ready(12000);
            }
        });
        let weak = self.weak();
        inner.compositor.set_on_failed(move |reason| {
            let Some(manager) = upgrade(&weak) else { return };
            critical!(reason);
            manager.stop_shell_and_daemons();
            manager.inner.event_loop.quit(1);
        });
        // A compositor that dies takes the graphical session with it: there
        // is no display left to run on.
        let weak = self.weak();
        inner.compositor.set_on_exited(move |code| {
            let Some(manager) = upgrade(&weak) else { return };
            manager.stop_shell_and_daemons();
            manager.inner.event_loop.quit(code);
        });
        inner.compositor.start(COMPOSITOR, &wayland_socket, &control_socket, 15000, &readiness_file);
    }

    fn publish_xwayland_environment(&self, start_desktop: bool) {
        let inner = &self.inner;
        if inner.logging_out.get() {
            return;
        }
        let publisher = Rc::new(Publisher { process: Process::new(), deadline: Timer::new() });
        let (manager, done) = (self.weak(), Rc::downgrade(&publisher));
        let finish: Rc<dyn Fn()> = Rc::new(move || {
            let Some(manager) = upgrade(&manager) else { return };
            if let Some(publisher) = done.upgrade() {
                publisher.deadline.stop();
                let mut publishers = manager.inner.publishers.borrow_mut();
                if let Some(at) = publishers.iter().position(|item| Rc::ptr_eq(item, &publisher)) {
                    // Gone on a later turn: this may be its own callback.
                    let finished = publishers.remove(at);
                    manager.inner.event_loop.post(move || drop(finished));
                }
            }
            if start_desktop && !manager.inner.logging_out.get() {
                manager.start_after_compositor_ready();
            }
        });
        let on_finished = finish.clone();
        publisher.process.set_on_finished(move |code, _| {
            if code != 0 {
                warning!("Could not publish Xwayland environment to activation services");
            }
            on_finished();
        });
        let killed = Rc::downgrade(&publisher);
        publisher.deadline.set_callback(move || {
            if let Some(publisher) = killed.upgrade() {
                publisher.process.kill();
            }
        });
        inner.publishers.borrow_mut().push(publisher.clone());
        let arguments = [
            "--systemd".to_owned(),
            format!("DISPLAY={}", environment_value("DISPLAY", "")),
            format!("XAUTHORITY={}", environment_value("XAUTHORITY", "")),
        ];
        if !publisher.process.start("dbus-update-activation-environment", &arguments) {
            warning!("dbus-update-activation-environment is unavailable");
            finish();
            return;
        }
        publisher.deadline.start(Duration::from_millis(3000));
    }

    fn start_after_compositor_ready(&self) {
        let inner = &self.inner;
        if inner.compositor_ready.replace(true) {
            return;
        }

        // The control channel, kept for the whole session: it is what lets
        // the desktop restart without the compositor, each file manager
        // daemon getting a new Wayland socketpair over it.
        let control_socket = inner.control_socket.borrow().clone();
        if !inner.shell_connection.connect_to_compositor(&control_socket, 5000) {
            warning!("No compositor control channel; the shell will run without the private Danphe protocols");
        }

        // The desktop waits for danphe-services.
        if let Some(bus) = bus::session() {
            let weak = self.weak();
            let watch = task::watch_name(bus, "org.danphe.Services", move |owner| {
                if owner.is_empty() {
                    return;
                }
                let Some(manager) = upgrade(&weak) else { return };
                manager.inner.services_watch.borrow_mut().take();
                manager.inner.services_timeout.stop();
                manager.start_desktop_process();
            });
            *inner.services_watch.borrow_mut() = Some(watch);
        }
        // As long as the compositor is given to come up. A services daemon
        // that crashes at start is back within it, after the first restarts.
        inner.services_timeout.start(Duration::from_secs(15));

        self.start_daemon_process();
    }

    fn start_shell(&self) {
        let inner = &self.inner;
        if inner.logging_out.get() || inner.shell_process.is_running() {
            return;
        }
        inner.shell_restart.started();
        let socket = inner.wayland_socket.borrow().clone();
        let connection = inner.shell_connection.is_connected().then_some(&inner.shell_connection);
        inner.shell_process.start_for_session("danphe-filemanager", &socket, connection);
    }

    fn on_shell_finished(&self, code: i32, crashed: bool) {
        let inner = &self.inner;
        if inner.logging_out.get() || !inner.desktop_started.get() {
            return;
        }
        // The compositor and every application it shows carry on, the
        // wallpaper included; only the desktop's icons go, and a new daemon
        // on a new trusted connection brings them back.
        inner.shell_restart.exited(code, crashed);
    }

    pub fn logout(&self) {
        let weak = self.weak();
        self.end_after_applications(Ending::Logout, move || {
            if let Some(manager) = upgrade(&weak) {
                manager.leave();
            }
            true
        });
    }

    /// Asks every application to quit, as Quit asks one, and runs `then`
    /// once all have. One that cancels or stops answering keeps the session
    /// going, and the person is told which. `then` returns false when the
    /// session goes on after all, as after a refused restart.
    pub fn end_after_applications(&self, ending: Ending, then: impl Fn() -> bool + 'static) {
        let inner = &self.inner;
        if inner.ending.replace(true) {
            return;
        }
        let Some(bus) = bus::session() else {
            inner.ending.set(then());
            return;
        };
        let weak = self.weak();
        let call = task::spawn(async move {
            let answer = calls::quit_all_applications(&bus).await;
            let Some(manager) = upgrade(&weak) else { return };
            match answer {
                // Without the compositor's answer the session ends as it always did.
                None => manager.inner.ending.set(then()),
                Some((outcome, _)) if outcome == "quit" => manager.inner.ending.set(then()),
                Some((outcome, application_id)) => {
                    manager.inner.ending.set(false);
                    manager.notify_ending_stopped(ending, &outcome, &application_id);
                }
            }
        });
        *inner.quit_all_call.borrow_mut() = Some(call);
    }

    fn notify_ending_stopped(&self, ending: Ending, outcome: &str, application_id: &str) {
        let registry = registry();
        // A registry made just now has not read the entries yet; the name
        // and the icon come from it.
        if !application_id.is_empty() && registry.is_loading() && registry.entries().is_empty() {
            let (weak, outcome, application_id) = (self.weak(), outcome.to_owned(), application_id.to_owned());
            let wait = task::spawn(async move {
                while registry.is_loading() {
                    async_io::Timer::after(Duration::from_millis(10)).await;
                }
                if let Some(manager) = upgrade(&weak) {
                    manager.notify_ending_stopped(ending, &outcome, &application_id);
                }
            });
            *self.inner.registry_wait.borrow_mut() = Some(wait);
            return;
        }

        let entry = registry.by_id(application_id);
        let mut name = entry.as_ref().map(|entry| entry.name.clone()).unwrap_or_default();
        if name.is_empty() {
            name = application_id.to_owned();
        }
        let summary = match ending {
            Ending::Logout => tr("Log out cancelled"),
            Ending::Restart => tr("Restart cancelled"),
            Ending::Shutdown => tr("Shutdown cancelled"),
        };
        let cancelled = outcome == "cancelled";
        let body = if name.is_empty() {
            if cancelled { tr("An application cancelled it.") } else { tr("An application did not quit.") }
        } else {
            let pattern = if cancelled { tr("{name} cancelled it.") } else { tr("{name} did not quit.") };
            format(&pattern, &[("name", &name)])
        };

        let Some(bus) = bus::session() else { return };
        let icon = entry.as_ref().map(|entry| entry.icon.clone()).filter(|icon| !icon.is_empty());
        // The session has no desktop entry to title it.
        // TRANSLATORS: the sender of a notification from the session itself.
        let sender = tr("System");
        let message = calls::notification(&sender, icon.as_deref().unwrap_or("system-log-out"), &summary, &body);
        if let Ok(message) = message {
            let _ = block_on(bus.send(&message));
        }
    }

    fn leave(&self) {
        let inner = &self.inner;
        inner.logging_out.set(true);
        self.stop_restarts();

        // Under danphe-dm the login screen comes up on its own VT first, and
        // the answer comes once it is on screen: the session then ends where
        // nobody sees it. Another display manager does not answer, and the
        // session ends as before.
        let mut switched = false;
        match bus::system() {
            Some(system) => {
                let reply = block_on(calls::switch_to_greeter(&system));
                match reply {
                    Ok(_) => switched = true,
                    Err(error) if error.name != "org.freedesktop.DBus.Error.ServiceUnknown" => {
                        warning!("The login screen did not come up before logout:", error.message);
                    }
                    Err(_) => {}
                }
            }
            None => warning!("The login screen did not come up before logout: no system bus"),
        }

        self.end_session(switched);
    }

    /// What logout does once the display manager has been told, for when it
    /// or the system is the one ending the session.
    pub fn end_session(&self, behind_login_screen: bool) {
        let inner = &self.inner;
        inner.logging_out.set(true);
        self.stop_restarts();

        // Applications belong to the runtime, so it is asked to quit them;
        // then what the session started itself is closed.
        let bus = bus::session();
        if !bus.as_ref().is_some_and(runtime::quit_all) {
            let running = bus.as_ref().map(runtime::running_applications).unwrap_or_default();
            if let Some(bus) = bus.as_ref() {
                for application_id in running {
                    runtime::quit_application(bus, &application_id);
                }
            }
        }
        // The runtime also has the user manager stop every application's
        // scope. The compositor goes once they are gone, or after a moment:
        // an application still shutting down must not lose its display first.
        inner.applications_deadline.set(Instant::now() + Duration::from_secs(3));
        let weak = self.weak();
        inner.applications_poll.set_callback(move || {
            if let Some(manager) = upgrade(&weak) {
                manager.finish_ending(behind_login_screen);
            }
        });
        self.finish_ending(behind_login_screen);
    }

    // The rest of the ending once the applications are gone or their time
    // is over: the compositor outlives them.
    fn finish_ending(&self, behind_login_screen: bool) {
        let inner = &self.inner;
        let bus = bus::session();
        let Some(bus) = bus.filter(|_| Instant::now() < inner.applications_deadline.get()) else {
            self.stop_session_processes(behind_login_screen);
            return;
        };
        let weak = self.weak();
        let call = task::spawn(async move {
            let units = calls::application_units(&bus).await;
            let Some(manager) = upgrade(&weak) else { return };
            // Without an answer the session ends as it always did.
            if units.is_some_and(|units| !units.is_empty()) {
                manager.inner.applications_poll.start(Duration::from_millis(100));
                return;
            }
            manager.stop_session_processes(behind_login_screen);
        });
        *inner.applications_call.borrow_mut() = Some(call);
    }

    fn stop_session_processes(&self, behind_login_screen: bool) {
        let inner = &self.inner;
        inner.shell_process.stop();
        self.stop_processes();

        // The kernel takes the compositor's cursor down with it; behind the
        // login screen it stays until that one's own replaces it.
        let weak = self.weak();
        inner.exit_timer.set_callback(move || {
            let Some(manager) = upgrade(&weak) else { return };
            manager.inner.compositor.stop();
            manager.inner.event_loop.quit(0);
        });
        inner.exit_timer.start(Duration::from_millis(if behind_login_screen { 1000 } else { 0 }));
    }

    fn stop_shell_and_daemons(&self) {
        let inner = &self.inner;
        inner.logging_out.set(true);
        self.stop_restarts();
        inner.shell_process.stop();
        self.stop_processes();
    }

    fn stop_processes(&self) {
        let processes: Vec<Rc<Process>> = self.inner.core_processes.borrow().values().cloned().collect();
        for process in processes {
            if !process.is_running() {
                continue;
            }
            process.terminate();
            if !process.wait_for_finished(Duration::from_millis(2000)) {
                process.kill();
            }
        }
    }

    pub fn start_desktop_process(&self) {
        let inner = &self.inner;
        if !inner.compositor_ready.get() || inner.desktop_started.get() {
            return;
        }
        inner.desktop_started.set(true);

        // Before the file manager, which reads the folders once.
        user_directories::ensure(paths::home(), &paths::config_home());
        // Resident, so every file manager window and dialog of the session,
        // the dock's included, opens from one warm process; it draws the
        // desktop on the trusted connection.
        self.start_shell();
        // Without it every administrator prompt fails, so it is restarted as
        // the core processes are.
        self.start_core_process("danphe-polkit-agent", &[]);

        self.inner.autostart_timer.start(Duration::from_millis(100));
    }

    fn start_daemon_process(&self) {
        // The application runtime owns every application start, so it has
        // to be up before anything that may want to launch one.
        self.start_core_process("danphe-appruntime", &[]);
        self.start_core_process("danphe-services", &[]);
    }

    // Started once and restarted by the same bounded rule as the shell.
    fn start_core_process(&self, program: &str, arguments: &[String]) {
        let inner = &self.inner;
        if inner.logging_out.get() {
            return;
        }
        let existing = inner.core_processes.borrow().get(program).cloned();
        let process = match existing {
            Some(process) => process,
            None => {
                let process = Rc::new(Process::new());
                let (weak, name, again) = (self.weak(), program.to_owned(), arguments.to_vec());
                let restart = Rc::new(RestartPolicy::new(program, move || {
                    if let Some(manager) = upgrade(&weak) {
                        manager.start_core_process(&name, &again);
                    }
                }));
                let policy = restart.clone();
                process.set_on_finished(move |code, crashed| policy.exited(code, crashed));
                inner.core_processes.borrow_mut().insert(program.to_owned(), process.clone());
                inner.restart_policies.borrow_mut().insert(program.to_owned(), restart);
                process
            }
        };
        if process.is_running() {
            return;
        }
        let Some(restart) = inner.restart_policies.borrow().get(program).cloned() else { return };
        restart.started();
        if !start_with_own_journal_stream(&process, program, arguments) {
            warning!("Failed to start", program);
            restart.exited(-1, false);
        }
    }

    fn stop_restarts(&self) {
        self.inner.shell_restart.stop();
        let policies: Vec<Rc<RestartPolicy>> = self.inner.restart_policies.borrow().values().cloned().collect();
        for policy in policies {
            policy.stop();
        }
    }

    fn load_autostart_process(&self) {
        // The user's folder first, then the system's.
        let mut folders: Vec<String> = Vec::new();
        for directory in [paths::config_home(), "/etc/xdg".to_owned()] {
            let path = format!("{directory}/autostart");
            if Path::new(&path).is_dir() && !folders.contains(&path) {
                folders.push(path);
            }
        }
        let desktops: Vec<String> = environment_value("XDG_CURRENT_DESKTOP", "Danphe")
            .split(':')
            .filter(|desktop| !desktop.is_empty())
            .map(str::to_owned)
            .collect();
        let commands = autostart_entries(&folders, &desktops);

        // Autostart entries are applications: the runtime starts them, and
        // keeps them quittable like any other.
        let bus = bus::session();
        for exec in commands {
            let mut command = split_command(&exec);
            // They take no files, so their field codes expand to nothing
            // rather than to a literal "%U".
            command.retain(|argument| !(argument.len() == 2 && argument.starts_with('%')));
            if command.is_empty() {
                continue;
            }
            if is_started_by_session(paths::file_name(&command[0])) {
                continue;
            }
            runtime::launch_command(bus.as_ref(), &command, "", "");
        }
    }

    /// What the session's end leaves to do, the part the program's exit
    /// has: the file manager, the core processes and the compositor stop.
    pub fn shutdown(&self) {
        self.stop_shell_and_daemons();
        self.inner.compositor.stop();
    }
}

impl Default for ProcessManager {
    fn default() -> Self {
        Self::new()
    }
}

fn upgrade(weak: &Weak<Inner>) -> Option<ProcessManager> {
    weak.upgrade().map(|inner| ProcessManager { inner })
}
