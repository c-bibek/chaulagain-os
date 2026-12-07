// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A thread that owns a value and runs the tasks posted to it on that value,
//! one by one, in order.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

type Task<T> = Box<dyn FnOnce(&mut T) + Send>;

struct Queue<T> {
    tasks: VecDeque<Task<T>>,
    quit: bool,
}

struct Shared<T> {
    queue: Mutex<Queue<T>>,
    wake: Condvar,
}

/// Posts to a [`TaskThread`] from any thread.
pub struct TaskSender<T> {
    shared: Arc<Shared<T>>,
}

impl<T> Clone for TaskSender<T> {
    fn clone(&self) -> Self {
        TaskSender { shared: self.shared.clone() }
    }
}

impl<T> TaskSender<T> {
    /// Dropped once the thread is stopping.
    pub fn post(&self, task: impl FnOnce(&mut T) + Send + 'static) {
        {
            let mut queue = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            if queue.quit {
                return;
            }
            queue.tasks.push_back(Box::new(task));
        }
        self.shared.wake.notify_one();
    }
}

pub struct TaskThread<T> {
    sender: TaskSender<T>,
    thread: Option<JoinHandle<()>>,
}

impl<T: Send + 'static> TaskThread<T> {
    /// Starts the thread, which owns `value` until it ends.
    pub fn start(value: T) -> TaskThread<T> {
        let shared =
            Arc::new(Shared { queue: Mutex::new(Queue { tasks: VecDeque::new(), quit: false }), wake: Condvar::new() });
        let thread = {
            let shared = shared.clone();
            std::thread::spawn(move || run(shared, value))
        };
        TaskThread { sender: TaskSender { shared }, thread: Some(thread) }
    }
}

impl<T> TaskThread<T> {
    pub fn sender(&self) -> TaskSender<T> {
        self.sender.clone()
    }

    pub fn post(&self, task: impl FnOnce(&mut T) + Send + 'static) {
        self.sender.post(task);
    }

    /// Lets the task that runs finish, drops the ones waiting, and joins;
    /// the value goes with the thread.
    pub fn stop(&mut self) {
        let dropped = {
            let mut queue = self.sender.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            queue.quit = true;
            std::mem::take(&mut queue.tasks)
        };
        self.sender.shared.wake.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        drop(dropped);
    }
}

impl<T> Drop for TaskThread<T> {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run<T>(shared: Arc<Shared<T>>, mut value: T) {
    loop {
        let task = {
            let mut queue = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            while !queue.quit && queue.tasks.is_empty() {
                queue = shared.wake.wait(queue).unwrap_or_else(|e| e.into_inner());
            }
            if queue.quit {
                return;
            }
            queue.tasks.pop_front().unwrap()
        };
        task(&mut value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn tasks_run_in_order_on_the_value() {
        let (sent, received) = mpsc::channel();
        let mut thread = TaskThread::start(Vec::new());
        for i in 0..100 {
            thread.post(move |list: &mut Vec<i32>| list.push(i));
        }
        thread.post(move |list| sent.send(list.clone()).unwrap());
        assert_eq!(received.recv().unwrap(), (0..100).collect::<Vec<_>>());
        thread.stop();
    }

    #[test]
    fn posts_after_the_stop_are_dropped() {
        let mut thread = TaskThread::start(0);
        let sender = thread.sender();
        thread.stop();
        let (sent, received) = mpsc::channel::<()>();
        sender.post(move |_| sent.send(()).unwrap());
        // The task, and the sender in it, were dropped unrun.
        assert!(received.recv().is_err());
    }

    #[test]
    fn the_value_goes_with_the_thread() {
        struct Flag(mpsc::Sender<()>);
        impl Drop for Flag {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let (sent, received) = mpsc::channel();
        let mut thread = TaskThread::start(Flag(sent));
        thread.stop();
        assert!(received.try_recv().is_ok());
    }
}
