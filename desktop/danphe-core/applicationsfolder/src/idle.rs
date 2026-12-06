// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! When the service may end: nothing called for a while and nothing waiting
//! for an answer.

use std::future::poll_fn;
use std::sync::{Mutex, MutexGuard};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use async_io::Timer;

/// A timer that runs once, started anew by every call. When it runs out
/// while an answer is still awaited it stops, and the answer starts it
/// again.
pub struct Idle {
    timeout: Duration,
    state: Mutex<State>,
}

struct State {
    // None once the timer ran out.
    deadline: Option<Instant>,
    pending: usize,
    // The wait, while the timer is stopped.
    waker: Option<Waker>,
}

impl Idle {
    /// Started.
    pub fn new(timeout: Duration) -> Self {
        let state = State { deadline: Some(Instant::now() + timeout), pending: 0, waker: None };
        Self { timeout, state: Mutex::new(state) }
    }

    pub fn restart(&self) {
        let mut state = self.state();
        state.deadline = Some(Instant::now() + self.timeout);
        if let Some(waker) = state.waker.take() {
            waker.wake();
        }
    }

    /// An answer awaited until the value goes, which starts the timer again.
    pub fn pending(&self) -> Pending<'_> {
        self.state().pending += 1;
        Pending { idle: self }
    }

    /// Returns once the timer ran out with nothing pending.
    pub async fn wait(&self) {
        loop {
            let deadline = self.state().deadline;
            match deadline {
                Some(deadline) => {
                    Timer::at(deadline).await;
                    let mut state = self.state();
                    // Started again meanwhile: wait for the new deadline.
                    if state.deadline == Some(deadline) {
                        state.deadline = None;
                        if state.pending == 0 {
                            return;
                        }
                    }
                }
                None => {
                    poll_fn(|context| {
                        let mut state = self.state();
                        if state.deadline.is_some() {
                            return Poll::Ready(());
                        }
                        state.waker = Some(context.waker().clone());
                        Poll::Pending
                    })
                    .await
                }
            }
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

pub struct Pending<'a> {
    idle: &'a Idle,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.idle.state().pending -= 1;
        self.idle.restart();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const TICK: Duration = Duration::from_millis(100);

    #[test]
    fn ends_once_nothing_called_for_a_while() {
        let idle = Idle::new(TICK);
        let start = Instant::now();
        async_io::block_on(idle.wait());
        assert!(start.elapsed() >= TICK);
        assert!(start.elapsed() < TICK * 5);
    }

    #[test]
    fn every_call_starts_it_again() {
        let idle = Arc::new(Idle::new(TICK * 2));
        let start = Instant::now();
        let caller = Arc::clone(&idle);
        let calls = std::thread::spawn(move || {
            for _ in 0..3 {
                std::thread::sleep(TICK);
                caller.restart();
            }
        });
        async_io::block_on(idle.wait());
        calls.join().unwrap();
        assert!(start.elapsed() >= TICK * 5);
    }

    #[test]
    fn an_awaited_answer_keeps_it_until_a_while_after() {
        let idle = Arc::new(Idle::new(TICK));
        let start = Instant::now();
        let caller = Arc::clone(&idle);
        let answer = std::thread::spawn(move || {
            let pending = caller.pending();
            std::thread::sleep(TICK * 3);
            drop(pending);
        });
        async_io::block_on(idle.wait());
        answer.join().unwrap();
        // Ran out at one tick, waited for the answer at three, and ran a
        // whole tick after it.
        assert!(start.elapsed() >= TICK * 4);
        assert!(start.elapsed() < TICK * 8);
    }
}
