// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A timer on a loop, stopped when it goes. The callback may stop,
//! restart or drop the timer; inside it, reach the timer through a
//! [`WeakTimer`].

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use crate::event_loop::{EventLoop, TimerId};

struct Inner {
    event_loop: EventLoop,
    interval: Cell<Duration>,
    single_shot: Cell<bool>,
    id: Cell<Option<TimerId>>,
    on_timeout: RefCell<Option<Rc<RefCell<dyn FnMut()>>>>,
}

impl Inner {
    fn start(self: &Rc<Self>) {
        // A running timer moves its deadline.
        if let Some(id) = self.id.get() {
            if self.event_loop.restart_timer(id, self.interval.get()) {
                return;
            }
        }
        self.stop();
        // Always repeating underneath: the single-shot flag is read at each
        // expiry, so it may change while the timer runs.
        let weak = Rc::downgrade(self);
        let id = self.event_loop.start_timer(self.interval.get(), true, move || {
            let Some(inner) = weak.upgrade() else { return };
            if inner.single_shot.get() {
                inner.stop();
            }
            let callback = inner.on_timeout.borrow().clone();
            if let Some(callback) = callback {
                (callback.borrow_mut())();
            }
        });
        self.id.set(Some(id));
    }

    fn stop(&self) {
        if let Some(id) = self.id.take() {
            self.event_loop.stop_timer(id);
        }
    }
}

pub struct Timer {
    inner: Rc<Inner>,
}

impl Timer {
    /// On the calling thread's loop.
    ///
    /// # Panics
    /// Without a loop on this thread.
    pub fn new() -> Timer {
        Timer::with_loop(&EventLoop::current().expect("a timer needs an event loop on its thread"))
    }

    pub fn with_loop(event_loop: &EventLoop) -> Timer {
        Timer {
            inner: Rc::new(Inner {
                event_loop: event_loop.clone(),
                interval: Cell::new(Duration::ZERO),
                single_shot: Cell::new(false),
                id: Cell::new(None),
                on_timeout: RefCell::new(None),
            }),
        }
    }

    /// Called at each expiry.
    pub fn set_on_timeout(&self, callback: impl FnMut() + 'static) {
        *self.inner.on_timeout.borrow_mut() = Some(Rc::new(RefCell::new(callback)));
    }

    pub fn interval(&self) -> Duration {
        self.inner.interval.get()
    }

    /// Takes effect at the next start.
    pub fn set_interval(&self, interval: Duration) {
        self.inner.interval.set(interval);
    }

    pub fn is_single_shot(&self) -> bool {
        self.inner.single_shot.get()
    }

    /// Read at every expiry, so it also changes a running timer.
    pub fn set_single_shot(&self, single_shot: bool) {
        self.inner.single_shot.set(single_shot);
    }

    /// Starts or restarts the timer.
    pub fn start(&self) {
        self.inner.start();
    }

    pub fn start_with(&self, interval: Duration) {
        self.inner.interval.set(interval);
        self.inner.start();
    }

    pub fn stop(&self) {
        self.inner.stop();
    }

    pub fn is_active(&self) -> bool {
        self.inner.id.get().is_some()
    }

    /// A handle for the callback, which does nothing once the timer is gone.
    pub fn downgrade(&self) -> WeakTimer {
        WeakTimer { inner: Rc::downgrade(&self.inner) }
    }
}

impl Default for Timer {
    fn default() -> Self {
        Timer::new()
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.inner.stop();
    }
}

/// A timer reached without owning it.
#[derive(Clone)]
pub struct WeakTimer {
    inner: Weak<Inner>,
}

impl WeakTimer {
    pub fn start(&self) {
        if let Some(inner) = self.inner.upgrade() {
            inner.start();
        }
    }

    pub fn start_with(&self, interval: Duration) {
        if let Some(inner) = self.inner.upgrade() {
            inner.interval.set(interval);
            inner.start();
        }
    }

    pub fn stop(&self) {
        if let Some(inner) = self.inner.upgrade() {
            inner.stop();
        }
    }

    pub fn is_active(&self) -> bool {
        self.inner.upgrade().is_some_and(|inner| inner.id.get().is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn quit_after(event_loop: &EventLoop, after: Duration) {
        let me = event_loop.clone();
        event_loop.start_timer(after, false, move || me.quit(0));
    }

    #[test]
    fn current_loop_follows_creation() {
        let outer = EventLoop::new().unwrap();
        let same = |a: &EventLoop, b: &EventLoop| {
            let flag = Rc::new(Cell::new(false));
            let f = flag.clone();
            a.post(move || f.set(true));
            b.turn(Some(Duration::ZERO));
            flag.get()
        };
        assert!(same(&EventLoop::current().unwrap(), &outer));
        {
            let inner = EventLoop::new().unwrap();
            assert!(same(&EventLoop::current().unwrap(), &inner));
        }
        assert!(same(&EventLoop::current().unwrap(), &outer));
    }

    #[test]
    fn single_shot_fires_once() {
        let event_loop = EventLoop::new().unwrap();
        let timer = Timer::new();
        let count = Rc::new(Cell::new(0));
        timer.set_single_shot(true);
        let c = count.clone();
        timer.set_on_timeout(move || c.set(c.get() + 1));
        timer.start_with(Duration::from_millis(2));
        assert!(timer.is_active());
        quit_after(&event_loop, Duration::from_millis(30));
        event_loop.run();
        assert_eq!(count.get(), 1);
        assert!(!timer.is_active());
    }

    #[test]
    fn restart_postpones_and_stop_cancels() {
        let event_loop = EventLoop::new().unwrap();
        let timer = Timer::new();
        timer.set_single_shot(true);
        let count = Rc::new(Cell::new(0));
        let c = count.clone();
        timer.set_on_timeout(move || c.set(c.get() + 1));
        timer.start_with(Duration::from_millis(20));
        let weak = timer.downgrade();
        event_loop.start_timer(Duration::from_millis(10), false, move || weak.start());
        let c = count.clone();
        event_loop.start_timer(Duration::from_millis(25), false, move || assert_eq!(c.get(), 0));
        quit_after(&event_loop, Duration::from_millis(45));
        event_loop.run();
        assert_eq!(count.get(), 1);

        timer.start_with(Duration::from_millis(5));
        timer.stop();
        quit_after(&event_loop, Duration::from_millis(20));
        event_loop.run();
        assert_eq!(count.get(), 1);
    }

    #[test]
    fn repeating_timer_may_drop_itself() {
        let event_loop = EventLoop::new().unwrap();
        let slot: Rc<RefCell<Option<Timer>>> = Rc::new(RefCell::new(Some(Timer::with_loop(&event_loop))));
        let count = Rc::new(Cell::new(0));
        let (c, s) = (count.clone(), slot.clone());
        slot.borrow().as_ref().unwrap().set_on_timeout(move || {
            c.set(c.get() + 1);
            if c.get() == 3 {
                let gone = s.borrow_mut().take();
                drop(gone);
            }
        });
        slot.borrow().as_ref().unwrap().start_with(Duration::from_millis(2));
        quit_after(&event_loop, Duration::from_millis(40));
        event_loop.run();
        assert_eq!(count.get(), 3);
    }

    #[test]
    fn single_shot_flag_is_read_at_each_expiry() {
        let event_loop = EventLoop::new().unwrap();
        let count = Rc::new(Cell::new(0));
        {
            let timer = Timer::with_loop(&event_loop);
            let c = count.clone();
            timer.set_on_timeout(move || c.set(c.get() + 1));
            timer.start_with(Duration::from_millis(2));
            timer.set_single_shot(true);
            quit_after(&event_loop, Duration::from_millis(30));
            event_loop.run();
            assert_eq!(count.get(), 1);
            assert!(!timer.is_active());
        }

        count.set(0);
        let repeating = Timer::with_loop(&event_loop);
        repeating.set_single_shot(true);
        let (c, weak, me) = (count.clone(), repeating.downgrade(), event_loop.clone());
        repeating.set_on_timeout(move || {
            c.set(c.get() + 1);
            if c.get() == 3 {
                weak.stop();
                me.quit(0);
            }
        });
        repeating.start_with(Duration::from_millis(2));
        repeating.set_single_shot(false);
        let guard = {
            let me = event_loop.clone();
            event_loop.start_timer(Duration::from_secs(2), false, move || me.quit(0))
        };
        event_loop.run();
        event_loop.stop_timer(guard);
        assert_eq!(count.get(), 3);
    }

    #[test]
    fn dropped_owner_is_never_called() {
        let event_loop = EventLoop::new().unwrap();
        let fired = Rc::new(Cell::new(false));
        {
            let timer = Timer::with_loop(&event_loop);
            let f = fired.clone();
            timer.set_on_timeout(move || f.set(true));
            timer.start_with(Duration::from_millis(1));
            timer.set_single_shot(true);
        }
        quit_after(&event_loop, Duration::from_millis(20));
        event_loop.run();
        assert!(!fired.get());
    }

    #[test]
    fn restarts_move_the_deadline_both_ways() {
        let event_loop = EventLoop::new().unwrap();
        let timer = Timer::new();
        timer.set_single_shot(true);
        let fired: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        let f = fired.clone();
        timer.set_on_timeout(move || f.set(Some(Instant::now())));
        let start = Instant::now();
        timer.start_with(Duration::from_millis(10));
        let restarts = Rc::new(Cell::new(0));
        let (weak, r) = (timer.downgrade(), restarts.clone());
        let pusher = event_loop.start_timer(Duration::from_millis(2), true, move || {
            if start.elapsed() < Duration::from_millis(30) {
                weak.start_with(Duration::from_millis(10));
                r.set(r.get() + 1);
            }
        });
        quit_after(&event_loop, Duration::from_millis(80));
        event_loop.run();
        event_loop.stop_timer(pusher);
        assert!(restarts.get() > 5);
        let at = fired.get().expect("fired") - start;
        assert!(at >= Duration::from_millis(30), "{at:?}");
        assert!(at < Duration::from_millis(60), "{at:?}");

        fired.set(None);
        let again = Instant::now();
        timer.start_with(Duration::from_millis(50));
        let weak = timer.downgrade();
        event_loop.start_timer(Duration::from_millis(5), false, move || weak.start_with(Duration::from_millis(5)));
        quit_after(&event_loop, Duration::from_millis(40));
        event_loop.run();
        assert!(fired.get().expect("fired") - again < Duration::from_millis(30));
    }
}
