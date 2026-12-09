// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The compositor's display service (org.danphe.DisplayConfig1), as far as
//! the services use it: whether it is there and what it shows, display
//! power, the docked lid and the night light. It follows the service's
//! owner, so a compositor that restarts is read afresh.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};

use danphe_base::Signal;

use crate::bus::{self, Bus, CallOptions, Match, NameWatch, PendingCall, Target};

pub const SERVICE: &str = "org.danphe.DisplayConfig";
const PATH: &str = "/org/danphe/DisplayConfig1";
const INTERFACE: &str = "org.danphe.DisplayConfig1";

/// The capabilities bit of a display the night light can tint, the
/// compositor's DisplayCapability::ColorTransform.
pub const COLOR_TRANSFORM_CAPABILITY: u32 = 1 << 7;

/// OperationFinished's errorCode, in the compositor's order.
pub mod error_code {
    pub const NONE: u32 = 0;
    pub const UNAVAILABLE: u32 = 1;
    pub const BUSY: u32 = 3;
    pub const NO_ENABLED_OUTPUT: u32 = 9;
}

// GetState's reply, as the compositor sends it:
// (sstt a(sssssssasssiiuuua(iiiiiiubbs)) a(ssasiiiiiiiiuub) a(ssui) st).
pub type Mode = (i32, i32, i32, i32, i32, i32, u32, bool, bool, String);
pub type PhysicalDisplay =
    (String, String, String, String, String, String, String, Vec<String>, String, String, i32, i32, u32, u32, u32, Vec<Mode>);
pub type LogicalDisplay = (String, String, Vec<String>, i32, i32, i32, i32, i32, i32, i32, i32, u32, u32, bool);
pub type Placement = (String, String, u32, i32);
pub type StateReply = (String, String, u64, u64, Vec<PhysicalDisplay>, Vec<LogicalDisplay>, Vec<Placement>, String, u64);

/// What the compositor shows, as far as the services read it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub instance_id: String,
    pub seat_id: String,
    pub topology_generation: u64,
    pub applied_revision: u64,
    /// Each physical display's capabilities.
    pub capabilities: Vec<u32>,
}

/// Called once with the compositor's verdict on a request: whether it
/// succeeded, and its error code.
pub type Completion = Box<dyn FnOnce(bool, u32)>;

#[derive(Clone, Debug)]
struct OperationResult {
    succeeded: bool,
    error_code: u32,
}

pub struct DisplayClient {
    this: Weak<DisplayClient>,
    bus: Option<Bus>,
    target: Target,
    owner: RefCell<String>,
    _watch: RefCell<NameWatch>,
    _matches: RefCell<Vec<Match>>,
    state: RefCell<State>,
    loaded: Cell<bool>,
    refresh_serial: Cell<u64>,
    refresh_call: RefCell<PendingCall>,
    service_epoch: Cell<u64>,
    next_call: Cell<u64>,
    calls: RefCell<HashMap<u64, PendingCall>>,
    // Power and lid requests: in flight, waiting for OperationFinished, and
    // finished before their reply came.
    requests_in_flight: Cell<i32>,
    requests: RefCell<BTreeMap<String, Completion>>,
    early_request_results: RefCell<BTreeMap<String, OperationResult>>,
    availability_changed: Signal,
    state_changed: Signal,
}

impl DisplayClient {
    /// The display service named `service` on `session`; tests name one of
    /// their own.
    pub fn new(session: Option<Bus>, service: &str) -> Rc<DisplayClient> {
        let client = Rc::new_cyclic(|this| DisplayClient {
            this: this.clone(),
            bus: session.clone(),
            target: Target::new(service, PATH, INTERFACE),
            owner: RefCell::new(String::new()),
            _watch: RefCell::new(NameWatch::default()),
            _matches: RefCell::new(Vec::new()),
            state: RefCell::new(State::default()),
            loaded: Cell::new(false),
            refresh_serial: Cell::new(0),
            refresh_call: RefCell::new(PendingCall::default()),
            service_epoch: Cell::new(0),
            next_call: Cell::new(0),
            calls: RefCell::new(HashMap::new()),
            requests_in_flight: Cell::new(0),
            requests: RefCell::new(BTreeMap::new()),
            early_request_results: RefCell::new(BTreeMap::new()),
            availability_changed: Signal::new(),
            state_changed: Signal::new(),
        });
        let Some(bus) = session else {
            client.loaded.set(true);
            return client;
        };
        let mut matches = Vec::new();
        for member in ["StateChanged", "PreviewChanged"] {
            let weak = client.this.clone();
            matches.push(bus.on_signal(&client.target, member, move |_| {
                if let Some(client) = weak.upgrade() {
                    client.refresh();
                }
            }));
        }
        let weak = client.this.clone();
        matches.push(bus.on_signal(&client.target, "OperationFinished", move |message| {
            if let Some(client) = weak.upgrade() {
                client.operation_finished(message);
            }
        }));
        *client._matches.borrow_mut() = matches;
        // Looked up at once, so a request made right after reaches a running
        // compositor.
        *client.owner.borrow_mut() = bus.name_owner(service);
        let weak = client.this.clone();
        *client._watch.borrow_mut() = bus.watch_name(service, move |owner| {
            let Some(client) = weak.upgrade() else { return };
            if *client.owner.borrow() == owner {
                return;
            }
            *client.owner.borrow_mut() = owner.to_owned();
            let was_available = client.available();
            client.service_changed();
            if was_available != client.available() {
                client.availability_changed.fire();
            }
            client.refresh();
        });
        client.service_changed();
        client.refresh();
        client
    }

    fn has_service(&self) -> bool {
        self.bus.is_some() && !self.owner.borrow().is_empty()
    }

    pub fn available(&self) -> bool {
        self.has_service() && !self.state.borrow().instance_id.is_empty()
    }

    /// False until the first GetState reply after (re)connecting.
    pub fn loaded(&self) -> bool {
        self.loaded.get()
    }

    pub fn state(&self) -> State {
        self.state.borrow().clone()
    }

    pub fn availability_changed(&self) -> &Signal {
        &self.availability_changed
    }

    pub fn state_changed(&self) -> &Signal {
        &self.state_changed
    }

    fn service_changed(&self) {
        self.refresh_serial.set(self.refresh_serial.get() + 1);
        self.service_epoch.set(self.service_epoch.get() + 1);
        self.refresh_call.borrow_mut().reset();
        *self.state.borrow_mut() = State::default();
        self.loaded.set(false);
        self.state_changed.fire();
        // Last, so a completion that asks again reaches the new owner.
        self.fail_requests();
    }

    fn operation_finished(&self, message: &zbus::Message) {
        let Ok((token, succeeded, _degraded, error_code, _message, _affected, _generation, _revision)) =
            message.body().deserialize::<(String, bool, bool, u32, String, Vec<String>, u64, u64)>()
        else {
            return;
        };
        let request = self.requests.borrow_mut().remove(&token);
        if let Some(done) = request {
            done(succeeded, error_code);
        } else if self.requests_in_flight.get() > 0 {
            self.early_request_results.borrow_mut().insert(token, OperationResult { succeeded, error_code });
        }
        self.refresh();
    }

    pub fn refresh(&self) {
        let serial = self.refresh_serial.get() + 1;
        self.refresh_serial.set(serial);
        let Some(bus) = self.bus.clone().filter(|_| self.has_service()) else {
            self.refresh_call.borrow_mut().reset();
            *self.state.borrow_mut() = State::default();
            self.loaded.set(true);
            self.state_changed.fire();
            return;
        };
        let weak = self.this.clone();
        let call = bus.call_async(&self.target, "GetState", &(), CallOptions::default(), move |reply| {
            let Some(client) = weak.upgrade() else { return };
            if serial != client.refresh_serial.get() {
                return;
            }
            client.loaded.set(true);
            let Some(state) = bus::read::<StateReply>(&reply) else {
                *client.state.borrow_mut() = State::default();
                client.state_changed.fire();
                client.availability_changed.fire();
                return;
            };
            let was_available = client.available();
            *client.state.borrow_mut() = State {
                instance_id: state.0,
                seat_id: state.1,
                topology_generation: state.2,
                applied_revision: state.3,
                capabilities: state.4.iter().map(|display| display.13).collect(),
            };
            client.state_changed.fire();
            if was_available != client.available() {
                client.availability_changed.fire();
            }
        });
        *self.refresh_call.borrow_mut() = call;
    }

    /// Powers every display on or off. False when the compositor is not on
    /// the bus, and then `done` is never called.
    pub fn set_display_power(&self, on: bool, done: Option<Completion>) -> bool {
        if !self.has_service() {
            return false;
        }
        // The compositor's power states: 0 is on, 1 is off.
        self.send_request("SetDisplayPower", &(Vec::<String>::new(), if on { 0u32 } else { 1u32 }), done)
    }

    /// Closing fails with NoEnabledOutput when no external display is in use.
    pub fn set_docked_lid_closed(&self, closed: bool, done: Option<Completion>) -> bool {
        if !self.has_service() {
            return false;
        }
        self.send_request("SetDockedLidClosed", &(closed,), done)
    }

    /// Moves the night light to `strength`, 0 for off to 1 for the warmest,
    /// over `duration_ms`. False when the compositor is not on the bus.
    pub fn set_night_light(&self, strength: f64, duration_ms: u32) -> bool {
        let Some(bus) = self.bus.as_ref().filter(|_| self.has_service()) else { return false };
        bus.send(&self.target, "SetNightLight", &(strength, duration_ms));
        true
    }

    /// Whether a display in the current state can be tinted.
    pub fn night_light_available(&self) -> bool {
        self.state.borrow().capabilities.iter().any(|capabilities| capabilities & COLOR_TRANSFORM_CAPABILITY != 0)
    }

    fn send_request<B>(&self, method: &str, body: &B, done: Option<Completion>) -> bool
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        let Some(bus) = self.bus.clone() else { return false };
        self.requests_in_flight.set(self.requests_in_flight.get() + 1);
        let epoch = self.service_epoch.get();
        let id = self.next_call.get() + 1;
        self.next_call.set(id);
        let weak = self.this.clone();
        let call = bus.call_async(&self.target, method, body, CallOptions::default(), move |reply| {
            let Some(client) = weak.upgrade() else { return };
            client.calls.borrow_mut().remove(&id);
            // Sent to a previous owner, whose OperationFinished never reaches
            // this client.
            if epoch != client.service_epoch.get() {
                if let Some(done) = done {
                    done(false, error_code::UNAVAILABLE);
                }
                return;
            }
            // A rejected request reports OperationFinished before its reply.
            let token = bus::read::<String>(&reply);
            let early = token.as_ref().and_then(|token| client.early_request_results.borrow_mut().remove(token));
            let in_flight = client.requests_in_flight.get() - 1;
            client.requests_in_flight.set(in_flight);
            if in_flight == 0 {
                client.early_request_results.borrow_mut().clear();
            }
            let Some(done) = done else { return };
            match (token, early) {
                (None, _) => done(false, error_code::UNAVAILABLE),
                (Some(_), Some(early)) => done(early.succeeded, early.error_code),
                (Some(token), None) => {
                    client.requests.borrow_mut().insert(token, done);
                }
            }
        });
        self.calls.borrow_mut().insert(id, call);
        true
    }

    fn fail_requests(&self) {
        let requests = std::mem::take(&mut *self.requests.borrow_mut());
        self.requests_in_flight.set(0);
        self.early_request_results.borrow_mut().clear();
        for (_, done) in requests {
            done(false, error_code::UNAVAILABLE);
        }
    }
}
