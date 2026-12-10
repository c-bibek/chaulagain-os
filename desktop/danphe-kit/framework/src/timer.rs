// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A timer on the current loop that can be started again, stopped and
//! asked whether it runs; stopped when it goes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::event_loop::TimerId;

type Callback = Rc<RefCell<Option<Box<dyn FnMut()>>>>;

pub struct Timer {
    event_loop: Option<EventLoop>,
    id: Rc<Cell<Option<TimerId>>>,
    interval: Cell<Duration>,
    single_shot: Cell<bool>,
    callback: Callback,
}

impl Default for Timer {
    fn default() -> Self {
        Timer::new()
    }
}

impl Timer {
    /// On the calling thread's loop.
    pub fn new() -> Timer {
        Timer {
            event_loop: EventLoop::current(),
            id: Rc::new(Cell::new(None)),
            interval: Cell::new(Duration::ZERO),
            single_shot: Cell::new(false),
            callback: Rc::new(RefCell::new(None)),
        }
    }

    /// What runs when it expires; it may stop or start the timer again.
    pub fn set_on_timeout(&self, callback: impl FnMut() + 'static) {
        *self.callback.borrow_mut() = Some(Box::new(callback));
    }

    pub fn set_interval(&self, interval: Duration) {
        self.interval.set(interval);
    }

    pub fn interval(&self) -> Duration {
        self.interval.get()
    }

    pub fn set_single_shot(&self, single_shot: bool) {
        self.single_shot.set(single_shot);
    }

    pub fn is_active(&self) -> bool {
        self.id.get().is_some()
    }

    /// Starts or restarts the timer.
    pub fn start(&self) {
        self.stop();
        let Some(event_loop) = &self.event_loop else { return };
        let single_shot = self.single_shot.get();
        let (id, callback) = (self.id.clone(), self.callback.clone());
        let timer = event_loop.start_timer(self.interval.get(), !single_shot, move || {
            if single_shot {
                id.set(None);
            }
            // Taken out while it runs, so it may set another.
            let taken = callback.borrow_mut().take();
            if let Some(mut run) = taken {
                run();
                let mut slot = callback.borrow_mut();
                if slot.is_none() {
                    *slot = Some(run);
                }
            }
        });
        self.id.set(Some(timer));
    }

    pub fn start_with(&self, interval: Duration) {
        self.interval.set(interval);
        self.start();
    }

    pub fn stop(&self) {
        if let (Some(id), Some(event_loop)) = (self.id.take(), &self.event_loop) {
            event_loop.stop_timer(id);
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.stop();
    }
}
