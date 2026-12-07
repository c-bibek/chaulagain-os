// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One PAM conversation through polkit's helper: the socket-activated
//! service when polkit provides one, else the setuid binary. Dropping the
//! session ends the conversation.
//!
//! What goes to the helper (the cookie, then each answer) waits in a buffer
//! that is wiped as it is written, so an answer lives no longer than it
//! takes to hand it over.

use std::cell::{Cell, RefCell};
use std::io::Write as _;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::{Rc, Weak};
use std::sync::Mutex;

use danphe_base::EventLoop;
use danphe_base::event_loop::{HANG_UP, READABLE, WRITABLE, WatchId};
use danphe_base::secret::Secret;

/// Where polkit keeps its helper and its helper's socket.
pub const HELPER_PATH: &str = "/usr/lib/polkit-1/polkit-agent-helper-1";
pub const HELPER_SOCKET_PATH: &str = "/run/polkit/agent-helper.socket";

static HELPER_FOR_TESTING: Mutex<Option<(PathBuf, PathBuf)>> = Mutex::new(None);

fn helper_paths() -> (PathBuf, PathBuf) {
    HELPER_FOR_TESTING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(|| (HELPER_PATH.into(), HELPER_SOCKET_PATH.into()))
}

/// The helper escapes each message: C escapes, and octal escapes for
/// control and non-ASCII bytes. Invalid UTF-8 that comes of
/// it is replaced.
pub fn unescape(text: &[u8]) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] != b'\\' || i + 1 == text.len() {
            bytes.push(text[i]);
            i += 1;
            continue;
        }
        i += 1;
        let c = text[i];
        if (b'0'..=b'7').contains(&c) {
            let mut value: u32 = 0;
            let mut digits = 0;
            while digits < 3 && i < text.len() && (b'0'..=b'7').contains(&text[i]) {
                value = value * 8 + u32::from(text[i] - b'0');
                i += 1;
                digits += 1;
            }
            bytes.push((value & 0xff) as u8);
            continue;
        }
        bytes.push(match c {
            b'b' => 0x08,
            b'f' => 0x0c,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'v' => 0x0b,
            other => other,
        });
        i += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

type Request = Rc<dyn Fn(String, bool)>;
type Completed = Rc<dyn Fn(bool)>;

// The helper's end: a connected socket, or the binary's pipes.
enum Channel {
    Socket {
        stream: UnixStream,
        watch: Option<WatchId>,
    },
    Process {
        child: Child,
        stdin: Option<OwnedFd>,
        stdin_watch: Option<WatchId>,
        stdout: Option<OwnedFd>,
        stdout_watch: Option<WatchId>,
        stderr: Option<OwnedFd>,
        stderr_watch: Option<WatchId>,
        pidfd: Option<OwnedFd>,
        pid_watch: Option<WatchId>,
        reaped: bool,
    },
}

struct Inner {
    this: Weak<Inner>,
    event_loop: EventLoop,
    channel: RefCell<Option<Channel>>,
    // What is still to be written, wiped as it goes.
    outgoing: RefCell<Secret>,
    buffer: RefCell<Vec<u8>>,
    succeeded: Cell<bool>,
    finished: Cell<bool>,
    on_request: RefCell<Option<Request>>,
    on_notice: RefCell<Option<Request>>,
    on_completed: RefCell<Option<Completed>>,
}

/// A conversation with polkit's helper, on the thread's event loop.
pub struct AuthSession {
    inner: Rc<Inner>,
}

fn set_nonblocking(fd: RawFd) {
    // SAFETY: plain fcntl calls on a descriptor we own.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
}

// Reads what is there; None once the other end has closed or failed.
fn read_available(fd: RawFd, into: &mut Vec<u8>) -> Option<()> {
    let mut chunk = [0u8; 4096];
    loop {
        // SAFETY: reads into our own buffer from a descriptor we own.
        let count = unsafe { libc::read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
        if count > 0 {
            into.extend_from_slice(&chunk[..count as usize]);
            continue;
        }
        if count < 0 {
            let error = std::io::Error::last_os_error();
            match error.kind() {
                std::io::ErrorKind::Interrupted => continue,
                std::io::ErrorKind::WouldBlock => return Some(()),
                _ => return None,
            }
        }
        return None;
    }
}

impl Default for AuthSession {
    fn default() -> Self {
        AuthSession::new()
    }
}

impl AuthSession {
    pub fn new() -> AuthSession {
        let event_loop = EventLoop::current().expect("an event loop");
        AuthSession {
            inner: Rc::new_cyclic(|this| Inner {
                this: this.clone(),
                event_loop,
                channel: RefCell::new(None),
                outgoing: RefCell::new(Secret::new()),
                buffer: RefCell::new(Vec::new()),
                succeeded: Cell::new(false),
                finished: Cell::new(false),
                on_request: RefCell::new(None),
                on_notice: RefCell::new(None),
                on_completed: RefCell::new(None),
            }),
        }
    }

    /// For tests: the helper and its socket.
    pub fn set_helper_for_testing(helper: &Path, socket: &Path) {
        *HELPER_FOR_TESTING.lock().unwrap_or_else(|e| e.into_inner()) = Some((helper.into(), socket.into()));
    }

    /// PAM asks: the prompt, and whether the answer may show.
    pub fn set_on_request(&self, handler: impl Fn(String, bool) + 'static) {
        *self.inner.on_request.borrow_mut() = Some(Rc::new(handler));
    }

    /// PAM tells: the text, and whether it is an error.
    pub fn set_on_notice(&self, handler: impl Fn(String, bool) + 'static) {
        *self.inner.on_notice.borrow_mut() = Some(Rc::new(handler));
    }

    /// The conversation ended, with authorization gained or not.
    pub fn set_on_completed(&self, handler: impl Fn(bool) + 'static) {
        *self.inner.on_completed.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn clear_callbacks(&self) {
        self.inner.on_request.borrow_mut().take();
        self.inner.on_notice.borrow_mut().take();
        self.inner.on_completed.borrow_mut().take();
    }

    pub fn start(&self, user: &str, cookie: &str) {
        let (_, socket) = helper_paths();
        if !socket.exists() || !self.inner.connect_socket(user, &socket) {
            self.inner.start_process(user);
        }
        // The cookie goes through the channel so other processes cannot
        // read it.
        let mut line = Secret::from_bytes(cookie.as_bytes());
        line.push(b"\n");
        self.inner.write(&line);
    }

    /// The answer to PAM's question; a line break in it becomes a space.
    pub fn respond(&self, response: &Secret) {
        let mut line = Secret::new();
        for &byte in response.as_bytes() {
            line.push(&[if byte == b'\n' { b' ' } else { byte }]);
        }
        line.push(b"\n");
        self.inner.write(&line);
    }
}

impl Drop for AuthSession {
    fn drop(&mut self) {
        self.inner.close();
    }
}

impl Inner {
    fn weak(&self) -> Weak<Inner> {
        self.this.clone()
    }

    fn connect_socket(&self, user: &str, path: &Path) -> bool {
        let stream = match connect_unix(path) {
            Ok(stream) => stream,
            Err(error) => {
                let (helper, _) = helper_paths();
                warning!("Cannot connect to {} {} - falling back to {}", path.display(), error, helper.display());
                return false;
            }
        };
        let fd = stream.as_raw_fd();
        let weak = self.weak();
        let watch = self.event_loop.watch(fd, READABLE, move |events| {
            if let Some(inner) = weak.upgrade() {
                inner.socket_ready(events);
            }
        });
        *self.channel.borrow_mut() = Some(Channel::Socket { stream, watch: watch.ok() });
        // The service learns who is asking from the socket, and whom to
        // authenticate from this first line.
        let mut line = Secret::from_bytes(user.as_bytes());
        line.push(b"\n");
        self.write(&line);
        true
    }

    fn start_process(&self, user: &str) {
        let (helper, _) = helper_paths();
        let spawned = Command::new(&helper)
            .arg(user)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(_) => {
                warning!("Cannot start {}", helper.display());
                self.post_finish(Some(false));
                return;
            }
        };
        let take = |fd: Option<OwnedFd>| {
            fd.inspect(|fd| set_nonblocking(fd.as_raw_fd()))
        };
        let stdin = take(child.stdin.take().map(OwnedFd::from));
        let stdout = take(child.stdout.take().map(OwnedFd::from));
        let stderr = take(child.stderr.take().map(OwnedFd::from));
        // SAFETY: a plain system call; the descriptor returned is owned below.
        let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id() as libc::pid_t, 0) };
        let pidfd = (pidfd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(pidfd as RawFd) });

        let watch = |fd: &Option<OwnedFd>, handler: fn(&Inner)| {
            let fd = fd.as_ref()?.as_raw_fd();
            let weak = self.weak();
            self.event_loop
                .watch(fd, READABLE, move |_| {
                    if let Some(inner) = weak.upgrade() {
                        handler(&inner);
                    }
                })
                .ok()
        };
        let stdout_watch = watch(&stdout, Inner::stdout_ready);
        let stderr_watch = watch(&stderr, Inner::stderr_ready);
        let pid_watch = watch(&pidfd, Inner::process_exited);
        *self.channel.borrow_mut() = Some(Channel::Process {
            child,
            stdin,
            stdin_watch: None,
            stdout,
            stdout_watch,
            stderr,
            stderr_watch,
            pidfd,
            pid_watch,
            reaped: false,
        });
    }

    fn write(&self, line: &Secret) {
        if self.channel.borrow().is_none() {
            return;
        }
        self.outgoing.borrow_mut().push(line.as_bytes());
        self.flush();
    }

    // Writes what waits, and waits for room for the rest.
    fn flush(&self) {
        let mut channel = self.channel.borrow_mut();
        let mut outgoing = self.outgoing.borrow_mut();
        let (fd, socket) = match channel.as_ref() {
            Some(Channel::Socket { stream, .. }) => (stream.as_raw_fd(), true),
            Some(Channel::Process { stdin: Some(stdin), .. }) => (stdin.as_raw_fd(), false),
            _ => {
                outgoing.clear();
                return;
            }
        };
        let mut failed = false;
        while !outgoing.is_empty() {
            let bytes = outgoing.as_bytes();
            // SAFETY: writes our own bytes to a descriptor we own; a peer
            // that went away gives EPIPE, not a signal.
            let count = unsafe {
                if socket {
                    libc::send(fd, bytes.as_ptr().cast(), bytes.len(), libc::MSG_NOSIGNAL)
                } else {
                    libc::write(fd, bytes.as_ptr().cast(), bytes.len())
                }
            };
            if count > 0 {
                outgoing.consume(count as usize);
                continue;
            }
            let error = std::io::Error::last_os_error();
            match error.kind() {
                std::io::ErrorKind::Interrupted => continue,
                std::io::ErrorKind::WouldBlock => break,
                _ => {
                    failed = true;
                    break;
                }
            }
        }
        if failed {
            outgoing.clear();
        }
        let waiting = !outgoing.is_empty();
        drop(outgoing);
        match channel.as_mut() {
            Some(Channel::Socket { watch: Some(watch), .. }) => {
                self.event_loop.set_watch_events(*watch, if waiting { READABLE | WRITABLE } else { READABLE });
            }
            Some(Channel::Process { stdin, stdin_watch, .. }) => {
                if failed {
                    if let Some(watch) = stdin_watch.take() {
                        self.event_loop.unwatch(watch);
                    }
                    stdin.take();
                } else if waiting && stdin_watch.is_none() {
                    let weak = self.weak();
                    *stdin_watch = stdin.as_ref().and_then(|stdin| {
                        self.event_loop
                            .watch(stdin.as_raw_fd(), WRITABLE, move |_| {
                                if let Some(inner) = weak.upgrade() {
                                    inner.flush();
                                }
                            })
                            .ok()
                    });
                } else if !waiting {
                    if let Some(watch) = stdin_watch.take() {
                        self.event_loop.unwatch(watch);
                    }
                }
            }
            _ => {}
        }
    }

    fn socket_ready(&self, events: u32) {
        if events & WRITABLE != 0 {
            self.flush();
        }
        if events & (READABLE | HANG_UP) == 0 {
            return;
        }
        let mut data = Vec::new();
        let open = {
            let channel = self.channel.borrow();
            let Some(Channel::Socket { stream, .. }) = channel.as_ref() else { return };
            read_available(stream.as_raw_fd(), &mut data).is_some()
        };
        self.read_output(&data);
        if open {
            return;
        }
        // The socket is closed now; the session ends on the next turn.
        if let Some(Channel::Socket { watch, .. }) = self.channel.borrow_mut().as_mut() {
            if let Some(watch) = watch.take() {
                self.event_loop.unwatch(watch);
            }
        }
        self.post_finish(None);
    }

    fn stdout_ready(&self) {
        let mut data = Vec::new();
        let open = {
            let channel = self.channel.borrow();
            let Some(Channel::Process { stdout: Some(stdout), .. }) = channel.as_ref() else { return };
            read_available(stdout.as_raw_fd(), &mut data).is_some()
        };
        let mut wait = false;
        if !open {
            // At the end, the pipe stays readable; stop watching it.
            if let Some(Channel::Process { stdout_watch, pidfd, .. }) = self.channel.borrow_mut().as_mut() {
                if let Some(watch) = stdout_watch.take() {
                    self.event_loop.unwatch(watch);
                }
                // Without a pidfd to tell, the end of the output is the
                // end of the helper.
                wait = pidfd.is_none();
            }
        }
        self.read_output(&data);
        if wait {
            self.process_ended(true);
        }
    }

    // The helper's own messages go where this process's go.
    fn stderr_ready(&self) {
        let mut data = Vec::new();
        let open = {
            let channel = self.channel.borrow();
            let Some(Channel::Process { stderr: Some(stderr), .. }) = channel.as_ref() else { return };
            read_available(stderr.as_raw_fd(), &mut data).is_some()
        };
        if !open {
            if let Some(Channel::Process { stderr_watch, .. }) = self.channel.borrow_mut().as_mut() {
                if let Some(watch) = stderr_watch.take() {
                    self.event_loop.unwatch(watch);
                }
            }
        }
        let _ = std::io::stderr().lock().write_all(&data);
    }

    fn process_exited(&self) {
        self.process_ended(false);
    }

    // The helper ended (`blocking`: is ending, to be waited for).
    fn process_ended(&self, blocking: bool) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        {
            let mut channel = self.channel.borrow_mut();
            let Some(Channel::Process { child, stdout, stderr, pid_watch, stdout_watch, stderr_watch, reaped, .. }) =
                channel.as_mut()
            else {
                return;
            };
            if *reaped {
                return;
            }
            let ended = if blocking { child.wait().is_ok() } else { matches!(child.try_wait(), Ok(Some(_))) };
            if !ended {
                return;
            }
            *reaped = true;
            // Output still in the pipes was written before the end.
            if let Some(stdout) = stdout {
                let _ = read_available(stdout.as_raw_fd(), &mut out);
            }
            if let Some(stderr) = stderr {
                let _ = read_available(stderr.as_raw_fd(), &mut err);
            }
            for watch in [pid_watch.take(), stdout_watch.take(), stderr_watch.take()].into_iter().flatten() {
                self.event_loop.unwatch(watch);
            }
        }
        let _ = std::io::stderr().lock().write_all(&err);
        self.read_output(&out);
        self.post_finish(None);
    }

    // Finishes on the next turn, with `outcome` or as the helper said.
    fn post_finish(&self, outcome: Option<bool>) {
        let weak = self.weak();
        self.event_loop.post(move || {
            if let Some(inner) = weak.upgrade() {
                inner.finish(outcome.unwrap_or(inner.succeeded.get()));
            }
        });
    }

    fn read_output(&self, data: &[u8]) {
        self.buffer.borrow_mut().extend_from_slice(data);
        loop {
            let line = {
                let mut buffer = self.buffer.borrow_mut();
                let Some(newline) = buffer.iter().position(|&byte| byte == b'\n') else { break };
                let line: Vec<u8> = buffer[..newline].to_vec();
                buffer.drain(..=newline);
                line
            };
            self.process_line(&line);
            if self.finished.get() {
                return;
            }
        }
    }

    fn process_line(&self, line: &[u8]) {
        const ECHO_OFF: &[u8] = b"PAM_PROMPT_ECHO_OFF ";
        const ECHO_ON: &[u8] = b"PAM_PROMPT_ECHO_ON ";
        const ERROR_MESSAGE: &[u8] = b"PAM_ERROR_MSG ";
        const TEXT_INFO: &[u8] = b"PAM_TEXT_INFO ";
        let call = |slot: &RefCell<Option<Request>>, text: &[u8], flag: bool| {
            let handler = slot.borrow().clone();
            if let Some(handler) = handler {
                handler(unescape(text), flag);
            }
        };
        if let Some(prompt) = line.strip_prefix(ECHO_OFF) {
            call(&self.on_request, prompt, false);
        } else if let Some(prompt) = line.strip_prefix(ECHO_ON) {
            call(&self.on_request, prompt, true);
        } else if let Some(text) = line.strip_prefix(ERROR_MESSAGE) {
            call(&self.on_notice, text, true);
        } else if let Some(text) = line.strip_prefix(TEXT_INFO) {
            call(&self.on_notice, text, false);
        } else if line.starts_with(b"SUCCESS") {
            // Reported once the helper exits, a moment after this line.
            self.succeeded.set(true);
        } else if line.starts_with(b"FAILURE") {
            self.succeeded.set(false);
        } else if line.starts_with(b"polkit-agent-helper-1: ") {
            // The socket-activated helper may send its stderr down the
            // socket too.
            info!("{}", String::from_utf8_lossy(line));
        } else {
            warning!("Unknown line from the polkit helper {}", String::from_utf8_lossy(line));
        }
    }

    fn finish(&self, gained_authorization: bool) {
        if self.finished.replace(true) {
            return;
        }
        let handler = self.on_completed.borrow().clone();
        if let Some(handler) = handler {
            handler(gained_authorization);
        }
    }

    // Ends the conversation: the socket closed, a helper still running
    // killed and waited for.
    fn close(&self) {
        self.finished.set(true);
        self.outgoing.borrow_mut().clear();
        let channel = self.channel.borrow_mut().take();
        match channel {
            Some(Channel::Socket { stream, watch }) => {
                if let Some(watch) = watch {
                    self.event_loop.unwatch(watch);
                }
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
            Some(Channel::Process { mut child, stdin_watch, stdout_watch, stderr_watch, pid_watch, reaped, .. }) => {
                for watch in [stdin_watch, stdout_watch, stderr_watch, pid_watch].into_iter().flatten() {
                    self.event_loop.unwatch(watch);
                }
                if !reaped {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            None => {}
        }
        let mut buffer = self.buffer.borrow_mut();
        danphe_base::secret::wipe_vec(&mut buffer);
    }
}

// A non-blocking connection to the socket at `path`, or why there is none,
// as strerror(3) says it. Unix sockets connect at once or not at all.
fn connect_unix(path: &Path) -> Result<UnixStream, String> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    // SAFETY: a zeroed sockaddr_un is valid; the path is copied into it
    // below, within its size.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.is_empty() || bytes.len() >= address.sun_path.len() {
        return Err("Invalid socket path".into());
    }
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (slot, byte) in address.sun_path.iter_mut().zip(bytes) {
        *slot = *byte as libc::c_char;
    }
    // SAFETY: plain system calls; the descriptor is owned by the stream or
    // closed on failure.
    unsafe {
        let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, 0);
        if fd < 0 {
            return Err(danphe_base::file::error_text(&std::io::Error::last_os_error()));
        }
        loop {
            let result = libc::connect(
                fd,
                (&address as *const libc::sockaddr_un).cast(),
                std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
            );
            if result == 0 {
                return Ok(UnixStream::from_raw_fd(fd));
            }
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            libc::close(fd);
            return Err(danphe_base::file::error_text(&error));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::unescape;

    #[test]
    fn unescapes_as_the_helper_escapes() {
        assert_eq!(unescape(br"Password: "), "Password: ");
        assert_eq!(unescape(br"a\nb\tc\\d\x"), "a\nb\tc\\dx");
        assert_eq!(unescape(br"\303\274ber"), "über");
        assert_eq!(unescape(br"\101\0102"), "A\u{8}2");
        assert_eq!(unescape(br"tail\"), "tail\\");
        // A lone byte that is not UTF-8 is replaced.
        assert_eq!(unescape(br"\377!"), "\u{FFFD}!");
    }
}
