// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! External thumbnailers installed as `thumbnailers/*.thumbnailer` in the
//! XDG data directories. Entries in earlier directories win, and installing
//! or removing one is picked up within seconds.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use danphe_base::geometry::Size;
use danphe_base::paths;
use danphe_ui::bitmap::{Bitmap, Scaling, scaled_size};

use super::super::mime;
use super::super::mime_sniffer::user_data_directory;
use super::super::path_utils::{absolute_file_path, c_path, modified_ms, os, stat};
use super::super::posix::is_reg;
use super::super::url::Url;

const TIMEOUT_MS: i32 = 10_000;
const REFRESH_INTERVAL_MS: u128 = 3_000;

fn canonical(mime_type: &str) -> String {
    let name = mime::canonical_name(mime_type);
    if name.is_empty() { mime_type.to_owned() } else { name }
}

fn thumbnailer_directories() -> Vec<String> {
    let mut data = vec![user_data_directory()];
    data.extend(paths::data_directories());
    data.into_iter().map(|directory| format!("{directory}/thumbnailers")).collect()
}

fn is_executable(path: &str) -> bool {
    let Some(st) = stat(path.as_bytes()) else { return false };
    if !is_reg(&st) {
        return false;
    }
    let Ok(c) = CString::new(path) else { return false };
    // SAFETY: `c` is NUL-terminated.
    unsafe { libc::access(c.as_ptr(), libc::X_OK) == 0 }
}

fn resolve(program: &str) -> String {
    if program.is_empty() {
        return String::new();
    }
    if program.starts_with('/') {
        return if is_executable(program) { program.to_owned() } else { String::new() };
    }
    paths::find_executable(program)
}

// A command line's words, split at spaces; double quotes keep a phrase
// together and three of them stand for one literal quote.
fn split_command(command: &str) -> Vec<String> {
    let mut arguments = Vec::new();
    let mut current = String::new();
    let mut in_quote = false;
    let mut any = false;
    let mut quotes = 0;

    for c in command.chars() {
        if c == '"' {
            quotes += 1;
            if quotes == 3 {
                quotes = 0;
                current.push('"');
            }
            continue;
        }
        if quotes != 0 {
            if quotes == 1 {
                in_quote = !in_quote;
            }
            quotes = 0;
        }
        if !in_quote && matches!(c, ' ' | '\t' | '\n' | '\r') {
            if !current.is_empty() || any {
                arguments.push(std::mem::take(&mut current));
            }
            any = false;
        } else {
            current.push(c);
            any = true;
        }
    }

    if quotes == 1 {
        let _ = in_quote;
    }
    if !current.is_empty() || any {
        arguments.push(current);
    }
    arguments
}

struct Entry {
    command: Vec<String>,
    mime_types: Vec<String>,
}

fn parse_entry(path: &str) -> Option<Entry> {
    let contents = std::fs::read_to_string(path).ok()?;
    let mut in_group = false;
    let mut exec = String::new();
    let mut try_exec = String::new();
    let mut mime_types = String::new();

    for raw_line in contents.split('\n') {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_group = line == "[Thumbnailer Entry]";
            continue;
        }
        let Some(equals) = line.find('=') else { continue };
        if !in_group || equals == 0 {
            continue;
        }
        let key = line[..equals].trim();
        let value = line[equals + 1..].trim();
        match key {
            "Exec" => exec = value.to_owned(),
            "TryExec" => try_exec = value.to_owned(),
            "MimeType" => mime_types = value.to_owned(),
            _ => {}
        }
    }

    let command = split_command(&exec);
    if command.is_empty() || resolve(&command[0]).is_empty() || (!try_exec.is_empty() && resolve(&try_exec).is_empty()) {
        return None;
    }
    let mime_types = mime_types.split(';').filter(|part| !part.is_empty()).map(str::to_owned).collect();
    Some(Entry { command, mime_types })
}

fn expand(command: &[String], input: &str, output: &str, size: i32) -> Vec<String> {
    let mut arguments = Vec::with_capacity(command.len());
    for argument in command {
        let mut expanded = String::new();
        let mut chars = argument.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '%' {
                expanded.push(c);
                continue;
            }
            match chars.next() {
                None => expanded.push('%'),
                Some('i') => expanded.push_str(input),
                Some('u') => expanded.push_str(&Url::from_local_file(input).to_string()),
                Some('o') => expanded.push_str(output),
                Some('s') => expanded.push_str(&size.to_string()),
                Some('%') => expanded.push('%'),
                Some(_) => {}
            }
        }
        arguments.push(expanded);
    }
    arguments
}

fn directory_modified_ms(path: &str) -> i64 {
    stat(path.as_bytes()).map_or(-1, |st| modified_ms(&st))
}

fn thumbnailer_files(directory: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(directory) else { return Vec::new() };
    let mut result = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.ends_with(".thumbnailer") {
            continue;
        }
        let full = format!("{directory}/{name}");
        if stat(full.as_bytes()).is_some_and(|st| is_reg(&st)) {
            result.push(name.to_owned());
        }
    }
    result.sort();
    result
}

struct TempDir {
    path: String,
}

impl TempDir {
    fn new() -> Option<TempDir> {
        let c = c_path(b"/tmp/danphe-thumbnail-XXXXXX");
        let mut template = c.into_bytes_with_nul();
        // SAFETY: `template` is NUL-terminated and mutable.
        let result = unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) };
        if result.is_null() {
            return None;
        }
        template.pop();
        let path = String::from_utf8(template).ok()?;
        Some(TempDir { path })
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn wait_for_child(child: &mut std::process::Child, timeout_ms: i32) -> Option<std::process::ExitStatus> {
    let pid = child.id() as libc::pid_t;
    // SAFETY: plain Linux syscall on a child pid we own.
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
    if pidfd >= 0 {
        let mut pfd = libc::pollfd { fd: pidfd, events: libc::POLLIN, revents: 0 };
        let result = loop {
            // SAFETY: valid pollfd slice of length 1.
            let n = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
            if n < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            break n;
        };
        // SAFETY: our descriptor.
        unsafe { libc::close(pidfd) };
        if result <= 0 {
            return None;
        }
        return child.wait().ok();
    }

    let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[derive(Default)]
struct State {
    checked: Option<Instant>,
    user_directory: String,
    directories: Vec<(String, i64)>,
    commands: BTreeMap<String, Vec<String>>,
}

impl State {
    fn refresh(&mut self) {
        self.checked = Some(Instant::now());
        self.user_directory = user_data_directory();
        let directories: Vec<(String, i64)> =
            thumbnailer_directories().into_iter().map(|dir| (dir.clone(), directory_modified_ms(&dir))).collect();
        if directories == self.directories {
            return;
        }
        self.directories = directories;
        self.commands.clear();

        let mut seen = BTreeSet::new();
        for (directory, _) in &self.directories {
            for name in thumbnailer_files(directory) {
                if !seen.insert(name.clone()) {
                    continue;
                }
                let Some(entry) = parse_entry(&format!("{directory}/{name}")) else { continue };
                for mime_type in entry.mime_types {
                    self.commands.entry(canonical(&mime_type)).or_insert_with(|| entry.command.clone());
                }
            }
        }
    }

    fn command(&mut self, mime_type: &str) -> Option<Vec<String>> {
        let name = canonical(mime_type);
        let current_user = user_data_directory();
        if self.user_directory != current_user || self.checked.is_none_or(|t| t.elapsed().as_millis() >= REFRESH_INTERVAL_MS) {
            self.refresh();
        }
        self.commands.get(&name).cloned()
    }
}

pub(crate) struct Thumbnailers {
    state: Mutex<State>,
}

static THUMBNAILERS: LazyLock<Thumbnailers> = LazyLock::new(|| Thumbnailers { state: Mutex::new(State::default()) });

impl Thumbnailers {
    pub(crate) fn instance() -> &'static Thumbnailers {
        &THUMBNAILERS
    }

    pub(crate) fn contains(&self, mime_type: &str) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).command(mime_type).is_some()
    }

    pub(crate) fn generate(&self, path: &str, mime_type: &str, size: Size) -> Bitmap {
        let Some(command) = self.state.lock().unwrap_or_else(|e| e.into_inner()).command(mime_type) else {
            return Bitmap::default();
        };
        let Some(dir) = TempDir::new() else { return Bitmap::default() };
        let output = format!("{}/thumbnail.png", dir.path);
        let input = os(absolute_file_path(path.as_bytes()));
        let input_str = input.as_bytes();
        let Ok(input_utf8) = std::str::from_utf8(input_str) else {
            // Non-UTF8 paths are still passed via expand if converted lossily, or keep raw:
            // std::process::Command accepts OsStr, so expand into String when UTF-8.
            return Bitmap::default();
        };
        let arguments = expand(&command, input_utf8, &output, size.width.max(size.height));
        let program = resolve(&arguments[0]);
        if program.is_empty() {
            return Bitmap::default();
        }

        let mut cmd = Command::new(&program);
        cmd.args(&arguments[1..])
            .current_dir(&dir.path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);

        let Ok(mut child) = cmd.spawn() else { return Bitmap::default() };
        let pid = child.id() as libc::pid_t;
        let status = match wait_for_child(&mut child, TIMEOUT_MS) {
            Some(status) => status,
            None => {
                // SAFETY: `pid` is the process group leader created by `.process_group(0)`.
                unsafe { libc::kill(-pid, libc::SIGKILL) };
                let _ = child.wait();
                return Bitmap::default();
            }
        };
        if !status.success() {
            return Bitmap::default();
        }
        let mut image = Bitmap::decode_file(&output);
        if image.is_null() {
            return Bitmap::default();
        }
        if image.width() > size.width || image.height() > size.height {
            image = image.scaled_to(scaled_size(image.size(), size, Scaling::Fit), true);
        }
        image
    }
}
