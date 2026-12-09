// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Work on a thread of its own whose result comes back to the loop. When the
//! job goes first, the work still runs to its end but its result is dropped.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use danphe_base::EventLoop;

type Done = Box<dyn FnOnce(Box<dyn Any + Send>)>;

thread_local! {
    static WAITING: RefCell<HashMap<u64, Done>> = RefCell::new(HashMap::new());
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

/// A result on its way back; dropping it drops the result.
#[must_use = "dropping the job drops its result"]
pub struct Job {
    id: u64,
}

impl Drop for Job {
    fn drop(&mut self) {
        let done = WAITING.with(|waiting| waiting.borrow_mut().remove(&self.id));
        drop(done);
    }
}

fn deliver(id: u64, result: Box<dyn Any + Send>) {
    let done = WAITING.with(|waiting| waiting.borrow_mut().remove(&id));
    if let Some(done) = done {
        done(result);
    }
}

/// Runs `work` on a thread, then `done` with its result on the current
/// loop, unless the job has gone by then.
pub fn run_in_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(T) + 'static,
) -> Job {
    let id = NEXT.with(|next| next.replace(next.get() + 1));
    let done: Done = Box::new(move |result| {
        if let Ok(result) = result.downcast::<T>() {
            done(*result);
        }
    });
    WAITING.with(|waiting| waiting.borrow_mut().insert(id, done));
    let handle = EventLoop::current().map(|event_loop| event_loop.handle());
    let task = move || {
        let result: Box<dyn Any + Send> = Box::new(work());
        if let Some(handle) = handle {
            handle.post(move || deliver(id, result));
        }
    };
    // Without a thread to spare, here and now; the result still comes later.
    let task = std::sync::Arc::new(std::sync::Mutex::new(Some(task)));
    let spawned = {
        let task = task.clone();
        std::thread::Builder::new().name("danphe-dm-copy".into()).spawn(move || {
            if let Some(task) = task.lock().unwrap_or_else(|e| e.into_inner()).take() {
                task();
            }
        })
    };
    if spawned.is_err() {
        if let Some(task) = task.lock().unwrap_or_else(|e| e.into_inner()).take() {
            task();
        }
    }
    Job { id }
}
