// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A second Wayland connection the session hands over as a socket
//! descriptor, on which the compositor offers the trusted danphe_shell_v1:
//! the desktop window lives there ([`crate::window::Window::new_on`]),
//! everything else on the application's own connection. It shares the
//! application's loop, has its own GPU context, and lives on while a window
//! made on it does.

use std::os::fd::OwnedFd;
use std::rc::Rc;

use danphe_base::Signal;

use crate::application::{Application, Platform};
use crate::geometry::{PointF, SizeF};
use crate::gpu::Gpu;
use crate::wayland::Connection;

/// An output as the trusted connection sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrustedOutput {
    /// The wl_output name, which [`crate::window::Window::set_desktop_role`]
    /// takes.
    pub name: String,
    /// In the compositor's global logical coordinates.
    pub position: PointF,
    pub logical_size: SizeF,
}

pub struct TrustedConnection {
    // The GPU context goes before the display it was made on.
    gpu: Rc<Gpu>,
    connection: Rc<Connection>,
}

impl TrustedConnection {
    /// Takes the descriptor; none when nothing answers on it or the
    /// application does not run on Wayland.
    pub fn from_fd(fd: OwnedFd) -> Option<TrustedConnection> {
        let app = Application::instance()?;
        if app.platform() != Platform::Wayland {
            return None;
        }
        let connection = match Connection::connect_fd(app.event_loop(), fd) {
            Ok(connection) => connection,
            Err(error) => {
                eprintln!("{error}");
                return None;
            }
        };
        let gpu = match Gpu::new(&connection) {
            Ok(gpu) => Rc::new(gpu),
            Err(error) => {
                eprintln!("{error}");
                return None;
            }
        };
        Some(TrustedConnection { gpu, connection })
    }

    pub fn outputs(&self) -> Vec<TrustedOutput> {
        self.connection
            .screens()
            .into_iter()
            .map(|screen| TrustedOutput {
                name: screen.name,
                position: PointF::new(screen.geometry.x, screen.geometry.y),
                logical_size: SizeF::new(screen.geometry.width, screen.geometry.height),
            })
            .collect()
    }

    /// After an output came, went or changed.
    pub fn outputs_changed(&self) -> &Signal<()> {
        self.connection.outputs_changed()
    }

    /// Whether the compositor offers the shell interface here.
    pub fn has_shell(&self) -> bool {
        self.connection.globals().shell.is_some()
    }

    pub(crate) fn connection(&self) -> &Rc<Connection> {
        &self.connection
    }

    pub(crate) fn gpu(&self) -> &Rc<Gpu> {
        &self.gpu
    }
}
