// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Signals: a list of callbacks an object calls when something happens to
//! it. Connecting returns a [`Subscription`]; dropping that disconnects.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

struct Slot<A: ?Sized> {
    callback: Box<dyn Fn(&A)>,
    connected: Cell<bool>,
}

type Slots<A> = RefCell<Vec<Rc<Slot<A>>>>;

/// Callbacks taking `&A`; `Signal<()>` for none. Callbacks may connect and
/// disconnect, on this signal too, while it is being emitted: those
/// connected during an emission miss it, those disconnected aren't called.
pub struct Signal<A: ?Sized + 'static = ()> {
    slots: Rc<Slots<A>>,
}

impl<A: ?Sized + 'static> Default for Signal<A> {
    fn default() -> Self {
        Signal { slots: Rc::new(RefCell::new(Vec::new())) }
    }
}

impl<A: ?Sized + 'static> Signal<A> {
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use = "dropping the subscription disconnects at once"]
    pub fn connect(&self, callback: impl Fn(&A) + 'static) -> Subscription {
        let slot = Rc::new(Slot { callback: Box::new(callback), connected: Cell::new(true) });
        self.slots.borrow_mut().push(slot.clone());
        let slots: Weak<Slots<A>> = Rc::downgrade(&self.slots);
        Subscription {
            disconnect: Some(Box::new(move || {
                slot.connected.set(false);
                if let Some(slots) = slots.upgrade() {
                    slots.borrow_mut().retain(|other| !Rc::ptr_eq(other, &slot));
                }
            })),
        }
    }

    /// Connects for as long as the signal lives.
    pub fn connect_forever(&self, callback: impl Fn(&A) + 'static) {
        self.connect(callback).forget();
    }

    pub fn emit(&self, argument: &A) {
        let snapshot: Vec<_> = self.slots.borrow().clone();
        for slot in snapshot {
            if slot.connected.get() {
                (slot.callback)(argument);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.slots.borrow().is_empty()
    }
}

impl Signal<()> {
    /// `emit(&())`.
    pub fn fire(&self) {
        self.emit(&());
    }
}

/// A connection; dropping it disconnects. Keep it beside what the callback
/// uses, so neither outlives the other.
#[derive(Default)]
#[must_use = "dropping the subscription disconnects at once"]
pub struct Subscription {
    disconnect: Option<Box<dyn FnOnce()>>,
}

impl Subscription {
    /// Disconnects now.
    pub fn reset(&mut self) {
        if let Some(disconnect) = self.disconnect.take() {
            disconnect();
        }
    }

    /// Keeps the connection for the signal's whole life.
    pub fn forget(mut self) {
        self.disconnect = None;
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emits_to_connected_callbacks_until_dropped() {
        let signal = Signal::<i32>::new();
        let total = Rc::new(Cell::new(0));
        let t = total.clone();
        let subscription = signal.connect(move |n| t.set(t.get() + n));
        signal.emit(&2);
        signal.emit(&3);
        drop(subscription);
        signal.emit(&100);
        assert_eq!(total.get(), 5);
        assert!(signal.is_empty());
    }

    #[test]
    fn a_callback_may_disconnect_another_during_emission() {
        let signal = Rc::new(Signal::<()>::new());
        let second: Rc<RefCell<Option<Subscription>>> = Rc::new(RefCell::new(None));
        let calls = Rc::new(Cell::new(0));
        let s = second.clone();
        let _first = signal.connect(move |_| {
            s.borrow_mut().take();
        });
        let c = calls.clone();
        *second.borrow_mut() = Some(signal.connect(move |_| c.set(c.get() + 1)));
        signal.fire();
        assert_eq!(calls.get(), 0);
    }

    #[test]
    fn subscriptions_outliving_their_signal_are_harmless() {
        let signal = Signal::<()>::new();
        let subscription = signal.connect(|_| {});
        drop(signal);
        drop(subscription);
    }
}
