// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Shows the password dialog alone, for looking at it: no polkit, no
//! helper, nothing typed goes anywhere.
//!
//!   dialog-preview [--message TEXT] [--identity NAME] [--prompt TEXT]
//!                  [--echo] [--notice TEXT] [--error]
//!
//! Authenticate leaves the dialog waiting, as the agent does while polkit's
//! helper works; Cancel, Escape and the compositor's close quit.

use std::process::ExitCode;

use danphe_polkit_agent::dialog::Dialog;
use danphe_ui::Application;

fn main() -> ExitCode {
    let app = match Application::new() {
        Ok(app) => app,
        Err(error) => {
            eprintln!("dialog-preview: {error}");
            return ExitCode::from(1);
        }
    };
    app.set_application_id("danphe-polkit-agent");

    let mut message = "Authentication is needed to run a test as the super user".to_owned();
    let mut identity = "bibek".to_owned();
    let mut prompt = String::new();
    let mut notice = String::new();
    let (mut request, mut echo, mut error) = (false, false, false);
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--message" => message = arguments.next().unwrap_or_default(),
            "--identity" => identity = arguments.next().unwrap_or_default(),
            "--prompt" => {
                prompt = arguments.next().unwrap_or_default();
                request = true;
            }
            "--echo" => {
                echo = true;
                request = true;
            }
            "--notice" => notice = arguments.next().unwrap_or_default(),
            "--error" => error = true,
            other => {
                eprintln!("dialog-preview: unknown option {other}");
                return ExitCode::from(1);
            }
        }
    }

    let dialog = Dialog::new(&message, &identity);
    let quitting = app.clone();
    dialog.set_on_cancel(move || quitting.quit(0));
    dialog.set_on_accepted(|| {});
    dialog.show();
    if request {
        dialog.set_request(&prompt, echo);
    }
    if !notice.is_empty() {
        dialog.set_notice(&notice, error);
    }
    ExitCode::from(app.run() as u8)
}
