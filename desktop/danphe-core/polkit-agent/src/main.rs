// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-polkit-agent, as the session starts it.

use std::process::ExitCode;

use danphe_polkit_agent::{Listener, OBJECT_PATH};
use danphe_ui::Application;

fn main() -> ExitCode {
    let app = match Application::new() {
        Ok(app) => app,
        Err(error) => {
            eprintln!("danphe-polkit-agent: {error}");
            return ExitCode::from(1);
        }
    };
    app.set_application_id("danphe-polkit-agent");
    // The agent outlives its dialogs.
    app.set_quit_on_last_window_closed(false);

    let listener = Listener::new();
    let registered = zbus::connection::Builder::system().is_ok_and(|bus| listener.register_agent(bus, OBJECT_PATH));
    if !registered {
        return ExitCode::from(255);
    }
    ExitCode::from(app.run() as u8)
}
