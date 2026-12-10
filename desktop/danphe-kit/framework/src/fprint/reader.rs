// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The computer's fingerprint reader as fprintd offers it: whether there
//! is one, the user's stored fingers, and the calls that delete a print or
//! record a new one. Read when made.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use danphe_base::{Signal, Subscription};
use zbus::zvariant::OwnedObjectPath;

use super::device_session::{DEVICE_INTERFACE, SERVICE, failure_from_error};
use super::enrollment::{Enrollment, Failure};
use super::finger::{Finger, finger_from_name, finger_name};
use crate::bus::{self, Bus, Error, PendingCall, Proxy};
use crate::variant;

const MANAGER_PATH: &str = "/net/reactivated/Fprint/Manager";
const MANAGER_INTERFACE: &str = "net.reactivated.Fprint.Manager";
const DEFAULT_STAGES: i32 = 5;
// Deleting asks polkit, which may take a password's worth of time.
const TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ScanType {
    /// The finger rests on the sensor.
    Press,
    /// The finger is drawn across it.
    Swipe,
}

pub struct Reader {
    bus: Option<Bus>,
    manager: Proxy,
    device: RefCell<Proxy>,
    find_call: RefCell<PendingCall>,
    properties_call: RefCell<PendingCall>,
    list_call: RefCell<PendingCall>,
    claim_call: RefCell<PendingCall>,
    delete_call: RefCell<PendingCall>,
    enrollment_changed: RefCell<Subscription>,
    name: RefCell<String>,
    scan_type: Cell<ScanType>,
    stages: Cell<i32>,
    enrolled: RefCell<Vec<Finger>>,
    list_error: RefCell<String>,
    ready: Cell<bool>,
    available: Cell<bool>,
    listed: Cell<bool>,

    /// After is_ready() turned true.
    pub ready_changed: Signal<()>,
    /// After enrolled() or list_error() changed.
    pub enrolled_changed: Signal<()>,
}

impl Reader {
    /// On the system bus.
    pub fn new() -> Rc<Reader> {
        Self::with_bus(Bus::system().as_ref())
    }

    pub fn with_bus(bus: Option<&Bus>) -> Rc<Reader> {
        let reader = Rc::new(Reader {
            bus: bus.cloned(),
            manager: Proxy::new(bus, SERVICE, MANAGER_PATH, MANAGER_INTERFACE),
            device: RefCell::new(Proxy::default()),
            find_call: RefCell::new(PendingCall::default()),
            properties_call: RefCell::new(PendingCall::default()),
            list_call: RefCell::new(PendingCall::default()),
            claim_call: RefCell::new(PendingCall::default()),
            delete_call: RefCell::new(PendingCall::default()),
            enrollment_changed: RefCell::new(Subscription::default()),
            name: RefCell::new(String::new()),
            scan_type: Cell::new(ScanType::Press),
            stages: Cell::new(DEFAULT_STAGES),
            enrolled: RefCell::new(Vec::new()),
            list_error: RefCell::new(String::new()),
            ready: Cell::new(false),
            available: Cell::new(false),
            listed: Cell::new(false),
            ready_changed: Signal::new(),
            enrolled_changed: Signal::new(),
        });
        if bus.is_none() {
            reader.ready.set(true);
            return reader;
        }
        reader.find_device();
        reader
    }

    /// Whether fprintd has answered which reader there is.
    pub fn is_ready(&self) -> bool {
        self.ready.get()
    }

    pub fn is_available(&self) -> bool {
        self.available.get()
    }

    /// The reader's name, such as "Goodix TLS Fingerprint Sensor 511".
    pub fn name(&self) -> String {
        self.name.borrow().clone()
    }

    pub fn scan_type(&self) -> ScanType {
        self.scan_type.get()
    }

    /// How many good scans a print takes; 5 where the driver does not say.
    pub fn enroll_stages(&self) -> i32 {
        self.stages.get()
    }

    /// The user's stored fingers, in fprintd's order; filled once the first
    /// listing answers.
    pub fn enrolled(&self) -> Vec<Finger> {
        self.enrolled.borrow().clone()
    }

    pub fn is_listed(&self) -> bool {
        self.listed.get()
    }

    /// Why the last listing failed; empty when it worked.
    pub fn list_error(&self) -> String {
        self.list_error.borrow().clone()
    }

    fn find_device(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        *self.find_call.borrow_mut() = self.manager.call_async("GetDefaultDevice", &(), move |reply| {
            let Some(reader) = weak.upgrade() else { return };
            let Some(path) = bus::value::<OwnedObjectPath>(&reply, 0) else {
                // No reader, or no fprintd at all.
                reader.ready.set(true);
                reader.ready_changed.fire();
                return;
            };
            let mut device = Proxy::new(reader.bus.as_ref(), SERVICE, path.as_str(), DEVICE_INTERFACE);
            device.set_interactive_authorization_allowed(true);
            device.set_timeout(Some(TIMEOUT));
            *reader.device.borrow_mut() = device;
            reader.read_device();
        });
    }

    fn read_device(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let call = self.device.borrow().get_all_async(move |reply| {
            let Some(reader) = weak.upgrade() else { return };
            let Ok(properties) = reply else {
                reader.ready.set(true);
                reader.ready_changed.fire();
                return;
            };
            if let Some(name) = properties.get("name") {
                *reader.name.borrow_mut() = variant::value_or(name, String::new());
            }
            if let Some(kind) = properties.get("scan-type") {
                let swipe = variant::value_or(kind, String::new()) == "swipe";
                reader.scan_type.set(if swipe { ScanType::Swipe } else { ScanType::Press });
            }
            if let Some(stages) = properties.get("num-enroll-stages") {
                let count = variant::value_or(stages, -1i32);
                reader.stages.set(if count > 0 { count } else { DEFAULT_STAGES });
            }
            reader.available.set(true);
            reader.ready.set(true);
            reader.refresh();
            reader.ready_changed.fire();
        });
        *self.properties_call.borrow_mut() = call;
    }

    /// Reads the stored fingers again.
    pub fn refresh(self: &Rc<Self>) {
        if !self.available.get() {
            return;
        }
        let weak = Rc::downgrade(self);
        let call = self.device.borrow().call_async("ListEnrolledFingers", &("",), move |reply| {
            let Some(reader) = weak.upgrade() else { return };
            let mut fingers = Vec::new();
            let mut error = String::new();
            match &reply {
                Err(failure) => {
                    // A user without prints is an error to fprintd, not a failure.
                    if !failure.name.ends_with(".NoEnrolledPrints") {
                        error = failure.message.clone();
                    }
                }
                Ok(_) => {
                    for name in bus::value::<Vec<String>>(&reply, 0).unwrap_or_default() {
                        if let Some(finger) = finger_from_name(&name) {
                            fingers.push(finger);
                        }
                    }
                    fingers.sort();
                }
            }
            if !error.is_empty() {
                eprintln!("Listing fingerprints failed: {error}");
            }
            if reader.listed.get() && fingers == *reader.enrolled.borrow() && error == *reader.list_error.borrow() {
                return;
            }
            reader.listed.set(true);
            *reader.enrolled.borrow_mut() = fingers;
            *reader.list_error.borrow_mut() = error;
            reader.enrolled_changed.fire();
        });
        *self.list_call.borrow_mut() = call;
    }

    /// Deletes a stored print. The service may ask polkit first. Calls
    /// back with how it went; enrolled() has changed by then.
    pub fn remove(self: &Rc<Self>, finger: Finger, done: impl FnOnce(Failure, &str) + 'static) {
        let finish = move |error: &Error| {
            let failure = if error.is_set() { failure_from_error(error) } else { Failure::None };
            done(failure, &error.message);
        };
        if !self.available.get() {
            finish(&Error::new("net.reactivated.Fprint.Error.NoSuchDevice", "No fingerprint reader"));
            return;
        }
        let weak = Rc::downgrade(self);
        let call = self.device.borrow().call_async("Claim", &("",), move |reply| {
            let Some(reader) = weak.upgrade() else { return };
            if let Err(error) = reply {
                eprintln!("Claiming the fingerprint reader failed: {}", error.message);
                finish(&error);
                return;
            }
            let weak = Rc::downgrade(&reader);
            let call = reader.device.borrow().call_async("DeleteEnrolledFinger", &(finger_name(finger),), move |reply| {
                let Some(reader) = weak.upgrade() else { return };
                reader.device.borrow().send("Release", &());
                if let Err(error) = &reply {
                    eprintln!("Deleting a fingerprint failed: {}", error.message);
                }
                reader.refresh();
                finish(&bus::error_of_reply(&reply));
            });
            *reader.delete_call.borrow_mut() = call;
        });
        *self.claim_call.borrow_mut() = call;
    }

    /// Starts recording a print on a finger; nothing without a reader. The
    /// stored fingers are read again when the enrollment is over.
    pub fn enroll(self: &Rc<Self>, finger: Finger) -> Option<Rc<Enrollment>> {
        if !self.available.get() {
            return None;
        }
        let path = self.device.borrow().path().to_owned();
        let enrollment = Enrollment::new(self.bus.as_ref(), &path, finger, self.stages.get());
        let weak_reader = Rc::downgrade(self);
        let weak_enrollment = Rc::downgrade(&enrollment);
        *self.enrollment_changed.borrow_mut() = enrollment.changed.connect(move |_| {
            let (Some(reader), Some(enrollment)) = (weak_reader.upgrade(), weak_enrollment.upgrade()) else { return };
            if enrollment.is_finished() {
                reader.refresh();
            }
        });
        Some(enrollment)
    }
}
