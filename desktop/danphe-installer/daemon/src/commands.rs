// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The programs the service runs: the installation's commands, one after
//! the other with their output as it comes, and the quick questions about
//! a disk. Tests put a runner of their own in their place.

use std::ffi::{CString, OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// What every installation command runs with, the installation's own and
/// not the service's.
pub const ENVIRONMENT: [(&str, &str); 4] = [
    ("PATH", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"),
    ("LC_ALL", "C.UTF-8"),
    ("HOME", "/root"),
    ("DEBIAN_FRONTEND", "noninteractive"),
];

/// How a command ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// With this exit code; 127 when the program could not be started.
    Exited(i32),
    /// Killed by a signal.
    Signaled,
}

pub trait Runner: Send + Sync {
    /// Runs `command`, its program looked up on this process's PATH, with
    /// [`ENVIRONMENT`] and `input` on its standard input; what it writes to
    /// its standard output and error, together, goes to `output` as it
    /// comes. An error when it could not be started at all.
    fn run(&self, command: &[OsString], input: &[u8], output: &mut dyn FnMut(&[u8])) -> io::Result<Ended>;

    /// The standard output of `program` with this process's environment,
    /// when it ends within `timeout`, whatever its exit code.
    fn output(&self, program: &str, arguments: &[&OsStr], timeout: Duration) -> Option<Vec<u8>>;
}

/// The system's programs.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemRunner;

// close_range(2)'s flag: close at exec rather than now, so that a failed
// exec can still be reported.
const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;

// The program as execvp(3) finds it: a name with a slash as it is, any other
// on this process's PATH.
fn find_program(name: &OsStr) -> Option<PathBuf> {
    if name.as_bytes().contains(&b'/') {
        return Some(PathBuf::from(name));
    }
    if name.is_empty() {
        return None;
    }
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/bin:/usr/bin".into());
    for directory in path.as_bytes().split(|&c| c == b':') {
        let directory = if directory.is_empty() { OsStr::new(".") } else { OsStr::from_bytes(directory) };
        let candidate = PathBuf::from(directory).join(name);
        let Ok(c_path) = CString::new(candidate.as_os_str().as_bytes()) else { continue };
        // SAFETY: a valid C string.
        let executable = unsafe { libc::access(c_path.as_ptr(), libc::X_OK) } == 0;
        if executable && candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn pipe() -> io::Result<(File, OwnedFd)> {
    let mut ends = [0; 2];
    // SAFETY: `ends` has room for the two descriptors pipe2 returns.
    if unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both descriptors are new and ours alone.
    unsafe { Ok((File::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1]))) }
}

// An error exec(2) reports, as the child that failed to exec exits 127.
fn is_exec_error(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(
            libc::ENOENT
                | libc::EACCES
                | libc::ENOEXEC
                | libc::ENOTDIR
                | libc::ELOOP
                | libc::ENAMETOOLONG
                | libc::E2BIG
                | libc::ETXTBSY
                | libc::EISDIR
                | libc::EPERM
                | libc::ELIBBAD
        )
    )
}

impl Runner for SystemRunner {
    fn run(&self, command: &[OsString], input: &[u8], output: &mut dyn FnMut(&[u8])) -> io::Result<Ended> {
        let (mut reader, writer) = pipe()?;
        let Some(name) = command.first() else { return Ok(Ended::Exited(127)) };
        let Some(program) = find_program(name) else { return Ok(Ended::Exited(127)) };

        let mut process = Command::new(program);
        process
            .arg0(name)
            .args(&command[1..])
            .env_clear()
            .envs(ENVIRONMENT)
            .stdin(Stdio::piped())
            .stdout(Stdio::from(writer.try_clone()?))
            .stderr(Stdio::from(writer));
        // SAFETY: close_range is a plain system call, safe between fork and
        // exec. Nothing of the service's reaches the program, the logind
        // inhibitor least of all.
        unsafe {
            process.pre_exec(|| {
                libc::syscall(libc::SYS_close_range, 3 as libc::c_uint, libc::c_uint::MAX, CLOSE_RANGE_CLOEXEC);
                Ok(())
            });
        }
        let mut child = match process.spawn() {
            Ok(child) => child,
            Err(error) if is_exec_error(&error) => return Ok(Ended::Exited(127)),
            Err(error) => return Err(error),
        };
        // The write ends go with the command, so that the read end ends with
        // the program.
        drop(process);

        // Small enough for the pipe: a password or a partition table.
        if let Some(mut stdin) = child.stdin.take() {
            if !input.is_empty() {
                let _ = stdin.write_all(input);
            }
        }

        let mut buffer = [0u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => output(&buffer[..read]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        drop(reader);

        let status = loop {
            match child.wait() {
                Ok(status) => break status,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Ok(Ended::Signaled),
            }
        };
        Ok(match status.code() {
            Some(code) => Ended::Exited(code),
            None if status.signal().is_some() => Ended::Signaled,
            None => Ended::Signaled,
        })
    }

    fn output(&self, program: &str, arguments: &[&OsStr], timeout: Duration) -> Option<Vec<u8>> {
        let mut child = Command::new(program)
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .ok()?;
        // No input: closed at once.
        drop(child.stdin.take());
        let reading = |pipe: Option<Box<dyn Read + Send>>| {
            std::thread::spawn(move || {
                let mut collected = Vec::new();
                if let Some(mut pipe) = pipe {
                    let _ = pipe.read_to_end(&mut collected);
                }
                collected
            })
        };
        let stdout = reading(child.stdout.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>));
        // Read and dropped, so that a program with much to say never blocks.
        let stderr = reading(child.stderr.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>));

        let deadline = Instant::now() + timeout;
        let finished = loop {
            match child.try_wait() {
                Ok(Some(_)) => break true,
                Ok(None) if Instant::now() >= deadline => break false,
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Err(_) => break false,
            }
        };
        if !finished {
            let _ = child.kill();
            let _ = child.wait();
        }
        let collected = stdout.join().unwrap_or_default();
        let _ = stderr.join();
        finished.then_some(collected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(command: &[&str], input: &str) -> (Ended, String) {
        let command: Vec<OsString> = command.iter().map(OsString::from).collect();
        let mut collected = Vec::new();
        let ended = SystemRunner.run(&command, input.as_bytes(), &mut |chunk| collected.extend_from_slice(chunk)).unwrap();
        (ended, String::from_utf8(collected).unwrap())
    }

    #[test]
    fn runs_with_the_installations_environment_and_both_outputs() {
        let (ended, output) = run(&["sh", "-c", "echo out; echo err >&2; env | sort; cat; exit 3"], "typed\n");
        assert_eq!(ended, Ended::Exited(3));
        let lines: Vec<&str> = output.lines().collect();
        assert_eq!(lines[0], "out");
        assert_eq!(lines[1], "err");
        for (name, value) in ENVIRONMENT {
            assert!(lines.contains(&format!("{name}={value}").as_str()), "{name} missing from {output}");
        }
        assert_eq!(*lines.last().unwrap(), "typed");
        // Nothing else: only what ENVIRONMENT sets, and what sh sets itself.
        assert!(!output.contains("CARGO"));
    }

    #[test]
    fn a_missing_program_exits_127_and_a_signal_is_told_apart() {
        assert_eq!(run(&["danphe-no-such-program"], "").0, Ended::Exited(127));
        assert_eq!(run(&["/nonexistent/program"], "").0, Ended::Exited(127));
        assert_eq!(run(&["sh", "-c", "kill -9 $$"], "").0, Ended::Signaled);
        assert_eq!(run(&["true"], "").0, Ended::Exited(0));
    }

    #[test]
    fn the_program_gets_its_name_as_given_and_no_descriptors_of_ours() {
        let (_, output) = run(&["sh", "-c", "echo $0; ls /proc/self/fd | sort -n | tr '\\n' ' '"], "");
        let mut lines = output.lines();
        assert_eq!(lines.next(), Some("sh"));
        // 0, 1, 2 and the descriptor ls reads the folder through.
        assert_eq!(lines.next().unwrap().split_whitespace().count(), 4, "{output}");
    }

    #[test]
    fn output_waits_up_to_the_timeout() {
        let quick = SystemRunner.output("sh", &[OsStr::new("-c"), OsStr::new("echo hi; echo no >&2; exit 1")], Duration::from_secs(5));
        assert_eq!(quick.as_deref(), Some(&b"hi\n"[..]));
        let begun = Instant::now();
        let slow = SystemRunner.output("sleep", &[OsStr::new("5")], Duration::from_millis(200));
        assert_eq!(slow, None);
        assert!(begun.elapsed() < Duration::from_secs(2));
        assert_eq!(SystemRunner.output("danphe-no-such-program", &[], Duration::from_secs(1)), None);
    }
}
