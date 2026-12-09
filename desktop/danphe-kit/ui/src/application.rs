// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The application: one per program. It owns the event loop, the
//! connection to the compositor and the GPU, follows the person's
//! appearance settings, and ends the program when its last window closes.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::{EventLoop, Signal};

use crate::gpu::Gpu;
use crate::wayland::Connection;
use crate::window::WindowInner;

struct Inner {
    // Dropped in this order: the GPU uses the connection's display.
    gpu: Gpu,
    connection: Rc<Connection>,
    event_loop: EventLoop,
    application_id: RefCell<String>,
    arguments: Vec<String>,
    windows: RefCell<Vec<Weak<WindowInner>>>,
    quit_on_last_window_closed: Cell<bool>,
    language_changed: Signal<()>,
    active_update_pending: Cell<bool>,
    activation_token: RefCell<Option<String>>,
}

/// Takes the xdg-activation token the program was started with out of its
/// environment: it is this process's alone, not its children's. Before any
/// other thread starts; [`Application::new`] calls it first.
pub fn take_activation_token_from_environment() -> Option<String> {
    let token = std::env::var("XDG_ACTIVATION_TOKEN").ok();
    if token.is_some() {
        // SAFETY: at start-up, before the program starts other threads,
        // which is when the application is made.
        unsafe { std::env::remove_var("XDG_ACTIVATION_TOKEN") };
    }
    token
}

thread_local! {
    static INSTANCE: RefCell<Weak<Inner>> = const { RefCell::new(Weak::new()) };
}

/// The application. Cheap to clone; the program keeps the first one
/// alive for as long as it runs.
#[derive(Clone)]
pub struct Application(Rc<Inner>);

impl Application {
    /// Connects to the compositor and sets up drawing. Fails without a
    /// compositor or a GPU to draw with.
    pub fn new() -> Result<Application, String> {
        let activation_token = take_activation_token_from_environment();
        // The kit's own text, in its own catalog.
        danphe_base::i18n::bind_domain(crate::TRANSLATION_DOMAIN);
        // The C library's locale, for translations and character classes;
        // numbers keep the "C" decimal point, which the SVG parser reading
        // icons expects.
        // SAFETY: called on the main thread before any other thread starts.
        unsafe {
            libc::setlocale(libc::LC_ALL, c"".as_ptr());
            libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr());
        }
        let event_loop = EventLoop::new().map_err(|e| format!("no event loop: {e}"))?;
        let connection = Connection::connect(&event_loop)?;
        let gpu = Gpu::new(&connection)?;
        let inner = Rc::new(Inner {
            gpu,
            connection,
            event_loop,
            application_id: RefCell::new(String::new()),
            arguments: std::env::args().collect(),
            windows: RefCell::new(Vec::new()),
            quit_on_last_window_closed: Cell::new(true),
            language_changed: Signal::new(),
            active_update_pending: Cell::new(false),
            activation_token: RefCell::new(activation_token),
        });
        INSTANCE.with(|instance| *instance.borrow_mut() = Rc::downgrade(&inner));
        crate::appearance::follow(&inner.event_loop);
        crate::language::follow(inner.event_loop.handle(), language_environment_changed);
        Ok(Application(inner))
    }

    /// The running application, if there is one.
    pub fn instance() -> Option<Application> {
        INSTANCE.with(|instance| instance.borrow().upgrade()).map(Application)
    }

    /// The xdg-activation token the program was started with, once; as a
    /// second instance passes it to the first.
    pub fn take_activation_token(&self) -> Option<String> {
        self.0.activation_token.borrow_mut().take()
    }

    pub fn arguments(&self) -> &[String] {
        &self.0.arguments
    }

    /// The program's id, as its desktop entry is named; windows carry it.
    pub fn set_application_id(&self, id: &str) {
        *self.0.application_id.borrow_mut() = id.to_owned();
    }

    pub fn application_id(&self) -> String {
        self.0.application_id.borrow().clone()
    }

    pub fn event_loop(&self) -> &EventLoop {
        &self.0.event_loop
    }

    pub fn connection(&self) -> Rc<Connection> {
        self.0.connection.clone()
    }

    pub fn gpu(&self) -> &Gpu {
        &self.0.gpu
    }

    /// Fired after the person's language changed, for texts to be
    /// translated again.
    pub fn language_changed(&self) -> &Signal<()> {
        &self.0.language_changed
    }

    /// Whether closing the last window ends the program; it does at first.
    pub fn set_quit_on_last_window_closed(&self, quit: bool) {
        self.0.quit_on_last_window_closed.set(quit);
    }

    /// Runs until [`Application::quit`]; returns the exit code.
    pub fn run(&self) -> i32 {
        self.0.event_loop.run()
    }

    pub fn quit(&self, exit_code: i32) {
        self.0.event_loop.quit(exit_code);
    }

    pub(crate) fn window_shown(&self, window: &Rc<WindowInner>) {
        let mut windows = self.0.windows.borrow_mut();
        windows.retain(|other| other.strong_count() > 0);
        if !windows.iter().any(|other| std::ptr::eq(other.as_ptr(), Rc::as_ptr(window))) {
            windows.push(Rc::downgrade(window));
        }
    }

    /// Each window takes its family's activation, once the compositor has
    /// sent all it had to say.
    pub(crate) fn schedule_active_update(&self) {
        if self.0.active_update_pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(&self.0);
        self.0.connection.sync(move || {
            let Some(inner) = weak.upgrade() else { return };
            inner.active_update_pending.set(false);
            let windows: Vec<Rc<WindowInner>> = inner.windows.borrow().iter().filter_map(Weak::upgrade).collect();
            for window in &windows {
                window.update_active(&windows);
            }
        });
    }

    pub(crate) fn window_hidden(&self, window: &WindowInner) {
        let remaining = {
            let mut windows = self.0.windows.borrow_mut();
            windows.retain(|other| other.strong_count() > 0 && !std::ptr::eq(other.as_ptr(), window));
            windows.len()
        };
        if remaining == 0 && self.0.quit_on_last_window_closed.get() {
            self.quit(0);
            return;
        }
        // The family may have lost its focused member.
        self.schedule_active_update();
    }
}

fn language_environment_changed(variables: std::collections::HashMap<String, String>) {
    if !crate::language::apply(&variables) {
        return;
    }
    // SAFETY: a query; the string returned is copied at once.
    let ctype = unsafe {
        let name = libc::setlocale(libc::LC_CTYPE, std::ptr::null());
        if name.is_null() { String::new() } else { std::ffi::CStr::from_ptr(name).to_string_lossy().into_owned() }
    };
    crate::text::TextContext::current().set_locale(&ctype);
    if let Some(app) = Application::instance() {
        app.0.language_changed.fire();
    }
    crate::text::lines::clear_subpixel_coverage();
    crate::theme::Theme::changed().fire();
}
