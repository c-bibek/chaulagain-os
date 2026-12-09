// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The session as the login screen starts it: it serves org.danphe.Session,
//! sets up the environment everything after it inherits, hands it to the
//! bus's activation services, and shortly after starts the compositor.

use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

use danphe_base::event_loop::{READABLE, WatchId};
use danphe_base::{EventLoop, i18n, paths};
use danphe_core_common::{language, process_environment};
use zbus::fdo::RequestNameFlags;
use zbus::connection;

use crate::process::Process;
use crate::process_manager::{Ending, ProcessManager};
use crate::service::{Action, SessionInterface};
use crate::session_language::set_process_locale;
use crate::task::{Task, block_on};
use crate::timer::Timer;
use crate::{bus, calls, command_line, journal, power, session_language, warning};

pub const BUS_NAME: &str = "org.danphe.Session";
pub const OBJECT_PATH: &str = "/Session";

thread_local! {
    // The session, for the bus's calls, which arrive on its connection's
    // thread and are run on the main loop.
    static APPLICATION: RefCell<Option<Rc<Application>>> = const { RefCell::new(None) };
}

fn set_variable(name: impl AsRef<OsStr>, value: impl AsRef<OsStr>) {
    // SAFETY: the session changes its environment on its main thread, and
    // here before it starts other threads but the bus's, which don't read it.
    unsafe { std::env::set_var(name, value) };
}

fn unset_variable(name: &str) {
    // SAFETY: as above.
    unsafe { std::env::remove_var(name) };
}

fn is_shell_variable(name: &str) -> bool {
    name == "_" || name.starts_with("SHLVL")
}

// Variables of one session only.
fn is_session_variable(name: &str) -> bool {
    matches!(name, "DISPLAY" | "XAUTHORITY" | "WAYLAND_DISPLAY" | "WAYLAND_SOCKET") || name.starts_with("XDG_")
}

fn is_input_method_module_variable(name: &str) -> bool {
    name == "GTK_IM_MODULE" || name == "QT_IM_MODULE"
}

fn is_empty_variable(name: &str) -> bool {
    std::env::var_os(name).is_none_or(|value| value.is_empty())
}

fn set_changed_variable(name: &str, value: &str) {
    if std::env::var_os(name).is_none_or(|current| current != value) {
        set_variable(name, value);
    }
}

// The write end of the pair the signal handler wakes the loop through.
static TERMINATION_SOCKET: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_termination_signal(_: libc::c_int) {
    // SAFETY: async-signal-safe calls; errno is put back as it was.
    unsafe {
        let saved = *libc::__errno_location();
        let byte = 1u8;
        libc::write(TERMINATION_SOCKET.load(Ordering::Relaxed), (&byte as *const u8).cast(), 1);
        *libc::__errno_location() = saved;
    }
}

// A call of org.danphe.Session, on the main loop.
fn run_action(action: Action) -> bool {
    let Some(application) = APPLICATION.with(|slot| slot.borrow().clone()) else { return false };
    match action {
        Action::Logout => application.logout(),
        Action::Reboot => application.reboot(),
        Action::PowerOff => application.power_off(),
        Action::Suspend => return application.suspend(),
        Action::StartDesktopProcess => application.start_desktop_process(),
    }
    false
}

pub struct Application {
    event_loop: EventLoop,
    process_manager: ProcessManager,
    language: RefCell<Option<Task>>,
    start_timer: Timer,
    termination_watch: Cell<Option<WatchId>>,
}

impl Application {
    pub fn new(event_loop: &EventLoop) -> Rc<Application> {
        let application = Rc::new(Application {
            event_loop: event_loop.clone(),
            process_manager: ProcessManager::new(),
            language: RefCell::new(None),
            start_timer: Timer::new(),
            termination_watch: Cell::new(None),
        });
        APPLICATION.with(|slot| *slot.borrow_mut() = Some(application.clone()));

        application.end_session_on_termination_signals();
        // On the bus first, as the session that is starting.
        application.export_session();
        command_line::process();

        create_config_directory();
        init_language();
        init_environments();
        if !application.sync_dbus_environment() {
            warning!("Could not sync environment to dbus.");
        }

        // systemd's environment comes in only after ours reached the bus; the
        // other order applies LANG and LC_* in the wrong order.
        unset_variable("LC_ALL");
        import_systemd_environment();
        // The language the session runs in is known only now.
        set_process_locale();
        i18n::set_domain("danphe-core");

        let manager = application.process_manager.clone();
        application.start_timer.set_callback(move || manager.start());
        application.start_timer.start(Duration::from_millis(100));
        application
    }

    fn logout(&self) {
        self.process_manager.logout();
    }

    fn reboot(&self) {
        let event_loop = self.event_loop.clone();
        self.process_manager.end_after_applications(Ending::Restart, move || {
            let rebooting = power::reboot();
            if rebooting {
                event_loop.quit(0);
            }
            rebooting
        });
    }

    fn power_off(&self) {
        let event_loop = self.event_loop.clone();
        self.process_manager.end_after_applications(Ending::Shutdown, move || {
            let powering_off = power::power_off();
            if powering_off {
                event_loop.quit(0);
            }
            powering_off
        });
    }

    fn suspend(&self) -> bool {
        power::suspend()
    }

    fn start_desktop_process(&self) {
        self.process_manager.start_desktop_process();
    }

    fn export_session(&self) {
        let interface = SessionInterface::new(self.event_loop.handle(), run_action);
        let built = block_on(async {
            connection::Builder::session()?.serve_at(OBJECT_PATH, interface)?.build().await
        });
        let Ok(connection) = built else { return };
        bus::set_session(connection.clone());
        // Without queueing; another owner keeps it.
        let _ = block_on(connection.request_name_with_flags(BUS_NAME, RequestNameFlags::DoNotQueue.into()));
        *self.language.borrow_mut() = Some(session_language::follow(connection));
    }

    // danphe-dm and systemd end a session with SIGTERM; dying of it would
    // leave the compositor and the services holding the Wayland socket
    // against the next login. A handler, unlike signalfd's blocked mask, is
    // not inherited by the programs the session starts.
    fn end_session_on_termination_signals(&self) {
        let mut pair: [RawFd; 2] = [-1, -1];
        // SAFETY: a two-descriptor array; the pair stays open for good.
        let made = unsafe {
            libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK, 0, pair.as_mut_ptr())
        } == 0;
        if !made {
            warning!("Cannot handle termination signals");
            return;
        }
        TERMINATION_SOCKET.store(pair[1], Ordering::Relaxed);
        let (event_loop, manager) = (self.event_loop.clone(), self.process_manager.clone());
        let watched = Rc::new(Cell::new(None));
        let watch = {
            let watched = watched.clone();
            self.event_loop.watch(pair[0], READABLE, move |_| {
                if let Some(id) = watched.take() {
                    event_loop.unwatch(id);
                }
                APPLICATION.with(|slot| {
                    if let Some(application) = slot.borrow().as_ref() {
                        application.termination_watch.set(None);
                    }
                });
                manager.end_session(false);
            })
        };
        if let Ok(id) = watch {
            watched.set(Some(id));
            self.termination_watch.set(Some(id));
        }
        // SAFETY: a handler that only writes to the pair; no signal blocked
        // while it runs but its own.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_termination_signal as libc::sighandler_t;
            libc::sigemptyset(&mut action.sa_mask);
            action.sa_flags = libc::SA_RESTART;
            for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
                libc::sigaction(signal, &action, std::ptr::null_mut());
            }
        }
    }

    fn sync_dbus_environment(&self) -> bool {
        let mut exit_code = 0;
        // Every variable is set now: the bus's activation environment gets them.
        if !paths::find_executable("dbus-update-activation-environment").is_empty() {
            exit_code = run_sync("dbus-update-activation-environment", &["--systemd", "--all"]);
        }
        // --all only adds variables, so values an earlier login exported
        // stay in systemd.
        let systemctl = paths::find_executable("systemctl");
        if !systemctl.is_empty() {
            run_sync(&systemctl, &["--user", "unset-environment", "GTK_IM_MODULE", "QT_IM_MODULE", "LC_ALL"]);
        }
        exit_code == 0
    }

    /// What the session's end leaves to do once its loop is over.
    pub fn shutdown(&self) {
        self.process_manager.shutdown();
        if let Some(id) = self.termination_watch.take() {
            self.event_loop.unwatch(id);
        }
        self.start_timer.stop();
        self.language.borrow_mut().take();
    }
}

// A program run to its end, its output the session's; its exit code, or
// 255 when it cannot be started.
fn run_sync(program: &str, arguments: &[&str]) -> i32 {
    let process = Process::new();
    let exit_code = Rc::new(Cell::new(0));
    let code = exit_code.clone();
    process.set_on_finished(move |status, _| code.set(status));
    let arguments: Vec<String> = arguments.iter().map(|argument| (*argument).to_owned()).collect();
    if !process.start(program, &arguments) {
        warning!(program, "could not be started");
        return 255;
    }
    process.wait_for_finished(Duration::from_secs(24 * 3600));
    let exit_code = exit_code.get();
    if exit_code != 0 {
        warning!(program, arguments.join(" "), "exited with code", exit_code);
    }
    exit_code
}

fn create_config_directory() {
    let config = paths::config_home();
    let _ = std::fs::create_dir_all(&config);
    if !Path::new(&config).is_dir() {
        warning!("Could not create config directory XDG_CONFIG_HOME: ", config);
    }
}

// The person's languages, as every application gets them.
fn init_language() {
    let mut environment = process_environment();
    language::apply(&mut environment);
    for (name, value) in &environment {
        let bytes = name.as_bytes();
        if bytes == b"LANG" || bytes == b"LANGUAGE" || bytes.starts_with(b"LC_") {
            set_variable(name, value);
        }
    }
    // An empty value clears LC_ALL in a bus daemon that already runs.
    set_variable("LC_ALL", "");
}

fn init_environments() {
    let home = paths::home();
    for (name, value) in [
        ("XDG_DATA_HOME", format!("{home}/.local/share")),
        ("XDG_DESKTOP_DIR", format!("{home}/Desktop")),
        ("XDG_CONFIG_HOME", format!("{home}/.config")),
        ("XDG_CACHE_HOME", format!("{home}/.cache")),
        ("XDG_DATA_DIRS", "/usr/local/share/:/usr/share/".to_owned()),
        ("XDG_CONFIG_DIRS", "/etc/xdg".to_owned()),
    ] {
        if is_empty_variable(name) {
            set_variable(name, value);
        }
    }

    set_variable("DESKTOP_SESSION", "Danphe");
    set_variable("XDG_CURRENT_DESKTOP", "Danphe");
    set_variable("XDG_SESSION_DESKTOP", "Danphe");

    // The settings library's plain-text store: danphe-services writes the
    // appearance keys to ~/.config/glib-2.0/settings/keyfile, and no
    // settings daemon is needed.
    set_variable("GSETTINGS_BACKEND", "keyfile");

    // For applications of the other common toolkit.
    if is_empty_variable("WAYLAND_DISPLAY") {
        set_variable("WAYLAND_DISPLAY", "danphe-0");
    }
    set_variable("QT_QPA_PLATFORMTHEME", "danphe");
    set_variable("QT_QPA_UPDATE_IDLE_TIME", "10");

    // An /etc/profile.d script of the input method framework exports these
    // for Wayland sessions too; they would bypass the compositor's text
    // input. XMODIFIERS stays for Xwayland's clients.
    unset_variable("GTK_IM_MODULE");
    unset_variable("QT_IM_MODULE");
}

// The user manager's environment, which ~/.config/environment.d feeds,
// over the session's own: what the session itself sets stays.
fn import_systemd_environment() {
    let Some(bus) = bus::session() else { return };
    let Some(environment) = block_on(calls::systemd_environment(&bus)) else { return };
    for entry in environment {
        let Some(equals) = entry.find('=').filter(|&at| at > 0) else { continue };
        let name = &entry[..equals];
        if is_shell_variable(name) || is_session_variable(name) || is_input_method_module_variable(name) || name == "LC_ALL" {
            continue;
        }
        set_changed_variable(name, &entry[equals + 1..]);
    }
}

/// Runs the session until it ends; its exit code.
pub fn run() -> i32 {
    journal::use_own_journal_stream("danphe-session");
    let event_loop = match EventLoop::new() {
        Ok(event_loop) => event_loop,
        Err(_) => return 1,
    };
    let application = Application::new(&event_loop);
    let exit_code = event_loop.run();
    APPLICATION.with(|slot| slot.borrow_mut().take());
    application.shutdown();
    drop(application);
    bus::close();
    drop(event_loop);
    exit_code
}
