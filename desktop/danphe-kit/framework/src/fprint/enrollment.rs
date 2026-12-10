// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One fingerprint being recorded on the reader: it claims the reader,
//! starts the enrollment (which may ask polkit for the password first) and
//! follows fprintd's EnrollStatus until the print is stored or the attempt
//! fails. Dropping it, or cancel(), stops the enrollment and gives the
//! reader back.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use danphe_base::Signal;

use super::device_session::{DEVICE_INTERFACE, SERVICE, failure_from_error, release_device};
use super::finger::{Finger, finger_name};
use crate::bus::{Bus, Match, PendingCall, Proxy};
use crate::variant;

// Enrolling asks polkit, which may take a password's worth of time.
const TIMEOUT: Duration = Duration::from_secs(120);

/// Why an action on the reader did not go through.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    None,
    /// polkit refused, or the user dismissed its password prompt.
    NotAuthorized,
    /// Another program, such as a login check, is using the reader.
    InUse,
    /// The finger's print is already stored, under this or another finger.
    Duplicate,
    /// The reader has no room for another print.
    Full,
    Disconnected,
    Failed,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EnrollmentState {
    /// The reader is being claimed and polkit may be asking.
    Starting,
    /// Waiting for the finger, scan after scan.
    Scanning,
    Completed,
    Failed,
    Cancelled,
}

/// The last scan that did not count, until the next one that does.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Hint {
    None,
    RetryScan,
    SwipeTooShort,
    TooFast,
    NotCentered,
    RemoveAndRetry,
}

pub struct Enrollment {
    device: Proxy,
    status_match: RefCell<Match>,
    claim_call: RefCell<PendingCall>,
    start_call: RefCell<PendingCall>,
    finger: Finger,
    stages: i32,
    passed: Cell<i32>,
    state: Cell<EnrollmentState>,
    hint: Cell<Hint>,
    failure: Cell<Failure>,
    error: RefCell<String>,
    claim_sent: Cell<bool>,
    enrolling: Cell<bool>,

    /// After the state, the progress or the hint changed.
    pub changed: Signal<()>,
}

impl Enrollment {
    /// The reader is a Reader's; `stages` is how many good scans the print
    /// takes.
    pub fn new(bus: Option<&Bus>, device_path: &str, finger: Finger, stages: i32) -> Rc<Enrollment> {
        let mut device = Proxy::new(bus, SERVICE, device_path, DEVICE_INTERFACE);
        device.set_interactive_authorization_allowed(true);
        device.set_timeout(Some(TIMEOUT));
        let enrollment = Rc::new(Enrollment {
            device,
            status_match: RefCell::new(Match::default()),
            claim_call: RefCell::new(PendingCall::default()),
            start_call: RefCell::new(PendingCall::default()),
            finger,
            stages,
            passed: Cell::new(0),
            state: Cell::new(EnrollmentState::Starting),
            hint: Cell::new(Hint::None),
            failure: Cell::new(Failure::None),
            error: RefCell::new(String::new()),
            claim_sent: Cell::new(false),
            enrolling: Cell::new(false),
            changed: Signal::new(),
        });
        if bus.is_none() {
            enrollment.state.set(EnrollmentState::Failed);
            enrollment.failure.set(Failure::Failed);
            return enrollment;
        }
        let weak = Rc::downgrade(&enrollment);
        *enrollment.status_match.borrow_mut() = enrollment.device.on_signal("EnrollStatus", move |message| {
            let Some(enrollment) = weak.upgrade() else { return };
            let arguments = variant::arguments(message);
            let result = arguments.first().and_then(|v| variant::get::<String>(v));
            let done = arguments.get(1).and_then(|v| variant::get::<bool>(v));
            if let (true, Some(result), Some(done)) = (enrollment.enrolling.get(), result, done) {
                enrollment.on_status(&result, done);
            }
        });
        enrollment.claim_sent.set(true);
        let weak = Rc::downgrade(&enrollment);
        *enrollment.claim_call.borrow_mut() = enrollment.device.call_async("Claim", &("",), move |reply| {
            let Some(enrollment) = weak.upgrade() else { return };
            if let Err(error) = reply {
                enrollment.claim_sent.set(false);
                enrollment.fail(failure_from_error(&error), error.message);
                return;
            }
            let weak = Rc::downgrade(&enrollment);
            let call = enrollment.device.call_async("EnrollStart", &(finger_name(enrollment.finger),), move |reply| {
                let Some(enrollment) = weak.upgrade() else { return };
                if let Err(error) = reply {
                    enrollment.fail(failure_from_error(&error), error.message);
                    return;
                }
                enrollment.enrolling.set(true);
                enrollment.state.set(EnrollmentState::Scanning);
                enrollment.changed.fire();
            });
            *enrollment.start_call.borrow_mut() = call;
        });
        enrollment
    }

    pub fn state(&self) -> EnrollmentState {
        self.state.get()
    }

    pub fn is_finished(&self) -> bool {
        matches!(self.state.get(), EnrollmentState::Completed | EnrollmentState::Failed | EnrollmentState::Cancelled)
    }

    pub fn finger(&self) -> Finger {
        self.finger
    }

    pub fn stages(&self) -> i32 {
        self.stages
    }

    pub fn stages_passed(&self) -> i32 {
        self.passed.get()
    }

    pub fn hint(&self) -> Hint {
        self.hint.get()
    }

    /// Set once the state is Failed.
    pub fn failure(&self) -> Failure {
        self.failure.get()
    }

    /// The service's own words for a failure, for the log; may be empty.
    pub fn error(&self) -> String {
        self.error.borrow().clone()
    }

    /// Stops a running enrollment; nothing for a finished one.
    pub fn cancel(&self) {
        if self.is_finished() {
            return;
        }
        self.claim_call.borrow_mut().reset();
        self.start_call.borrow_mut().reset();
        self.finish(EnrollmentState::Cancelled);
    }

    fn on_status(&self, result: &str, done: bool) {
        if self.is_finished() {
            return;
        }
        match result {
            "enroll-stage-passed" => {
                self.passed.set((self.passed.get() + 1).min(self.stages));
                self.hint.set(Hint::None);
            }
            "enroll-completed" => {
                self.passed.set(self.stages);
                self.hint.set(Hint::None);
                self.finish(EnrollmentState::Completed);
                return;
            }
            "enroll-retry-scan" => self.hint.set(Hint::RetryScan),
            "enroll-swipe-too-short" => self.hint.set(Hint::SwipeTooShort),
            "enroll-too-fast" => self.hint.set(Hint::TooFast),
            "enroll-finger-not-centered" => self.hint.set(Hint::NotCentered),
            "enroll-remove-and-retry" => self.hint.set(Hint::RemoveAndRetry),
            "enroll-duplicate" => return self.fail(Failure::Duplicate, result.to_owned()),
            "enroll-data-full" => return self.fail(Failure::Full, result.to_owned()),
            "enroll-disconnected" => return self.fail(Failure::Disconnected, result.to_owned()),
            _ if done => return self.fail(Failure::Failed, result.to_owned()),
            _ => {}
        }
        self.changed.fire();
    }

    fn fail(&self, failure: Failure, error: String) {
        if failure != Failure::NotAuthorized {
            eprintln!("Fingerprint enrollment failed: {error}");
        }
        self.failure.set(failure);
        *self.error.borrow_mut() = error;
        self.finish(EnrollmentState::Failed);
    }

    fn finish(&self, state: EnrollmentState) {
        self.state.set(state);
        if self.claim_sent.get() {
            release_device(&self.device, self.enrolling.get());
        }
        self.claim_sent.set(false);
        self.enrolling.set(false);
        self.changed.fire();
    }
}

impl Drop for Enrollment {
    fn drop(&mut self) {
        // A claim still being answered is given back too: the reply is
        // dropped with this, so nobody would learn that it went through.
        if self.claim_sent.get() {
            release_device(&self.device, self.enrolling.get());
        }
    }
}
