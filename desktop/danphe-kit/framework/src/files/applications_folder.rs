// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The shared Applications folder, which only its group may change; others
//! change it through org.danphe.ApplicationsFolder once an administrator
//! agreed. Each call blocks while the administrator is asked, and fails
//! when refused.


use std::sync::Mutex;
use std::time::Duration;

use danphe_base::EventLoop;

use super::error::{Error, Result, errno};
use super::operation_context::OperationContext;
use super::path_utils::{canonical_path, concat, os};
use crate::bus::{self, Bus, BusKind, CallOptions, Target};

// An administrator may take a while to answer.
const TIMEOUT: Duration = Duration::from_secs(600);
const SERVICE: &str = "org.danphe.ApplicationsFolder";
const PATH: &str = "/org/danphe/ApplicationsFolder";

static FOLDER: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// "/Applications", or the tests' own.
pub fn folder() -> Vec<u8> {
    let folder = FOLDER.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if folder.is_empty() { b"/Applications".to_vec() } else { folder }
}

pub fn set_folder(path: impl AsRef<[u8]>) {
    *FOLDER.lock().unwrap_or_else(|e| e.into_inner()) = path.as_ref().to_vec();
}

fn call<B>(method: &str, subject: &[u8], body: &B) -> Result<bus::Reply>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let subject = os(subject.to_vec());
    let event_loop = EventLoop::new().map_err(|_| Error::new(libc::EACCES, subject.clone()))?;
    let Some(connection) = Bus::open(BusKind::System) else {
        return Err(Error::new(libc::EACCES, subject));
    };
    let reply = connection.call(&Target::new(SERVICE, PATH, SERVICE), method, body, CallOptions::with_timeout(TIMEOUT));
    drop(connection);
    drop(event_loop);
    match &reply {
        // A refused administrator cancels quietly, as no answer would.
        Err(error) if error.name == "org.freedesktop.DBus.Error.AccessDenied" => {
            Err(Error::new(libc::ECANCELED, subject))
        }
        Err(error) => Err(Error::with_message(libc::EACCES, subject, error.message.clone())),
        Ok(_) => Ok(reply),
    }
}

// D-Bus carries UTF-8 only; a name that is not fails as the call would.
fn text(bytes: &[u8], subject: &[u8]) -> Result<String> {
    String::from_utf8(bytes.to_vec()).map_err(|_| Error::new(libc::EACCES, os(subject.to_vec())))
}

fn answer(reply: &bus::Reply, subject: &[u8]) -> Result<Vec<u8>> {
    match bus::read::<(String,)>(reply) {
        Some((path,)) if !path.is_empty() => Ok(path.into_bytes()),
        _ => Err(Error::new(libc::EACCES, os(subject.to_vec()))),
    }
}

/// Asks the operation once whether to go on to the administrator; ECANCELED
/// when it says no.
pub fn authorize(ctx: &mut OperationContext) -> Result<()> {
    if ctx.authorized {
        return Ok(());
    }
    if let Some(authorize) = &ctx.authorize {
        if !authorize(&os(folder())) {
            return Err(Error::new(libc::ECANCELED, os(folder())));
        }
    }
    ctx.authorized = true;
    Ok(())
}

/// Whether `path` is the shared Applications folder and the caller may not
/// change it themselves.
pub fn needs_helper(path: &[u8]) -> bool {
    let folder = folder();
    canonical_path(path) == folder && !super::path_utils::access(&folder, libc::W_OK) && errno() == libc::EACCES
}

/// A folder of the caller's own inside it, for a copy to be published.
pub fn prepare() -> Result<Vec<u8>> {
    let folder = folder();
    answer(&call("prepare", &folder, &())?, &folder)
}

/// Puts the staged item under its name; its path.
pub fn publish(staging: &[u8], name: &[u8], replace: bool) -> Result<Vec<u8>> {
    let subject = concat(&concat(&folder(), b"/"), name);
    let body = (text(staging, &subject)?, text(name, &subject)?, replace);
    answer(&call("publish", &subject, &body)?, &subject)
}

/// Moves the item out into a new staging folder and hands it to the caller;
/// that folder's path.
pub fn release(name: &[u8]) -> Result<Vec<u8>> {
    let subject = concat(&concat(&folder(), b"/"), name);
    let body = (text(name, &subject)?,);
    answer(&call("release", &subject, &body)?, &subject)
}

pub fn discard(staging: &[u8]) -> Result<()> {
    let _ = call("discard", staging, &(text(staging, staging)?,))?;
    Ok(())
}
