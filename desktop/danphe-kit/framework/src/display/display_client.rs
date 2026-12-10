// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The compositor's display configuration on the session bus: whether it
//! runs, a coherent snapshot of the displays, and the requests that change
//! them. Every call is asynchronous; the compositor's owner is followed, so
//! a restart reconnects.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::Signal;

use super::types::{COLOR_TRANSFORM_CAPABILITY, DisplayRequest, ErrorCode, LogicalDisplay, MirrorGroups, PhysicalDisplay, Placement};
use crate::bus::{self, Bus, CallOptions, Match, NameWatch, PendingCall, Proxy};
use crate::i18n::tr;
use crate::timer::Timer;
use crate::variant;

const PATH: &str = "/org/danphe/DisplayConfig1";
const INTERFACE: &str = "org.danphe.DisplayConfig1";
pub const DEFAULT_SERVICE: &str = "org.danphe.DisplayConfig";

/// The compositor's snapshot of the displays.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub instance_id: String,
    pub seat_id: String,
    pub topology_generation: u64,
    pub applied_revision: u64,
    pub physical: Vec<PhysicalDisplay>,
    pub logical: Vec<LogicalDisplay>,
    pub placements: Vec<Placement>,
    pub preview_token: String,
    pub preview_deadline_ms: u64,
}

type StateTuple = (String, String, u64, u64, Vec<PhysicalDisplay>, Vec<LogicalDisplay>, Vec<Placement>, String, u64);

/// How a request went, as the compositor reported it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Operation {
    pub token: String,
    pub succeeded: bool,
    pub degraded: bool,
    pub error_code: u32,
    pub message: String,
    pub affected: Vec<String>,
}

#[derive(Clone, Debug, Default)]
struct OperationResult {
    succeeded: bool,
    degraded: bool,
    error_code: u32,
    message: String,
    affected: Vec<String>,
    generation: u64,
    revision: u64,
}

impl OperationResult {
    fn failed(message: String) -> Self {
        OperationResult { error_code: 1, message, ..OperationResult::default() }
    }
}

/// Called once with the compositor's verdict on a request.
pub type Completion = Box<dyn FnOnce(bool, ErrorCode)>;

pub struct DisplayClient {
    this: Weak<DisplayClient>,
    service_name: String,
    proxy: Proxy,
    owner: RefCell<String>,
    watch: RefCell<NameWatch>,
    matches: RefCell<Vec<Match>>,
    state: RefCell<State>,
    loaded: Cell<bool>,
    refresh_serial: Cell<u64>,
    refresh_call: RefCell<PendingCall>,
    apply_pending: Cell<bool>,
    operation_token: RefCell<String>,
    early_results: RefCell<BTreeMap<String, OperationResult>>,
    completion: RefCell<Option<OperationResult>>,
    service_epoch: Cell<u64>,
    operation_serial: Cell<u64>,
    operation_timeout: Timer,
    next_call: Cell<u64>,
    calls: RefCell<BTreeMap<u64, PendingCall>>,
    // Power and lid requests run beside apply and do not wait for a state
    // refresh.
    requests_in_flight: Cell<i32>,
    requests: RefCell<BTreeMap<String, Completion>>,
    early_request_results: RefCell<BTreeMap<String, OperationResult>>,

    pub availability_changed: Signal<()>,
    pub state_changed: Signal<()>,
    pub operation_finished: Signal<Operation>,
}

impl DisplayClient {
    /// The compositor's, on the session bus.
    pub fn new() -> Rc<DisplayClient> {
        Self::with_service(DEFAULT_SERVICE, Bus::session().as_ref())
    }

    /// Tests name a service of their own.
    pub fn with_service(service_name: &str, bus: Option<&Bus>) -> Rc<DisplayClient> {
        let client = Rc::new_cyclic(|this| DisplayClient {
            this: this.clone(),
            service_name: service_name.to_owned(),
            proxy: Proxy::new(bus, service_name, PATH, INTERFACE),
            owner: RefCell::new(String::new()),
            watch: RefCell::new(NameWatch::default()),
            matches: RefCell::new(Vec::new()),
            state: RefCell::new(State::default()),
            loaded: Cell::new(false),
            refresh_serial: Cell::new(0),
            refresh_call: RefCell::new(PendingCall::default()),
            apply_pending: Cell::new(false),
            operation_token: RefCell::new(String::new()),
            early_results: RefCell::new(BTreeMap::new()),
            completion: RefCell::new(None),
            service_epoch: Cell::new(0),
            operation_serial: Cell::new(0),
            operation_timeout: Timer::new(),
            next_call: Cell::new(0),
            calls: RefCell::new(BTreeMap::new()),
            requests_in_flight: Cell::new(0),
            requests: RefCell::new(BTreeMap::new()),
            early_request_results: RefCell::new(BTreeMap::new()),
            availability_changed: Signal::new(),
            state_changed: Signal::new(),
            operation_finished: Signal::new(),
        });
        client.operation_timeout.set_single_shot(true);
        client.operation_timeout.set_interval(Duration::from_secs(15));
        let weak = Rc::downgrade(&client);
        client.operation_timeout.set_on_timeout(move || {
            let Some(client) = weak.upgrade() else { return };
            let token = client.operation_token.borrow().clone();
            client.finish_operation(&token, &OperationResult::failed(tr("The display operation timed out.")));
            client.refresh();
        });
        let Some(bus) = bus else {
            client.loaded.set(true);
            return client;
        };
        for member in ["StateChanged", "PreviewChanged"] {
            let weak = Rc::downgrade(&client);
            let subscription = client.proxy.on_signal(member, move |_| {
                if let Some(client) = weak.upgrade() {
                    client.refresh();
                }
            });
            client.matches.borrow_mut().push(subscription);
        }
        let weak = Rc::downgrade(&client);
        let subscription = client.proxy.on_signal("OperationFinished", move |message| {
            if let Some(client) = weak.upgrade() {
                client.operation_finished_signal(message);
            }
        });
        client.matches.borrow_mut().push(subscription);
        // Looked up at once, so a request made right after construction
        // reaches a running compositor.
        *client.owner.borrow_mut() = bus.name_owner(service_name);
        let weak = Rc::downgrade(&client);
        *client.watch.borrow_mut() = bus.watch_name(service_name, move |new_owner| {
            let Some(client) = weak.upgrade() else { return };
            if *client.owner.borrow() == new_owner {
                return;
            }
            *client.owner.borrow_mut() = new_owner.to_owned();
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

    /// The bus name of the compositor it talks to.
    pub fn service_name(&self) -> &str {
        &self.service_name
    }

    fn has_service(&self) -> bool {
        self.proxy.is_valid() && !self.owner.borrow().is_empty()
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

    fn service_changed(&self) {
        self.refresh_serial.set(self.refresh_serial.get() + 1);
        self.service_epoch.set(self.service_epoch.get() + 1);
        self.refresh_call.borrow_mut().reset();
        *self.state.borrow_mut() = State::default();
        self.loaded.set(false);
        self.state_changed.fire();
        if self.operation_pending() {
            let token = self.operation_token.borrow().clone();
            self.finish_operation(&token, &OperationResult::failed(tr("The display service restarted.")));
        }
        // Last, so a completion that asks again reaches the new owner.
        self.fail_requests();
    }

    fn operation_finished_signal(&self, message: &zbus::Message) {
        let arguments = variant::arguments(message);
        let read = || -> Option<(String, OperationResult)> {
            Some((
                variant::get::<String>(arguments.first()?)?,
                OperationResult {
                    succeeded: variant::get(arguments.get(1)?)?,
                    degraded: variant::get(arguments.get(2)?)?,
                    error_code: variant::get(arguments.get(3)?)?,
                    message: variant::get(arguments.get(4)?)?,
                    affected: variant::get(arguments.get(5)?)?,
                    generation: variant::get(arguments.get(6)?)?,
                    revision: variant::get(arguments.get(7)?)?,
                },
            ))
        };
        let Some((token, result)) = read() else { return };
        let request = self.requests.borrow_mut().remove(&token);
        if let Some(done) = request {
            done(result.succeeded, ErrorCode::from_u32(result.error_code));
        } else if self.requests_in_flight.get() != 0 {
            self.early_request_results.borrow_mut().insert(token.clone(), result.clone());
        }
        if self.apply_pending.get() {
            self.early_results.borrow_mut().insert(token.clone(), result);
        } else if token == *self.operation_token.borrow() {
            self.queue_completion(&token, result);
        }
        self.refresh();
    }

    pub fn refresh(&self) {
        let serial = self.refresh_serial.get() + 1;
        self.refresh_serial.set(serial);
        if !self.has_service() {
            self.refresh_call.borrow_mut().reset();
            *self.state.borrow_mut() = State::default();
            self.loaded.set(true);
            self.state_changed.fire();
            return;
        }
        let weak = self.this.clone();
        let call = self.proxy.call_async("GetState", &(), move |reply| {
            let Some(client) = weak.upgrade() else { return };
            if serial != client.refresh_serial.get() {
                return;
            }
            client.loaded.set(true);
            let Some(state) = bus::read::<StateTuple>(&reply) else {
                *client.state.borrow_mut() = State::default();
                client.state_changed.fire();
                client.availability_changed.fire();
                if client.operation_pending() {
                    let message = match &reply {
                        Err(error) => error.message.clone(),
                        Ok(_) => tr("Unexpected display state."),
                    };
                    let token = client.operation_token.borrow().clone();
                    client.finish_operation(&token, &OperationResult::failed(message));
                }
                return;
            };
            let was_available = client.available();
            let (instance_id, seat_id, topology_generation, applied_revision, physical, logical, placements, preview_token, preview_deadline_ms) =
                state;
            *client.state.borrow_mut() = State {
                instance_id,
                seat_id,
                topology_generation,
                applied_revision,
                physical,
                logical,
                placements,
                preview_token,
                preview_deadline_ms,
            };
            client.state_changed.fire();
            if was_available != client.available() {
                client.availability_changed.fire();
            }
            client.complete_if_current();
        });
        *self.refresh_call.borrow_mut() = call;
    }

    /// A preview is applied but persisted only by confirm(); the compositor
    /// reverts it on its own deadline otherwise. False when nothing was sent.
    pub fn apply(
        &self,
        displays: &[DisplayRequest],
        primary: &str,
        placements: &[Placement],
        mirror_groups: &MirrorGroups,
        preview: bool,
    ) -> bool {
        if !self.available() || self.operation_pending() {
            return false;
        }
        self.apply_pending.set(true);
        self.operation_token.borrow_mut().clear();
        self.early_results.borrow_mut().clear();
        self.operation_timeout.start();
        let epoch = self.service_epoch.get();
        let operation = self.operation_serial.get() + 1;
        self.operation_serial.set(operation);
        let id = self.next_call.get() + 1;
        self.next_call.set(id);
        let state = self.state.borrow().clone();
        let weak = self.this.clone();
        let method = if preview { "ApplyConfiguration" } else { "SetConfiguration" };
        let body = (
            state.instance_id.as_str(),
            state.topology_generation,
            state.applied_revision,
            displays.to_vec(),
            primary,
            placements.to_vec(),
            mirror_groups.clone(),
        );
        let call = self.proxy.call_async(method, &body, move |reply| {
            let Some(client) = weak.upgrade() else { return };
            client.calls.borrow_mut().remove(&id);
            if epoch != client.service_epoch.get() || operation != client.operation_serial.get() || !client.apply_pending.get() {
                return;
            }
            client.apply_pending.set(false);
            let Some(token) = bus::value::<String>(&reply, 0) else {
                client.queue_completion("", OperationResult::failed(bus::error_of_reply(&reply).message));
                return;
            };
            *client.operation_token.borrow_mut() = token.clone();
            let early = client.early_results.borrow().get(&token).cloned();
            if let Some(result) = early {
                client.queue_completion(&token, result);
            }
            client.early_results.borrow_mut().clear();
        });
        self.keep_call(id, call);
        true
    }

    fn finish_operation(&self, token: &str, result: &OperationResult) {
        let completed_token = token.to_owned();
        self.apply_pending.set(false);
        self.operation_token.borrow_mut().clear();
        self.early_results.borrow_mut().clear();
        self.completion.borrow_mut().take();
        self.operation_timeout.stop();
        self.operation_finished.emit(&Operation {
            token: completed_token,
            succeeded: result.succeeded,
            degraded: result.degraded,
            error_code: result.error_code,
            message: result.message.clone(),
            affected: result.affected.clone(),
        });
    }

    // An apply waits for its reply, its OperationFinished, or the state
    // that shows it.
    fn operation_pending(&self) -> bool {
        self.apply_pending.get() || !self.operation_token.borrow().is_empty() || self.completion.borrow().is_some()
    }

    fn queue_completion(&self, token: &str, result: OperationResult) {
        *self.operation_token.borrow_mut() = token.to_owned();
        *self.completion.borrow_mut() = Some(result);
        self.refresh();
    }

    fn complete_if_current(&self) {
        let Some(completion) = self.completion.borrow().clone() else { return };
        {
            let state = self.state.borrow();
            if completion.generation != 0
                && (state.topology_generation < completion.generation
                    || (state.topology_generation == completion.generation && state.applied_revision < completion.revision))
            {
                return;
            }
        }
        let token = self.operation_token.borrow().clone();
        self.finish_operation(&token, &completion);
    }

    pub fn confirm(&self, token: &str) {
        if self.available() {
            self.proxy.send("ConfirmConfiguration", &(token,));
        }
    }

    pub fn revert(&self, token: &str) {
        if self.available() {
            self.proxy.send("RevertConfiguration", &(token,));
        }
    }

    /// Powers every display on or off. False when the compositor is not on
    /// the bus, and then `done` is never called.
    pub fn set_display_power(&self, on: bool, done: Option<Completion>) -> bool {
        if !self.has_service() {
            return false;
        }
        // The compositor's power states: 0 is on, 1 is off.
        let body = (Vec::<String>::new(), if on { 0u32 } else { 1u32 });
        self.send_request("SetDisplayPower", &body, done)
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
        if !self.has_service() {
            return false;
        }
        self.proxy.send("SetNightLight", &(strength, duration_ms));
        true
    }

    /// Whether a display in the current state can be tinted.
    pub fn night_light_available(&self) -> bool {
        self.state.borrow().physical.iter().any(|display| display.capabilities & COLOR_TRANSFORM_CAPABILITY != 0)
    }

    fn send_request<B>(&self, method: &str, body: &B, done: Option<Completion>) -> bool
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        self.requests_in_flight.set(self.requests_in_flight.get() + 1);
        let epoch = self.service_epoch.get();
        let id = self.next_call.get() + 1;
        self.next_call.set(id);
        let weak = self.this.clone();
        let Some(bus) = self.proxy.bus() else { return false };
        let call = bus.call_async(self.proxy.target(), method, body, CallOptions::default(), move |reply| {
            let Some(client) = weak.upgrade() else { return };
            client.calls.borrow_mut().remove(&id);
            // Sent to a previous owner, whose OperationFinished never
            // reaches this client.
            if epoch != client.service_epoch.get() {
                if let Some(done) = done {
                    done(false, ErrorCode::Unavailable);
                }
                return;
            }
            // A rejected request reports OperationFinished before its reply.
            let token = bus::value::<String>(&reply, 0);
            let early = token.as_ref().and_then(|token| client.early_request_results.borrow_mut().remove(token));
            client.requests_in_flight.set(client.requests_in_flight.get() - 1);
            if client.requests_in_flight.get() == 0 {
                client.early_request_results.borrow_mut().clear();
            }
            let Some(done) = done else { return };
            match (token, early) {
                (None, _) => done(false, ErrorCode::Unavailable),
                (Some(_), Some(early)) => done(early.succeeded, ErrorCode::from_u32(early.error_code)),
                (Some(token), None) => {
                    client.requests.borrow_mut().insert(token, done);
                }
            }
        });
        self.keep_call(id, call);
        true
    }

    // Keeps a reply's slot until the reply has been handled.
    fn keep_call(&self, id: u64, call: PendingCall) {
        if call.is_pending() {
            self.calls.borrow_mut().insert(id, call);
        } else {
            call.detach();
        }
    }

    fn fail_requests(&self) {
        let requests = std::mem::take(&mut *self.requests.borrow_mut());
        self.requests_in_flight.set(0);
        self.early_request_results.borrow_mut().clear();
        for (_, done) in requests {
            done(false, ErrorCode::Unavailable);
        }
    }
}
