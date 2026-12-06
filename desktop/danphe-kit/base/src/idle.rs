// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A single-shot timer that every sign of activity starts over, for a
//! service that leaves after a while without any.

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use event_listener::Event;
use futures_lite::FutureExt;

pub struct IdleTimer {
    interval: Duration,
    // When it runs out; None once it has, until started again.
    deadline: Mutex<Option<Instant>>,
    started: Event,
}

impl IdleTimer {
    /// Running: it runs out `interval` from now.
    pub fn new(interval: Duration) -> Self {
        let timer = IdleTimer { interval, deadline: Mutex::new(None), started: Event::new() };
        timer.start();
        timer
    }

    /// Runs out `interval` from now, running or not.
    pub fn start(&self) {
        *self.deadline() = Some(Instant::now() + self.interval);
        self.started.notify(usize::MAX);
    }

    /// Returns when it runs out, and stays stopped then until started.
    pub async fn expired(&self) {
        loop {
            let started = self.started.listen();
            let deadline = {
                let mut deadline = self.deadline();
                match *deadline {
                    Some(at) if at <= Instant::now() => {
                        *deadline = None;
                        return;
                    }
                    pending => pending,
                }
            };
            match deadline {
                Some(at) => {
                    async {
                        async_io::Timer::at(at).await;
                    }
                    .or(started)
                    .await
                }
                None => started.await,
            }
        }
    }

    fn deadline(&self) -> MutexGuard<'_, Option<Instant>> {
        self.deadline.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starting_again_postpones_it() {
        async_io::block_on(async {
            let timer = IdleTimer::new(Duration::from_millis(150));
            let begun = Instant::now();
            let restart = async {
                async_io::Timer::after(Duration::from_millis(100)).await;
                timer.start();
                std::future::pending::<()>().await
            };
            timer.expired().or(restart).await;
            assert!(begun.elapsed() >= Duration::from_millis(250));
        });
    }

    #[test]
    fn stays_stopped_until_started() {
        async_io::block_on(async {
            let timer = IdleTimer::new(Duration::from_millis(20));
            timer.expired().await;
            let again = async {
                timer.expired().await;
                true
            };
            let later = async {
                async_io::Timer::after(Duration::from_millis(150)).await;
                false
            };
            assert!(!again.or(later).await);
        });
    }
}
