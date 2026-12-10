// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Work split into blocks over threads that are free right now.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};

use super::error::{Error, Result};

/// Folders from this size on spread even a refresh over threads.
pub(crate) const LARGE_FOLDER: usize = 20000;

pub(crate) fn ideal_thread_count() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get()).max(1)
}

/// Helpers for work split into blocks: half the logical CPUs work as fast as
/// all of them for less CPU time, and leave the interface and the compositor
/// theirs.
pub(crate) fn block_helpers(blocks: usize) -> usize {
    let half = (ideal_thread_count() / 2) as isize - 1;
    half.min(blocks as isize - 1).max(0) as usize
}

type Work = Box<dyn FnOnce() + Send>;

struct Queue {
    work: VecDeque<Work>,
    threads: usize,
    idle: usize,
}

struct Helpers {
    queue: Mutex<Queue>,
    wake: Condvar,
}

fn helpers() -> &'static Helpers {
    // Never dropped: its threads wait on it until the process ends.
    static HELPERS: OnceLock<Helpers> = OnceLock::new();
    HELPERS.get_or_init(|| Helpers { queue: Mutex::new(Queue { work: VecDeque::new(), threads: 0, idle: 0 }), wake: Condvar::new() })
}

fn thread_main() {
    let helpers = helpers();
    let mut queue = helpers.queue.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        queue.idle += 1;
        while queue.work.is_empty() {
            queue = helpers.wake.wait(queue).unwrap_or_else(|e| e.into_inner());
        }
        queue.idle -= 1;
        let work = queue.work.pop_front();
        drop(queue);
        if let Some(work) = work {
            work();
        }
        queue = helpers.queue.lock().unwrap_or_else(|e| e.into_inner());
    }
}

/// Hands work to a helper thread that is idle, or starts one while fewer
/// than the logical CPUs run; false when neither is possible right now.
fn try_start_helper(work: Work) -> bool {
    let helpers = helpers();
    let mut queue = helpers.queue.lock().unwrap_or_else(|e| e.into_inner());
    if queue.idle > queue.work.len() {
        queue.work.push_back(work);
        helpers.wake.notify_one();
        return true;
    }
    if queue.threads >= ideal_thread_count() {
        return false;
    }
    if std::thread::Builder::new().name("danphe-files".into()).spawn(thread_main).is_err() {
        return false;
    }
    queue.threads += 1;
    queue.work.push_back(work);
    helpers.wake.notify_one();
    true
}

/// Runs `body` on this thread and on up to `helpers` threads free right
/// now; `body` shares the work out itself and stops once `stop` is set,
/// after a failure. The first failure is returned once every run has
/// returned, as the helpers borrow this stack.
pub(crate) fn run_on_free_threads(helpers: usize, body: impl Fn(&AtomicBool) -> Result<()> + Sync) -> Result<()> {
    let stop = AtomicBool::new(false);
    let failure: Mutex<Option<Error>> = Mutex::new(None);
    let finished: Mutex<usize> = Mutex::new(0);
    let all_finished = Condvar::new();

    let run = || {
        if let Err(error) = body(&stop) {
            let mut failure = failure.lock().unwrap_or_else(|e| e.into_inner());
            if failure.is_none() {
                *failure = Some(error);
            }
            stop.store(true, Ordering::SeqCst);
        }
    };
    let helper = || {
        if catch_unwind(AssertUnwindSafe(&run)).is_err() {
            let mut failure = failure.lock().unwrap_or_else(|e| e.into_inner());
            if failure.is_none() {
                *failure = Some(Error::new(libc::EIO, ""));
            }
            stop.store(true, Ordering::SeqCst);
        }
        *finished.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        all_finished.notify_all();
    };
    let helper: &(dyn Fn() + Sync) = &helper;
    // SAFETY: every helper started here has run to its end before this
    // function returns or unwinds, so what it borrows outlives it.
    let helper: &'static (dyn Fn() + Sync) = unsafe { std::mem::transmute(helper) };

    // Only threads free now: queued helpers could wait behind work that
    // waits for them.
    let mut started = 0;
    while started < helpers && try_start_helper(Box::new(move || helper())) {
        started += 1;
    }

    let outcome = catch_unwind(AssertUnwindSafe(&run));

    let mut done = finished.lock().unwrap_or_else(|e| e.into_inner());
    while *done < started {
        done = all_finished.wait(done).unwrap_or_else(|e| e.into_inner());
    }
    drop(done);

    if let Err(panic) = outcome {
        resume_unwind(panic);
    }
    match failure.into_inner().unwrap_or_else(|e| e.into_inner()) {
        Some(error) => Err(error),
        None => Ok(()),
    }
}
