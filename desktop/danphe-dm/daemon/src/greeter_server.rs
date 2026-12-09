// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! GREETD_SOCK: the login screen's socket and its protocol. Only the
//! login screen's user and root may connect; one client at a time, and one
//! request answered at a time, in order.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::rc::{Rc, Weak};

use danphe_base::EventLoop;
use danphe_base::event_loop::{READABLE, WRITABLE, WatchId};
use danphe_base::i18n::tr;
use danphe_base::secret::Secret;
use danphe_dm_wire::{FrameReader, Json, encode_frame};

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

const READ_EVENTS: u32 = READABLE | libc::EPOLLRDHUP as u32;

// What a read took in, wiped when it goes: a frame may hold a password.
struct Scratch(Vec<u8>);

impl Drop for Scratch {
    fn drop(&mut self) {
        danphe_base::secret::wipe(&mut self.0);
    }
}

type Callback<T> = RefCell<Option<Rc<T>>>;

// A connected client: what arrives is collected, what is written queued
// until the socket takes it.
struct Client {
    this: Weak<Client>,
    event_loop: EventLoop,
    fd: RefCell<Option<OwnedFd>>,
    watch: Cell<Option<WatchId>>,
    input: RefCell<Secret>,
    output: RefCell<Secret>,
    on_ready_read: Callback<dyn Fn()>,
    // The peer closed the connection, or using it failed; it is closed now.
    on_disconnected: Callback<dyn Fn()>,
}

impl Client {
    fn adopt(event_loop: &EventLoop, fd: OwnedFd) -> Rc<Client> {
        // SAFETY: flags on our own descriptor.
        unsafe {
            let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
            libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        let raw = fd.as_raw_fd();
        let client = Rc::new_cyclic(|this| Client {
            this: this.clone(),
            event_loop: event_loop.clone(),
            fd: RefCell::new(Some(fd)),
            watch: Cell::new(None),
            input: RefCell::new(Secret::new()),
            output: RefCell::new(Secret::new()),
            on_ready_read: RefCell::new(None),
            on_disconnected: RefCell::new(None),
        });
        let this = client.this.clone();
        let watch = event_loop.watch(raw, READ_EVENTS, move |events| {
            if let Some(this) = this.upgrade() {
                this.handle_events(events);
            }
        });
        client.watch.set(watch.ok());
        client
    }

    fn raw_fd(&self) -> Option<RawFd> {
        self.fd.borrow().as_ref().map(|fd| fd.as_raw_fd())
    }

    fn write(&self, bytes: &[u8]) -> bool {
        if self.raw_fd().is_none() {
            return false;
        }
        self.output.borrow_mut().push(bytes);
        self.flush()
    }

    fn read_all(&self) -> Secret {
        std::mem::take(&mut *self.input.borrow_mut())
    }

    // Closes at once, dropping queued output; nothing is reported.
    fn abort(&self) {
        if let Some(id) = self.watch.take() {
            self.event_loop.unwatch(id);
        }
        self.fd.borrow_mut().take();
        self.output.borrow_mut().clear();
    }

    fn fail(&self) {
        self.abort();
        let callback = self.on_disconnected.borrow().clone();
        if let Some(callback) = callback {
            callback();
        }
    }

    fn flush(&self) -> bool {
        let Some(fd) = self.raw_fd() else { return false };
        loop {
            let mut output = self.output.borrow_mut();
            if output.is_empty() {
                break;
            }
            // SAFETY: sends from our own buffer on our own socket.
            let count =
                unsafe { libc::send(fd, output.as_bytes().as_ptr().cast(), output.len(), libc::MSG_NOSIGNAL) };
            if count > 0 {
                output.consume(count as usize);
                continue;
            }
            let error = errno();
            if count < 0 && error == libc::EINTR {
                continue;
            }
            if count < 0 && (error == libc::EAGAIN || error == libc::EWOULDBLOCK) {
                break;
            }
            // Reported from the loop, so that write() never calls back.
            drop(output);
            let this = self.this.clone();
            self.event_loop.post(move || {
                if let Some(this) = this.upgrade() {
                    if this.raw_fd().is_some() {
                        this.fail();
                    }
                }
            });
            return false;
        }
        self.update_watch();
        true
    }

    fn update_watch(&self) {
        if let Some(id) = self.watch.get() {
            let writing = if self.output.borrow().is_empty() { 0 } else { WRITABLE };
            self.event_loop.set_watch_events(id, READ_EVENTS | writing);
        }
    }

    fn handle_events(&self, events: u32) {
        if events & WRITABLE != 0 {
            self.flush();
        }
        let Some(fd) = self.raw_fd() else { return };
        let mut received = false;
        let mut closed = false;
        let mut chunk = Scratch(vec![0u8; 16384]);
        loop {
            // SAFETY: reads into our own buffer from our own socket.
            let count = unsafe { libc::recv(fd, chunk.0.as_mut_ptr().cast(), chunk.0.len(), 0) };
            if count > 0 {
                self.input.borrow_mut().push(&chunk.0[..count as usize]);
                received = true;
                continue;
            }
            let error = errno();
            if count < 0 && error == libc::EINTR {
                continue;
            }
            if count < 0 && (error == libc::EAGAIN || error == libc::EWOULDBLOCK) {
                break;
            }
            if count < 0 {
                if received {
                    self.ready_read();
                    if self.raw_fd().is_none() {
                        return;
                    }
                }
                self.fail();
                return;
            }
            closed = true;
            break;
        }
        drop(chunk);
        if received {
            self.ready_read();
        }
        if closed && self.raw_fd().is_some() {
            self.fail();
        }
    }

    fn ready_read(&self) {
        let callback = self.on_ready_read.borrow().clone();
        if let Some(callback) = callback {
            callback();
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.abort();
    }
}

/// The answer that the request in flight succeeded.
pub fn success() -> Json {
    Json::object([("type", "success".into())])
}

/// The answer that it failed: the credentials were wrong when
/// `authentication`, or something else went wrong.
pub fn error(authentication: bool, description: &str) -> Json {
    Json::object([
        ("type", "error".into()),
        ("error_type", if authentication { "auth_error" } else { "error" }.into()),
        ("description", description.into()),
    ])
}

/// The answer that PAM asks something: style "secret", "visible", "info" or "error".
pub fn auth_message(style: &[u8], text: &[u8]) -> Json {
    Json::object([
        ("type", "auth_message".into()),
        ("auth_message_type", Json::bytes(style)),
        ("auth_message", Json::bytes(text)),
    ])
}

struct Inner {
    this: Weak<Inner>,
    event_loop: EventLoop,
    listener: RefCell<Option<OwnedFd>>,
    listen_watch: Cell<Option<WatchId>>,
    path: RefCell<String>,
    owner: Cell<u32>,
    client: RefCell<Option<Rc<Client>>>,
    reader: RefCell<FrameReader>,
    queued: RefCell<VecDeque<Json>>,
    waiting: Cell<bool>,

    on_create_session: Callback<dyn Fn(&[u8])>,
    on_post_auth_message_response: Callback<dyn Fn(&Json)>,
    // `session`, a wayland-sessions id, is our extension; other login screens send cmd.
    on_start_session: Callback<dyn Fn(Vec<Vec<u8>>, Vec<Vec<u8>>, Vec<u8>)>,
    on_cancel_session: Callback<dyn Fn()>,
    // The client went away; a new login screen starts from scratch.
    on_disconnected: Callback<dyn Fn()>,
}

pub struct GreeterServer {
    inner: Rc<Inner>,
}

impl GreeterServer {
    pub fn new(event_loop: &EventLoop) -> GreeterServer {
        GreeterServer {
            inner: Rc::new_cyclic(|this| Inner {
                this: this.clone(),
                event_loop: event_loop.clone(),
                listener: RefCell::new(None),
                listen_watch: Cell::new(None),
                path: RefCell::new(String::new()),
                owner: Cell::new(0),
                client: RefCell::new(None),
                reader: RefCell::new(FrameReader::new()),
                queued: RefCell::new(VecDeque::new()),
                waiting: Cell::new(false),
                on_create_session: RefCell::new(None),
                on_post_auth_message_response: RefCell::new(None),
                on_start_session: RefCell::new(None),
                on_cancel_session: RefCell::new(None),
                on_disconnected: RefCell::new(None),
            }),
        }
    }

    pub fn set_on_create_session(&self, callback: impl Fn(&[u8]) + 'static) {
        *self.inner.on_create_session.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn set_on_post_auth_message_response(&self, callback: impl Fn(&Json) + 'static) {
        *self.inner.on_post_auth_message_response.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn set_on_start_session(&self, callback: impl Fn(Vec<Vec<u8>>, Vec<Vec<u8>>, Vec<u8>) + 'static) {
        *self.inner.on_start_session.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn set_on_cancel_session(&self, callback: impl Fn() + 'static) {
        *self.inner.on_cancel_session.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn set_on_disconnected(&self, callback: impl Fn() + 'static) {
        *self.inner.on_disconnected.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn path(&self) -> String {
        self.inner.path.borrow().clone()
    }

    /// Listens at `path`; only `owner` and root may connect. The socket is
    /// `owner`'s, with mode 0600.
    pub fn listen(&self, path: &str, owner: u32) -> bool {
        self.inner.owner.set(owner);
        *self.inner.path.borrow_mut() = path.to_owned();
        if !self.inner.listen(path) {
            return false;
        }
        let Ok(path) = CString::new(path) else { return false };
        // SAFETY: a NUL-terminated path.
        unsafe { libc::chown(path.as_ptr(), owner, u32::MAX) == 0 && libc::chmod(path.as_ptr(), 0o600) == 0 }
    }

    /// Answers the request in flight.
    pub fn respond(&self, response: &Json) {
        self.inner.respond(response);
    }
}

fn socket_address(path: &str) -> Option<(libc::sockaddr_un, libc::socklen_t)> {
    // SAFETY: a plain structure of integers and bytes.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    if path.is_empty() || path.len() >= address.sun_path.len() || path.as_bytes().contains(&0) {
        return None;
    }
    for (slot, &byte) in address.sun_path.iter_mut().zip(path.as_bytes()) {
        *slot = byte as libc::c_char;
    }
    Some((address, std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t))
}

fn new_socket() -> Option<OwnedFd> {
    // SAFETY: a new descriptor nobody else owns.
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, 0) };
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
}

impl Inner {
    fn listen(&self, path: &str) -> bool {
        self.close();
        let Some((address, length)) = socket_address(path) else { return false };
        let address_pointer = (&address as *const libc::sockaddr_un).cast::<libc::sockaddr>();
        let c_path = CString::new(path).unwrap_or_default();
        // A socket file nobody listens on any more, as after a crash. One
        // that another server still listens on stays its own.
        // SAFETY: lstat, connect and unlink with our own structures.
        unsafe {
            let mut status: libc::stat = std::mem::zeroed();
            if libc::lstat(c_path.as_ptr(), &mut status) == 0 && status.st_mode & libc::S_IFMT == libc::S_IFSOCK {
                let probe = new_socket();
                // EAGAIN: the listener's backlog is full.
                let listening = probe.as_ref().is_some_and(|probe| {
                    libc::connect(probe.as_raw_fd(), address_pointer, length) == 0 || errno() == libc::EAGAIN
                });
                drop(probe);
                if listening {
                    return false;
                }
                libc::unlink(c_path.as_ptr());
            }
        }
        let Some(fd) = new_socket() else { return false };
        // SAFETY: bind and listen on our own socket.
        unsafe {
            if libc::bind(fd.as_raw_fd(), address_pointer, length) != 0 || libc::listen(fd.as_raw_fd(), libc::SOMAXCONN) != 0
            {
                return false;
            }
        }
        let raw = fd.as_raw_fd();
        *self.listener.borrow_mut() = Some(fd);
        let this = self.this.clone();
        let watch = self.event_loop.watch(raw, READABLE, move |_| {
            if let Some(this) = this.upgrade() {
                this.accept_pending();
            }
        });
        self.listen_watch.set(watch.ok());
        true
    }

    fn close(&self) {
        let Some(fd) = self.listener.borrow_mut().take() else { return };
        if let Some(id) = self.listen_watch.take() {
            self.event_loop.unwatch(id);
        }
        drop(fd);
        if let Ok(path) = CString::new(self.path.borrow().as_str()) {
            // SAFETY: a NUL-terminated path.
            unsafe { libc::unlink(path.as_ptr()) };
        }
    }

    fn accept_pending(&self) {
        loop {
            let Some(listener) = self.listener.borrow().as_ref().map(|fd| fd.as_raw_fd()) else { return };
            // SAFETY: accepts on our own socket; the new descriptor is ours.
            let fd = unsafe {
                libc::accept4(listener, std::ptr::null_mut(), std::ptr::null_mut(), libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC)
            };
            if fd < 0 {
                let error = errno();
                if error == libc::EINTR || error == libc::ECONNABORTED {
                    continue;
                }
                return;
            }
            // SAFETY: as above.
            self.accept(unsafe { OwnedFd::from_raw_fd(fd) });
        }
    }

    fn accept(&self, fd: OwnedFd) {
        // SAFETY: SO_PEERCRED fills a struct ucred.
        let trusted = unsafe {
            let mut peer: libc::ucred = std::mem::zeroed();
            let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
            libc::getsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut peer as *mut libc::ucred).cast(),
                &mut length,
            ) == 0
                && (peer.uid == self.owner.get() || peer.uid == 0)
        };
        if !trusted {
            return;
        }

        // A new login screen replaces whatever was connected before, and the
        // login that one was creating goes with it.
        let previous = self.client.borrow_mut().take();
        if let Some(previous) = previous {
            previous.abort();
            drop(previous);
            self.disconnected();
        }

        let client = Client::adopt(&self.event_loop, fd);
        *self.reader.borrow_mut() = FrameReader::new();
        self.queued.borrow_mut().clear();
        self.waiting.set(false);
        let this = self.this.clone();
        *client.on_ready_read.borrow_mut() = Some(Rc::new(move || {
            if let Some(this) = this.upgrade() {
                this.read_requests();
            }
        }));
        let this = self.this.clone();
        *client.on_disconnected.borrow_mut() = Some(Rc::new(move || {
            if let Some(this) = this.upgrade() {
                this.drop_client();
            }
        }));
        *self.client.borrow_mut() = Some(client);
    }

    fn disconnected(&self) {
        let callback = self.on_disconnected.borrow().clone();
        if let Some(callback) = callback {
            callback();
        }
    }

    // From inside the client's own callback: it goes on the next loop turn.
    fn drop_client(&self) {
        let client = self.client.borrow_mut().take();
        self.event_loop.post(move || drop(client));
        self.disconnected();
    }

    fn read_requests(&self) {
        let Some(client) = self.client.borrow().clone() else { return };
        let bytes = client.read_all();
        self.reader.borrow_mut().append(bytes.as_bytes());
        drop(bytes);

        loop {
            let request = self.reader.borrow_mut().next();
            match request {
                Some(request) => self.queued.borrow_mut().push_back(request),
                None => break,
            }
        }
        if self.reader.borrow().failed() {
            client.abort();
            self.drop_client();
            return;
        }

        if !self.waiting.get() {
            let next = self.queued.borrow_mut().pop_front();
            if let Some(request) = next {
                self.dispatch(&request);
            }
        }
    }

    fn dispatch(&self, request: &Json) {
        self.waiting.set(true);
        match request.get("type").to_bytes() {
            b"create_session" => {
                let callback = self.on_create_session.borrow().clone();
                if let Some(callback) = callback {
                    callback(request.get("username").to_bytes());
                }
            }
            b"post_auth_message_response" => {
                let callback = self.on_post_auth_message_response.borrow().clone();
                if let Some(callback) = callback {
                    callback(request.get("response"));
                }
            }
            b"start_session" => {
                let strings =
                    |value: &Json| value.as_array().iter().map(|item| item.to_bytes().to_vec()).collect::<Vec<_>>();
                let command = strings(request.get("cmd"));
                let environment = strings(request.get("env"));
                let callback = self.on_start_session.borrow().clone();
                if let Some(callback) = callback {
                    callback(command, environment, request.get("session").to_bytes().to_vec());
                }
            }
            b"cancel_session" => {
                let callback = self.on_cancel_session.borrow().clone();
                if let Some(callback) = callback {
                    callback();
                }
            }
            _ => self.respond(&error(false, &tr("Unknown request"))),
        }
    }

    fn respond(&self, response: &Json) {
        if !self.waiting.get() {
            return;
        }
        self.waiting.set(false);
        let client = self.client.borrow().clone();
        if let Some(client) = client {
            client.write(encode_frame(response).as_bytes());
        }
        let next = self.queued.borrow_mut().pop_front();
        if let Some(request) = next {
            self.dispatch(&request);
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(client) = self.client.borrow_mut().take() {
            client.abort();
        }
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use danphe_base::file::TemporaryDirectory;
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    fn run_until(event_loop: &EventLoop, mut done: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            if Instant::now() >= deadline {
                return done();
            }
            event_loop.turn(Some(Duration::from_millis(5)));
        }
        true
    }

    fn frame(message: &Json) -> Vec<u8> {
        encode_frame(message).as_bytes().to_vec()
    }

    fn setup() -> (EventLoop, TemporaryDirectory, GreeterServer, String) {
        let event_loop = EventLoop::new().unwrap();
        let directory = TemporaryDirectory::new("/tmp", "dm-test").unwrap();
        let path = directory.path().join("greeter.sock").to_str().unwrap().to_owned();
        let server = GreeterServer::new(&event_loop);
        assert!(server.listen(&path, danphe_base::users::current_uid()));
        (event_loop, directory, server, path)
    }

    #[test]
    fn greeter_server_speaks_the_login_protocol() {
        let (event_loop, _directory, server, path) = setup();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0);

        let created = Rc::new(RefCell::new(Vec::<Vec<u8>>::new()));
        let started = Rc::new(RefCell::new(Vec::new()));
        let c = created.clone();
        server.set_on_create_session(move |username| c.borrow_mut().push(username.to_vec()));
        let s = started.clone();
        server.set_on_start_session(move |command, environment, session| s.borrow_mut().push((command, environment, session)));

        let mut client = UnixStream::connect(&path).unwrap();
        // Two requests at once: the second waits for the first's answer.
        client.write_all(&frame(&Json::object([("type", "create_session".into()), ("username", "alice".into())]))).unwrap();
        client
            .write_all(&frame(&Json::object([
                ("type", "start_session".into()),
                ("cmd", Json::Array(vec![])),
                ("env", Json::strings(&["LANG=C"])),
                ("session", "other".into()),
            ])))
            .unwrap();
        assert!(run_until(&event_loop, || created.borrow().len() == 1));
        assert_eq!(created.borrow()[0], b"alice");
        let deadline = Instant::now() + Duration::from_millis(50);
        while Instant::now() < deadline {
            event_loop.turn(Some(Duration::from_millis(5)));
        }
        assert!(started.borrow().is_empty());

        server.respond(&auth_message(b"secret", b"Password:"));
        assert!(run_until(&event_loop, || started.borrow().len() == 1));
        assert_eq!(started.borrow()[0].1, vec![b"LANG=C".to_vec()]);
        assert_eq!(started.borrow()[0].2, b"other");
        server.respond(&success());

        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut reader = FrameReader::new();
        let mut responses = Vec::new();
        while responses.len() < 2 {
            event_loop.turn(Some(Duration::from_millis(5)));
            let mut bytes = [0u8; 4096];
            client.set_nonblocking(true).unwrap();
            if let Ok(count) = client.read(&mut bytes) {
                reader.append(&bytes[..count]);
            }
            while let Some(response) = reader.next() {
                responses.push(response);
            }
        }
        assert_eq!(
            responses[0].serialize().as_bytes(),
            br#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Password:"}"#
        );
        assert_eq!(responses[1].serialize().as_bytes(), br#"{"type":"success"}"#);
    }

    #[test]
    fn unknown_requests_are_answered_with_an_error() {
        let (event_loop, _directory, _server, path) = setup();
        let mut client = UnixStream::connect(&path).unwrap();
        client.write_all(&frame(&Json::object([("type", "reboot".into())]))).unwrap();
        let mut reader = FrameReader::new();
        let mut response = None;
        client.set_nonblocking(true).unwrap();
        assert!(run_until(&event_loop, || {
            let mut bytes = [0u8; 4096];
            if let Ok(count) = client.read(&mut bytes) {
                reader.append(&bytes[..count]);
            }
            response = reader.next();
            response.is_some()
        }));
        assert_eq!(
            response.unwrap().serialize().as_bytes(),
            br#"{"type":"error","error_type":"error","description":"Unknown request"}"#
        );
    }

    #[test]
    fn greeter_server_drops_a_malformed_client() {
        let (event_loop, _directory, server, path) = setup();
        let disconnected = Rc::new(Cell::new(0));
        let d = disconnected.clone();
        server.set_on_disconnected(move || d.set(d.get() + 1));
        let mut client = UnixStream::connect(&path).unwrap();
        client.write_all(&(danphe_dm_wire::MAX_FRAME_SIZE + 1).to_ne_bytes()).unwrap();
        assert!(run_until(&event_loop, || disconnected.get() == 1));
    }

    #[test]
    fn a_client_that_closes_counts_as_disconnected() {
        let (event_loop, _directory, server, path) = setup();
        let disconnected = Rc::new(Cell::new(0));
        let d = disconnected.clone();
        server.set_on_disconnected(move || d.set(d.get() + 1));
        let client = UnixStream::connect(&path).unwrap();
        assert!(run_until(&event_loop, || server.inner.client.borrow().is_some()));
        drop(client);
        assert!(run_until(&event_loop, || disconnected.get() == 1));
    }

    #[test]
    fn a_replaced_greeter_client_counts_as_disconnected() {
        let (event_loop, _directory, server, path) = setup();
        let disconnected = Rc::new(Cell::new(0));
        let created = Rc::new(RefCell::new(Vec::<Vec<u8>>::new()));
        let d = disconnected.clone();
        server.set_on_disconnected(move || d.set(d.get() + 1));
        let c = created.clone();
        server.set_on_create_session(move |username| c.borrow_mut().push(username.to_vec()));

        let mut first = UnixStream::connect(&path).unwrap();
        first.write_all(&frame(&Json::object([("type", "create_session".into()), ("username", "alice".into())]))).unwrap();
        assert!(run_until(&event_loop, || created.borrow().len() == 1));

        let mut second = UnixStream::connect(&path).unwrap();
        assert!(run_until(&event_loop, || disconnected.get() == 1));

        // The newcomer's request is served although the first one's was never answered.
        second.write_all(&frame(&Json::object([("type", "create_session".into()), ("username", "bob".into())]))).unwrap();
        assert!(run_until(&event_loop, || created.borrow().len() == 2));
        assert_eq!(created.borrow()[1], b"bob");
    }

    #[test]
    fn a_socket_another_server_listens_on_is_not_taken() {
        let (_event_loop, _directory, _server, path) = setup();
        let other = EventLoop::new().unwrap();
        let second = GreeterServer::new(&other);
        assert!(!second.listen(&path, danphe_base::users::current_uid()));
        // The first server's socket is still there.
        assert!(UnixStream::connect(&path).is_ok());
    }

    #[test]
    fn a_stale_socket_is_replaced() {
        let event_loop = EventLoop::new().unwrap();
        let directory = TemporaryDirectory::new("/tmp", "dm-test").unwrap();
        let path = directory.path().join("greeter.sock").to_str().unwrap().to_owned();
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        assert!(std::path::Path::new(&path).exists());
        let server = GreeterServer::new(&event_loop);
        assert!(server.listen(&path, danphe_base::users::current_uid()));
        assert!(UnixStream::connect(&path).is_ok());
        drop(server);
        assert!(!std::path::Path::new(&path).exists());
    }
}
