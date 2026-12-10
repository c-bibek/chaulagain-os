// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The loop a program runs on its main thread: it waits on file
//! descriptors and timers and runs tasks posted to it, one at a time.
//!
//! Everything registered here runs on the loop's own thread, so callbacks
//! may hold `Rc`s. Other threads reach the loop through a [`LoopHandle`],
//! whose tasks must be `Send`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

/// The descriptor has data to read, or a peer closed it.
pub const READABLE: u32 = libc::EPOLLIN as u32;
/// The descriptor takes more data.
pub const WRITABLE: u32 = libc::EPOLLOUT as u32;
/// The peer hung up or the descriptor failed; always reported.
pub const HANG_UP: u32 = (libc::EPOLLHUP | libc::EPOLLERR) as u32;

/// A descriptor being watched, from [`EventLoop::watch`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct WatchId(u64);

/// A timer, from [`EventLoop::start_timer`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct TimerId(u64);

/// A hook run before each wait, from [`EventLoop::add_prepare_hook`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct HookId(u64);

type SendTask = Box<dyn FnOnce() + Send>;

// What other threads share with the loop: the queue they post to and the
// eventfd that wakes the loop's wait.
struct Shared {
    posted: Mutex<Vec<SendTask>>,
    wake: OwnedFd,
    alive: AtomicBool,
}

impl Shared {
    fn wake(&self) {
        let one: u64 = 1;
        // SAFETY: writes eight bytes from a live u64 to our own eventfd.
        unsafe {
            libc::write(self.wake.as_raw_fd(), (&one as *const u64).cast(), 8);
        }
    }
}

/// Posts tasks to a loop from any thread. Tasks posted after the loop is
/// gone are dropped, and `post` says so.
#[derive(Clone)]
pub struct LoopHandle {
    shared: Arc<Shared>,
}

impl LoopHandle {
    pub fn post(&self, task: impl FnOnce() + Send + 'static) -> bool {
        if !self.shared.alive.load(Ordering::Acquire) {
            return false;
        }
        self.shared.posted.lock().unwrap_or_else(|e| e.into_inner()).push(Box::new(task));
        self.shared.wake();
        true
    }
}

struct Watch {
    fd: RawFd,
    callback: Rc<RefCell<dyn FnMut(u32)>>,
}

struct Timer {
    deadline: Instant,
    interval: Duration,
    repeat: bool,
    callback: Rc<RefCell<dyn FnMut()>>,
}

struct Inner {
    epoll: OwnedFd,
    shared: Arc<Shared>,
    next_id: Cell<u64>,
    watches: RefCell<HashMap<u64, Watch>>,
    timers: RefCell<HashMap<u64, Timer>>,
    posted: RefCell<VecDeque<Box<dyn FnOnce()>>>,
    prepare_hooks: RefCell<Vec<(u64, Rc<RefCell<dyn FnMut()>>)>>,
    destroy_hooks: RefCell<Vec<Box<dyn FnOnce()>>>,
    tasks: RefCell<HashMap<u64, Rc<LocalTask>>>,
    quit: Cell<Option<i32>>,
    quit_handler: RefCell<Option<Box<dyn FnMut(i32)>>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.shared.alive.store(false, Ordering::Release);
        for hook in self.destroy_hooks.take() {
            hook();
        }
    }
}

thread_local! {
    // The loops of this thread, newest last; the newest is current.
    static LOOPS: RefCell<Vec<Weak<Inner>>> = const { RefCell::new(Vec::new()) };
}

// The epoll data of the wake eventfd; watch ids start above it.
const WAKE_TOKEN: u64 = 0;

/// A program's loop. Cheap to clone: clones are the same loop.
#[derive(Clone)]
pub struct EventLoop {
    inner: Rc<Inner>,
}

impl EventLoop {
    /// A new loop, which becomes this thread's current one.
    pub fn new() -> io::Result<EventLoop> {
        // SAFETY: plain system calls; the descriptors returned are owned below.
        let epoll = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if epoll < 0 {
            return Err(io::Error::last_os_error());
        }
        let epoll = unsafe { OwnedFd::from_raw_fd(epoll) };
        let wake = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if wake < 0 {
            return Err(io::Error::last_os_error());
        }
        let wake = unsafe { OwnedFd::from_raw_fd(wake) };
        epoll_ctl(epoll.as_raw_fd(), libc::EPOLL_CTL_ADD, wake.as_raw_fd(), READABLE, WAKE_TOKEN)?;
        let inner = Rc::new(Inner {
            epoll,
            shared: Arc::new(Shared {
                posted: Mutex::new(Vec::new()),
                wake,
                alive: AtomicBool::new(true),
            }),
            next_id: Cell::new(WAKE_TOKEN + 1),
            watches: RefCell::new(HashMap::new()),
            timers: RefCell::new(HashMap::new()),
            posted: RefCell::new(VecDeque::new()),
            prepare_hooks: RefCell::new(Vec::new()),
            destroy_hooks: RefCell::new(Vec::new()),
            tasks: RefCell::new(HashMap::new()),
            quit: Cell::new(None),
            quit_handler: RefCell::new(None),
        });
        LOOPS.with(|loops| loops.borrow_mut().push(Rc::downgrade(&inner)));
        Ok(EventLoop { inner })
    }

    /// The thread's current loop: the newest one still alive.
    pub fn current() -> Option<EventLoop> {
        LOOPS.with(|loops| {
            let mut loops = loops.borrow_mut();
            while let Some(last) = loops.last() {
                if let Some(inner) = last.upgrade() {
                    return Some(EventLoop { inner });
                }
                loops.pop();
            }
            None
        })
    }

    // The same for every clone of this loop and different from every other
    // loop alive, for keeping things per loop.
    pub(crate) fn key(&self) -> usize {
        Rc::as_ptr(&self.inner) as usize
    }

    pub fn handle(&self) -> LoopHandle {
        LoopHandle { shared: self.inner.shared.clone() }
    }

    fn next_id(&self) -> u64 {
        let id = self.inner.next_id.get();
        self.inner.next_id.set(id + 1);
        id
    }

    /// Calls `callback` with the ready events (`READABLE`, `WRITABLE`,
    /// `HANG_UP`) whenever `fd` has some of `events`. The descriptor stays
    /// the caller's and must outlive the watch.
    pub fn watch(&self, fd: RawFd, events: u32, callback: impl FnMut(u32) + 'static) -> io::Result<WatchId> {
        let id = self.next_id();
        epoll_ctl(self.inner.epoll.as_raw_fd(), libc::EPOLL_CTL_ADD, fd, events, id)?;
        self.inner.watches.borrow_mut().insert(id, Watch { fd, callback: Rc::new(RefCell::new(callback)) });
        Ok(WatchId(id))
    }

    pub fn set_watch_events(&self, id: WatchId, events: u32) {
        if let Some(watch) = self.inner.watches.borrow().get(&id.0) {
            let _ = epoll_ctl(self.inner.epoll.as_raw_fd(), libc::EPOLL_CTL_MOD, watch.fd, events, id.0);
        }
    }

    pub fn unwatch(&self, id: WatchId) {
        if let Some(watch) = self.inner.watches.borrow_mut().remove(&id.0) {
            let _ = epoll_ctl(self.inner.epoll.as_raw_fd(), libc::EPOLL_CTL_DEL, watch.fd, 0, id.0);
        }
    }

    /// Runs `callback` after `interval`, and again every `interval` when
    /// `repeat`, until stopped.
    pub fn start_timer(&self, interval: Duration, repeat: bool, callback: impl FnMut() + 'static) -> TimerId {
        let id = self.next_id();
        self.inner.timers.borrow_mut().insert(
            id,
            Timer {
                deadline: Instant::now() + interval,
                interval,
                repeat,
                callback: Rc::new(RefCell::new(callback)),
            },
        );
        TimerId(id)
    }

    /// Starts the timer's interval over, as `interval`; false when it ran
    /// out (a single shot) or was stopped.
    pub fn restart_timer(&self, id: TimerId, interval: Duration) -> bool {
        match self.inner.timers.borrow_mut().get_mut(&id.0) {
            Some(timer) => {
                timer.interval = interval;
                timer.deadline = Instant::now() + interval;
                true
            }
            None => false,
        }
    }

    pub fn stop_timer(&self, id: TimerId) {
        self.inner.timers.borrow_mut().remove(&id.0);
    }

    pub fn is_timer_active(&self, id: TimerId) -> bool {
        self.inner.timers.borrow().contains_key(&id.0)
    }

    /// Runs `task` on a later turn of the loop, after the events at hand.
    pub fn post(&self, task: impl FnOnce() + 'static) {
        self.inner.posted.borrow_mut().push_back(Box::new(task));
    }

    /// Drops the tasks posted and not yet run.
    pub fn drop_posted(&self) {
        self.inner.posted.borrow_mut().clear();
    }

    /// Runs `future` on this loop, polled whenever it is woken.
    pub fn spawn_local(&self, future: impl Future<Output = ()> + 'static) {
        let id = self.next_id();
        let task = Rc::new(LocalTask {
            future: RefCell::new(Some(Box::pin(future))),
            wake: Arc::new(TaskWake { id, handle: self.handle(), scheduled: AtomicBool::new(false) }),
        });
        self.inner.tasks.borrow_mut().insert(id, task);
        let loop_ = self.clone();
        self.post(move || loop_.poll_task(id));
    }

    fn poll_task(&self, id: u64) {
        let Some(task) = self.inner.tasks.borrow().get(&id).cloned() else {
            return;
        };
        task.wake.scheduled.store(false, Ordering::Release);
        let Some(mut future) = task.future.borrow_mut().take() else {
            return;
        };
        let waker = Waker::from(task.wake.clone());
        let mut context = Context::from_waker(&waker);
        match future.as_mut().poll(&mut context) {
            Poll::Ready(()) => {
                self.inner.tasks.borrow_mut().remove(&id);
            }
            Poll::Pending => {
                *task.future.borrow_mut() = Some(future);
            }
        }
    }

    /// Runs `hook` when the loop goes, after the program's last use of it.
    pub fn add_destroy_hook(&self, hook: impl FnOnce() + 'static) {
        self.inner.destroy_hooks.borrow_mut().push(Box::new(hook));
    }

    /// Runs `hook` each time before the loop waits, for work batched up
    /// over a turn, such as painting.
    pub fn add_prepare_hook(&self, hook: impl FnMut() + 'static) -> HookId {
        let id = self.next_id();
        self.inner.prepare_hooks.borrow_mut().push((id, Rc::new(RefCell::new(hook))));
        HookId(id)
    }

    pub fn remove_prepare_hook(&self, id: HookId) {
        self.inner.prepare_hooks.borrow_mut().retain(|(hook, _)| *hook != id.0);
    }

    /// Called instead of ending the loop when it is asked to quit; it ends
    /// the loop itself with [`EventLoop::exit`].
    pub fn set_quit_handler(&self, handler: impl FnMut(i32) + 'static) {
        *self.inner.quit_handler.borrow_mut() = Some(Box::new(handler));
    }

    /// Asks the loop to end with `exit_code`, through the quit handler if
    /// there is one.
    pub fn quit(&self, exit_code: i32) {
        let handler = self.inner.quit_handler.borrow_mut().take();
        match handler {
            Some(mut handler) => {
                handler(exit_code);
                let mut slot = self.inner.quit_handler.borrow_mut();
                if slot.is_none() {
                    *slot = Some(handler);
                }
            }
            None => self.exit(exit_code),
        }
    }

    /// Ends the loop after the turn at hand, with `exit_code`.
    pub fn exit(&self, exit_code: i32) {
        self.inner.quit.set(Some(exit_code));
        self.inner.shared.wake();
    }

    /// Runs until [`EventLoop::exit`]; returns its exit code.
    pub fn run(&self) -> i32 {
        loop {
            if let Some(code) = self.inner.quit.take() {
                return code;
            }
            self.turn(None);
        }
    }

    /// One turn: the prepare hooks, a wait of at most `limit` (none: until
    /// something is due), then everything that became ready.
    pub fn turn(&self, limit: Option<Duration>) {
        self.run_prepare_hooks();
        let mut timeout = self.next_timeout();
        if let Some(limit) = limit {
            timeout = Some(timeout.map_or(limit, |t| t.min(limit)));
        }
        if self.has_posted() {
            timeout = Some(Duration::ZERO);
        }
        self.dispatch_events(timeout);
        self.run_due_timers();
        self.run_posted();
    }

    fn has_posted(&self) -> bool {
        !self.inner.posted.borrow().is_empty()
            || !self.inner.shared.posted.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    fn run_prepare_hooks(&self) {
        let hooks: Vec<_> = self.inner.prepare_hooks.borrow().iter().map(|(id, hook)| (*id, hook.clone())).collect();
        for (id, hook) in hooks {
            // A hook removed by one before it doesn't run.
            if self.inner.prepare_hooks.borrow().iter().any(|(other, _)| *other == id) {
                (hook.borrow_mut())();
            }
        }
    }

    fn next_timeout(&self) -> Option<Duration> {
        let now = Instant::now();
        self.inner
            .timers
            .borrow()
            .values()
            .map(|timer| timer.deadline.saturating_duration_since(now))
            .min()
    }

    fn dispatch_events(&self, timeout: Option<Duration>) {
        let mut events = [libc::epoll_event { events: 0, u64: 0 }; 32];
        let timeout_ms = match timeout {
            None => -1,
            // Rounded up, so a timer is never woken for early.
            Some(t) => t.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32,
        };
        // SAFETY: the buffer is ours and its length is passed along.
        let count = unsafe {
            libc::epoll_wait(self.inner.epoll.as_raw_fd(), events.as_mut_ptr(), events.len() as i32, timeout_ms)
        };
        if count <= 0 {
            return;
        }
        for event in &events[..count as usize] {
            let (token, ready) = (event.u64, event.events);
            if token == WAKE_TOKEN {
                let mut value: u64 = 0;
                // SAFETY: reads eight bytes into a live u64 from our eventfd.
                unsafe {
                    libc::read(self.inner.shared.wake.as_raw_fd(), (&mut value as *mut u64).cast(), 8);
                }
                continue;
            }
            // A watch removed by an earlier callback of this turn is skipped.
            let callback = self.inner.watches.borrow().get(&token).map(|watch| watch.callback.clone());
            if let Some(callback) = callback {
                (callback.borrow_mut())(ready);
            }
        }
    }

    fn run_due_timers(&self) {
        let now = Instant::now();
        let mut due: Vec<(Instant, u64)> = self
            .inner
            .timers
            .borrow()
            .iter()
            .filter(|(_, timer)| timer.deadline <= now)
            .map(|(id, timer)| (timer.deadline, *id))
            .collect();
        due.sort();
        for (_, id) in due {
            let callback = {
                let mut timers = self.inner.timers.borrow_mut();
                let Some(timer) = timers.get_mut(&id) else { continue };
                let callback = timer.callback.clone();
                if timer.repeat {
                    // Kept to its rhythm, without catching up on missed beats.
                    timer.deadline += timer.interval.max(Duration::from_nanos(1));
                    if timer.deadline <= now {
                        timer.deadline = now + timer.interval;
                    }
                } else {
                    timers.remove(&id);
                }
                callback
            };
            (callback.borrow_mut())();
        }
    }

    fn run_posted(&self) {
        let shared: Vec<SendTask> = std::mem::take(&mut *self.inner.shared.posted.lock().unwrap_or_else(|e| e.into_inner()));
        for task in shared {
            task();
        }
        // Only what was posted before this point: a task that posts again
        // runs on the next turn, after a look at the descriptors.
        let count = self.inner.posted.borrow().len();
        for _ in 0..count {
            let task = self.inner.posted.borrow_mut().pop_front();
            match task {
                Some(task) => task(),
                None => break,
            }
        }
    }
}

struct LocalTask {
    future: RefCell<Option<Pin<Box<dyn Future<Output = ()>>>>>,
    wake: Arc<TaskWake>,
}

struct TaskWake {
    id: u64,
    handle: LoopHandle,
    scheduled: AtomicBool,
}

impl Wake for TaskWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if self.scheduled.swap(true, Ordering::AcqRel) {
            return;
        }
        let id = self.id;
        self.handle.post(move || {
            if let Some(current) = EventLoop::current() {
                current.poll_task(id);
            }
        });
    }
}

fn epoll_ctl(epoll: RawFd, op: i32, fd: RawFd, events: u32, token: u64) -> io::Result<()> {
    let mut event = libc::epoll_event { events, u64: token };
    // SAFETY: the event lives across the call; the kernel copies it.
    if unsafe { libc::epoll_ctl(epoll, op, fd, &mut event) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The current loop's [`EventLoop::post`]; dropped when there is none.
pub fn post(task: impl FnOnce() + 'static) {
    if let Some(current) = EventLoop::current() {
        current.post(task);
    }
}

/// The current loop's [`EventLoop::spawn_local`]; dropped when there is none.
pub fn spawn_local(future: impl Future<Output = ()> + 'static) {
    if let Some(current) = EventLoop::current() {
        current.spawn_local(future);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posted_tasks_run_in_order_and_quit_ends_the_loop() {
        let event_loop = EventLoop::new().unwrap();
        let log = Rc::new(RefCell::new(Vec::new()));
        for n in 0..3 {
            let log = log.clone();
            event_loop.post(move || log.borrow_mut().push(n));
        }
        let quitter = event_loop.clone();
        event_loop.post(move || quitter.quit(7));
        assert_eq!(event_loop.run(), 7);
        assert_eq!(*log.borrow(), vec![0, 1, 2]);
    }

    #[test]
    fn timers_fire_in_deadline_order_and_repeat_until_stopped() {
        let event_loop = EventLoop::new().unwrap();
        let log = Rc::new(RefCell::new(Vec::new()));
        let (l1, l2) = (log.clone(), log.clone());
        event_loop.start_timer(Duration::from_millis(20), false, move || l1.borrow_mut().push("late"));
        let ticks = Rc::new(Cell::new(0));
        let repeat_id = Rc::new(Cell::new(None));
        let (t, r, me) = (ticks.clone(), repeat_id.clone(), event_loop.clone());
        let id = event_loop.start_timer(Duration::from_millis(5), true, move || {
            l2.borrow_mut().push("tick");
            t.set(t.get() + 1);
            if t.get() == 2 {
                me.stop_timer(r.get().unwrap());
            }
        });
        repeat_id.set(Some(id));
        let me = event_loop.clone();
        event_loop.start_timer(Duration::from_millis(40), false, move || me.quit(0));
        event_loop.run();
        assert_eq!(*log.borrow(), vec!["tick", "tick", "late"]);
    }

    #[test]
    fn other_threads_post_through_the_handle() {
        let event_loop = EventLoop::new().unwrap();
        let handle = event_loop.handle();
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        std::thread::spawn(move || {
            handle.post(move || {
                flag.store(true, Ordering::Release);
                if let Some(current) = EventLoop::current() {
                    current.quit(0);
                }
            });
        });
        event_loop.run();
        assert!(done.load(Ordering::Acquire));
    }

    #[test]
    fn watched_descriptors_report_readiness() {
        let event_loop = EventLoop::new().unwrap();
        let mut fds = [0; 2];
        assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
        let (read_end, write_end) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        let me = event_loop.clone();
        let got = Rc::new(Cell::new(0));
        let g = got.clone();
        event_loop
            .watch(read_end.as_raw_fd(), READABLE, move |ready| {
                g.set(ready);
                me.quit(0);
            })
            .unwrap();
        unsafe { libc::write(write_end.as_raw_fd(), b"x".as_ptr().cast(), 1) };
        event_loop.run();
        assert_ne!(got.get() & READABLE, 0);
    }

    #[test]
    fn local_futures_run_to_completion() {
        let event_loop = EventLoop::new().unwrap();
        let (sender, receiver) = std::sync::mpsc::channel::<()>();
        let result = Rc::new(Cell::new(false));
        let r = result.clone();
        let me = event_loop.clone();
        event_loop.spawn_local(async move {
            Yield(false).await;
            r.set(true);
            me.quit(0);
            drop(sender);
        });
        event_loop.run();
        assert!(result.get());
        assert!(receiver.recv().is_err());

        // Pending once, waking itself from another thread.
        struct Yield(bool);
        impl Future for Yield {
            type Output = ();
            fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
                if self.0 {
                    return Poll::Ready(());
                }
                self.0 = true;
                let waker = context.waker().clone();
                std::thread::spawn(move || waker.wake());
                Poll::Pending
            }
        }
    }
}
