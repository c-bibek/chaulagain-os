// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A single-shot timer on the thread's event loop: started again, it
//! waits its full interval anew; it stops when it goes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::event_loop::TimerId;

struct Inner {
    event_loop: EventLoop,
    id: Cell<Option<TimerId>>,
    callback: RefCell<Option<Rc<dyn Fn()>>>,
}

pub struct Timer {
    inner: Rc<Inner>,
}

impl Default for Timer {
    fn default() -> Self {
        Self::new()
    }
}

impl Timer {
    /// A timer on the thread's current loop.
    pub fn new() -> Timer {
        let event_loop = EventLoop::current().expect("a timer needs the thread's event loop");
        Timer { inner: Rc::new(Inner { event_loop, id: Cell::new(None), callback: RefCell::new(None) }) }
    }

    /// What runs when the time is up.
    pub fn set_callback(&self, callback: impl Fn() + 'static) {
        *self.inner.callback.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn start(&self, interval: Duration) {
        self.stop();
        let weak = Rc::downgrade(&self.inner);
        let id = self.inner.event_loop.start_timer(interval, false, move || {
            let Some(inner) = weak.upgrade() else { return };
            inner.id.set(None);
            let callback = inner.callback.borrow().clone();
            if let Some(callback) = callback {
                callback();
            }
        });
        self.inner.id.set(Some(id));
    }

    pub fn stop(&self) {
        if let Some(id) = self.inner.id.take() {
            self.inner.event_loop.stop_timer(id);
        }
    }

    pub fn is_active(&self) -> bool {
        self.inner.id.get().is_some_and(|id| self.inner.event_loop.is_timer_active(id))
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.stop();
    }
}
