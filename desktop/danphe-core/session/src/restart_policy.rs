// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Bounded restarts for a session process. The compositor keeps running
//! either way: a session missing one of its processes is recoverable, a
//! restart loop is not.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::timer::Timer;
use crate::{critical, warning};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_restarts: i32,
    /// A process that stayed up this long was not crash-looping, so it gets
    /// a fresh count.
    pub stable_uptime_ms: i64,
    pub delay_ms: i32,
    pub backoff_ms: i32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { max_restarts: 5, stable_uptime_ms: 30000, delay_ms: 1000, backoff_ms: 2000 }
    }
}

struct Inner {
    name: String,
    limits: Limits,
    timer: Timer,
    started_at: Cell<Option<Instant>>,
    restarts: Cell<i32>,
    stopped: Cell<bool>,
    gave_up: Cell<bool>,
}

pub struct RestartPolicy {
    inner: Rc<Inner>,
}

impl RestartPolicy {
    pub fn new(name: &str, restart: impl Fn() + 'static) -> RestartPolicy {
        Self::with_limits(name, restart, Limits::default())
    }

    pub fn with_limits(name: &str, restart: impl Fn() + 'static, limits: Limits) -> RestartPolicy {
        let inner = Rc::new(Inner {
            name: name.to_owned(),
            limits,
            timer: Timer::new(),
            started_at: Cell::new(None),
            restarts: Cell::new(0),
            stopped: Cell::new(false),
            gave_up: Cell::new(false),
        });
        let weak = Rc::downgrade(&inner);
        inner.timer.set_callback(move || {
            if weak.upgrade().is_some_and(|inner| !inner.stopped.get()) {
                restart();
            }
        });
        RestartPolicy { inner }
    }

    /// Call on every start, the first included.
    pub fn started(&self) {
        self.inner.started_at.set(Some(Instant::now()));
    }

    pub fn exited(&self, code: i32, crashed: bool) {
        let inner = &self.inner;
        if inner.stopped.get() || inner.timer.is_active() {
            return;
        }
        let stable = Duration::from_millis(inner.limits.stable_uptime_ms.max(0) as u64);
        if inner.started_at.get().is_some_and(|started| started.elapsed() >= stable) {
            inner.restarts.set(0);
        }
        if inner.restarts.get() >= inner.limits.max_restarts {
            critical!(inner.name, "failed", inner.restarts.get(), "times; not restarting it again");
            inner.gave_up.set(true);
            return;
        }
        let delay = inner.limits.delay_ms + inner.restarts.get() * inner.limits.backoff_ms;
        inner.restarts.set(inner.restarts.get() + 1);
        warning!(
            inner.name,
            "exited",
            code,
            if crashed { "(crashed)" } else { "(normally)" },
            "- restarting in",
            delay,
            "ms"
        );
        inner.timer.start(Duration::from_millis(delay.max(0) as u64));
    }

    /// Cancels a pending restart; later exits are ignored.
    pub fn stop(&self) {
        self.inner.stopped.set(true);
        self.inner.timer.stop();
    }

    pub fn is_pending(&self) -> bool {
        self.inner.timer.is_active()
    }

    pub fn has_given_up(&self) -> bool {
        self.inner.gave_up.get()
    }
}
