// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Work on other threads whose result comes back to the loop of the thread
//! that asked for it, for the decoders: a small thread pool and the jobs it
//! hands out. Kept to the kit until danphe-base has its own pool.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};

use danphe_base::event_loop::EventLoop;

type Task = Box<dyn FnOnce() + Send>;

struct Queue {
    tasks: VecDeque<Task>,
    threads: usize,
    idle: usize,
}

/// Threads started as work arrives, up to a limit; they stay for the life
/// of the program.
pub(crate) struct ThreadPool {
    maximum: usize,
    queue: Arc<(Mutex<Queue>, Condvar)>,
}

impl ThreadPool {
    pub(crate) fn new(maximum: usize) -> ThreadPool {
        ThreadPool {
            maximum: maximum.max(1),
            queue: Arc::new((Mutex::new(Queue { tasks: VecDeque::new(), threads: 0, idle: 0 }), Condvar::new())),
        }
    }

    /// As many threads as cores.
    pub(crate) fn global() -> &'static ThreadPool {
        static GLOBAL: OnceLock<ThreadPool> = OnceLock::new();
        GLOBAL.get_or_init(|| ThreadPool::new(std::thread::available_parallelism().map_or(1, |n| n.get())))
    }

    fn post(&self, task: Task) {
        let (lock, wake) = &*self.queue;
        let mut queue = lock.lock().unwrap_or_else(PoisonError::into_inner);
        queue.tasks.push_back(task);
        if queue.idle > 0 || queue.threads >= self.maximum {
            wake.notify_one();
            return;
        }
        queue.threads += 1;
        drop(queue);
        let shared = self.queue.clone();
        std::thread::spawn(move || {
            let (lock, wake) = &*shared;
            loop {
                let task = {
                    let mut queue = lock.lock().unwrap_or_else(PoisonError::into_inner);
                    loop {
                        if let Some(task) = queue.tasks.pop_front() {
                            break task;
                        }
                        queue.idle += 1;
                        queue = wake.wait(queue).unwrap_or_else(PoisonError::into_inner);
                        queue.idle -= 1;
                    }
                };
                task();
            }
        });
    }

    /// Runs `work` on a pool thread, then `done` with its result on this
    /// thread's loop, unless the job has gone by then. Without a loop the
    /// result is dropped.
    pub(crate) fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(T) + 'static,
    ) -> Job {
        let state = Arc::new(AtomicBool::new(false));
        let Some(event_loop) = EventLoop::current() else {
            return Job { id: 0, cancelled: state };
        };
        let id = NEXT_JOB.with(|next| next.replace(next.get() + 1));
        let deliver: Box<dyn FnOnce(Box<dyn std::any::Any>)> = Box::new(move |result| {
            if let Ok(result) = result.downcast::<T>() {
                done(*result);
            }
        });
        WAITING.with(|waiting| waiting.borrow_mut().insert(id, deliver));
        let handle = event_loop.handle();
        let cancelled = state.clone();
        self.post(Box::new(move || {
            if cancelled.load(Ordering::Acquire) {
                return;
            }
            let result = work();
            handle.post(move || {
                let deliver = WAITING.with(|waiting| waiting.borrow_mut().remove(&id));
                if let (Some(deliver), false) = (deliver, cancelled.load(Ordering::Acquire)) {
                    deliver(Box::new(result));
                }
            });
        }));
        Job { id, cancelled: state }
    }
}

thread_local! {
    static WAITING: RefCell<HashMap<u64, Box<dyn FnOnce(Box<dyn std::any::Any>)>>> = RefCell::new(HashMap::new());
    static NEXT_JOB: Cell<u64> = const { Cell::new(1) };
}

/// A result on its way back to the loop. When the job is dropped or
/// cancelled, work not started yet is skipped, work under way runs to its
/// end, and its result is dropped. Keep it in the object the result is for.
#[derive(Default)]
pub(crate) struct Job {
    id: u64,
    cancelled: Arc<AtomicBool>,
}

impl Job {
    /// Until the result is delivered or dropped.
    pub(crate) fn is_pending(&self) -> bool {
        self.id != 0
            && !self.cancelled.load(Ordering::Acquire)
            && WAITING.with(|waiting| waiting.borrow().contains_key(&self.id))
    }

    pub(crate) fn cancel(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if self.id != 0 {
            // The callback and what it holds go now, on its own thread.
            let _ = WAITING.try_with(|waiting| waiting.borrow_mut().remove(&self.id));
            self.id = 0;
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Runs `work` on the global pool and `done` back on this thread's loop.
pub(crate) fn run_in_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(T) + 'static,
) -> Job {
    ThreadPool::global().run(work, done)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::time::Duration;

    use super::*;

    fn turn_until(event_loop: &EventLoop, done: impl Fn() -> bool) {
        for _ in 0..500 {
            if done() {
                return;
            }
            event_loop.turn(Some(Duration::from_millis(10)));
        }
    }

    #[test]
    fn results_come_back_to_the_loop_unless_the_job_went() {
        let event_loop = EventLoop::new().unwrap();
        let got = Rc::new(Cell::new(0));
        let into = got.clone();
        let job = run_in_thread(|| 6 * 7, move |value| into.set(value));
        assert!(job.is_pending());
        turn_until(&event_loop, || got.get() != 0);
        assert_eq!(got.get(), 42);
        assert!(!job.is_pending());

        let dropped = Rc::new(Cell::new(false));
        let into = dropped.clone();
        let pool = ThreadPool::new(1);
        let job = pool.run(
            || {
                std::thread::sleep(Duration::from_millis(30));
                1
            },
            move |_| into.set(true),
        );
        drop(job);
        let other = Rc::new(Cell::new(false));
        let into = other.clone();
        let _job = pool.run(|| 2, move |_| into.set(true));
        turn_until(&event_loop, || other.get());
        assert!(other.get());
        assert!(!dropped.get());
    }
}
