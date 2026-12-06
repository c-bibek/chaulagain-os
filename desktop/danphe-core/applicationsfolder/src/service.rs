// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.danphe.ApplicationsFolder on the system bus: the folder's work for
//! callers polkit lets change it.

use std::sync::Arc;

use danphe_base::polkit::{self, Interaction};
use zbus::message::{Header, Message};
use zbus::names::ErrorName;

use crate::folder::Folder;
use crate::idle::Idle;

pub const NAME: &str = "org.danphe.ApplicationsFolder";
pub const PATH: &str = "/org/danphe/ApplicationsFolder";
const ACTION: &str = "org.danphe.applications-folder.change";
const POLKIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// How a call is refused.
#[derive(Debug)]
pub enum Error {
    /// The work could not be done; the text says why.
    Failed(String),
    /// polkit said no, or the bus does not know the caller.
    AccessDenied(&'static str),
}

impl zbus::DBusError for Error {
    fn create_reply(&self, call: &Header<'_>) -> zbus::Result<Message> {
        Message::error(call, self.name())?.build(&(self.description().unwrap_or_default(),))
    }

    fn name(&self) -> ErrorName<'_> {
        ErrorName::from_static_str_unchecked(match self {
            Error::Failed(_) => "org.danphe.ApplicationsFolder.Error.Failed",
            Error::AccessDenied(_) => "org.freedesktop.DBus.Error.AccessDenied",
        })
    }

    fn description(&self) -> Option<&str> {
        Some(match self {
            Error::Failed(text) => text,
            Error::AccessDenied(text) => text,
        })
    }
}

pub struct Service {
    folder: Folder,
    idle: Arc<Idle>,
}

impl Service {
    pub fn new(folder: Folder, idle: Arc<Idle>) -> Self {
        Self { folder, idle }
    }

    // The caller's user id once polkit agreed, asking for an administrator
    // when `ask` is set.
    async fn caller(&self, header: &Header<'_>, connection: &zbus::Connection, ask: bool) -> Result<u32, Error> {
        self.idle.restart();
        let sender = header.sender().map(|name| name.as_str()).unwrap_or_default();
        if ask {
            let pending = self.idle.pending();
            // As long as the person may take to type the administrator password.
            let answer =
                polkit::check_with_timeout(connection, sender, ACTION, Interaction::Allowed, POLKIT_TIMEOUT).await;
            drop(pending);
            let authorized = answer.map(|answer| answer.authorized).unwrap_or_else(|error| {
                crate::warn(&format!("danphe-applications-folder: polkit check failed: {}", message_of(&error)));
                false
            });
            if !authorized {
                return Err(Error::AccessDenied("Not authorized to change the Applications folder"));
            }
        }
        unix_user(connection, sender).await.ok_or(Error::AccessDenied("The caller is not known"))
    }
}

// Listed in the order of their names, as introspection shows them.
#[zbus::interface(name = "org.danphe.ApplicationsFolder")]
impl Service {
    #[zbus(name = "discard")]
    async fn discard(
        &self,
        staging: String,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<(), Error> {
        let user = self.caller(&header, connection, false).await?;
        self.folder.discard(user, &staging).map_err(Error::Failed)
    }

    #[zbus(name = "prepare", out_args("staging"))]
    async fn prepare(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<String, Error> {
        let user = self.caller(&header, connection, true).await?;
        self.folder.prepare(user).map_err(Error::Failed)
    }

    #[zbus(name = "publish", out_args("path"))]
    async fn publish(
        &self,
        staging: String,
        name: String,
        replace: bool,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<String, Error> {
        let user = self.caller(&header, connection, false).await?;
        self.folder.publish(user, &staging, &name, replace).map_err(Error::Failed)
    }

    #[zbus(name = "release", out_args("staging"))]
    async fn release(
        &self,
        name: String,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<String, Error> {
        let user = self.caller(&header, connection, true).await?;
        self.folder.release(user, &name).map_err(Error::Failed)
    }
}

async fn unix_user(connection: &zbus::Connection, sender: &str) -> Option<u32> {
    let name = zbus::names::BusName::try_from(sender).ok()?;
    let bus = zbus::fdo::DBusProxy::new(connection).await.ok()?;
    bus.get_connection_unix_user(name).await.ok()
}

// The text of a D-Bus error, as its sender wrote it; none for an answer
// that does not read as one, which is no error reply.
fn message_of(error: &zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(_, description, _) => description.clone().unwrap_or_default(),
        zbus::Error::FDO(error) => zbus::DBusError::description(error.as_ref()).unwrap_or_default().to_owned(),
        zbus::Error::Variant(_) | zbus::Error::InvalidReply | zbus::Error::ExcessData => String::new(),
        other => other.to_string(),
    }
}
