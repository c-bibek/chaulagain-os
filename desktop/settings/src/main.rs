// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

use danphe_settings::options::{self, Parsed};

fn main() {
    let program = std::env::args().next().unwrap_or_else(|| "danphe-settings".into());
    match options::parse(std::env::args().skip(1)) {
        Parsed::Help => print!("{}", options::help(&program)),
        Parsed::Error(message) => {
            eprint!("{message}");
            std::process::exit(1);
        }
        // The window comes with the rest of the port.
        Parsed::Run(_) => {}
    }
}
