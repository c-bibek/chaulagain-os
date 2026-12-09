// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The system's power actions, asked of logind. Each call waits for its
//! answer and says whether logind took the request.

use crate::task::block_on;
use crate::{bus, calls, warning};

fn call_logind(method: &str) -> bool {
    let Some(system) = bus::system() else {
        warning!("logind", method, "failed: no system bus");
        return false;
    };
    match block_on(calls::logind(&system, method)) {
        Ok(_) => true,
        Err(error) => {
            warning!("logind", method, "failed:", error.name, error.message);
            false
        }
    }
}

pub fn reboot() -> bool {
    call_logind("Reboot")
}

pub fn power_off() -> bool {
    call_logind("PowerOff")
}

pub fn suspend() -> bool {
    call_logind("Suspend")
}
