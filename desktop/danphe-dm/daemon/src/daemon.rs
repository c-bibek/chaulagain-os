// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The display manager: the login screen and the session each on a VT of
//! their own, one danphe-dm-helper for each, and the switch between them.
//!
//! The login screen is the compositor in its login mode, run by a helper
//! as the login screen's user through PAM's danphe-dm-greeter service; it
//! speaks its login protocol on GREETD_SOCK. A login it asks for runs in a
//! helper of its own through PAM's danphe-dm service, and becomes the
//! session once started. When the session ends, or asks through
//! SwitchToGreeter, the login screen comes back.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::os::fd::OwnedFd;
use std::os::unix::fs::OpenOptionsExt;
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::event_loop::TimerId;
use danphe_base::i18n::tr;
use danphe_base::paths;
use danphe_dm_wire::Json;

use crate::backgrounds::Backgrounds;
use crate::bus::{self, Call, Request, SystemBus};
use crate::config::Config;
use crate::greeter_server::{self, GreeterServer};
use crate::helper_process::{HELPER_PATH, HelperProcess};
use crate::process;
use crate::sessions::{self, SessionEntry};
use crate::state::State;
use crate::terminal::{SystemTerminal, Terminal};
use crate::users;

/// The wrapper every session runs through, for the login shell's profile.
pub const SESSION_WRAPPER: &str = "/usr/libexec/danphe-dm-session";

// How long the login screen or a session may take to open its display.
const CONTROL_TIMEOUT_MS: u64 = 10000;
const CONTROL_POLL_MS: u64 = 20;

// How long the login screen outlives the switch to a session: the kernel
// takes its cursor down with it, and the session's replaces it once its
// displays settle.
const GREETER_LINGER: Duration = Duration::from_millis(3000);

// How long an automatic login's session has to stay on screen to be logged
// in again when it ends; one that cannot start falls back to the login screen.
const RELOGIN_AFTER: Duration = Duration::from_millis(5000);

const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";
const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const FAILED: &str = "org.freedesktop.DBus.Error.Failed";

/// What the daemon runs on: its helper, the session wrapper, the VTs and
/// logind, and the system bus. The tests put in their own.
pub struct Platform {
    pub helper_program: String,
    pub session_wrapper: String,
    pub terminal: Rc<dyn Terminal>,
    pub bus: Rc<SystemBus>,
}

impl Platform {
    /// The installed programs, the machine's VTs and the system bus.
    pub fn system() -> Platform {
        let bus = SystemBus::new();
        Platform {
            helper_program: HELPER_PATH.to_owned(),
            session_wrapper: SESSION_WRAPPER.to_owned(),
            terminal: Rc::new(SystemTerminal::new(bus.clone())),
            bus,
        }
    }
}

#[derive(Clone)]
struct PendingStart {
    command: Vec<Vec<u8>>,
    environment: Vec<Vec<u8>>,
    autologin: bool,
}

type Slot = RefCell<Option<Rc<HelperProcess>>>;

// Whether the slot holds the helper `helper` points to.
fn holds(slot: &Slot, helper: &Weak<HelperProcess>) -> bool {
    slot.borrow().as_ref().is_some_and(|current| std::ptr::eq(Rc::as_ptr(current), helper.as_ptr()))
}

fn bytes(strings: impl IntoIterator<Item = String>) -> Vec<Vec<u8>> {
    strings.into_iter().map(String::into_bytes).collect()
}

// Plymouth gives up the display with its splash left on screen.
fn boot_splash_running() -> bool {
    let plymouth = paths::find_executable("plymouth");
    !plymouth.is_empty() && process::execute(&plymouth, &["--ping"]) == 0
}

struct Inner {
    this: Weak<Inner>,
    event_loop: EventLoop,
    config: Config,
    platform: Platform,
    state: State,
    backgrounds: Backgrounds,
    server: GreeterServer,
    receiver: RefCell<Option<(u64, Rc<dyn Fn(Call)>)>>,
    greeter: Slot,
    login: Slot,
    session: Slot,
    // Helpers end in their own callbacks; they are dropped on a later turn.
    released: RefCell<Vec<Rc<HelperProcess>>>,
    pending_start: RefCell<Option<PendingStart>>,
    switch_requests: RefCell<Vec<Call>>,
    greeter_restart: Cell<Option<TimerId>>,
    greeter_failures: Cell<i32>,
    greeter_expected: Cell<bool>,
    // The login screen has handed a login over and cannot take another.
    greeter_spent: Cell<bool>,
    restart_greeter: Cell<bool>,
    // The automatic login's session stayed up long enough to log in again
    // once it ends.
    relogin: Cell<bool>,
    boot_splash: Cell<bool>,
    stopping: Cell<bool>,
    shut_down: Cell<bool>,
}

/// The display manager; it stops everything it started when it goes.
pub struct Daemon {
    inner: Rc<Inner>,
}

impl Daemon {
    pub fn new(event_loop: &EventLoop, config: Config, platform: Platform) -> Daemon {
        let inner = Rc::new_cyclic(|this: &Weak<Inner>| Inner {
            this: this.clone(),
            event_loop: event_loop.clone(),
            state: State::new(&config.state_path),
            backgrounds: Backgrounds::new(&config.background_directory),
            server: GreeterServer::new(event_loop),
            config,
            platform,
            receiver: RefCell::new(None),
            greeter: RefCell::new(None),
            login: RefCell::new(None),
            session: RefCell::new(None),
            released: RefCell::new(Vec::new()),
            pending_start: RefCell::new(None),
            switch_requests: RefCell::new(Vec::new()),
            greeter_restart: Cell::new(None),
            greeter_failures: Cell::new(0),
            greeter_expected: Cell::new(false),
            greeter_spent: Cell::new(false),
            restart_greeter: Cell::new(false),
            relogin: Cell::new(false),
            boot_splash: Cell::new(false),
            stopping: Cell::new(false),
            shut_down: Cell::new(false),
        });

        let server = &inner.server;
        let this = inner.this.clone();
        server.set_on_create_session(move |username| {
            if let Some(this) = this.upgrade() {
                this.create_session(username);
            }
        });
        let this = inner.this.clone();
        server.set_on_post_auth_message_response(move |response| {
            if let Some(this) = this.upgrade() {
                this.post_auth_message_response(response);
            }
        });
        let this = inner.this.clone();
        server.set_on_start_session(move |command, environment, session| {
            if let Some(this) = this.upgrade() {
                this.start_session(command, environment, &session);
            }
        });
        let this = inner.this.clone();
        server.set_on_cancel_session(move || {
            if let Some(this) = this.upgrade() {
                this.cancel_session();
            }
        });
        let this = inner.this.clone();
        server.set_on_disconnected(move || {
            if let Some(this) = this.upgrade() {
                this.release(&this.login);
            }
        });
        Daemon { inner }
    }

    /// Opens the login screen's socket and the bus service, then logs the
    /// configured user in or shows the login screen; false when it cannot
    /// run at all.
    pub fn start(&self) -> bool {
        self.inner.start()
    }

    /// Ends the login, the session and the login screen, as when the
    /// daemon stops; dropping the daemon does the same.
    pub fn shut_down(&self) {
        self.inner.shut_down();
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.inner.shut_down();
    }
}

impl Inner {
    fn start(&self) -> bool {
        let Some(greeter) = users::uid_of(self.config.greeter_user.as_bytes()) else {
            critical!("No login screen user {}", self.config.greeter_user);
            return false;
        };

        let _ = std::fs::create_dir_all(&self.config.runtime_directory);
        let socket = format!("{}/greeter.sock", self.config.runtime_directory);
        if !self.server.listen(&socket, greeter) {
            critical!("Cannot listen on {socket}");
            return false;
        }

        let this = self.this.clone();
        let receiver: Rc<dyn Fn(Call)> = Rc::new(move |call| {
            if let Some(this) = this.upgrade() {
                this.bus_call(call);
            }
        });
        let id = bus::add_receiver(&receiver);
        *self.receiver.borrow_mut() = Some((id, receiver));
        if !self.platform.bus.serve(self.event_loop.handle(), id) {
            warning!("Cannot register org.danphe.DisplayManager; sessions will end on screen");
        }

        if boot_splash_running() {
            self.boot_splash.set(true);
            process::execute("plymouth", &["deactivate"]);
        }

        self.backgrounds.remove_stale();

        // A run that ended mid-login may have left it in KD_GRAPHICS with nobody on it.
        self.platform.terminal.restore_text_mode(self.config.session_vt);
        if !self.autologin() {
            self.start_greeter();
        }
        true
    }

    fn shut_down(&self) {
        if self.shut_down.replace(true) {
            return;
        }
        self.stopping.set(true);
        self.reply_switch_requests(false);

        // Each waits for its helper's bounded stop, the session's ending with PAM's close.
        for slot in [&self.login, &self.session, &self.greeter] {
            let helper = slot.borrow_mut().take();
            drop(helper);
        }
        let released = std::mem::take(&mut *self.released.borrow_mut());
        drop(released);

        self.platform.terminal.restore_text_mode(self.config.session_vt);
        self.platform.terminal.restore_text_mode(self.config.greeter_vt);

        if let Some(id) = self.greeter_restart.take() {
            self.event_loop.stop_timer(id);
        }
        if let Some((id, _)) = self.receiver.borrow_mut().take() {
            bus::remove_receiver(id);
        }
    }

    fn weak(&self) -> Weak<Inner> {
        self.this.clone()
    }

    // The helper goes on a later turn: it may be in its own callback now.
    fn release(&self, slot: &Slot) {
        let Some(helper) = slot.borrow_mut().take() else { return };
        helper.disconnect();
        let pointer = Rc::as_ptr(&helper);
        self.released.borrow_mut().push(helper);
        let this = self.weak();
        self.event_loop.post(move || {
            let Some(this) = this.upgrade() else { return };
            let gone: Vec<Rc<HelperProcess>> = {
                let mut released = this.released.borrow_mut();
                let (gone, kept) = std::mem::take(&mut *released).into_iter().partition(|h| Rc::as_ptr(h) == pointer);
                *released = kept;
                gone
            };
            drop(gone);
        });
    }

    /// Starts the configured user's session without the login screen, the
    /// first time this boot; false when there is none to start.
    fn autologin(&self) -> bool {
        if self.config.autologin_user.is_empty() {
            return false;
        }
        // The runtime folder is emptied at boot, so a restarted daemon shows
        // the login screen instead of logging in again.
        let marker = format!("{}/autologin", self.config.runtime_directory);
        let created = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&marker);
        if created.is_err() {
            return false;
        }
        drop(created);
        self.start_autologin()
    }

    // The same, without the once-per-boot check.
    fn start_autologin(&self) -> bool {
        let id = if self.config.autologin_session.is_empty() {
            self.config.default_session.clone()
        } else {
            self.config.autologin_session.clone()
        };
        let Some(entry) = sessions::find_session(&self.config.session_directories, &id) else {
            warning!("No session {id} to log in to automatically");
            return false;
        };

        let mut command = vec![self.platform.session_wrapper.clone().into_bytes()];
        command.extend(bytes(entry.exec.clone()));
        let start = PendingStart {
            command,
            environment: bytes(sessions::session_environment(&entry, self.config.session_vt)),
            autologin: true,
        };

        let login = HelperProcess::new(&self.event_loop, &self.platform.helper_program);
        *self.login.borrow_mut() = Some(login.clone());
        let me = Rc::downgrade(&login);

        let this = self.weak();
        login.set_on_authenticated(move || {
            let Some(this) = this.upgrade() else { return };
            let user = this.login.borrow().as_ref().map(|login| login.user()).unwrap_or_default();
            this.state.remember(&String::from_utf8_lossy(&user), &id);
            this.launch_session(start.clone());
        });
        let (this, helper) = (self.weak(), me.clone());
        login.set_on_failed(move |_, message| {
            let Some(this) = this.upgrade() else { return };
            warning!("Automatic login: {message}");
            if holds(&this.login, &helper) {
                this.release(&this.login);
                this.start_greeter();
            }
        });
        let (this, helper) = (self.weak(), me);
        login.set_on_finished(move || {
            let Some(this) = this.upgrade() else { return };
            if holds(&this.login, &helper) {
                this.release(&this.login);
                this.start_greeter();
            }
        });

        login.login(&self.config.session_service, self.config.autologin_user.as_bytes(), false, self.config.session_vt);
        true
    }

    fn start_greeter(&self) {
        if self.greeter.borrow().is_some() || self.stopping.get() {
            return;
        }

        // Until the compositor draws, VT1 keeps the previous frame, not the console.
        self.platform.terminal.set_graphics_mode(self.config.greeter_vt);
        self.greeter_expected.set(false);
        self.greeter_spent.set(false);

        let greeter = HelperProcess::new(&self.event_loop, &self.platform.helper_program);
        *self.greeter.borrow_mut() = Some(greeter.clone());
        let this = self.weak();
        greeter.set_on_authenticated(move || {
            let Some(this) = this.upgrade() else { return };
            let greeter = this.greeter.borrow().clone();
            if let Some(greeter) = greeter {
                let environment = sessions::greeter_environment(this.config.greeter_vt, &this.server.path());
                greeter.start(&this.config.greeter_command, &environment);
            }
        });
        let this = self.weak();
        greeter.set_on_started(move |_| {
            let Some(this) = this.upgrade() else { return };
            if this.boot_splash.replace(false) {
                process::start_detached("plymouth", &["quit", "--retain-splash"]);
            }
            this.show_greeter();
        });
        greeter.set_on_failed(|_, message| warning!("Login screen: {message}"));
        let this = self.weak();
        greeter.set_on_finished(move || {
            if let Some(this) = this.upgrade() {
                this.on_greeter_finished();
            }
        });

        greeter.login(&self.config.greeter_service, self.config.greeter_user.as_bytes(), false, self.config.greeter_vt);
    }

    fn show_greeter(&self) {
        let Some(greeter) = self.greeter.borrow().clone() else { return };
        if !greeter.has_started() {
            return;
        }

        // Started on the VT in front, as at boot, the login screen is active already.
        if self.platform.terminal.active_vt() == self.config.greeter_vt {
            self.reply_switch_requests(true);
            return;
        }

        let (this, me) = (self.weak(), Rc::downgrade(&greeter));
        self.when_controlled(&greeter, self.config.greeter_vt, move |controlled| {
            let Some(this) = this.upgrade() else { return };
            if !holds(&this.greeter, &me) {
                return;
            }
            let Some(greeter) = me.upgrade() else { return };
            if controlled && this.platform.terminal.activate_session(&greeter.session_id()) {
                this.reply_switch_requests(true);
                return;
            }
            // Never switch to a VT nobody took; restart the login screen instead.
            warning!("Cannot switch to the login screen on VT {}", this.config.greeter_vt);
            greeter.terminate();
        });
    }

    fn stop_greeter(&self) {
        self.greeter_expected.set(true);
        let greeter = self.greeter.borrow().clone();
        if let Some(greeter) = greeter {
            greeter.terminate();
        }
    }

    fn return_to_greeter(&self) {
        let greeter = self.greeter.borrow().clone();
        match greeter {
            // A login screen that already handed a login over is replaced, not shown.
            Some(_) if self.greeter_spent.get() => {
                self.restart_greeter.set(true);
                self.stop_greeter();
            }
            Some(_) => self.show_greeter(),
            None => self.start_greeter(),
        }
    }

    fn on_greeter_finished(&self) {
        self.release(&self.greeter);
        self.platform.terminal.restore_text_mode(self.config.greeter_vt);
        if self.stopping.get() {
            return;
        }

        if self.restart_greeter.replace(false) {
            self.start_greeter();
            return;
        }

        if self.greeter_expected.get() {
            self.greeter_failures.set(0);
            return;
        }

        // Restart a login screen that died, with backoff, unless a session is up.
        self.reply_switch_requests(false);
        if self.session.borrow().is_some() {
            return;
        }

        self.greeter_failures.set(self.greeter_failures.get() + 1);
        let delay = Duration::from_millis(self.greeter_failures.get().min(5) as u64 * 1000);
        let restarted = self.greeter_restart.get().is_some_and(|id| self.event_loop.restart_timer(id, delay));
        if !restarted {
            let this = self.weak();
            let id = self.event_loop.start_timer(delay, false, move || {
                if let Some(this) = this.upgrade() {
                    this.greeter_restart.set(None);
                    this.start_greeter();
                }
            });
            self.greeter_restart.set(Some(id));
        }
    }

    fn reply_switch_requests(&self, switched: bool) {
        let requests = std::mem::take(&mut *self.switch_requests.borrow_mut());
        for request in requests {
            if switched {
                request.reply();
            } else {
                request.reply_error(FAILED, "The login screen is not up");
            }
        }
    }

    fn bus_call(&self, mut call: Call) {
        match std::mem::replace(&mut call.request, Request::SwitchToGreeter) {
            Request::SwitchToGreeter => self.switch_to_greeter(call),
            Request::SetBackgroundPicture(file) => self.set_background_picture(call, file),
            Request::SetBackgroundColor(color) => self.set_background_color(call, &color),
            Request::SetLanguage(environment) => self.set_language(call, &environment),
        }
    }

    fn caller_uid(&self, call: &Call) -> Option<u32> {
        call.sender().and_then(|sender| self.platform.bus.caller_uid(&sender))
    }

    // org.danphe.DisplayManager.SwitchToGreeter: called by the session before
    // it ends; answered once the login screen is up.
    fn switch_to_greeter(&self, call: Call) {
        // A caller that is gone before it is looked up is refused, not taken for root.
        let caller = self.caller_uid(&call);
        let session = self.session.borrow().clone();
        let owner = session.and_then(|session| users::uid_of(&session.user()));
        let allowed = match caller {
            None => false,
            Some(0) => true,
            Some(caller) => owner == Some(caller),
        };
        if !allowed {
            call.reply_error(ACCESS_DENIED, "Only the session's own user can end it");
            return;
        }
        self.switch_requests.borrow_mut().push(call);
        self.return_to_greeter();
    }

    // The calling user's name; none, with the call refused, when it cannot be told.
    fn caller_name(&self, call: &Call) -> Option<String> {
        let name = self.caller_uid(call).and_then(users::name_of);
        match name {
            Some(name) if name != self.config.greeter_user => Some(name),
            _ => {
                call.reply_error(ACCESS_DENIED, "The caller is not a user who logs in");
                None
            }
        }
    }

    // SetBackgroundPicture and SetBackgroundColor: the caller's own desktop
    // background, for the login screen to show.
    fn set_background_picture(&self, call: Call, file: OwnedFd) {
        let Some(user) = self.caller_name(&call) else { return };
        self.backgrounds.set_picture(&user, file, move |copied| {
            if copied {
                call.reply();
            } else {
                call.reply_error(INVALID_ARGS, "The picture cannot be copied");
            }
        });
    }

    fn set_background_color(&self, call: Call, color: &str) {
        let Some(user) = self.caller_name(&call) else { return };
        if self.backgrounds.set_color(&user, color) {
            call.reply();
        } else {
            call.reply_error(INVALID_ARGS, "Not a colour that can be stored");
        }
    }

    // SetLanguage: the caller's locale environment, for the login screen to follow.
    fn set_language(&self, call: Call, environment: &BTreeMap<String, String>) {
        let Some(user) = self.caller_name(&call) else { return };
        if self.backgrounds.set_language(&user, environment) {
            call.reply();
        } else {
            call.reply_error(INVALID_ARGS, "Not a language environment that can be stored");
        }
    }

    fn create_session(&self, username: &[u8]) {
        self.release(&self.login);
        // A start still waiting for the previous session went with the login it was for.
        self.pending_start.borrow_mut().take();

        let login = HelperProcess::new(&self.event_loop, &self.platform.helper_program);
        *self.login.borrow_mut() = Some(login.clone());
        let me = Rc::downgrade(&login);

        let this = self.weak();
        login.set_on_question(move |style, text| {
            if let Some(this) = this.upgrade() {
                this.server.respond(&greeter_server::auth_message(style, text));
            }
        });
        let this = self.weak();
        login.set_on_authenticated(move || {
            if let Some(this) = this.upgrade() {
                this.server.respond(&greeter_server::success());
            }
        });
        let (this, helper) = (self.weak(), me.clone());
        login.set_on_failed(move |authentication, message| {
            let Some(this) = this.upgrade() else { return };
            this.server.respond(&greeter_server::error(authentication, message));
            if holds(&this.login, &helper) {
                this.release(&this.login);
            }
        });
        let (this, helper) = (self.weak(), me);
        login.set_on_finished(move || {
            let Some(this) = this.upgrade() else { return };
            if holds(&this.login, &helper) {
                this.release(&this.login);
            }
        });

        login.login(&self.config.session_service, username, true, self.config.session_vt);
    }

    fn post_auth_message_response(&self, response: &Json) {
        let login = self.login.borrow().clone();
        match login {
            None => self.server.respond(&greeter_server::error(false, &tr("No session is being created"))),
            Some(login) if login.is_authenticated() => {
                self.server.respond(&greeter_server::error(false, &tr("No authentication message is pending")))
            }
            Some(login) => login.answer(response),
        }
    }

    fn start_session(&self, command: Vec<Vec<u8>>, environment: Vec<Vec<u8>>, session: &[u8]) {
        let login = self.login.borrow().clone();
        let Some(login) = login.filter(|login| login.is_authenticated()) else {
            self.server.respond(&greeter_server::error(false, &tr("Not authenticated")));
            return;
        };

        // The client's variables first: the session's own, set after, win.
        let mut start = PendingStart { command: Vec::new(), environment, autologin: false };
        let wrapper = self.platform.session_wrapper.clone().into_bytes();
        let vt = self.config.session_vt;
        if !session.is_empty() {
            let session = String::from_utf8_lossy(session).into_owned();
            let Some(entry) = sessions::find_session(&self.config.session_directories, &session) else {
                self.server.respond(&greeter_server::error(false, &tr("No such session")));
                return;
            };
            start.command.push(wrapper);
            start.command.extend(bytes(entry.exec.clone()));
            start.environment.extend(bytes(sessions::session_environment(&entry, vt)));
            self.state.remember(&String::from_utf8_lossy(&login.user()), &session);
        } else if !command.is_empty() {
            start.command.push(wrapper);
            start.command.extend(command);
            start.environment.extend(bytes(sessions::session_environment(&SessionEntry::default(), vt)));
        } else {
            self.server.respond(&greeter_server::error(false, &tr("Nothing to start")));
            return;
        }

        self.server.respond(&greeter_server::success());

        // The previous session is still ending; the next one follows on its VT.
        let current = self.session.borrow().clone();
        if let Some(current) = current {
            *self.pending_start.borrow_mut() = Some(start);
            current.terminate();
            return;
        }

        self.launch_session(start);
    }

    fn cancel_session(&self) {
        self.release(&self.login);
        self.pending_start.borrow_mut().take();
        self.server.respond(&greeter_server::success());
    }

    fn launch_session(&self, start: PendingStart) {
        let Some(session) = self.login.borrow_mut().take() else { return };

        self.platform.terminal.set_graphics_mode(self.config.session_vt);
        self.greeter_spent.set(true);

        *self.session.borrow_mut() = Some(session.clone());
        let me = Rc::downgrade(&session);
        // The login screen's start request is answered; what the session
        // reports now answers none.
        session.clear_on_question();
        session.clear_on_authenticated();
        session.set_on_failed(|_, message| warning!("Session: {message}"));
        let relogin = start.autologin && self.config.autologin_relogin;
        let this = self.weak();
        let helper = me.clone();
        session.set_on_started(move |id| {
            let Some(this) = this.upgrade() else { return };
            let Some(session) = helper.upgrade() else { return };
            let (that, me, id) = (this.weak(), helper.clone(), id.to_owned());
            this.when_controlled(&session, this.config.session_vt, move |controlled| {
                let Some(this) = that.upgrade() else { return };
                if !holds(&this.session, &me) {
                    return;
                }
                let Some(session) = me.upgrade() else { return };

                // An automatic login takes the display from the boot splash
                // itself. A deactivated plymouth never lets its VT go, and
                // once it has quit with its splash retained the VT stays in
                // KD_GRAPHICS with VT_AUTO, where the kernel ignores every
                // switch away from it.
                if controlled && this.boot_splash.replace(false) {
                    process::execute("plymouth", &["quit", "--retain-splash"]);
                    let terminal = &this.platform.terminal;
                    terminal.restore_text_mode(terminal.active_vt());
                }

                // Never switch to a VT nobody took; end the session instead.
                if !controlled || !this.platform.terminal.activate_session(&id) {
                    warning!("Cannot switch to the session on VT {} - ending it", this.config.session_vt);
                    session.terminate();
                    return;
                }

                // The timer goes with the session, so one that ends sooner is
                // not logged in again.
                if relogin {
                    let (that, me) = (this.weak(), me.clone());
                    session.start_timer(RELOGIN_AFTER, false, move || {
                        if let Some(this) = that.upgrade() {
                            if holds(&this.session, &me) {
                                this.relogin.set(true);
                            }
                        }
                    });
                }

                // The timer goes with the login screen it is for.
                let greeter = this.greeter.borrow().clone();
                if let Some(greeter) = greeter {
                    let (that, it) = (this.weak(), Rc::downgrade(&greeter));
                    greeter.start_timer(GREETER_LINGER, false, move || {
                        if let Some(this) = that.upgrade() {
                            if holds(&this.greeter, &it) {
                                this.stop_greeter();
                            }
                        }
                    });
                }
            });
        });
        let this = self.weak();
        session.set_on_finished(move || {
            if let Some(this) = this.upgrade() {
                this.on_session_finished();
            }
        });

        session.start(&start.command, &start.environment);
    }

    fn on_session_finished(&self) {
        self.release(&self.session);
        self.platform.terminal.restore_text_mode(self.config.session_vt);
        let relogin = self.relogin.replace(false);
        if self.stopping.get() {
            return;
        }

        // A login screen that went away meanwhile took its login along.
        let pending = self.pending_start.borrow_mut().take();
        if let Some(pending) = pending {
            if self.login.borrow().is_some() {
                self.launch_session(pending);
                return;
            }
        }

        if relogin && self.start_autologin() {
            return;
        }

        // A crash, another desktop's own logout, or a session that failed
        // before it was shown: the login screen comes back.
        self.return_to_greeter();
    }

    // then(true) once logind has taken `vt` for the helper's session,
    // then(false) after a timeout; nothing runs once the helper is gone.
    fn when_controlled(&self, helper: &Rc<HelperProcess>, vt: i32, then: impl FnOnce(bool) + 'static) {
        let terminal = self.platform.terminal.clone();
        let waited = Cell::new(0u64);
        let timer: Rc<Cell<Option<TimerId>>> = Rc::new(Cell::new(None));
        let (me, own) = (Rc::downgrade(helper), timer.clone());
        let mut then = Some(then);
        let id = helper.start_timer(Duration::from_millis(CONTROL_POLL_MS), true, move || {
            waited.set(waited.get() + CONTROL_POLL_MS);
            let controlled = terminal.is_controlled(vt);
            if !controlled && waited.get() < CONTROL_TIMEOUT_MS {
                return;
            }
            if let (Some(id), Some(helper)) = (own.get(), me.upgrade()) {
                helper.stop_timer(id);
            }
            if let Some(then) = then.take() {
                then(controlled);
            }
        });
        timer.set(Some(id));
    }
}
