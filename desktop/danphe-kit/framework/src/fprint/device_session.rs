// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What a reader's users share: the failure an error stands for, and
//! giving a claimed reader back.

use super::enrollment::Failure;
use crate::bus::{Error, Proxy};

pub const SERVICE: &str = "net.reactivated.Fprint";
pub const DEVICE_INTERFACE: &str = "net.reactivated.Fprint.Device";

/// The failure an fprintd error stands for.
pub fn failure_from_error(error: &Error) -> Failure {
    if error.name.ends_with(".PermissionDenied") {
        return Failure::NotAuthorized;
    }
    if error.name.ends_with(".AlreadyInUse") {
        return Failure::InUse;
    }
    Failure::Failed
}

/// Gives a claimed reader back, after stopping the enrollment on it when
/// one runs: fprintd refuses a release while an action is in progress, so
/// the release waits for the stop's answer. Goes on after the caller is
/// gone.
pub fn release_device(device: &Proxy, enrolling: bool) {
    if !enrolling {
        device.send("Release", &());
        return;
    }
    let release = device.clone();
    device
        .call_async("EnrollStop", &(), move |_| {
            release.send("Release", &());
        })
        .detach();
}
