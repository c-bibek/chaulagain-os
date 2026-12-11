// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Danphe File Manager: browses and organizes files.

use danphe_base::command_line::{CommandLineOption, CommandLineParser};
use danphe_base::i18n;
use danphe_filemanager::application::Application;
use danphe_filemanager_core::launcher;

#[derive(Copy, Clone, PartialEq, Eq)]
enum Request {
    Open,
    EmptyTrash,
    MoveToTrash,
}

fn format_uri_list(list: &[String]) -> Vec<String> {
    let directory = std::env::current_dir().map(|path| path.to_string_lossy().into_owned()).unwrap_or_default();
    let mut paths: Vec<String> = list.iter().map(|path| if path == "." { directory.clone() } else { path.clone() }).collect();
    if paths.is_empty() {
        paths.push(directory);
    }
    paths
}

// Hands the request to the instance that holds the name. False when there is
// none, or it was quitting just now: then this process serves it.
fn forward(request: Request, arguments: &[String]) -> bool {
    let Ok(connection) = zbus::blocking::Connection::session() else { return false };
    // Not activatable: a D-Bus started file manager would also open its cwd.
    let Ok(daemon) = zbus::blocking::fdo::DBusProxy::new(&connection) else { return false };
    let Ok(name) = zbus::names::BusName::try_from("org.danphe.FileManager") else { return false };
    if !daemon.name_has_owner(name).unwrap_or(false) {
        return false;
    }
    let Ok(proxy) = zbus::blocking::Proxy::new(&connection, "org.danphe.FileManager", "/FileManager", "org.danphe.FileManager")
    else {
        return false;
    };
    let result = match request {
        Request::EmptyTrash => proxy.call_method("emptyTrash", &()),
        Request::MoveToTrash => proxy.call_method("moveToTrash", &(arguments.to_vec(),)),
        Request::Open => proxy.call_method("openFiles", &(format_uri_list(arguments),)),
    };
    result.is_ok()
}

fn main() {
    let mut parser = CommandLineParser::new();
    parser.set_application_description("Files");
    parser.add_help_option();
    parser.add_positional_argument("files", "Files", "[FILE1, FILE2,...]");
    parser.add_option(CommandLineOption::flag("dbus-activated", "Wait for a D-Bus file manager request"));
    parser.add_option(CommandLineOption::flag("daemon", "Keep running for the session"));
    parser.add_option(CommandLineOption::with_names(&["e", "empty-trash"], "Empty Trash", "", ""));
    parser.add_option(CommandLineOption::with_names(&["mtr", "move-to-trash"], "Move To Trash", "", ""));
    // The session hands the daemon its trusted Wayland connection for the desktop.
    parser.add_option(CommandLineOption::new("desktop-socket", "Show the desktop on this Wayland socket descriptor", "fd", ""));
    parser.add_option(CommandLineOption::flag("desktop-window", "Show the desktop in an ordinary window"));
    parser.process();

    // The session clears close-on-exec for the exec into this process only;
    // set again before anything can start a program that would inherit it.
    let mut desktop_socket: i32 = -1;
    if parser.is_set("desktop-socket") {
        let value = parser.value("desktop-socket");
        match value.parse::<i32>() {
            Ok(fd) if fd >= 0 && launcher::keep_from_children(fd) => desktop_socket = fd,
            _ => eprintln!("No desktop: {value} is no open descriptor."),
        }
    }

    let daemon = parser.is_set("daemon");
    let dbus_activated = parser.is_set("dbus-activated");
    let request = if parser.is_set("empty-trash") {
        Request::EmptyTrash
    } else if parser.is_set("move-to-trash") {
        Request::MoveToTrash
    } else {
        Request::Open
    };
    let arguments: Vec<String> = parser.positional_arguments().to_vec();

    // Before any window or GPU context: most launches only pass their request on.
    if !daemon && !dbus_activated && forward(request, &arguments) {
        return;
    }

    let app = match danphe_ui::Application::new() {
        Ok(app) => app,
        Err(error) => {
            eprintln!("danphe-filemanager: {error}");
            std::process::exit(1);
        }
    };
    app.set_application_id("danphe-filemanager");
    i18n::set_domain("danphe-filemanager");
    danphe_filemanager::colors::register();
    let application = Application::new(&app, daemon, dbus_activated);

    if daemon {
        application.start_daemon();
        if desktop_socket >= 0 || parser.is_set("desktop-window") {
            eprintln!("No desktop: this build does not show it yet.");
        }
        std::process::exit(app.run());
    }

    if !application.register_services() {
        if dbus_activated {
            std::process::exit(1);
        }
        // Another instance took the name in between.
        if forward(request, &arguments) {
            return;
        }
    }

    // Activation leaves the bus time to deliver the request after the name is
    // ours, without opening an unrelated default window.
    let activation_grace = danphe_base::timer::Timer::new();
    if dbus_activated {
        activation_grace.set_single_shot(true);
        let weak = std::rc::Rc::downgrade(&application);
        activation_grace.set_on_timeout(move || {
            if let Some(application) = weak.upgrade() {
                application.schedule_idle_check();
            }
        });
        activation_grace.start_with(std::time::Duration::from_secs(10));
    } else {
        // Each action leaves a window or a task behind, or nothing: then the
        // idle check ends the process.
        match request {
            Request::EmptyTrash => application.empty_trash(),
            Request::MoveToTrash => application.move_to_trash(&arguments),
            Request::Open => application.open_files(&format_uri_list(&arguments)),
        }
        application.schedule_idle_check();
    }

    let code = app.run();
    std::process::exit(if code != 0 { code } else { application.exit_code() });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dot_or_nothing_is_the_current_folder() {
        let directory = std::env::current_dir().unwrap().to_string_lossy().into_owned();
        assert_eq!(format_uri_list(&[]), vec![directory.clone()]);
        assert_eq!(format_uri_list(&[".".to_owned(), "/tmp".to_owned()]), vec![directory, "/tmp".to_owned()]);
    }
}
