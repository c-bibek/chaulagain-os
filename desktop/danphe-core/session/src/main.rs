// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-session, as the login screen starts it.

fn main() {
    let exit_code = danphe_session::application::run();
    std::process::exit(exit_code);
}
