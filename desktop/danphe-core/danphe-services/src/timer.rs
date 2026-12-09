// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A timer on the thread's event loop that can be started over, stopped
//! and asked whether it runs; dropping it stops it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::event_loop::TimerId;

struct Inner {
    id: Cell<Option<TimerId>>,
    interval: Cell<Duration>,
    single_shot: Cell<bool>,
    callback: RefCell<Option<Rc<dyn Fn()>>>,
}

pub struct Timer(Rc<Inner>);

impl Default for Timer {
    fn default() -> Self {
        Timer::new()
    }
}

impl Timer {
    pub fn new() -> Timer {
        Timer(Rc::new(Inner {
            id: Cell::new(None),
            interval: Cell::new(Duration::ZERO),
            single_shot: Cell::new(false),
            callback: RefCell::new(None),
        }))
    }

    pub fn single_shot(interval: Duration, callback: impl Fn() + 'static) -> Timer {
        let timer = Timer::new();
        timer.set_single_shot(true);
        timer.set_interval(interval);
        timer.set_callback(callback);
        timer
    }

    pub fn set_single_shot(&self, single_shot: bool) {
        self.0.single_shot.set(single_shot);
    }

    pub fn set_interval(&self, interval: Duration) {
        self.0.interval.set(interval);
    }

    pub fn interval(&self) -> Duration {
        self.0.interval.get()
    }

    /// What runs each time it fires; it should hold its owner weakly.
    pub fn set_callback(&self, callback: impl Fn() + 'static) {
        *self.0.callback.borrow_mut() = Some(Rc::new(callback));
    }

    /// Starts it over with its interval.
    pub fn start(&self) {
        self.stop();
        let Some(event_loop) = EventLoop::current() else { return };
        let weak = Rc::downgrade(&self.0);
        let id = event_loop.start_timer(self.0.interval.get(), !self.0.single_shot.get(), move || {
            let Some(inner) = weak.upgrade() else { return };
            if inner.single_shot.get() {
                inner.id.set(None);
            }
            let callback = inner.callback.borrow().clone();
            if let Some(callback) = callback {
                callback();
            }
        });
        self.0.id.set(Some(id));
    }

    /// Starts it over with a new interval.
    pub fn start_with(&self, interval: Duration) {
        self.set_interval(interval);
        self.start();
    }

    pub fn stop(&self) {
        if let Some(id) = self.0.id.take() {
            if let Some(event_loop) = EventLoop::current() {
                event_loop.stop_timer(id);
            }
        }
    }

    pub fn is_active(&self) -> bool {
        match (self.0.id.get(), EventLoop::current()) {
            (Some(id), Some(event_loop)) => event_loop.is_timer_active(id),
            _ => false,
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.stop();
    }
}
