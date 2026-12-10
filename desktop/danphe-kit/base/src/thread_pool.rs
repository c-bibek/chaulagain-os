// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Work on other threads, with each result handed back to the loop of the
//! thread that asked for it. A [`Job`] stands for the result on its way:
//! when it goes or is cancelled, the work still runs to its end but its
//! result is dropped. Keep it in the object the result is for.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;

use crate::event_loop::EventLoop;

type Work = Box<dyn FnOnce() + Send>;

struct JobState {
    cancelled: AtomicBool,
    finished: AtomicBool,
}

thread_local! {
    // The `done` callbacks of this thread's jobs, which may hold `Rc`s and
    // so never leave it; the results come to them.
    static PENDING: RefCell<HashMap<u64, Box<dyn Any>>> = RefCell::new(HashMap::new());
    static NEXT_JOB: Cell<u64> = const { Cell::new(1) };
}

/// The result of work handed to a thread, on its way back to the loop.
#[must_use = "the result is dropped when the job goes"]
#[derive(Default)]
pub struct Job {
    state: Option<(u64, Arc<JobState>)>,
    // Made, cancelled and dropped on its loop's thread.
    _thread: PhantomData<Rc<()>>,
}

impl Job {
    /// Until the result is delivered or dropped.
    pub fn is_pending(&self) -> bool {
        self.state.as_ref().is_some_and(|(_, state)| {
            !state.finished.load(Ordering::Acquire) && !state.cancelled.load(Ordering::Acquire)
        })
    }

    pub fn cancel(&mut self) {
        if let Some((id, state)) = self.state.take() {
            state.cancelled.store(true, Ordering::Release);
            let done = PENDING.with(|pending| pending.borrow_mut().remove(&id));
            drop(done);
        }
    }

    /// Lets the result arrive although the job goes.
    pub fn detach(&mut self) {
        self.state = None;
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct Queue {
    work: VecDeque<Work>,
    threads: Vec<JoinHandle<()>>,
    idle: usize,
    stopping: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
}

/// Threads that run work as it arrives, up to a number of them.
pub struct ThreadPool {
    max_threads: usize,
    shared: Arc<Shared>,
}

impl ThreadPool {
    /// Threads start as work arrives, up to `max_threads` (at least one).
    pub fn new(max_threads: usize) -> ThreadPool {
        ThreadPool {
            max_threads: max_threads.max(1),
            shared: Arc::new(Shared {
                queue: Mutex::new(Queue { work: VecDeque::new(), threads: Vec::new(), idle: 0, stopping: false }),
                wake: Condvar::new(),
            }),
        }
    }

    /// As many threads as cores.
    pub fn global() -> &'static ThreadPool {
        static POOL: OnceLock<ThreadPool> = OnceLock::new();
        POOL.get_or_init(|| ThreadPool::new(std::thread::available_parallelism().map_or(1, |n| n.get())))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.shared.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits for the work that has started; the rest, and work posted
    /// later, is dropped.
    pub fn shutdown(&self) {
        let threads = {
            let mut queue = self.lock();
            queue.stopping = true;
            queue.work.clear();
            std::mem::take(&mut queue.threads)
        };
        self.shared.wake.notify_all();
        for thread in threads {
            let _ = thread.join();
        }
    }

    /// Runs the work on a pool thread, and nothing after it.
    pub fn post(&self, work: impl FnOnce() + Send + 'static) {
        {
            let mut queue = self.lock();
            if queue.stopping {
                return;
            }
            queue.work.push_back(Box::new(work));
            if queue.idle == 0 && queue.threads.len() < self.max_threads {
                let shared = self.shared.clone();
                if let Ok(thread) =
                    std::thread::Builder::new().name("danphe-pool".into()).spawn(move || thread_main(&shared))
                {
                    queue.threads.push(thread);
                }
            }
        }
        self.shared.wake.notify_one();
    }

    /// Runs `work` on a pool thread, then `done` with its result on the
    /// calling thread's loop.
    ///
    /// # Panics
    /// Without a loop on this thread.
    pub fn run<R: Send + 'static>(
        &self,
        work: impl FnOnce() -> R + Send + 'static,
        done: impl FnOnce(R) + 'static,
    ) -> Job {
        let handle = EventLoop::current().expect("a job needs an event loop on its thread").handle();
        let state = Arc::new(JobState { cancelled: AtomicBool::new(false), finished: AtomicBool::new(false) });
        let id = NEXT_JOB.with(|next| next.replace(next.get() + 1));
        let done: Box<dyn FnOnce(R)> = Box::new(done);
        PENDING.with(|pending| pending.borrow_mut().insert(id, Box::new(done)));
        let shared_state = state.clone();
        self.post(move || {
            let result = work();
            handle.post(move || deliver(id, &shared_state, result));
        });
        Job { state: Some((id, state)), _thread: PhantomData }
    }
}

// On the job's own thread: hands the result to its callback, unless the job
// went meanwhile.
fn deliver<R: 'static>(id: u64, state: &JobState, result: R) {
    let Some(done) = PENDING.with(|pending| pending.borrow_mut().remove(&id)) else { return };
    if state.cancelled.load(Ordering::Acquire) {
        return;
    }
    state.finished.store(true, Ordering::Release);
    if let Ok(done) = done.downcast::<Box<dyn FnOnce(R)>>() {
        done(result);
    }
}

impl Drop for ThreadPool {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn thread_main(shared: &Shared) {
    let mut queue = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        queue.idle += 1;
        while !queue.stopping && queue.work.is_empty() {
            queue = shared.wake.wait(queue).unwrap_or_else(|e| e.into_inner());
        }
        queue.idle -= 1;
        if queue.stopping {
            return;
        }
        let Some(work) = queue.work.pop_front() else { continue };
        drop(queue);
        work();
        queue = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
    }
}

/// Runs `work` on the global pool and `done` with its result back on this
/// thread's loop.
pub fn run_in_thread<R: Send + 'static>(
    work: impl FnOnce() -> R + Send + 'static,
    done: impl FnOnce(R) + 'static,
) -> Job {
    ThreadPool::global().run(work, done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicI32;
    use std::time::Duration;

    fn quit_after(event_loop: &EventLoop, after: Duration) {
        let me = event_loop.clone();
        event_loop.start_timer(after, false, move || me.quit(0));
    }

    #[test]
    fn result_arrives_on_the_loop_thread() {
        let event_loop = EventLoop::new().unwrap();
        let loop_thread = std::thread::current().id();
        let work_thread = Arc::new(Mutex::new(None));
        let result = Rc::new(RefCell::new(String::new()));
        let (w, r, me) = (work_thread.clone(), result.clone(), event_loop.clone());
        let job = run_in_thread(
            move || {
                *w.lock().unwrap() = Some(std::thread::current().id());
                "done".to_owned()
            },
            move |value| {
                assert_eq!(std::thread::current().id(), loop_thread);
                *r.borrow_mut() = value;
                me.quit(0);
            },
        );
        assert!(job.is_pending());
        event_loop.run();
        assert_eq!(*result.borrow(), "done");
        assert_ne!(work_thread.lock().unwrap().unwrap(), loop_thread);
        assert!(!job.is_pending());
    }

    #[test]
    fn move_only_results_and_unit_work() {
        let event_loop = EventLoop::new().unwrap();
        let value = Rc::new(Cell::new(0));
        let ran = Rc::new(Cell::new(false));
        let v = value.clone();
        let _first = run_in_thread(|| Box::new(42), move |result: Box<i32>| v.set(*result));
        let (r, me) = (ran.clone(), event_loop.clone());
        let _second = run_in_thread(|| {}, move |()| {
            r.set(true);
            me.quit(0);
        });
        event_loop.run();
        if value.get() == 0 {
            quit_after(&event_loop, Duration::from_millis(50));
            event_loop.run();
        }
        assert_eq!(value.get(), 42);
        assert!(ran.get());
    }

    #[test]
    fn dropped_job_drops_its_result() {
        let event_loop = EventLoop::new().unwrap();
        let delivered = Rc::new(Cell::new(false));
        {
            let d = delivered.clone();
            let _job = run_in_thread(
                || {
                    std::thread::sleep(Duration::from_millis(10));
                    1
                },
                move |_| d.set(true),
            );
        }
        let d = delivered.clone();
        let mut replaced = run_in_thread(|| 1, move |_| d.set(true));
        assert!(replaced.is_pending());
        replaced = run_in_thread(|| 2, |value| assert_eq!(value, 2));
        quit_after(&event_loop, Duration::from_millis(50));
        event_loop.run();
        assert!(!delivered.get());
        drop(replaced);
    }

    #[test]
    fn result_for_a_gone_loop_is_dropped() {
        let pool = ThreadPool::new(1);
        let delivered = Rc::new(Cell::new(false));
        let mut job;
        {
            let _event_loop = EventLoop::new().unwrap();
            let d = delivered.clone();
            job = pool.run(
                || {
                    std::thread::sleep(Duration::from_millis(20));
                    1
                },
                move |_| d.set(true),
            );
        }
        job.detach();
        std::thread::sleep(Duration::from_millis(40));
        assert!(!delivered.get());
    }

    #[test]
    fn single_thread_pool_keeps_order() {
        let event_loop = EventLoop::new().unwrap();
        let pool = ThreadPool::new(1);
        let order = Rc::new(RefCell::new(Vec::new()));
        let mut jobs = Vec::new();
        for i in 0..5 {
            let (o, me) = (order.clone(), event_loop.clone());
            jobs.push(pool.run(move || i, move |value| {
                o.borrow_mut().push(value);
                if o.borrow().len() == 5 {
                    me.quit(0);
                }
            }));
        }
        event_loop.run();
        assert_eq!(*order.borrow(), [0, 1, 2, 3, 4]);
    }

    #[test]
    fn shutdown_waits_for_started_work_and_drops_the_rest() {
        let pool = ThreadPool::new(1);
        let started = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let later = Arc::new(AtomicI32::new(0));
        let (s, f) = (started.clone(), finished.clone());
        pool.post(move || {
            s.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(30));
            f.store(true, Ordering::SeqCst);
        });
        let l = later.clone();
        pool.post(move || {
            l.fetch_add(1, Ordering::SeqCst);
        });
        while !started.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        pool.shutdown();
        assert!(finished.load(Ordering::SeqCst));
        let l = later.clone();
        pool.post(move || {
            l.fetch_add(1, Ordering::SeqCst);
        });
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(later.load(Ordering::SeqCst), 0);
    }
}
