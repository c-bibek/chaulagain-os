// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The session's end of the compositor's control channel.
//!
//! The session, not the compositor, launches the shell. For every launch it
//! makes a Wayland socketpair, sends one end to the compositor over
//! SCM_RIGHTS (the compositor makes it a client, and treats that client and
//! only that one as the trusted shell), and hands the other end to the new
//! file manager daemon as `--desktop-socket <fd>`.
//!
//! The channel stays open for the whole session, so a shell restart needs
//! no compositor restart.

use std::cell::RefCell;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::time::{Duration, Instant};

use crate::warning;

#[derive(Default)]
pub struct ShellConnection {
    fd: RefCell<Option<OwnedFd>>,
}

// One byte of payload, so the descriptor has a message to ride on.
fn send_fd(socket: RawFd, fd: RawFd) -> bool {
    let mut payload = b'S';
    let mut iov = libc::iovec { iov_base: (&mut payload as *mut u8).cast(), iov_len: 1 };
    // SAFETY: CMSG_SPACE is a size computation.
    let space = unsafe { libc::CMSG_SPACE(std::mem::size_of::<RawFd>() as u32) } as usize;
    // u64s, for the header's alignment.
    let mut control = vec![0u64; space.div_ceil(8)];
    // SAFETY: a zeroed header, filled in below.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut iov;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = space as _;
    // SAFETY: the control buffer holds one header and one descriptor.
    unsafe {
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<RawFd>() as u32) as _;
        std::ptr::write_unaligned(libc::CMSG_DATA(header).cast::<RawFd>(), fd);
        libc::sendmsg(socket, &message, libc::MSG_NOSIGNAL) == 1
    }
}

impl ShellConnection {
    pub fn new() -> ShellConnection {
        ShellConnection::default()
    }

    /// Connects to the compositor's control socket, trying again for
    /// `timeout_ms` while the compositor is still making it. Blocks.
    pub fn connect_to_compositor(&self, path: &str, timeout_ms: u64) -> bool {
        // SAFETY: a zeroed address, filled in below.
        let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        address.sun_family = libc::AF_UNIX as libc::sa_family_t;
        if path.len() >= address.sun_path.len() {
            warning!("Compositor control socket path is too long:", path);
            return false;
        }
        for (slot, &byte) in address.sun_path.iter_mut().zip(path.as_bytes()) {
            *slot = byte as libc::c_char;
        }

        // The compositor makes the socket while it starts; its readiness
        // only says the Wayland display is up.
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            // SAFETY: a plain system call; the descriptor is owned below.
            let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
            if fd < 0 {
                return false;
            }
            // SAFETY: socket returned a new descriptor of ours.
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            // SAFETY: a complete address of its own size.
            let connected = unsafe {
                libc::connect(
                    fd.as_raw_fd(),
                    (&address as *const libc::sockaddr_un).cast(),
                    std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
                )
            } == 0;
            if connected {
                *self.fd.borrow_mut() = Some(fd);
                return true;
            }
            drop(fd);
            if Instant::now() >= deadline {
                warning!("Cannot reach the compositor control socket", path);
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn is_connected(&self) -> bool {
        self.fd.borrow().is_some()
    }

    /// Makes a Wayland socketpair, gives one end to the compositor and
    /// returns the other, for the shell; -1 when that fails. The caller
    /// owns what is returned.
    pub fn create_shell_connection(&self) -> RawFd {
        let Some(socket) = self.fd.borrow().as_ref().map(|fd| fd.as_raw_fd()) else { return -1 };
        let mut pair = [0; 2];
        // SAFETY: a two-descriptor array.
        if unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0, pair.as_mut_ptr()) } != 0 {
            warning!("Cannot create the shell Wayland socketpair");
            return -1;
        }
        // SAFETY: socketpair returned two new descriptors of ours.
        let (compositor_end, shell_end) = unsafe { (OwnedFd::from_raw_fd(pair[0]), OwnedFd::from_raw_fd(pair[1])) };
        let sent = send_fd(socket, compositor_end.as_raw_fd());
        drop(compositor_end);
        if !sent {
            warning!("Cannot pass the shell connection to the compositor");
            return -1;
        }
        shell_end.into_raw_fd()
    }
}
