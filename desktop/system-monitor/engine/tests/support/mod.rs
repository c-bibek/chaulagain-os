// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What the engine's tests share: recorded /proc files, child processes
//! and a loop to wait on.

#![allow(dead_code)]

use std::process::{Child as Process, Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use danphe_base::EventLoop;
use danphe_base::file::TemporaryDirectory;
use danphe_system_monitor_engine::fileutil::{canonical_path, file_name, sym_link_target};
use danphe_system_monitor_engine::{ApplicationLookup, DesktopApplication, ProcessRecord};

/// Tests that start processes of their own, or count this process's
/// children, run one at a time.
pub fn serial() -> MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL.lock().unwrap_or_else(|error| error.into_inner())
}

pub fn uid() -> u32 {
    // SAFETY: getuid cannot fail.
    unsafe { libc::getuid() }
}

pub fn own_pid() -> i32 {
    std::process::id() as i32
}

/// A /proc/<pid>/stat line with the fields the reader takes.
pub fn process_stat(pid: i32, name: &str, ticks: u64, start: u64, flags: u32) -> String {
    let mut fields = vec!["0".to_owned(); 22];
    fields[0] = "S".into();
    fields[1] = "42".into();
    fields[6] = flags.to_string();
    fields[11] = ticks.to_string();
    fields[16] = "5".into();
    fields[17] = "3".into();
    fields[19] = start.to_string();
    fields[21] = "7".into();
    let mut result = format!("{pid} ({name})");
    for field in fields {
        result.push(' ');
        result.push_str(&field);
    }
    result
}

/// A command line as /proc writes it, each argument ended by NUL.
pub fn command_line(arguments: &[&str]) -> Vec<u8> {
    let mut result = Vec::new();
    for argument in arguments {
        result.extend_from_slice(argument.as_bytes());
        result.push(0);
    }
    result
}

pub fn write_file(path: &str, contents: impl AsRef<[u8]>) -> bool {
    if let Some(parent) = std::path::Path::new(path).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(path, contents).is_ok()
}

pub fn record(pid: i32, name: &str, cpu: f64) -> ProcessRecord {
    ProcessRecord {
        pid,
        uid: uid(),
        name: name.into(),
        display_name: name.into(),
        command: format!("/usr/bin/{name} --example"),
        user: "test-user".into(),
        start_ticks: 1000,
        cpu,
        memory: pid as u64 * 1024,
        ..ProcessRecord::default()
    }
}

pub fn temporary_directory() -> TemporaryDirectory {
    TemporaryDirectory::new(std::env::temp_dir(), "monitor-test-").expect("a temporary directory")
}

pub fn path_of(directory: &TemporaryDirectory) -> String {
    directory.path().to_string_lossy().into_owned()
}

/// A child process, killed when it goes.
pub struct Child {
    process: Option<Process>,
    finished: bool,
}

impl Child {
    pub fn new(arguments: &[&str], pipe_input: bool) -> Child {
        let mut command = Command::new(arguments[0]);
        command.args(&arguments[1..]);
        command.stdin(if pipe_input { Stdio::piped() } else { Stdio::null() });
        let process = command.spawn().expect("the child starts");
        // Until it runs the program, the child is a copy of the test.
        let program = canonical_path(arguments[0]).into_bytes();
        let exe = format!("/proc/{}/exe", process.id());
        for _ in 0..300 {
            if sym_link_target(&exe) == program {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Child { process: Some(process), finished: false }
    }

    pub fn pid(&self) -> i32 {
        self.process.as_ref().map_or(-1, |process| process.id() as i32)
    }

    pub fn close_input(&mut self) {
        if let Some(process) = self.process.as_mut() {
            drop(process.stdin.take());
        }
    }

    pub fn running(&mut self) -> bool {
        if self.finished {
            return false;
        }
        if let Some(process) = self.process.as_mut() {
            if matches!(process.try_wait(), Ok(Some(_))) {
                self.finished = true;
            }
        }
        !self.finished
    }

    pub fn wait_for_finished(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while self.running() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.finished
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if let Some(mut process) = self.process.take() {
            drop(process.stdin.take());
            if !self.finished {
                let _ = process.kill();
                let _ = process.wait();
            }
        }
    }
}

pub fn own_executable() -> String {
    canonical_path("/proc/self/exe")
}

/// Runs the loop until the condition holds, or the time is up.
pub fn run_until(condition: impl Fn() -> bool, timeout: Duration) -> bool {
    let event_loop = EventLoop::current().expect("a loop on this thread");
    let deadline = Instant::now() + timeout;
    while !condition() && Instant::now() < deadline {
        event_loop.turn(Some(Duration::from_millis(5)));
    }
    condition()
}

/// Desktop entries as the session's registry would resolve them: by id
/// first, then by the program the entry runs.
#[derive(Clone, Default)]
pub struct FixtureApplications {
    pub entries: Vec<(DesktopApplication, String)>,
}

pub fn application(id: &str, name: &str, icon: &str) -> DesktopApplication {
    DesktopApplication { id: id.into(), name: name.into(), icon: icon.into(), ..DesktopApplication::default() }
}

impl FixtureApplications {
    pub fn lookup(&self) -> ApplicationLookup {
        let entries = self.entries.clone();
        let by_id_entries = self.entries.clone();
        ApplicationLookup {
            resolve: Some(Box::new(move |name: &str, program: &str| {
                let mut best = None;
                let mut best_score = 0;
                for (application, entry_program) in &entries {
                    let score = if application.id == name {
                        100
                    } else if entry_program == program {
                        85
                    } else if file_name(entry_program) == name {
                        80
                    } else {
                        0
                    };
                    if score > best_score {
                        best = Some(application.clone());
                        best_score = score;
                    }
                }
                best
            })),
            by_id: Some(Box::new(move |id: &str| {
                by_id_entries.iter().find(|(application, _)| application.id == id).map(|(application, _)| application.clone())
            })),
        }
    }
}
