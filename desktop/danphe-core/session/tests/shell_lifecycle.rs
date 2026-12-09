// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The file manager daemon's start and stop, and its privileged
//! connection. This test binary also plays the daemon and an application it
//! launches, as SHELL_TEST_CHILD says.

mod support;

use std::cell::Cell;
use std::ffi::OsStr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::rc::Rc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_core_common::{environment_entries, process_environment};
use danphe_session::process::Process;
use danphe_session::shell_connection::ShellConnection;
use danphe_session::shell_process::ShellProcess;
use support::{run_until, set_variable, variable};

fn self_path() -> String {
    std::env::current_exe().unwrap().to_string_lossy().into_owned()
}

fn control_socket_path() -> String {
    let runtime = variable("XDG_RUNTIME_DIR");
    format!("{}/danphe-session-lifecycle-test.control", if runtime.is_empty() { "/tmp" } else { &runtime })
}

// A stand-in for the compositor's control channel: takes one connection
// and the descriptors sent over it.
struct FakeCompositor {
    path: String,
    listener: OwnedFd,
    client: Option<OwnedFd>,
}

impl FakeCompositor {
    fn listen(path: &str) -> FakeCompositor {
        let _ = std::fs::remove_file(path);
        let listener = std::os::unix::net::UnixListener::bind(path).unwrap();
        FakeCompositor { path: path.to_owned(), listener: listener.into(), client: None }
    }

    fn accept(&mut self) {
        // SAFETY: accepts on our listening socket.
        let fd = unsafe { libc::accept4(self.listener.as_raw_fd(), std::ptr::null_mut(), std::ptr::null_mut(), libc::SOCK_CLOEXEC) };
        assert!(fd >= 0);
        // SAFETY: accept4 returned a new descriptor of ours.
        self.client = Some(unsafe { OwnedFd::from_raw_fd(fd) });
    }

    // Blocks for the next descriptor.
    fn receive_fd(&self) -> Option<OwnedFd> {
        let mut payload = 0u8;
        let mut iov = libc::iovec { iov_base: (&mut payload as *mut u8).cast(), iov_len: 1 };
        // SAFETY: a size computation.
        let space = unsafe { libc::CMSG_SPACE(std::mem::size_of::<RawFd>() as u32) } as usize;
        let mut control = vec![0u64; space.div_ceil(8)];
        // SAFETY: a zeroed header, filled in below.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut iov;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = space as _;
        let client = self.client.as_ref()?.as_raw_fd();
        // SAFETY: receives into the buffers above.
        if unsafe { libc::recvmsg(client, &mut message, libc::MSG_CMSG_CLOEXEC) } <= 0 {
            return None;
        }
        // SAFETY: the kernel filled in the control data.
        unsafe {
            let header = libc::CMSG_FIRSTHDR(&message);
            if header.is_null() || (*header).cmsg_level != libc::SOL_SOCKET || (*header).cmsg_type != libc::SCM_RIGHTS {
                return None;
            }
            let fd = std::ptr::read_unaligned(libc::CMSG_DATA(header).cast::<RawFd>());
            Some(OwnedFd::from_raw_fd(fd))
        }
    }
}

impl Drop for FakeCompositor {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[derive(Default)]
struct Finished {
    count: Cell<i32>,
    code: Cell<i32>,
    crashed: Cell<bool>,
}

fn track(process: &ShellProcess) -> Rc<Finished> {
    let finished = Rc::new(Finished::default());
    let seen = finished.clone();
    process.set_on_finished(move |code, crashed| {
        seen.count.set(seen.count.get() + 1);
        seen.code.set(code);
        seen.crashed.set(crashed);
    });
    finished
}

fn the_environment_and_a_single_start() {
    let event_loop = EventLoop::new().unwrap();
    set_variable("SHELL_TEST_CHILD", "1");
    let process = ShellProcess::new();
    let finished = track(&process);
    assert!(process.start_for_session(&self_path(), "shell-test-socket", None));
    assert!(!process.start_for_session("/does-not-exist/duplicate-shell", "wrong-socket", None));
    assert!(run_until(&event_loop, || finished.count.get() == 1, 5000));
    assert!(!finished.crashed.get());
    assert_eq!(finished.code.get(), 0);
}

fn stop_and_a_missing_executable() {
    let _event_loop = EventLoop::new().unwrap();
    set_variable("SHELL_TEST_CHILD", "hang");
    let process = ShellProcess::new();
    assert!(process.start_for_session(&self_path(), "shell-test-socket", None));
    assert!(process.is_running());
    process.stop();
    assert!(!process.is_running());
    process.stop();

    assert!(!process.start_for_session("/does-not-exist/danphe-filemanager", "shell-test-socket", None));
    assert!(!process.is_running());
}

// The socketpair reaches both sides: the compositor gets one end over
// SCM_RIGHTS, the shell the other.
fn the_compositor_receives_the_shell_connection() {
    let path = control_socket_path();
    let mut compositor = FakeCompositor::listen(&path);
    let connection = ShellConnection::new();
    assert!(connection.connect_to_compositor(&path, 2000));
    compositor.accept();

    let shell_end = connection.create_shell_connection();
    assert!(shell_end >= 0);
    // SAFETY: the descriptor create_shell_connection handed over.
    let shell_end = unsafe { OwnedFd::from_raw_fd(shell_end) };
    let compositor_end = compositor.receive_fd().unwrap();

    // The two are the two ends of one socket.
    // SAFETY: one byte each way on our own descriptors.
    unsafe {
        assert_eq!(libc::write(shell_end.as_raw_fd(), b"x".as_ptr().cast(), 1), 1);
        let mut received = 0u8;
        assert_eq!(libc::read(compositor_end.as_raw_fd(), (&mut received as *mut u8).cast(), 1), 1);
        assert_eq!(received, b'x');
    }
}

// The daemon starts with a usable --desktop-socket descriptor and the
// public WAYLAND_DISPLAY, and neither the descriptor nor WAYLAND_SOCKET
// reaches what it launches.
fn the_privileged_connection_does_not_leak_to_children() {
    let event_loop = EventLoop::new().unwrap();
    let path = control_socket_path();
    let mut compositor = FakeCompositor::listen(&path);
    let connection = ShellConnection::new();
    assert!(connection.connect_to_compositor(&path, 2000));
    compositor.accept();

    set_variable("SHELL_TEST_CHILD", "privileged");
    let process = ShellProcess::new();
    let finished = track(&process);
    assert!(process.start_for_session(&self_path(), "shell-test-socket", Some(&connection)));
    assert!(compositor.receive_fd().is_some());
    assert!(run_until(&event_loop, || finished.count.get() == 1, 15000));
    assert!(!finished.crashed.get());
    // The daemon checks its own environment and its child's, and exits with
    // what leaked first.
    assert_eq!(finished.code.get(), 0);
}

fn without_a_compositor_there_is_no_connection() {
    let connection = ShellConnection::new();
    assert!(!connection.connect_to_compositor("/nonexistent/danphe-test.control", 100));
    assert!(!connection.is_connected());
    assert_eq!(connection.create_shell_connection(), -1);
    let long = format!("/tmp/{}", "x".repeat(200));
    assert!(!connection.connect_to_compositor(&long, 100));
}

// Runs as the file manager daemon: checks its privileged command line,
// then launches an application as the runtime does and checks that
// nothing privileged came along.
fn run_privileged_child() -> i32 {
    if variable("WAYLAND_DISPLAY") != "shell-test-socket" {
        return 3;
    }
    if std::env::var_os("WAYLAND_SOCKET").is_some() {
        return 4;
    }
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.len() != 3 || arguments[0] != "--daemon" || arguments[1] != "--desktop-socket" {
        return 5;
    }
    let Ok(fd) = arguments[2].parse::<i32>() else { return 5 };
    // The descriptor really was inherited.
    // SAFETY: plain descriptor calls.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return 6;
    }
    // What the daemon does once its trusted connection has the descriptor.
    // SAFETY: as above.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return 7;
    }

    let _event_loop = EventLoop::new().unwrap();
    let grandchild = Process::new();
    let mut environment = process_environment();
    environment.remove(OsStr::new("WAYLAND_SOCKET"));
    environment.insert("SHELL_TEST_CHILD".into(), "grandchild".into());
    environment.insert("SHELL_TEST_PRIVILEGED_FD".into(), fd.to_string().into());
    grandchild.set_environment(Some(environment_entries(&environment)));
    let exit_code = Rc::new(Cell::new(8));
    let code = exit_code.clone();
    grandchild.set_on_finished(move |status, _| code.set(status));
    if !grandchild.start(&self_path(), &[]) || !grandchild.wait_for_finished(Duration::from_secs(10)) {
        return 8;
    }
    exit_code.get()
}

// Runs as an application the daemon launched.
fn run_grandchild() -> i32 {
    if std::env::var_os("WAYLAND_SOCKET").is_some() {
        return 20;
    }
    if variable("WAYLAND_DISPLAY") != "shell-test-socket" {
        return 21;
    }
    // The privileged descriptor must not have come along.
    let fd: i32 = variable("SHELL_TEST_PRIVILEGED_FD").parse().unwrap_or(0);
    // SAFETY: a plain descriptor call.
    if fd > 0 && unsafe { libc::fcntl(fd, libc::F_GETFD) } >= 0 {
        return 22;
    }
    0
}

fn main() {
    let mode = variable("SHELL_TEST_CHILD");
    if mode == "grandchild" {
        std::process::exit(run_grandchild());
    }
    if mode == "privileged" {
        std::process::exit(run_privileged_child());
    }
    if !mode.is_empty() {
        // Without a connection: the daemon alone, no descriptor.
        let arguments: Vec<String> = std::env::args().collect();
        if variable("WAYLAND_DISPLAY") != "shell-test-socket"
            || variable("DISPLAY") != ":99"
            || variable("XAUTHORITY") != "/test-authority"
            || std::env::var_os("WAYLAND_SOCKET").is_some()
            || arguments.len() != 2
            || arguments[1] != "--daemon"
        {
            std::process::exit(2);
        }
        if mode != "hang" {
            std::thread::sleep(Duration::from_millis(50));
            std::process::exit(0);
        }
        loop {
            // SAFETY: waits for a signal.
            unsafe { libc::pause() };
        }
    }

    set_variable("DISPLAY", ":99");
    set_variable("XAUTHORITY", "/test-authority");
    set_variable("WAYLAND_SOCKET", "999");
    let tests: [(&str, fn()); 5] = [
        ("the_environment_and_a_single_start", the_environment_and_a_single_start),
        ("stop_and_a_missing_executable", stop_and_a_missing_executable),
        ("the_compositor_receives_the_shell_connection", the_compositor_receives_the_shell_connection),
        ("the_privileged_connection_does_not_leak_to_children", the_privileged_connection_does_not_leak_to_children),
        ("without_a_compositor_there_is_no_connection", without_a_compositor_there_is_no_connection),
    ];
    for (name, test) in tests {
        test();
        println!("test {name} ... ok");
    }
}
