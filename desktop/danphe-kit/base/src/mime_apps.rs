// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The user's mimeapps.list and xdg-terminals.list, edited line by line so
//! comments and entries this code does not touch survive, and what opens a
//! type: the lists' choices, else the installed applications that list it,
//! a generation of parents at a time. Desktop entries come from an
//! [`ApplicationRegistry`], so ask once it has loaded. MIME types are
//! named, and an alias stands for its type.

use std::ffi::CString;
use std::sync::Arc;
use std::time::Duration;

use crate::application_registry::ApplicationRegistry;
use crate::desktop_entry::DesktopEntry;
use crate::event_loop::EventLoop;
use crate::file::write_atomically;
use crate::mime_database as mime;
use crate::paths;
use crate::process::Process;
use crate::strings::trimmed;

type Lines = Vec<String>;

// The desktops whose own lists come first, as the entries name them.
const CURRENT_DESKTOPS: [&str; 1] = ["Danphe"];
// The system's configuration folders, after the user's.
const CONFIG_DIRECTORIES: [&str; 1] = ["/etc/xdg"];

// A lock file holding the process id, the program's name and the host's
// on three lines, the common format, so other programs editing the list
// wait.
struct LockFile {
    path: String,
    locked: bool,
}

impl LockFile {
    fn new(path: String) -> Self {
        LockFile { path, locked: false }
    }

    fn try_lock(&mut self) -> bool {
        let Ok(path) = CString::new(self.path.as_str()) else { return false };
        for _ in 0..2 {
            // SAFETY: a terminated path; the descriptor is closed below.
            let fd = unsafe { libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC, 0o666) };
            if fd >= 0 {
                let mut host = [0u8; 65];
                // SAFETY: a buffer of the size given, one byte kept for the end.
                unsafe { libc::gethostname(host.as_mut_ptr().cast(), host.len() - 1) };
                let host = String::from_utf8_lossy(&host[..host.iter().position(|&b| b == 0).unwrap_or(host.len())]).into_owned();
                let program = std::fs::read_link("/proc/self/exe")
                    .ok()
                    .and_then(|exe| exe.file_name().map(|name| name.to_string_lossy().into_owned()))
                    .unwrap_or_default();
                let data = format!("{}\n{program}\n{host}\n", std::process::id());
                // SAFETY: our descriptor and a live buffer.
                let written = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) } == data.len() as isize;
                unsafe { libc::close(fd) };
                self.locked = written;
                return written;
            }
            let exists = std::io::Error::last_os_error().raw_os_error() == Some(libc::EEXIST);
            if !exists || !self.is_stale() || std::fs::remove_file(&self.path).is_err() {
                return false;
            }
        }
        false
    }

    // Stale when its process is gone or it is older than 30 seconds.
    fn is_stale(&self) -> bool {
        let Ok(metadata) = std::fs::metadata(&self.path) else { return true };
        let age = metadata.modified().ok().and_then(|modified| modified.elapsed().ok()).unwrap_or_default();
        if age > Duration::from_secs(30) {
            return true;
        }
        let Ok(contents) = std::fs::read(&self.path) else { return false };
        let text = String::from_utf8_lossy(&contents);
        let digits: String = text.trim_start().chars().take_while(char::is_ascii_digit).collect();
        let pid: i64 = digits.parse().unwrap_or(0);
        // SAFETY: a probe of a process id.
        pid > 0
            && unsafe { libc::kill(pid as libc::pid_t, 0) } != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
}

impl Drop for LockFile {
    fn drop(&mut self) {
        if self.locked {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn split(text: &str, separator: char) -> Lines {
    text.split(separator).map(str::to_owned).collect()
}

fn split_skipping_empty(text: &str, separator: char) -> Lines {
    text.split(separator).filter(|part| !part.is_empty()).map(str::to_owned).collect()
}

fn is_group_header(line: &str) -> bool {
    line.len() >= 2 && line.starts_with('[') && line.ends_with(']')
}

fn read_entries(lines: &[String], group: &str, key: &str) -> Lines {
    let mut current = String::new();
    for line in lines {
        let text = trimmed(line);
        if is_group_header(text) {
            current = text[1..text.len() - 1].to_owned();
        } else if current == group && !text.starts_with('#') {
            if let Some(equals) = line.find('=') {
                if trimmed(&line[..equals]) == key {
                    return split_skipping_empty(trimmed(&line[equals + 1..]), ';');
                }
            }
        }
    }
    Vec::new()
}

fn write_entry(lines: &mut Lines, group: &str, key: &str, values: &[String]) {
    let entry = format!("{key}={};", values.join(";"));
    let mut current = String::new();
    let mut insertion: Option<usize> = None;
    let mut i = 0;
    while i < lines.len() {
        let text = trimmed(&lines[i]).to_owned();
        if is_group_header(&text) {
            if current == group {
                break;
            }
            current = text[1..text.len() - 1].to_owned();
            if current == group {
                insertion = Some(i + 1);
            }
        } else if current == group {
            let line = &lines[i];
            let matches = line.find('=').is_some_and(|equals| trimmed(&line[..equals]) == key);
            if matches {
                lines.remove(i);
                continue;
            }
            insertion = Some(i + 1);
        }
        i += 1;
    }
    let insertion = insertion.unwrap_or_else(|| {
        lines.push(format!("[{group}]"));
        lines.len()
    });
    lines.insert(insertion, entry);
}

// An entry may carry a "+" (include) or "-" (exclude) prefix and an
// ":action" suffix.
fn terminal_id(line: &str) -> String {
    let entry = trimmed(line);
    let entry = entry.strip_prefix(['+', '-']).unwrap_or(entry);
    entry[..entry.find(':').unwrap_or(entry.len())].to_owned()
}

// Hidden entries only mask a system entry; programs that need a terminal
// are not offered for opening files; a bundle has no command while nothing
// runs bundles.
fn opens_files(entry: &DesktopEntry) -> bool {
    !entry.hidden && !entry.terminal && !(entry.bundle && entry.exec.is_empty())
}

// A bundle that is no longer installed opens nothing, even where a list
// still names it.
fn entry_for_desktop_id(registry: &ApplicationRegistry, desktop_id: &str) -> Option<Arc<DesktopEntry>> {
    let id = desktop_id.strip_suffix(".desktop").unwrap_or(desktop_id);
    registry.installed_by_id(id).filter(|entry| opens_files(entry))
}

// The file split at every '\n', empty parts kept; nothing for a missing
// or empty file.
fn file_lines(path: &str) -> Lines {
    match std::fs::read(path) {
        Ok(contents) if !contents.is_empty() => split(&String::from_utf8_lossy(&contents), '\n'),
        _ => Vec::new(),
    }
}

fn write_lines(path: &str, lines: &[String]) -> bool {
    write_atomically(path, format!("{}\n", lines.join("\n"))).is_ok()
}

fn make_parent_directory(path: &str) -> bool {
    match std::path::Path::new(path).parent() {
        Some(parent) if !parent.as_os_str().is_empty() => std::fs::create_dir_all(parent).is_ok(),
        _ => true,
    }
}

// Read in full; nothing when the file is missing or unreadable.
fn read_file(path: &str) -> Option<String> {
    std::fs::read(path).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// How the lists name an entry: its desktop file id, or a bundle's path,
/// which names it only while it is installed.
pub fn listed_id(entry: &DesktopEntry) -> String {
    if entry.bundle { entry.path.clone() } else { format!("{}.desktop", entry.id) }
}

/// The user's list, which every choice is written to.
pub fn user_list_path() -> String {
    format!("{}/mimeapps.list", paths::config_home())
}

pub fn user_terminals_list_path() -> String {
    format!("{}/xdg-terminals.list", paths::config_home())
}

/// Every mimeapps.list that applies, the user's first: the config folders,
/// then the applications folders, each with the current desktops' own list
/// before the plain one.
pub fn list_paths() -> Vec<String> {
    let mut directories = vec![paths::config_home()];
    directories.extend(CONFIG_DIRECTORIES.iter().map(|d| d.to_string()));
    directories.push(format!("{}/applications", paths::data_home()));
    directories.extend(paths::data_directories().iter().map(|d| format!("{d}/applications")));
    let mut result: Vec<String> = Vec::new();
    let mut add = |path: String| {
        if !result.contains(&path) {
            result.push(path);
        }
    };
    for directory in &directories {
        for desktop in CURRENT_DESKTOPS {
            add(format!("{directory}/{}-mimeapps.list", desktop.to_ascii_lowercase()));
        }
        add(format!("{directory}/mimeapps.list"));
    }
    result
}

/// The entries of `group` ("Default Applications", "Added Associations",
/// "Removed Associations") for the type in the list at `path`.
pub fn associations(path: &str, group: &str, mime_type: &str) -> Vec<String> {
    match read_file(path) {
        Some(contents) => read_entries(&split(&contents, '\n'), group, mime_type),
        None => Vec::new(),
    }
}

/// Makes `desktop_id` the type's default in the list at `path`, first among
/// the added ones and no longer removed; false for a name that cannot go in
/// a list, or when the list cannot be locked or written.
pub fn set_default(path: &str, mime_type: &str, desktop_id: &str) -> bool {
    let has_any = |text: &str, characters: &[char]| text.contains(characters);
    if mime_type.is_empty()
        || has_any(mime_type, &['\n', '\r', '='])
        || desktop_id.is_empty()
        || has_any(desktop_id, &['\n', '\r', ';'])
    {
        return false;
    }
    if !make_parent_directory(path) {
        return false;
    }
    let mut lock = LockFile::new(format!("{path}.lock"));
    if !lock.try_lock() {
        return false;
    }
    let mut lines = Vec::new();
    if std::path::Path::new(path).exists() {
        let Some(contents) = read_file(path) else { return false };
        lines = split(&contents, '\n');
    }
    let mut added = read_entries(&lines, "Added Associations", mime_type);
    added.retain(|app| app != desktop_id);
    added.insert(0, desktop_id.to_owned());
    write_entry(&mut lines, "Default Applications", mime_type, &[desktop_id.to_owned()]);
    write_entry(&mut lines, "Added Associations", mime_type, &added);
    let mut removed = read_entries(&lines, "Removed Associations", mime_type);
    let before = removed.len();
    removed.retain(|app| app != desktop_id);
    if removed.len() != before {
        write_entry(&mut lines, "Removed Associations", mime_type, &removed);
    }
    write_lines(path, &lines)
}

// When the file came to be; files without a birth time sort first.
fn birth_time(path: &str) -> i64 {
    let Ok(path) = CString::new(path) else { return i64::MIN };
    // SAFETY: a zeroed statx for the call to fill, a terminated path.
    unsafe {
        let mut info: libc::statx = std::mem::zeroed();
        if libc::statx(libc::AT_FDCWD, path.as_ptr(), 0, libc::STATX_BTIME, &mut info) != 0
            || info.stx_mask & libc::STATX_BTIME == 0
        {
            return i64::MIN;
        }
        info.stx_btime.tv_sec * 1_000_000_000 + i64::from(info.stx_btime.tv_nsec)
    }
}

// URI scheme types are not in the MIME database; the lists name them all
// the same.
fn listed_type(mime_type: &str) -> String {
    if mime_type.starts_with("x-scheme-handler/") { mime_type.to_ascii_lowercase() } else { mime::canonical_name(mime_type) }
}

// A bundle opens its types and their descendants, and "group/*" a group.
fn bundle_opens_type(entry: &DesktopEntry, kind: &str) -> bool {
    entry.mime_types.iter().any(|opened| match opened.strip_suffix('*') {
        Some(group) if opened.ends_with("/*") => kind.starts_with(group),
        _ => mime::inherits(kind, opened),
    })
}

// The lists' additions for the type that no earlier list removed, and
// every removal, which also applies to the applications listing the type
// themselves.
fn listed_associations(paths: &[String], mime_type: &str) -> (Lines, Lines) {
    let (mut added, mut removed): (Lines, Lines) = (Vec::new(), Vec::new());
    for path in paths {
        let lines = file_lines(path);
        if lines.is_empty() {
            continue;
        }
        for app in read_entries(&lines, "Added Associations", mime_type) {
            if !removed.contains(&app) && !added.contains(&app) {
                added.push(app);
            }
        }
        removed.extend(read_entries(&lines, "Removed Associations", mime_type));
    }
    (added, removed)
}

/// Desktop file paths of the installed applications that open the type:
/// those the lists add, then those listing it themselves, else its parents
/// a generation at a time, earliest installed first. An application a list
/// removes is left out, unless an earlier list adds it.
pub fn applications(registry: &ApplicationRegistry, mime_type: &str, paths: &[String]) -> Vec<String> {
    let entries = registry.entries();
    let kind = listed_type(mime_type);
    let mut types: Vec<String> = if kind.is_empty() { Vec::new() } else { vec![kind.clone()] };
    let mut apps: Vec<String> = Vec::new();

    while apps.is_empty() && !types.is_empty() {
        let mut names = Vec::new();
        for name in &types {
            names.push(name.clone());
            names.extend(mime::aliases(name));
        }

        let mut removed: Lines = Vec::new();
        let mut added: Vec<Arc<DesktopEntry>> = Vec::new();
        for name in &names {
            let (listed_added, listed_removed) = listed_associations(paths, name);
            removed.extend(listed_removed);
            for app in listed_added {
                if let Some(entry) = entry_for_desktop_id(registry, &app) {
                    if !added.iter().any(|other| Arc::ptr_eq(other, &entry)) {
                        apps.push(entry.path.clone());
                        added.push(entry);
                    }
                }
            }
        }

        let mut matches: Vec<&Arc<DesktopEntry>> = entries
            .iter()
            .filter(|entry| {
                let listed = if entry.bundle { entry.path.as_str() } else { paths::file_name(&entry.path) };
                opens_files(entry) && !removed.iter().any(|r| r.as_str() == listed)
            })
            .filter(|entry| {
                // A bundle opens the descendants of its types too, so it
                // matches the first generation or none.
                if entry.bundle {
                    bundle_opens_type(entry, &kind)
                } else {
                    entry.mime_types.iter().any(|name| names.contains(name))
                }
            })
            .collect();

        // The first one opens files without a default, so keep that the
        // earliest installed.
        matches.sort_by_key(|entry| birth_time(&entry.path));

        for entry in matches {
            // One program installed under two desktop files is offered once.
            if added.iter().any(|other| other.exec == entry.exec && other.name == entry.name) {
                continue;
            }
            added.push(entry.clone());
            apps.push(entry.path.clone());
        }

        let mut parents = Vec::new();
        for name in &types {
            for parent in mime::parents(name) {
                if mime::is_known(&parent) {
                    parents.push(mime::canonical_name(&parent));
                }
            }
        }
        types = parents;
    }
    apps
}

/// The installed application the first list naming one chooses for the
/// type, or an empty string. An application removed by an earlier list is
/// not chosen by a later one.
pub fn chosen_application(registry: &ApplicationRegistry, paths: &[String], mime_type: &str) -> String {
    let kind = listed_type(mime_type);
    if kind.is_empty() {
        return String::new();
    }
    let mut removed: Lines = Vec::new();
    for path in paths {
        let lines = file_lines(path);
        if lines.is_empty() {
            continue;
        }
        for app in read_entries(&lines, "Default Applications", &kind) {
            if removed.contains(&app) {
                continue;
            }
            if let Some(entry) = entry_for_desktop_id(registry, &app) {
                return entry.path.clone();
            }
        }
        removed.extend(read_entries(&lines, "Removed Associations", &kind));
    }
    String::new()
}

/// What opens the type: the choice in the lists, else the first of
/// [`applications`].
pub fn default_application(registry: &ApplicationRegistry, paths: &[String], mime_type: &str) -> String {
    let chosen = chosen_application(registry, paths, mime_type);
    if !chosen.is_empty() {
        return chosen;
    }
    applications(registry, mime_type, paths).into_iter().next().unwrap_or_default()
}

/// The first entry of an xdg-terminals.list (desktop entry IDs, most
/// preferred first), excluded ones skipped.
pub fn default_terminal(path: &str) -> String {
    let Some(contents) = read_file(path) else { return String::new() };
    contents
        .split('\n')
        .map(trimmed)
        .find(|entry| !entry.is_empty() && !entry.starts_with('#') && !entry.starts_with('-'))
        .map(terminal_id)
        .unwrap_or_default()
}

/// Puts `desktop_id` first in the list, once.
pub fn set_default_terminal(path: &str, desktop_id: &str) -> bool {
    if desktop_id.is_empty() || desktop_id.contains(['\n', '\r']) {
        return false;
    }
    if !make_parent_directory(path) {
        return false;
    }
    let mut lock = LockFile::new(format!("{path}.lock"));
    if !lock.try_lock() {
        return false;
    }
    let mut lines = Vec::new();
    if std::path::Path::new(path).exists() {
        let Some(contents) = read_file(path) else { return false };
        lines = split_skipping_empty(&contents, '\n');
    }
    lines.retain(|line| trimmed(line).starts_with('#') || terminal_id(line) != desktop_id);
    lines.insert(0, desktop_id.to_owned());
    write_lines(path, &lines)
}

const RUNTIME: &str = "org.danphe.AppRuntime";
const RUNTIME_PATH: &str = "/AppRuntime";

// Without the runtime: the entry's command, here.
fn start_command(entry: &DesktopEntry, uri: &str, activation_token: &str) -> bool {
    let command = entry.command_for_arguments(&[uri]);
    let Some((program, arguments)) = command.split_first() else { return false };
    let mut environment = Vec::new();
    if !activation_token.is_empty() {
        environment.push(format!("XDG_ACTIVATION_TOKEN={activation_token}"));
    }
    Process::start_detached(program, arguments, &entry.working_directory, &environment) > 0
}

/// launchApplication(s appId, as arguments, s activationToken) -> u pid, as
/// the application runtime serves it.
pub(crate) async fn launch_through_runtime(
    connection: &zbus::Connection,
    app_id: &str,
    arguments: &[String],
    activation_token: &str,
) -> zbus::Result<u32> {
    use futures_lite::FutureExt;
    let call = async {
        let proxy = zbus::Proxy::new(connection, RUNTIME, RUNTIME_PATH, RUNTIME).await?;
        proxy.call::<_, _, u32>("launchApplication", &(app_id, arguments, activation_token)).await
    };
    call.or(async {
        async_io::Timer::after(Duration::from_secs(5)).await;
        Err(zbus::Error::Failure("the application runtime did not answer".into()))
    })
    .await
}

// As the desktop starts applications: through the application runtime,
// which gives the program the applications' environment, a scope of its
// own and the activation token; the entry's own command without it. What
// needs no reply is done at once, as before.
fn start_handler(
    registry: &ApplicationRegistry,
    connection: Option<zbus::Connection>,
    uri: String,
    kind: &str,
    activation_token: String,
    paths: &[String],
    done: Box<dyn FnOnce(bool)>,
) {
    let Some(entry) = registry.by_path(&default_application(registry, paths, kind)) else {
        done(false);
        return;
    };
    let (Some(connection), Some(event_loop)) = (connection, EventLoop::current()) else {
        done(start_command(&entry, &uri, &activation_token));
        return;
    };
    event_loop.spawn_local(async move {
        let started = match launch_through_runtime(&connection, &entry.path, &[uri.clone()], &activation_token).await {
            Ok(pid) => pid != 0,
            Err(_) => start_command(&entry, &uri, &activation_token),
        };
        done(started);
    });
}

// A scheme: a letter, then letters, digits, '+', '-' and '.'.
fn uri_scheme(uri: &str) -> Option<&str> {
    let scheme = &uri[..uri.find(':')?];
    let mut chars = scheme.chars();
    let first = chars.next()?;
    (first.is_ascii_alphabetic() && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
        .then_some(scheme)
}

/// Starts what opens the URI's scheme (its x-scheme-handler type, as the
/// lists and the entries' MimeType give it) with the URI, once the
/// installed applications are read, through org.danphe.AppRuntime on
/// `connection` with the activation token, or itself when there is no
/// connection or the runtime does not answer; `done(false)` when nothing
/// does. A reply and the wait for the applications come on the calling
/// thread's loop; `done` runs on that thread.
pub fn open_uri(
    registry: &ApplicationRegistry,
    connection: Option<zbus::Connection>,
    uri: &str,
    activation_token: &str,
    done: impl FnOnce(bool) + 'static,
    paths: &[String],
) {
    let Some(scheme) = uri_scheme(uri) else {
        done(false);
        return;
    };
    let kind = listed_type(&format!("x-scheme-handler/{scheme}"));
    let (uri, token) = (uri.to_owned(), activation_token.to_owned());
    if !registry.is_loading() {
        start_handler(registry, connection, uri, &kind, token, paths, Box::new(done));
        return;
    }
    let Some(event_loop) = EventLoop::current() else {
        done(false);
        return;
    };
    let (registry, paths) = (registry.clone(), paths.to_vec());
    event_loop.spawn_local(async move {
        // Once the installed applications are read.
        let event = Arc::new(event_listener::Event::new());
        let notify = event.clone();
        let _listener = registry.subscribe(move || {
            notify.notify(usize::MAX);
        });
        loop {
            let listening = event.listen();
            if !registry.is_loading() {
                break;
            }
            listening.await;
        }
        start_handler(&registry, connection, uri, &kind, token, &paths, Box::new(done));
    });
}

#[cfg(test)]
mod tests;
