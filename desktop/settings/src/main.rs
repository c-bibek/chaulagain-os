// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

use danphe_base::i18n;
use danphe_framework::bus::Bus;
use danphe_settings::options::{self, Parsed};
use danphe_settings::service::{self, PublishedService};
use danphe_settings::widgets::colors;
use danphe_settings::window::SettingsWindow;
use danphe_ui::Application;

fn main() {
    let program = std::env::args().next().unwrap_or_else(|| "danphe-settings".into());
    let line = match options::parse(std::env::args().skip(1)) {
        Parsed::Help => {
            print!("{}", options::help(&program));
            return;
        }
        Parsed::Error(message) => {
            eprint!("{message}");
            std::process::exit(1);
        }
        Parsed::Run(line) => line,
    };
    options::set_options(line.options);
    colors::register();

    let application = match Application::new() {
        Ok(app) => app,
        Err(error) => {
            eprintln!("danphe-settings: {error}");
            std::process::exit(1);
        }
    };
    application.set_application_id("danphe-settings");
    i18n::set_domain("danphe-settings");

    // A running instance takes the request, and this process ends.
    let bus = Bus::session();
    if let Some(bus) = &bus {
        let token = application.take_activation_token().unwrap_or_default();
        if !service::claim_or_forward(bus, &line.module, &line.access_point, &token) {
            return;
        }
    }

    let window = SettingsWindow::new();
    let _published = bus.as_ref().map(|bus| PublishedService::publish(bus, &window, |_| {}));

    if !line.access_point.is_empty() {
        window.join_wifi(&line.access_point, "");
    } else if !line.module.is_empty() {
        window.switch_to_page(&line.module, "");
    }
    let code = application.run();
    if code != 0 {
        std::process::exit(code);
    }
}
