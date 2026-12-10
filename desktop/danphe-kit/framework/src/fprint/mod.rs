// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The fingerprint reader as fprintd offers it: the stored fingers, and
//! recording or deleting a print.

mod device_session;
mod enrollment;
mod finger;
mod reader;

pub use device_session::{DEVICE_INTERFACE, SERVICE, failure_from_error, release_device};
pub use enrollment::{Enrollment, EnrollmentState, Failure, Hint};
pub use finger::{FINGER_COUNT, Finger, finger_from_name, finger_name};
pub use reader::{Reader, ScanType};
