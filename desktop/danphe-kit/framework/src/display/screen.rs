// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The displays as Settings shows them: the compositor's state, edits that
//! apply as soon as they are made, and the confirmation a mode change
//! waits for.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use danphe_base::{Signal, Subscription};

use super::display_client::{DEFAULT_SERVICE, DisplayClient};
use super::output_model::OutputModel;
use crate::bus::Bus;
use crate::i18n::tr;
use crate::timer::Timer;

pub struct Screen {
    client: Rc<DisplayClient>,
    output_model: Rc<OutputModel>,
    countdown: Timer,
    instance_id: RefCell<String>,
    topology_generation: Cell<u64>,
    error: RefCell<String>,
    busy: Cell<bool>,
    subscriptions: RefCell<Vec<Subscription>>,

    /// Anything changed; while a confirmation is pending, also every
    /// quarter second for its countdown.
    pub state_changed: Signal<()>,
}

impl Screen {
    /// The compositor's displays, on the session bus.
    pub fn new() -> Rc<Screen> {
        Self::with_service(DEFAULT_SERVICE, Bus::session().as_ref())
    }

    /// Tests name a display service of their own.
    pub fn with_service(service_name: &str, bus: Option<&Bus>) -> Rc<Screen> {
        let screen = Rc::new(Screen {
            client: DisplayClient::with_service(service_name, bus),
            output_model: Rc::new(OutputModel::new()),
            countdown: Timer::new(),
            instance_id: RefCell::new(String::new()),
            topology_generation: Cell::new(0),
            error: RefCell::new(String::new()),
            busy: Cell::new(false),
            subscriptions: RefCell::new(Vec::new()),
            state_changed: Signal::new(),
        });
        screen.countdown.set_interval(Duration::from_millis(250));
        let weak: Weak<Screen> = Rc::downgrade(&screen);
        screen.countdown.set_on_timeout(move || {
            if let Some(screen) = weak.upgrade() {
                screen.state_changed.fire();
            }
        });
        let mut subscriptions = Vec::new();
        let weak = Rc::downgrade(&screen);
        subscriptions.push(screen.client.availability_changed.connect(move |_| {
            if let Some(screen) = weak.upgrade() {
                screen.state_changed.fire();
            }
        }));
        let weak = Rc::downgrade(&screen);
        subscriptions.push(screen.client.state_changed.connect(move |_| {
            if let Some(screen) = weak.upgrade() {
                screen.update_state();
            }
        }));
        let weak = Rc::downgrade(&screen);
        subscriptions.push(screen.output_model.dirty_changed.connect(move |_| {
            if let Some(screen) = weak.upgrade() {
                screen.state_changed.fire();
                if screen.dirty() {
                    screen.apply();
                }
            }
        }));
        let weak = Rc::downgrade(&screen);
        subscriptions.push(screen.client.operation_finished.connect(move |operation| {
            if let Some(screen) = weak.upgrade() {
                screen.busy.set(false);
                *screen.error.borrow_mut() =
                    if operation.succeeded && !operation.degraded { String::new() } else { operation.message.clone() };
                screen.output_model.set_state(&screen.client.state());
                screen.state_changed.fire();
            }
        }));
        *screen.subscriptions.borrow_mut() = subscriptions;
        screen.output_model.set_state(&screen.client.state());
        screen.update_state();
        screen
    }

    pub fn output_model(&self) -> &Rc<OutputModel> {
        &self.output_model
    }

    pub fn client(&self) -> &Rc<DisplayClient> {
        &self.client
    }

    pub fn loaded(&self) -> bool {
        self.client.loaded()
    }

    pub fn available(&self) -> bool {
        self.client.available()
    }

    pub fn busy(&self) -> bool {
        self.busy.get()
    }

    pub fn dirty(&self) -> bool {
        self.output_model.dirty()
    }

    pub fn can_apply(&self) -> bool {
        self.available() && !self.busy.get() && self.dirty() && !self.pending_confirmation()
    }

    pub fn error(&self) -> String {
        self.error.borrow().clone()
    }

    pub fn pending_confirmation(&self) -> bool {
        !self.client.state().preview_token.is_empty()
    }

    /// Whole seconds left before the compositor reverts a previewed mode.
    pub fn confirmation_seconds(&self) -> i32 {
        if !self.pending_confirmation() {
            return 0;
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        let deadline = self.client.state().preview_deadline_ms as i64;
        ((deadline - now + 999) / 1000).max(0) as i32
    }

    fn update_state(&self) {
        let state = self.client.state();
        if self.client.loaded() && !self.client.available() {
            self.busy.set(false);
            *self.error.borrow_mut() = tr("The display service is unavailable.");
        }
        let topology_changed = !self.instance_id.borrow().is_empty()
            && (*self.instance_id.borrow() != state.instance_id || self.topology_generation.get() != state.topology_generation);
        if !self.output_model.dirty() || topology_changed || self.busy.get() || self.pending_confirmation() {
            self.output_model.set_state(&state);
        }
        if topology_changed {
            *self.error.borrow_mut() = tr("Displays changed. The previous draft was discarded.");
        }
        *self.instance_id.borrow_mut() = state.instance_id.clone();
        self.topology_generation.set(state.topology_generation);
        if self.pending_confirmation() {
            if !self.countdown.is_active() {
                self.countdown.start();
            }
        } else {
            self.countdown.stop();
        }
        self.state_changed.fire();
    }

    pub fn apply(&self) {
        if !self.can_apply() {
            return;
        }
        self.busy.set(true);
        self.error.borrow_mut().clear();
        self.state_changed.fire();
        let model = &self.output_model;
        if !self.client.apply(&model.requests(), &model.primary(), &model.placements(), &model.mirror_groups(), model.needs_confirmation()) {
            self.busy.set(false);
            *self.error.borrow_mut() = tr("The display service is unavailable.");
            self.state_changed.fire();
        }
    }

    pub fn discard(&self) {
        if !self.busy.get() {
            self.output_model.discard();
            self.error.borrow_mut().clear();
            self.state_changed.fire();
        }
    }

    pub fn keep(&self) {
        if self.pending_confirmation() {
            self.client.confirm(&self.client.state().preview_token);
        }
    }

    pub fn revert(&self) {
        if self.pending_confirmation() {
            self.client.revert(&self.client.state().preview_token);
        }
    }
}
