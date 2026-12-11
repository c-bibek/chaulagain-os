// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Opening files with applications: the session's AppRuntime starts them,
//! mimeapps.list chooses them.

use std::cell::RefCell;
use std::ffi::CString;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use danphe_base::application_registry::{self, ApplicationRegistry};
use danphe_base::desktop_entry::DesktopEntry;
use danphe_base::process::Process;
use danphe_base::{application_bundle, event_loop, language, mime_apps, mime_database};
use danphe_framework::bus::{Bus, Proxy};

use crate::standard_folders::{file_name, parent_path};

const RUNTIME: &str = "org.danphe.AppRuntime";
const RUNTIME_PATH: &str = "/AppRuntime";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Application {
    pub desktop_file: String,
    pub name: String,
    pub icon: String,
}

/// Where the session's installed applications are read; one for the thread.
pub fn registry() -> ApplicationRegistry {
    thread_local! {
        static REGISTRY: RefCell<Option<ApplicationRegistry>> = const { RefCell::new(None) };
    }
    REGISTRY.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(registry) = slot.as_ref() {
            return registry.clone();
        }
        let registry = ApplicationRegistry::system();
        // Takes in what the reading threads found, and follows the folders.
        if danphe_base::EventLoop::current().is_some() {
            let connection = Bus::session().map(|bus| bus.connection().clone());
            event_loop::spawn_local(registry.run(connection));
        }
        *slot = Some(registry.clone());
        registry
    })
}

fn runtime() -> Proxy {
    let mut proxy = Proxy::new(Bus::session().as_ref(), RUNTIME, RUNTIME_PATH, RUNTIME);
    // A runtime that stops answering must not freeze the window for half a minute.
    proxy.set_timeout(Some(Duration::from_secs(5)));
    proxy
}

// Hidden entries only mask a system entry; programs that need a terminal
// are not offered for opening files.
fn opens_files(entry: &DesktopEntry) -> bool {
    !entry.hidden && !entry.terminal
}

/// The application that opens the type, or empty.
pub fn default_application(mime_type: &str) -> String {
    mime_apps::chosen_application(&registry(), &mime_apps::list_paths(), mime_type)
}

/// Every application that opens it, the installed first.
pub fn recommended_applications(mime_type: &str) -> Vec<String> {
    mime_apps::applications(&registry(), mime_type, &mime_apps::list_paths())
}

/// For the Open With menu and dialog: the default first, then the others.
pub fn applications_for(_path: &str, mime_type: &str) -> Vec<Application> {
    let mut applications = recommended_applications(mime_type);
    let mut chosen = default_application(mime_type);
    // As Open does: without a choice, the first recommended application.
    if chosen.is_empty() {
        if let Some(first) = applications.first() {
            chosen = first.clone();
        }
    }
    if !chosen.is_empty() {
        applications.retain(|application| *application != chosen);
        applications.insert(0, chosen);
    }

    let registry = registry();
    let mut result = Vec::new();
    for path in applications {
        let Some(entry) = registry.by_path(&path) else { continue };
        result.push(Application { desktop_file: path, name: entry.name.clone(), icon: entry.icon.clone() });
    }
    result
}

pub fn set_default_application(mime_type: &str, desktop_file: &str) -> bool {
    let Some(entry) = registry().by_path(desktop_file) else { return false };
    mime_apps::set_default(&mime_apps::user_list_path(), mime_type, &mime_apps::listed_id(&entry))
}

/// Asks for an activation token and calls the function it is handed with it.
pub type TokenSource = Rc<dyn Fn(Box<dyn FnOnce(&str)>)>;

thread_local! {
    static TOKEN_SOURCE: RefCell<Option<TokenSource>> = const { RefCell::new(None) };
}

fn token_source() -> Option<TokenSource> {
    TOKEN_SOURCE.with(|source| source.borrow().clone())
}

fn start_command_with_token(command: &[String], working_directory: &str, app_id: &str, token: &str) -> bool {
    let reply = runtime().call("launchCommand", &(app_id, command, working_directory, token));
    if danphe_framework::bus::value::<u32>(&reply, 0).unwrap_or(0) != 0 {
        return true;
    }
    let arguments: Vec<&String> = command.iter().skip(1).collect();
    Process::start_detached(&command[0], &arguments, working_directory, &[]) > 0
}

/// Any other program, through the runtime as well.
pub fn start_command(command: &[String], working_directory: &str, app_id: &str) -> bool {
    if command.is_empty() || command[0].is_empty() {
        return false;
    }
    if let Some(source) = token_source() {
        let (command, working_directory, app_id) = (command.to_vec(), working_directory.to_owned(), app_id.to_owned());
        source(Box::new(move |token: &str| {
            start_command_with_token(&command, &working_directory, &app_id, token);
        }));
        return true;
    }
    start_command_with_token(command, working_directory, app_id, "")
}

/// A descriptor this process was handed stays out of every program it starts.
pub fn keep_from_children(fd: i32) -> bool {
    // SAFETY: plain descriptor flag calls.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        flags >= 0 && libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) == 0
    }
}

/// Where launches get an xdg-activation token: the active window's, asked
/// for asynchronously; unset launches without one.
pub fn set_activation_token_source(source: Option<TokenSource>) {
    TOKEN_SOURCE.with(|slot| *slot.borrow_mut() = source);
}

fn launch_with_token(desktop_file: &str, arguments: &[String], token: &str) -> bool {
    // The runtime knows the entry: it expands Exec and tracks the instance
    // under the application's own id.
    let reply = runtime().call("launchApplication", &(desktop_file, arguments, token));
    if danphe_framework::bus::value::<u32>(&reply, 0).unwrap_or(0) != 0 {
        return true;
    }

    // Without the runtime, or for an entry it does not know, Exec is expanded here.
    let Ok(contents) = std::fs::read(desktop_file) else { return false };
    let mut id = file_name(desktop_file);
    if id.ends_with(".desktop") {
        id.truncate(id.len() - 8);
    }
    let Some(entry) =
        DesktopEntry::parse(&id, desktop_file, &String::from_utf8_lossy(&contents), &language::display_language())
    else {
        return false;
    };
    start_command_with_token(&entry.command_for_arguments(arguments), &entry.working_directory, &entry.id, token)
}

/// Starts the application (a desktop file path or id) with the file.
pub fn launch_application(desktop_file: &str, file: &str) -> bool {
    let mut arguments = Vec::new();
    if !file.is_empty() {
        arguments.push(file.to_owned());
    }
    // The new window takes the focus with a token from the window the user is in.
    if let Some(source) = token_source() {
        if desktop_file.contains('/') && !is_readable(desktop_file) {
            return false;
        }
        let desktop_file = desktop_file.to_owned();
        source(Box::new(move |token: &str| {
            launch_with_token(&desktop_file, &arguments, token);
        }));
        return true;
    }
    launch_with_token(desktop_file, &arguments, "")
}

fn is_readable(path: &str) -> bool {
    let Ok(path) = CString::new(path) else { return false };
    // SAFETY: a valid C string.
    unsafe { libc::access(path.as_ptr(), libc::R_OK) == 0 }
}

fn is_desktop_file(path: &str) -> bool {
    mime_database::inherits(&mime_database::type_for_file(path), "application/x-desktop")
}

fn is_bundle(path: &str) -> bool {
    !application_bundle::bundle_path(path).is_empty() && mime_database::type_for_file(path) == "inode/directory"
}

fn canonical(path: &str) -> Option<String> {
    std::fs::canonicalize(path).ok().map(|resolved| resolved.to_string_lossy().into_owned())
}

/// Runs a program, a .desktop launcher or an application bundle.
pub fn launch_file(path: &str) -> bool {
    // The runtime knows an installed entry by its own path, not by that of a
    // link to it, such as the Applications folder holds.
    if is_desktop_file(path) {
        return launch_application(&canonical(path).unwrap_or_else(|| path.to_owned()), "");
    }
    if is_bundle(path) {
        return launch_application(path, "");
    }
    start_command(&[path.to_owned()], "", "")
}

/// Whether the session can install the program that runs application bundles.
pub fn can_get_bundle_runner() -> bool {
    let mut offer = Proxy::new(
        Bus::session().as_ref(),
        "org.danphe.Services",
        "/org/danphe/Services/BundleRunner",
        "org.danphe.Services.BundleRunner",
    );
    offer.set_timeout(Some(Duration::from_secs(5)));
    offer.property::<bool>("installable").unwrap_or(false)
}

// Whether the folder, its links resolved, is one of the applications
// directories or inside one.
fn is_applications_directory(directory: &str) -> bool {
    for location in application_registry::desktop_paths() {
        let Some(base) = canonical(&location) else { continue };
        if directory == base || directory.starts_with(&format!("{base}/")) {
            return true;
        }
    }
    false
}

/// A launcher's name and icon can pose as anything, so only installed ones
/// run without asking.
pub fn is_trusted(path: &str) -> bool {
    if !is_desktop_file(path) {
        return false;
    }

    let Some(resolved) = canonical(&parent_path(path)) else { return false };
    if is_applications_directory(&resolved) {
        return true;
    }

    // A link to an installed entry, as the Applications folder holds one for
    // each application, is as good as the entry.
    let Ok(metadata) = std::fs::symlink_metadata(path) else { return false };
    if !metadata.file_type().is_symlink() {
        return false;
    }
    let Some(target) = canonical(path) else { return false };
    target.ends_with(".desktop") && is_applications_directory(&parent_path(&target))
}

/// Makes the file executable for its owner and runs it, as the launch prompt's Run does.
pub fn trust_and_launch(path: &str) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else { return false };
    if is_desktop_file(path) {
        return false;
    }
    // Fails on mounts without permissions; the user agreed to run it all the same.
    let mode = metadata.mode();
    if mode & u32::from(libc::S_IXUSR) == 0 {
        if let Ok(c_path) = CString::new(path) {
            // SAFETY: a valid C string.
            unsafe {
                libc::chmod(c_path.as_ptr(), (mode | u32::from(libc::S_IXUSR)) as libc::mode_t);
            }
        }
    }
    launch_file(path)
}

/// The preferred terminal in the folder.
pub fn launch_terminal(folder: &str) {
    let registry = registry();
    let is_terminal =
        |entry: &DesktopEntry| opens_files(entry) && entry.categories.iter().any(|category| category == "TerminalEmulator");

    let mut preferred = mime_apps::default_terminal(&mime_apps::user_terminals_list_path());
    if preferred.ends_with(".desktop") {
        preferred.truncate(preferred.len() - 8);
    }
    let mut terminal = if preferred.is_empty() { None } else { registry.by_id(&preferred) };
    if !terminal.as_ref().is_some_and(|terminal| is_terminal(terminal)) {
        terminal = registry.entries().into_iter().find(|entry| is_terminal(entry));
    }
    // A bundle opens the folder as a document, in a window there; its
    // working directory is not the shell's.
    if let Some(terminal) = terminal {
        let arguments = if terminal.bundle { vec![folder.to_owned()] } else { Vec::new() };
        start_command(&terminal.command_for_arguments(&arguments), folder, &terminal.id);
    }
}

#[allow(dead_code)]
fn exists(path: &str) -> bool {
    Path::new(path).exists()
}
