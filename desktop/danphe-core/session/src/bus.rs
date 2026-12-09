// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The session's bus connections and calls on them. One connection to each
//! bus serves the whole session, made on first use; a bus that cannot be
//! reached is tried again the next time.
//!
//! Calls wait 25 seconds for an answer unless they say otherwise, as long
//! as the system's bus library waits by default, and fail in its words: a
//! call that was not answered in time fails with
//! org.freedesktop.DBus.Error.Timeout.

use std::cell::RefCell;
use std::time::Duration;

use futures_lite::future;
use zbus::message::Message;
use zbus::zvariant::DynamicType;
use zbus::{Connection, connection};

/// How long a call waits by default.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(25);

/// A call's failure: the error's name and message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub name: String,
    pub message: String,
}

impl Error {
    fn new(name: &str, message: &str) -> Error {
        Error { name: name.to_owned(), message: message.to_owned() }
    }

    fn from_os(code: i32) -> Error {
        let message = danphe_base::file::error_text(&std::io::Error::from_raw_os_error(code));
        let name = match code {
            libc::ENOMEM => "org.freedesktop.DBus.Error.NoMemory",
            libc::EPERM | libc::EACCES => "org.freedesktop.DBus.Error.AccessDenied",
            libc::EINVAL => "org.freedesktop.DBus.Error.InvalidArgs",
            libc::ESRCH => "org.freedesktop.DBus.Error.UnixProcessIdUnknown",
            libc::ENOENT => "org.freedesktop.DBus.Error.FileNotFound",
            libc::EEXIST => "org.freedesktop.DBus.Error.FileExists",
            libc::ETIMEDOUT | libc::ETIME => "org.freedesktop.DBus.Error.Timeout",
            libc::EIO => "org.freedesktop.DBus.Error.IOError",
            libc::ENETRESET | libc::ECONNABORTED | libc::ECONNRESET => "org.freedesktop.DBus.Error.Disconnected",
            libc::EOPNOTSUPP => "org.freedesktop.DBus.Error.NotSupported",
            libc::EADDRNOTAVAIL => "org.freedesktop.DBus.Error.BadAddress",
            libc::ENOBUFS => "org.freedesktop.DBus.Error.LimitsExceeded",
            libc::EADDRINUSE => "org.freedesktop.DBus.Error.AddressInUse",
            libc::EBADMSG => "org.freedesktop.DBus.Error.InconsistentMessage",
            // The rest are named after their errno.
            libc::ENOTCONN => "System.Error.ENOTCONN",
            libc::ECONNREFUSED => "System.Error.ECONNREFUSED",
            libc::EPIPE => "System.Error.EPIPE",
            libc::EAGAIN => "System.Error.EAGAIN",
            libc::EBADF => "System.Error.EBADF",
            libc::ENXIO => "System.Error.ENXIO",
            _ => "org.freedesktop.DBus.Error.Failed",
        };
        Error::new(name, &message)
    }

    fn from_zbus(error: zbus::Error) -> Error {
        match error {
            zbus::Error::MethodError(name, message, _) => Error::new(name.as_str(), message.as_deref().unwrap_or("")),
            zbus::Error::FDO(error) => {
                use zbus::DBusError;
                Error::new(error.name().as_str(), error.description().unwrap_or(""))
            }
            zbus::Error::InputOutput(error) => Error::from_os(error.raw_os_error().unwrap_or(libc::EIO)),
            // The connection went away under the call.
            _ => Error::from_os(libc::ENOTCONN),
        }
    }

    fn timeout() -> Error {
        Error::new("org.freedesktop.DBus.Error.Timeout", "Connection timed out")
    }
}

/// Calls a method and waits at most `timeout` for its answer.
pub async fn call<B>(
    connection: &Connection,
    destination: &str,
    path: &str,
    interface: &str,
    method: &str,
    body: &B,
    timeout: Duration,
) -> Result<Message, Error>
where
    B: serde::Serialize + DynamicType,
{
    let answer = async {
        connection
            .call_method(Some(destination), path, Some(interface), method, body)
            .await
            .map_err(Error::from_zbus)
    };
    let expiry = async {
        async_io::Timer::after(timeout).await;
        Err(Error::timeout())
    };
    future::or(answer, expiry).await
}

/// A property's value.
pub async fn property<T>(
    connection: &Connection,
    destination: &str,
    path: &str,
    interface: &str,
    name: &str,
) -> Result<T, Error>
where
    T: TryFrom<zbus::zvariant::OwnedValue>,
{
    let reply = call(
        connection,
        destination,
        path,
        "org.freedesktop.DBus.Properties",
        "Get",
        &(interface, name),
        DEFAULT_TIMEOUT,
    )
    .await?;
    let value: zbus::zvariant::OwnedValue =
        reply.body().deserialize().map_err(|_| Error::new("org.freedesktop.DBus.Error.InvalidArgs", ""))?;
    T::try_from(value).map_err(|_| Error::new("org.freedesktop.DBus.Error.InvalidArgs", ""))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Session,
    System,
}

async fn open(kind: Kind) -> Option<Connection> {
    let builder = match kind {
        Kind::Session => connection::Builder::session(),
        Kind::System => connection::Builder::system(),
    };
    builder.ok()?.build().await.ok()
}

thread_local! {
    static SESSION: RefCell<Option<Connection>> = const { RefCell::new(None) };
    static SYSTEM: RefCell<Option<Connection>> = const { RefCell::new(None) };
}

/// The session's connection to `kind`'s bus, made now when there is none;
/// nothing when the bus cannot be reached.
pub fn shared(kind: Kind) -> Option<Connection> {
    let slot = match kind {
        Kind::Session => &SESSION,
        Kind::System => &SYSTEM,
    };
    if let Some(connection) = slot.with(|slot| slot.borrow().clone()) {
        return Some(connection);
    }
    let connection = async_io::block_on(open(kind))?;
    slot.with(|slot| *slot.borrow_mut() = Some(connection.clone()));
    Some(connection)
}

/// Makes `connection` the session bus's shared connection.
pub fn set_session(connection: Connection) {
    SESSION.with(|slot| *slot.borrow_mut() = Some(connection));
}

/// The session bus's shared connection, made now when there is none.
pub fn session() -> Option<Connection> {
    shared(Kind::Session)
}

/// The system bus's shared connection, made now when there is none.
pub fn system() -> Option<Connection> {
    shared(Kind::System)
}

/// Forgets both connections; they close once nothing else holds them.
pub fn close() {
    SESSION.with(|slot| slot.borrow_mut().take());
    SYSTEM.with(|slot| slot.borrow_mut().take());
}
