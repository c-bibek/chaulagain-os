// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! xdg-desktop-portal-danphe: the xdg-desktop-portal backend for Danphe.
//! It serves Settings (the colour scheme), FileChooser (through the file
//! manager's dialogs), Inhibit (through the session's screen saver) and
//! ScreenCast (the compositor's capture, shared through PipeWire) on the
//! session bus, as org.freedesktop.impl.portal.desktop.danphe.

#[macro_use]
mod log;

pub mod bus;
pub mod cli;
pub mod ffi;
pub mod file_chooser;
pub mod geometry;
pub mod inhibit;
pub mod json;
pub mod options;
pub mod pipewire_core;
pub mod request;
pub mod screencast;
pub mod settings;
pub mod stream;
pub mod wayland_capture;

pub mod protocols {
    include!(concat!(env!("OUT_DIR"), "/client_protocols.rs"));
}

use std::cell::Cell;
use std::rc::Rc;

use danphe_base::EventLoop;
use zbus::zvariant::Value;

use crate::bus::{Bus, DEFAULT_TIMEOUT};

/// The portal's name on the session bus.
pub const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.danphe";

/// The four portals on one connection, as the program serves them.
pub struct Portals {
    // Dropped in the reverse of the order they were made.
    screen_cast: screencast::ScreenCastPortal,
    file_chooser: file_chooser::FileChooserPortal,
    inhibit: inhibit::InhibitPortal,
    settings: settings::SettingsPortal,
}

impl Portals {
    /// `services_config` is danphe-services' settings file.
    pub fn new(bus: &Bus, event_loop: &EventLoop, services_config: &str) -> Portals {
        let settings = settings::SettingsPortal::new(bus, services_config);
        let inhibit = inhibit::InhibitPortal::new(bus);
        let file_chooser = file_chooser::FileChooserPortal::new(bus);
        let screen_cast = screencast::ScreenCastPortal::new(bus, event_loop);
        Portals { screen_cast, file_chooser, inhibit, settings }
    }

    /// Exports every portal; false at the first that cannot be.
    pub fn publish(&self) -> bool {
        self.settings.publish() && self.inhibit.publish() && self.file_chooser.publish() && self.screen_cast.publish()
    }
}

/// Asks for the portal's name, without queueing behind or replacing an
/// owner; true once this connection owns it.
pub fn request_name(bus: &Bus, event_loop: &EventLoop) -> bool {
    let Some(message) = bus.method_call(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        &[],
        &(BUS_NAME, 4u32),
    ) else {
        return false;
    };
    let answer: Rc<Cell<Option<bool>>> = Rc::new(Cell::new(None));
    let result = answer.clone();
    let _pending = bus.call(message, Some(DEFAULT_TIMEOUT), move |reply| {
        // The primary owner, or the owner already.
        let owned = matches!(reply.arguments().first().map(|value| &**value), Some(Value::U32(1 | 4)));
        result.set(Some(owned));
    });
    loop {
        if let Some(owned) = answer.get() {
            return owned;
        }
        event_loop.turn(None);
    }
}
