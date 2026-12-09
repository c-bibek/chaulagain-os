// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-services, as the session starts it.

use std::process::ExitCode;

use danphe_base::application_registry::ApplicationRegistry;
use danphe_services::appearance::Folders;
use danphe_services::application::{Environment, Parts, Services, open_settings};
use danphe_services::brightness::Roots;
use danphe_services::bus::Bus;
use danphe_ui::Application;

fn main() -> ExitCode {
    let app = match Application::new() {
        Ok(app) => app,
        Err(error) => {
            eprintln!("danphe-services: {error}");
            return ExitCode::from(1);
        }
    };
    app.set_application_id("danphe-services");
    // The services outlive their dialogs.
    app.set_quit_on_last_window_closed(false);
    danphe_base::i18n::set_domain("danphe-core");

    let handle = app.event_loop().handle();
    let parts = Parts::new(&handle);
    // Every object is served from the start; the name follows once they
    // all have their parts.
    let session = zbus::connection::Builder::session()
        .map(|builder| parts.serve(builder))
        .and_then(|builder| async_io::block_on(builder.build()))
        .map_err(|error| eprintln!("danphe-services: no session bus: {error}"))
        .ok()
        .map(|connection| Bus::new(connection, handle.clone()));
    let system = async_io::block_on(zbus::Connection::system())
        .map_err(|error| eprintln!("danphe-services: no system bus: {error}"))
        .ok()
        .map(|connection| Bus::new(connection, handle.clone()));
    Bus::set_session(session.clone());
    Bus::set_system(system.clone());

    let environment = Environment {
        roots: Roots::default(),
        wayland: true,
        registry: ApplicationRegistry::system(),
        folders: Folders::default(),
    };
    let services = Services::new(&parts, session, system, open_settings(), environment);
    services.request_name();
    let code = app.run();
    drop(services);
    ExitCode::from(code.clamp(0, 255) as u8)
}
