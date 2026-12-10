// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Programs run in the background: their output is collected and their
//! end reported on the loop. A program is looked up on PATH; its
//! environment is this process's unless `set_environment` says otherwise.
//! Programs are started as posix_spawn does it: the child runs on a stack
//! of its own in this process's memory until it calls exec, so a large
//! process does not copy its page tables for every program it starts.

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_void};
use std::io;
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use crate::event_loop::{EventLoop, READABLE, WRITABLE, WatchId};
use crate::file::write_without_sigpipe;

/// The descriptor a program gets from [`Process::set_inherited_fd`].
pub const INHERITED_FD: RawFd = 3;

// Signals 1 to 64, as NSIG counts them.
const SIGNAL_COUNT: c_int = 65;

/// Takes the oom_score_adj value in the file at `path` back to 0 when it is
/// below, and never lowers it: what the session protects from the
/// out-of-memory killer, the programs it starts need not share. System
/// calls only, so safe between clone and exec.
pub fn drop_oom_protection(path: &CStr) {
    // SAFETY: plain system calls on a terminated path and stack buffers.
    unsafe {
        let input = libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);
        if input < 0 {
            return;
        }
        let mut value = [0u8; 16];
        let length = libc::read(input, value.as_mut_ptr().cast(), value.len());
        libc::close(input);
        if length <= 0 || value[0] != b'-' {
            return;
        }
        let output = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_TRUNC | libc::O_CLOEXEC);
        if output < 0 {
            return;
        }
        libc::write(output, b"0".as_ptr().cast(), 1);
        libc::close(output);
    }
}

const OOM_SCORE: &CStr = c"/proc/self/oom_score_adj";

// What a new program starts with. The descriptors become its standard
// input, output and error; -1 keeps this process's.
struct Spawn {
    argv: *const *const c_char,
    // Null keeps this process's environment.
    envp: *const *const c_char,
    working_directory: *const c_char,
    input: RawFd,
    output: RawFd,
    error: RawFd,
    inherited: RawFd,
    new_session: bool,
    drops_oom_protection: bool,
    // Set by the child when it cannot start the program.
    failure: c_int,
}

// The child shares this process's memory until exec and may not take a
// lock another thread holds: system calls only, no allocation, no panic.
unsafe fn place_fd(from: RawFd, to: RawFd) -> bool {
    // SAFETY: plain system calls.
    unsafe {
        if from == to {
            return libc::fcntl(to, libc::F_SETFD, 0) == 0;
        }
        libc::dup2(from, to) == to
    }
}

extern "C" fn run_spawned_child(data: *mut c_void) -> c_int {
    // SAFETY: the parent passes its Spawn and waits until exec or _exit.
    unsafe {
        let spawn = &mut *data.cast::<Spawn>();
        // The program starts with default handlers and no signal blocked,
        // whatever this process changed; the parent blocked them all
        // around the clone.
        let mut defaults: libc::sigaction = std::mem::zeroed();
        defaults.sa_sigaction = libc::SIG_DFL;
        for signal in 1..SIGNAL_COUNT {
            libc::sigaction(signal, &defaults, std::ptr::null_mut());
        }
        let mut none: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut none);
        libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());

        let mut ready = !spawn.new_session || libc::setsid() >= 0;
        ready = ready && (spawn.input < 0 || place_fd(spawn.input, libc::STDIN_FILENO));
        ready = ready && (spawn.output < 0 || place_fd(spawn.output, libc::STDOUT_FILENO));
        ready = ready && (spawn.error < 0 || place_fd(spawn.error, libc::STDERR_FILENO));
        // Close-on-exec rather than closed, so a failed exec can still
        // report.
        ready = ready
            && (spawn.inherited < 0
                || (place_fd(spawn.inherited, INHERITED_FD)
                    && libc::syscall(libc::SYS_close_range, INHERITED_FD + 1, u32::MAX, libc::CLOSE_RANGE_CLOEXEC) == 0));
        if ready && spawn.drops_oom_protection {
            drop_oom_protection(OOM_SCORE);
        }
        ready = ready && (spawn.working_directory.is_null() || libc::chdir(spawn.working_directory) == 0);
        if ready {
            if spawn.envp.is_null() {
                libc::execvp(*spawn.argv, spawn.argv);
            } else {
                libc::execvpe(*spawn.argv, spawn.argv, spawn.envp);
            }
        }
        let error = *libc::__errno_location();
        spawn.failure = if error != 0 { error } else { libc::ENOEXEC };
        libc::_exit(127);
    }
}

fn errno() -> c_int {
    io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

// The child runs on a stack of its own in this process's memory, and this
// thread waits until it has called exec.
fn spawn_process(spawn: &mut Spawn, argument_count: usize) -> io::Result<libc::pid_t> {
    let stack_size = 256 * 1024 + argument_count * std::mem::size_of::<*const c_char>();
    // SAFETY: a fresh private mapping, unmapped below.
    let stack = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            stack_size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_STACK,
            -1,
            0,
        )
    };
    if stack == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: signal masks of this thread, the clone with its own stack and
    // the Spawn the child reads until exec; CLONE_VFORK keeps this thread
    // waiting until then.
    let (pid, clone_error) = unsafe {
        let mut all: libc::sigset_t = std::mem::zeroed();
        let mut previous: libc::sigset_t = std::mem::zeroed();
        libc::sigfillset(&mut all);
        libc::pthread_sigmask(libc::SIG_SETMASK, &all, &mut previous);
        std::ptr::write_volatile(&mut spawn.failure, 0);
        let pid = libc::clone(
            run_spawned_child,
            stack.cast::<u8>().add(stack_size).cast(),
            libc::CLONE_VM | libc::CLONE_VFORK | libc::SIGCHLD,
            (spawn as *mut Spawn).cast(),
        );
        let clone_error = errno();
        libc::pthread_sigmask(libc::SIG_SETMASK, &previous, std::ptr::null_mut());
        libc::munmap(stack, stack_size);
        (pid, clone_error)
    };
    if pid < 0 {
        return Err(io::Error::from_raw_os_error(clone_error));
    }
    // SAFETY: the child is done with the Spawn.
    let failure = unsafe { std::ptr::read_volatile(&spawn.failure) };
    if failure != 0 {
        // SAFETY: our own child.
        while unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) } < 0 && errno() == libc::EINTR {}
        return Err(io::Error::from_raw_os_error(failure));
    }
    Ok(pid)
}

fn c_strings<S: AsRef<OsStr>>(items: impl IntoIterator<Item = S>) -> Option<Vec<CString>> {
    items.into_iter().map(|item| CString::new(item.as_ref().as_bytes()).ok()).collect()
}

fn pointers(strings: &[CString]) -> Vec<*const c_char> {
    strings.iter().map(|s| s.as_ptr()).chain(std::iter::once(std::ptr::null())).collect()
}

fn open_pidfd(pid: libc::pid_t) -> RawFd {
    // SAFETY: a plain system call.
    unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) as RawFd }
}

fn close_fd(fd: &Cell<RawFd>) {
    let fd = fd.replace(-1);
    if fd >= 0 {
        // SAFETY: a descriptor of ours, closed once.
        unsafe { libc::close(fd) };
    }
}

// A finished program's status from its pidfd: the exit code, or the signal
// with crashed set; none while it runs.
fn reap(pidfd: RawFd) -> Option<(i32, bool)> {
    // SAFETY: a zeroed siginfo for waitid to fill, a pidfd of ours.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        if libc::waitid(libc::P_PIDFD, pidfd as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG) != 0
            || info.si_pid() == 0
        {
            return None;
        }
        let crashed = info.si_code == libc::CLD_KILLED || info.si_code == libc::CLD_DUMPED;
        Some((info.si_status(), crashed))
    }
}

type OutputCallback = Rc<RefCell<dyn FnMut(&[u8])>>;
type FinishedCallback = Rc<RefCell<dyn FnMut(i32, bool)>>;

#[derive(Copy, Clone, PartialEq, Eq)]
enum Stream {
    Output,
    Error,
}

struct Inner {
    event_loop: EventLoop,
    working_directory: RefCell<String>,
    input: RefCell<Vec<u8>>,
    environment: RefCell<Vec<String>>,
    output_forwarded: Cell<bool>,
    error_forwarded: Cell<bool>,
    input_open: Cell<bool>,
    drops_oom_protection: Cell<bool>,
    inherited_fd: Cell<RawFd>,
    input_written: Cell<usize>,
    pid: Cell<libc::pid_t>,
    pidfd: Cell<RawFd>,
    stdin: Cell<RawFd>,
    stdout: Cell<RawFd>,
    stderr: Cell<RawFd>,
    pid_watch: Cell<Option<WatchId>>,
    stdin_watch: Cell<Option<WatchId>>,
    stdout_watch: Cell<Option<WatchId>>,
    stderr_watch: Cell<Option<WatchId>>,
    output: RefCell<Vec<u8>>,
    error: RefCell<Vec<u8>>,
    on_standard_output: RefCell<Option<OutputCallback>>,
    on_standard_error: RefCell<Option<OutputCallback>>,
    on_finished: RefCell<Option<FinishedCallback>>,
}

impl Inner {
    fn unwatch(&self, watch: &Cell<Option<WatchId>>) {
        if let Some(id) = watch.take() {
            self.event_loop.unwatch(id);
        }
    }

    fn read_available(&self, stream: Stream) {
        let (fd, watch, collected, callback) = match stream {
            Stream::Output => (self.stdout.get(), &self.stdout_watch, &self.output, &self.on_standard_output),
            Stream::Error => (self.stderr.get(), &self.stderr_watch, &self.error, &self.on_standard_error),
        };
        if fd < 0 {
            return;
        }
        let mut buffer = vec![0u8; 65536];
        loop {
            // SAFETY: a buffer of the size given.
            let n = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
            if n > 0 {
                let chunk = &buffer[..n as usize];
                collected.borrow_mut().extend_from_slice(chunk);
                let callback = callback.borrow().clone();
                if let Some(callback) = callback {
                    (callback.borrow_mut())(chunk);
                }
                continue;
            }
            if n < 0 && errno() == libc::EINTR {
                continue;
            }
            // At the end, the pipe stays readable; stop watching it.
            if n == 0 {
                self.unwatch(watch);
            }
            return;
        }
    }

    fn watch_input(self: &Rc<Self>) {
        if self.stdin_watch.get().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let watch = self.event_loop.watch(self.stdin.get(), WRITABLE, move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.write_input();
            }
        });
        self.stdin_watch.set(watch.ok());
    }

    // A write to a pipe nobody reads only fails with EPIPE here.
    fn write_input(self: &Rc<Self>) {
        let mut failed = false;
        loop {
            let written = self.input_written.get();
            let result = {
                let input = self.input.borrow();
                if written >= input.len() {
                    break;
                }
                write_without_sigpipe(self.stdin.get(), &input[written..])
            };
            match result {
                Ok(n) if n > 0 => self.input_written.set(written + n),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.watch_input();
                    return;
                }
                _ => {
                    failed = true;
                    break;
                }
            }
        }
        self.unwatch(&self.stdin_watch);
        self.input.borrow_mut().clear();
        self.input_written.set(0);
        if self.input_open.get() && !failed {
            return;
        }
        close_fd(&self.stdin);
    }

    fn finish(&self) {
        let Some((status, crashed)) = reap(self.pidfd.get()) else { return };
        // Output still in the pipes was written before the end.
        self.read_available(Stream::Output);
        self.read_available(Stream::Error);
        self.pid.set(-1);
        self.close_watches();
        let callback = self.on_finished.borrow().clone();
        if let Some(callback) = callback {
            (callback.borrow_mut())(status, crashed);
        }
    }

    fn close_watches(&self) {
        for watch in [&self.pid_watch, &self.stdin_watch, &self.stdout_watch, &self.stderr_watch] {
            self.unwatch(watch);
        }
        for fd in [&self.pidfd, &self.stdin, &self.stdout, &self.stderr] {
            close_fd(fd);
        }
    }

    fn send_signal(&self, signal: c_int) -> bool {
        // SAFETY: a pidfd of ours.
        self.pid.get() > 0
            && unsafe {
                libc::syscall(libc::SYS_pidfd_send_signal, self.pidfd.get(), signal, std::ptr::null::<libc::siginfo_t>(), 0)
            } == 0
    }
}

/// A program run in the background. Dropping it kills a program still
/// running and waits for it.
pub struct Process {
    inner: Rc<Inner>,
}

impl Process {
    /// On the calling thread's loop.
    ///
    /// # Panics
    /// Without a loop on this thread.
    pub fn new() -> Process {
        Process::with_loop(&EventLoop::current().expect("a process needs an event loop on its thread"))
    }

    pub fn with_loop(event_loop: &EventLoop) -> Process {
        let none = || Cell::new(-1);
        Process {
            inner: Rc::new(Inner {
                event_loop: event_loop.clone(),
                working_directory: RefCell::default(),
                input: RefCell::default(),
                environment: RefCell::default(),
                output_forwarded: Cell::new(false),
                error_forwarded: Cell::new(false),
                input_open: Cell::new(false),
                drops_oom_protection: Cell::new(false),
                inherited_fd: none(),
                input_written: Cell::new(0),
                pid: none(),
                pidfd: none(),
                stdin: none(),
                stdout: none(),
                stderr: none(),
                pid_watch: Cell::new(None),
                stdin_watch: Cell::new(None),
                stdout_watch: Cell::new(None),
                stderr_watch: Cell::new(None),
                output: RefCell::default(),
                error: RefCell::default(),
                on_standard_output: RefCell::new(None),
                on_standard_error: RefCell::new(None),
                on_finished: RefCell::new(None),
            }),
        }
    }

    pub fn set_working_directory(&self, directory: &str) {
        *self.inner.working_directory.borrow_mut() = directory.to_owned();
    }

    /// Written to the program's input, which is closed after it unless
    /// [`Process::set_standard_input_open`].
    pub fn set_standard_input(&self, data: impl Into<Vec<u8>>) {
        *self.inner.input.borrow_mut() = data.into();
    }

    /// Before start: the input stays open after the initial data, for
    /// [`Process::write_standard_input`] and
    /// [`Process::close_standard_input`].
    pub fn set_standard_input_open(&self, open: bool) {
        self.inner.input_open.set(open);
    }

    /// Queued and written on the loop without blocking; false when the
    /// input is closed or the program is not running. A program that
    /// stopped reading loses what is left.
    pub fn write_standard_input(&self, data: &[u8]) -> bool {
        let inner = &self.inner;
        if inner.stdin.get() < 0 || inner.pid.get() <= 0 || !inner.input_open.get() {
            return false;
        }
        {
            let mut input = inner.input.borrow_mut();
            let written = inner.input_written.get().min(input.len());
            input.drain(..written);
            input.extend_from_slice(data);
        }
        inner.input_written.set(0);
        inner.write_input();
        true
    }

    /// Closes the input once what is queued has been written.
    pub fn close_standard_input(&self) {
        let inner = &self.inner;
        inner.input_open.set(false);
        if inner.stdin.get() >= 0 && inner.input_written.get() >= inner.input.borrow().len() {
            inner.write_input();
        }
    }

    /// `NAME=value` entries for the program; empty keeps this process's.
    pub fn set_environment(&self, environment: Vec<String>) {
        *self.inner.environment.borrow_mut() = environment;
    }

    /// The program's output and errors go to this process's own instead
    /// of being collected; the output callbacks stay silent.
    pub fn set_output_forwarded(&self, forwarded: bool) {
        self.inner.output_forwarded.set(forwarded);
    }

    /// Only the program's errors go to this process's own; its output is
    /// still collected.
    pub fn set_standard_error_forwarded(&self, forwarded: bool) {
        self.inner.error_forwarded.set(forwarded);
    }

    /// The program gets `fd` as descriptor [`INHERITED_FD`], and every other
    /// descriptor above standard error closed; -1 passes none. `fd` must
    /// stay open until start returns.
    pub fn set_inherited_fd(&self, fd: RawFd) {
        self.inner.inherited_fd.set(fd);
    }

    /// Before start: the program does not keep a protection from the
    /// out-of-memory killer this process has; see [`drop_oom_protection`].
    pub fn set_oom_protection_dropped(&self, dropped: bool) {
        self.inner.drops_oom_protection.set(dropped);
    }

    /// As output arrives.
    pub fn set_on_standard_output(&self, callback: impl FnMut(&[u8]) + 'static) {
        *self.inner.on_standard_output.borrow_mut() = Some(Rc::new(RefCell::new(callback)));
    }

    pub fn set_on_standard_error(&self, callback: impl FnMut(&[u8]) + 'static) {
        *self.inner.on_standard_error.borrow_mut() = Some(Rc::new(RefCell::new(callback)));
    }

    /// The exit code, or the signal that ended the program with crashed set.
    pub fn set_on_finished(&self, callback: impl FnMut(i32, bool) + 'static) {
        *self.inner.on_finished.borrow_mut() = Some(Rc::new(RefCell::new(callback)));
    }

    /// False when the program cannot be started; the finished callback
    /// follows otherwise.
    pub fn start<S: AsRef<OsStr>>(&self, program: &str, arguments: &[S]) -> bool {
        let inner = &self.inner;
        if inner.pid.get() > 0 {
            return false;
        }
        inner.close_watches();
        inner.output.borrow_mut().clear();
        inner.error.borrow_mut().clear();
        inner.input_written.set(0);

        let Some(argv_strings) =
            c_strings(std::iter::once(OsStr::new(program)).chain(arguments.iter().map(|a| a.as_ref())))
        else {
            return false;
        };
        let Some(env_strings) = c_strings(inner.environment.borrow().iter()) else { return false };
        let working_directory = inner.working_directory.borrow().clone();
        let Ok(working_directory) = CString::new(working_directory) else { return false };

        let mut input = [-1; 2];
        let mut output = [-1; 2];
        let mut error = [-1; 2];
        let close_pipes = |pipes: &mut [&mut [RawFd; 2]]| {
            for pipe in pipes.iter_mut() {
                for fd in pipe.iter_mut() {
                    if *fd >= 0 {
                        // SAFETY: a pipe end of ours.
                        unsafe { libc::close(*fd) };
                    }
                    *fd = -1;
                }
            }
        };
        let forwarded = inner.output_forwarded.get();
        let collects_errors = !forwarded && !inner.error_forwarded.get();
        // SAFETY: two-descriptor arrays.
        let piped = unsafe {
            libc::pipe2(input.as_mut_ptr(), libc::O_CLOEXEC) == 0
                && (forwarded || libc::pipe2(output.as_mut_ptr(), libc::O_CLOEXEC) == 0)
                && (!collects_errors || libc::pipe2(error.as_mut_ptr(), libc::O_CLOEXEC) == 0)
        };
        if !piped {
            close_pipes(&mut [&mut input, &mut output, &mut error]);
            return false;
        }

        // A copy well above INHERITED_FD, so that dup2 always moves it and
        // clears close-on-exec in the child.
        let mut inherited = -1;
        if inner.inherited_fd.get() >= 0 {
            // SAFETY: duplicates a descriptor the caller keeps open.
            inherited = unsafe { libc::fcntl(inner.inherited_fd.get(), libc::F_DUPFD_CLOEXEC, 10) };
            if inherited < 0 {
                close_pipes(&mut [&mut input, &mut output, &mut error]);
                return false;
            }
        }

        let argv = pointers(&argv_strings);
        let envp = pointers(&env_strings);
        let mut spawn = Spawn {
            argv: argv.as_ptr(),
            envp: if env_strings.is_empty() { std::ptr::null() } else { envp.as_ptr() },
            working_directory: if working_directory.is_empty() { std::ptr::null() } else { working_directory.as_ptr() },
            input: input[0],
            output: if forwarded { -1 } else { output[1] },
            error: if collects_errors { error[1] } else { -1 },
            inherited,
            new_session: false,
            drops_oom_protection: inner.drops_oom_protection.get(),
            failure: 0,
        };
        let pid = spawn_process(&mut spawn, argv.len());
        // SAFETY: our own descriptors, closed once.
        unsafe {
            for fd in [inherited, input[0], output[1], error[1]] {
                if fd >= 0 {
                    libc::close(fd);
                }
            }
        }
        input[0] = -1;
        output[1] = -1;
        error[1] = -1;
        let Ok(pid) = pid else {
            close_pipes(&mut [&mut input, &mut output, &mut error]);
            return false;
        };

        inner.pid.set(pid);
        inner.pidfd.set(open_pidfd(pid));
        inner.stdin.set(input[1]);
        inner.stdout.set(output[0]);
        inner.stderr.set(error[0]);
        for fd in [input[1], output[0], error[0]] {
            if fd >= 0 {
                // SAFETY: our own pipe ends.
                unsafe { libc::fcntl(fd, libc::F_SETFL, libc::fcntl(fd, libc::F_GETFL) | libc::O_NONBLOCK) };
            }
        }

        for (stream, fd, watch) in
            [(Stream::Output, output[0], &inner.stdout_watch), (Stream::Error, error[0], &inner.stderr_watch)]
        {
            if fd < 0 {
                continue;
            }
            let weak: Weak<Inner> = Rc::downgrade(inner);
            let id = inner.event_loop.watch(fd, READABLE, move |_| {
                if let Some(inner) = weak.upgrade() {
                    inner.read_available(stream);
                }
            });
            watch.set(id.ok());
        }
        if inner.input.borrow().is_empty() && !inner.input_open.get() {
            close_fd(&inner.stdin);
        } else if !inner.input.borrow().is_empty() {
            inner.watch_input();
        }
        let weak = Rc::downgrade(inner);
        let id = inner.event_loop.watch(inner.pidfd.get(), READABLE, move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.finish();
            }
        });
        inner.pid_watch.set(id.ok());
        true
    }

    pub fn is_running(&self) -> bool {
        self.inner.pid.get() > 0
    }

    pub fn pid(&self) -> libc::pid_t {
        self.inner.pid.get()
    }

    /// SIGTERM; false when the program is not running.
    pub fn terminate(&self) -> bool {
        self.inner.send_signal(libc::SIGTERM)
    }

    /// SIGKILL; false when the program is not running.
    pub fn kill(&self) -> bool {
        self.inner.send_signal(libc::SIGKILL)
    }

    pub fn send_signal(&self, signal: i32) -> bool {
        self.inner.send_signal(signal)
    }

    /// Blocks until the program ends, at most `timeout`, keeping its pipes
    /// moving; the finished callback runs before it returns true. True at
    /// once when nothing runs.
    pub fn wait_for_finished(&self, timeout: Duration) -> bool {
        let inner = &self.inner;
        if inner.pid.get() <= 0 {
            return true;
        }
        let deadline = Instant::now() + timeout;
        while inner.pid.get() > 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            let milliseconds = left.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32;
            let mut descriptors = vec![libc::pollfd { fd: inner.pidfd.get(), events: libc::POLLIN, revents: 0 }];
            if inner.stdout_watch.get().is_some() {
                descriptors.push(libc::pollfd { fd: inner.stdout.get(), events: libc::POLLIN, revents: 0 });
            }
            if inner.stderr_watch.get().is_some() {
                descriptors.push(libc::pollfd { fd: inner.stderr.get(), events: libc::POLLIN, revents: 0 });
            }
            if inner.stdin_watch.get().is_some() {
                descriptors.push(libc::pollfd { fd: inner.stdin.get(), events: libc::POLLOUT, revents: 0 });
            }
            // SAFETY: an array of the length given.
            let ready = unsafe { libc::poll(descriptors.as_mut_ptr(), descriptors.len() as libc::nfds_t, milliseconds) };
            if ready < 0 && errno() == libc::EINTR {
                continue;
            }
            if ready < 0 || (ready == 0 && Instant::now() >= deadline) {
                return false;
            }
            if ready == 0 {
                continue;
            }
            for descriptor in &descriptors[1..] {
                if descriptor.revents == 0 {
                    continue;
                }
                if descriptor.fd == inner.stdout.get() {
                    inner.read_available(Stream::Output);
                } else if descriptor.fd == inner.stderr.get() {
                    inner.read_available(Stream::Error);
                } else if descriptor.fd == inner.stdin.get() {
                    inner.write_input();
                }
            }
            if descriptors[0].revents != 0 {
                inner.finish();
            }
        }
        true
    }

    /// Everything the program wrote so far.
    pub fn standard_output(&self) -> Vec<u8> {
        self.inner.output.borrow().clone()
    }

    pub fn standard_error(&self) -> Vec<u8> {
        self.inner.error.borrow().clone()
    }

    /// Runs a program on its own, in a session of its own and without this
    /// process's protection from the out-of-memory killer; its end is
    /// collected on the thread's loop. `environment` holds `NAME=value`
    /// entries set over this process's. The program's id, or -1.
    pub fn start_detached<S: AsRef<OsStr>>(
        program: &str,
        arguments: &[S],
        working_directory: &str,
        environment: &[String],
    ) -> libc::pid_t {
        let Some(argv_strings) =
            c_strings(std::iter::once(OsStr::new(program)).chain(arguments.iter().map(|a| a.as_ref())))
        else {
            return -1;
        };
        let mut entries: Vec<Vec<u8>> = Vec::new();
        if !environment.is_empty() {
            let overridden = |entry: &[u8]| {
                let name = &entry[..entry.iter().position(|&b| b == b'=').map_or(0, |at| at + 1)];
                environment.iter().any(|set| set.as_bytes().starts_with(name))
            };
            for (name, value) in std::env::vars_os() {
                let mut entry = name.as_bytes().to_vec();
                entry.push(b'=');
                entry.extend_from_slice(value.as_bytes());
                if !overridden(&entry) {
                    entries.push(entry);
                }
            }
            entries.extend(environment.iter().map(|entry| entry.as_bytes().to_vec()));
        }
        let Some(env_strings) = c_strings(entries.iter().map(|entry| OsStr::from_bytes(entry))) else { return -1 };
        let Ok(directory) = CString::new(working_directory) else { return -1 };
        let argv = pointers(&argv_strings);
        let envp = pointers(&env_strings);
        let mut spawn = Spawn {
            argv: argv.as_ptr(),
            envp: if env_strings.is_empty() { std::ptr::null() } else { envp.as_ptr() },
            working_directory: if working_directory.is_empty() { std::ptr::null() } else { directory.as_ptr() },
            input: -1,
            output: -1,
            error: -1,
            inherited: -1,
            new_session: true,
            drops_oom_protection: true,
            failure: 0,
        };
        let Ok(pid) = spawn_process(&mut spawn, argv.len()) else { return -1 };
        // Reaped when it ends, so it never lingers as a zombie; after this
        // process, init does it.
        let pidfd = open_pidfd(pid);
        match (pidfd >= 0, EventLoop::current()) {
            (true, Some(event_loop)) => {
                let watch: Rc<Cell<Option<WatchId>>> = Rc::new(Cell::new(None));
                let (w, me) = (watch.clone(), event_loop.clone());
                let id = event_loop.watch(pidfd, READABLE, move |_| {
                    if reap(pidfd).is_none() {
                        return;
                    }
                    if let Some(id) = w.take() {
                        me.unwatch(id);
                    }
                    // SAFETY: our pidfd, closed once.
                    unsafe { libc::close(pidfd) };
                });
                match id {
                    Ok(id) => watch.set(Some(id)),
                    // SAFETY: as above.
                    Err(_) => unsafe {
                        libc::close(pidfd);
                    },
                }
            }
            (true, None) => {
                // SAFETY: our pidfd.
                unsafe { libc::close(pidfd) };
            }
            _ => {}
        }
        pid
    }
}

impl Default for Process {
    fn default() -> Self {
        Process::new()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let inner = &self.inner;
        if inner.pid.get() > 0 {
            // SAFETY: our own child and its pidfd.
            unsafe {
                libc::kill(inner.pid.get(), libc::SIGKILL);
                let mut info: libc::siginfo_t = std::mem::zeroed();
                libc::waitid(libc::P_PIDFD, inner.pidfd.get() as libc::id_t, &mut info, libc::WEXITED);
            }
        }
        inner.close_watches();
    }
}

#[cfg(test)]
mod tests;
