// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

use super::*;
use crate::file::TemporaryDirectory;
use crate::timer::Timer;
use std::path::Path;

fn run_until_finished(event_loop: &EventLoop, process: &Process) -> Option<(i32, bool)> {
    let result = Rc::new(Cell::new(None));
    let (r, me) = (result.clone(), event_loop.clone());
    process.set_on_finished(move |code, crashed| {
        r.set(Some((code, crashed)));
        me.quit(0);
    });
    let me = event_loop.clone();
    let timeout = event_loop.start_timer(Duration::from_secs(5), false, move || me.quit(0));
    event_loop.run();
    event_loop.stop_timer(timeout);
    result.get()
}

fn wait_for_file(path: &Path) -> Vec<u8> {
    for _ in 0..500 {
        if let Ok(contents) = std::fs::read(path) {
            return contents;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Vec::new()
}

// Runs the named test alone in a child process of the test binary, for
// tests that change the process's own descriptors or signal handling.
fn in_child(name: &str) -> bool {
    if std::env::var("DANPHE_PROCESS_TEST").as_deref() == Ok(name) {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("process::tests::{name}"), "--nocapture", "--test-threads=1"])
        .env("DANPHE_PROCESS_TEST", name)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    false
}

#[test]
fn collects_output_and_exit_code() {
    let event_loop = EventLoop::new().unwrap();
    let process = Process::with_loop(&event_loop);
    assert!(process.start("sh", &["-c", "printf 'out'; printf 'err' >&2; exit 3"]));
    assert!(process.is_running());
    assert_eq!(run_until_finished(&event_loop, &process), Some((3, false)));
    assert_eq!(process.standard_output(), b"out");
    assert_eq!(process.standard_error(), b"err");
    assert!(!process.is_running());
}

#[test]
fn writes_input_and_runs_in_the_working_directory() {
    let event_loop = EventLoop::new().unwrap();
    let process = Process::with_loop(&event_loop);
    process.set_standard_input(vec![b'x'; 200000]);
    process.set_working_directory("/tmp");
    assert!(process.start("sh", &["-c", "wc -c; pwd"]));
    assert!(run_until_finished(&event_loop, &process).is_some());
    assert_eq!(process.standard_output(), b"200000\n/tmp\n");
}

#[test]
fn reports_signals() {
    let event_loop = EventLoop::new().unwrap();
    let process = Process::with_loop(&event_loop);
    assert!(process.start("sleep", &["30"]));
    assert!(process.terminate());
    assert_eq!(run_until_finished(&event_loop, &process), Some((libc::SIGTERM, true)));
}

#[test]
fn refuses_missing_programs() {
    let event_loop = EventLoop::new().unwrap();
    let process = Process::with_loop(&event_loop);
    assert!(!process.start::<&str>("danphe-no-such-program", &[]));
    assert!(!process.is_running());
}

#[test]
fn starts_detached_in_a_session_of_its_own() {
    let event_loop = EventLoop::new().unwrap();
    let pid = Process::start_detached("sleep", &["0.1"], "", &[]);
    assert!(pid > 0);
    // SAFETY: plain system calls about our child.
    assert_eq!(unsafe { libc::getsid(pid) }, pid);
    let me = event_loop.clone();
    event_loop.start_timer(Duration::from_millis(500), false, move || me.quit(0));
    event_loop.run();
    // Reaped by the loop once it ended.
    assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
}

#[test]
fn uses_the_given_environment() {
    let event_loop = EventLoop::new().unwrap();
    let process = Process::with_loop(&event_loop);
    process.set_environment(vec!["DANPHE_TEST_VALUE=given".into(), "PATH=/usr/bin:/bin".into()]);
    assert!(process.start("sh", &["-c", "printf '%s' \"$DANPHE_TEST_VALUE\"; printf '%s' \"${HOME:-none}\""]));
    assert!(run_until_finished(&event_loop, &process).is_some());
    assert_eq!(process.standard_output(), b"givennone");
}

#[test]
fn passes_one_descriptor_and_closes_the_rest() {
    if !in_child("passes_one_descriptor_and_closes_the_rest") {
        return;
    }
    let event_loop = EventLoop::new().unwrap();
    let mut pipe = [0; 2];
    // SAFETY: plain system calls; the descriptors are closed below.
    unsafe { assert_eq!(libc::pipe(pipe.as_mut_ptr()), 0) };
    // Open without close-on-exec: the child must still not get it.
    let stray = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY) };
    assert!(stray > INHERITED_FD);
    let process = Process::with_loop(&event_loop);
    process.set_inherited_fd(pipe[1]);
    let script = format!("printf 'via3' >&3; if [ -e /proc/self/fd/{stray} ]; then printf open; else printf closed; fi");
    assert!(process.start("sh", &["-c", &script]));
    unsafe { libc::close(pipe[1]) };
    assert!(run_until_finished(&event_loop, &process).is_some());
    let mut buffer = [0u8; 16];
    assert_eq!(unsafe { libc::read(pipe[0], buffer.as_mut_ptr().cast(), buffer.len()) }, 4);
    assert_eq!(&buffer[..4], b"via3");
    assert_eq!(process.standard_output(), b"closed");
    unsafe {
        libc::close(pipe[0]);
        libc::close(stray);
    }
}

// Standard output and error pointed at a pipe for the program's turn.
fn with_redirected<T>(descriptors: &[RawFd], run: impl FnOnce() -> T) -> (T, Vec<u8>) {
    let mut pipe = [0; 2];
    // SAFETY: plain system calls on our own descriptors.
    unsafe {
        assert_eq!(libc::pipe(pipe.as_mut_ptr()), 0);
        let saved: Vec<RawFd> = descriptors.iter().map(|fd| libc::dup(*fd)).collect();
        for fd in descriptors {
            libc::dup2(pipe[1], *fd);
        }
        libc::close(pipe[1]);
        let result = run();
        for (fd, saved) in descriptors.iter().zip(saved) {
            libc::dup2(saved, *fd);
            libc::close(saved);
        }
        let mut buffer = [0u8; 64];
        let n = libc::read(pipe[0], buffer.as_mut_ptr().cast(), buffer.len());
        libc::close(pipe[0]);
        (result, buffer[..n.max(0) as usize].to_vec())
    }
}

#[test]
fn forwards_output() {
    if !in_child("forwards_output") {
        return;
    }
    let event_loop = EventLoop::new().unwrap();
    let process = Process::with_loop(&event_loop);
    process.set_output_forwarded(true);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let s = seen.clone();
    process.set_on_standard_output(move |text| s.borrow_mut().extend_from_slice(text));
    let (finished, written) = with_redirected(&[libc::STDOUT_FILENO, libc::STDERR_FILENO], || {
        process.start("sh", &["-c", "printf out; printf err >&2"]) && process.wait_for_finished(Duration::from_secs(5))
    });
    assert!(finished);
    assert_eq!(written, b"outerr");
    assert!(seen.borrow().is_empty());
    assert!(process.standard_output().is_empty());
}

#[test]
fn forwards_only_errors() {
    if !in_child("forwards_only_errors") {
        return;
    }
    let event_loop = EventLoop::new().unwrap();
    let process = Process::with_loop(&event_loop);
    process.set_standard_error_forwarded(true);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let s = seen.clone();
    process.set_on_standard_output(move |text| s.borrow_mut().extend_from_slice(text));
    let (finished, written) = with_redirected(&[libc::STDERR_FILENO], || {
        process.start("sh", &["-c", "printf out; printf err >&2"]) && run_until_finished(&event_loop, &process).is_some()
    });
    assert!(finished);
    assert_eq!(written, b"err");
    assert_eq!(*seen.borrow(), b"out");
    assert_eq!(process.standard_output(), b"out");
    assert!(process.standard_error().is_empty());
}

#[test]
fn wait_for_finished_times_out_then_completes() {
    let event_loop = EventLoop::new().unwrap();
    let process = Process::with_loop(&event_loop);
    let exit_code = Rc::new(Cell::new(-1));
    let e = exit_code.clone();
    process.set_on_finished(move |code, _| e.set(code));
    assert!(process.start("sleep", &["5"]));
    let before = Instant::now();
    assert!(!process.wait_for_finished(Duration::from_millis(100)));
    assert!(before.elapsed() >= Duration::from_millis(100));
    assert!(process.is_running());
    process.terminate();
    assert!(process.wait_for_finished(Duration::from_secs(2)));
    assert!(!process.is_running());
    assert_eq!(exit_code.get(), libc::SIGTERM);
    assert!(process.wait_for_finished(Duration::ZERO));
}

// As the screen recorder: it reads commands until "stop" or the input's end.
#[test]
fn keeps_the_input_open_until_closed() {
    let event_loop = EventLoop::new().unwrap();
    let process = Rc::new(Process::with_loop(&event_loop));
    process.set_standard_input("first\n");
    process.set_standard_input_open(true);
    assert!(process.start(
        "sh",
        &["-c", "while read line; do echo \"got $line\"; [ \"$line\" = stop ] && break; done; echo end"]
    ));
    let later = Timer::with_loop(&event_loop);
    later.set_single_shot(true);
    let p = Rc::downgrade(&process);
    later.set_on_timeout(move || {
        let process = p.upgrade().unwrap();
        assert!(process.is_running());
        let mut long = vec![b'y'; 100000];
        long.push(b'\n');
        assert!(process.write_standard_input(&long));
        assert!(process.write_standard_input(b"stop\n"));
    });
    later.start_with(Duration::from_millis(200));
    assert!(run_until_finished(&event_loop, &process).is_some());
    let expected = format!("got first\ngot {}\ngot stop\nend\n", "y".repeat(100000));
    assert_eq!(process.standard_output(), expected.as_bytes());
    assert!(!process.write_standard_input(b"late\n"));

    // The end of the input ends it too.
    let reader = Process::with_loop(&event_loop);
    reader.set_standard_input_open(true);
    assert!(reader.start("sh", &["-c", "cat; echo eof"]));
    assert!(reader.write_standard_input(b"text\n"));
    reader.close_standard_input();
    assert!(!reader.write_standard_input(b"more\n"));
    assert!(run_until_finished(&event_loop, &reader).is_some());
    assert_eq!(reader.standard_output(), b"text\neof\n");

    // A program that stopped reading: no SIGPIPE here.
    let quitter = Process::with_loop(&event_loop);
    quitter.set_standard_input_open(true);
    assert!(quitter.start::<&str>("true", &[]));
    assert!(run_until_finished(&event_loop, &quitter).is_some());
    let slow = Rc::new(Process::with_loop(&event_loop));
    slow.set_standard_input_open(true);
    assert!(slow.start("sh", &["-c", "exec 0<&-; sleep 0.3"]));
    let write = Timer::with_loop(&event_loop);
    write.set_single_shot(true);
    let s = Rc::downgrade(&slow);
    write.set_on_timeout(move || {
        s.upgrade().unwrap().write_standard_input(b"ignored\n");
    });
    write.start_with(Duration::from_millis(100));
    assert!(run_until_finished(&event_loop, &slow).is_some());
}

// More than a pipe holds, both ways: waiting must keep the pipes moving.
#[test]
fn wait_for_finished_keeps_reading_and_writing() {
    let event_loop = EventLoop::new().unwrap();
    let writer = Process::with_loop(&event_loop);
    assert!(writer.start("sh", &["-c", "head -c 1000000 /dev/zero; head -c 300000 /dev/zero >&2; exit 4"]));
    let exit_code = Rc::new(Cell::new(-1));
    let e = exit_code.clone();
    writer.set_on_finished(move |code, _| e.set(code));
    assert!(writer.wait_for_finished(Duration::from_secs(5)));
    assert_eq!(exit_code.get(), 4);
    assert_eq!(writer.standard_output().len(), 1000000);
    assert_eq!(writer.standard_error().len(), 300000);

    let copier = Process::with_loop(&event_loop);
    let input = vec![b'x'; 1000000];
    copier.set_standard_input(input.clone());
    assert!(copier.start::<&str>("cat", &[]));
    assert!(copier.wait_for_finished(Duration::from_secs(5)));
    assert_eq!(copier.standard_output(), input);
}

#[test]
fn drops_only_a_negative_oom_score() {
    let directory = TemporaryDirectory::new(std::env::temp_dir(), "oom-").unwrap();
    let path = |name: &str| directory.path().join(name);
    std::fs::write(path("protected"), "-900\n").unwrap();
    std::fs::write(path("zero"), "0\n").unwrap();
    std::fs::write(path("raised"), "300\n").unwrap();
    for name in ["protected", "zero", "raised", "missing"] {
        let c = CString::new(path(name).as_os_str().as_bytes()).unwrap();
        drop_oom_protection(&c);
    }
    assert_eq!(std::fs::read_to_string(path("protected")).unwrap(), "0");
    assert_eq!(std::fs::read_to_string(path("zero")).unwrap(), "0\n");
    assert_eq!(std::fs::read_to_string(path("raised")).unwrap(), "300\n");
    assert!(!path("missing").exists());
}

// Without privilege the test cannot go below 0; a raised score shows that
// the programs inherit it and that nothing lowers it.
#[test]
fn programs_keep_a_raised_oom_score() {
    if !in_child("programs_keep_a_raised_oom_score") {
        return;
    }
    std::fs::write("/proc/self/oom_score_adj", "250").unwrap();
    assert_eq!(std::fs::read_to_string("/proc/self/oom_score_adj").unwrap(), "250\n");
    let event_loop = EventLoop::new().unwrap();
    for dropped in [false, true] {
        let process = Process::with_loop(&event_loop);
        process.set_oom_protection_dropped(dropped);
        assert!(process.start("cat", &["/proc/self/oom_score_adj"]));
        assert!(run_until_finished(&event_loop, &process).is_some());
        assert_eq!(process.standard_output(), b"250\n");
    }
    let directory = TemporaryDirectory::new(std::env::temp_dir(), "oom-").unwrap();
    let written = directory.path().join("score");
    let script = format!("cat /proc/self/oom_score_adj > {0}.part; mv {0}.part {0}", written.display());
    assert!(Process::start_detached("sh", &["-c", &script], "", &[]) > 0);
    assert_eq!(wait_for_file(&written), b"250\n");
}

#[test]
fn detached_programs_get_the_given_environment() {
    let _event_loop = EventLoop::new().unwrap();
    let directory = TemporaryDirectory::new(std::env::temp_dir(), "env-").unwrap();
    let written = directory.path().join("environment");
    let script = format!(
        "printf '%s %s %s' \"$DANPHE_GIVEN\" \"$HOME\" \"${{PATH:+path}}\" > {0}.part; mv {0}.part {0}",
        written.display()
    );
    let environment = ["DANPHE_GIVEN=token".to_owned(), "HOME=/given".to_owned()];
    assert!(Process::start_detached("sh", &["-c", &script], "", &environment) > 0);
    assert_eq!(wait_for_file(&written), b"token /given path");
}

#[test]
fn detached_starts_report_failures() {
    assert_eq!(Process::start_detached::<&str>("danphe-no-such-program", &[], "", &[]), -1);
    assert_eq!(Process::start_detached::<&str>("true", &[], "/nonexistent/directory", &[]), -1);
}

// "SigBlk:" or "SigIgn:" of /proc/self/status, as a mask.
fn status_mask(status: &str, field: &str) -> u64 {
    status
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{field}:")))
        .and_then(|value| u64::from_str_radix(value.trim(), 16).ok())
        .unwrap_or(!0)
}

// A process that blocks or ignores signals for itself, as one reading them
// from a signalfd does, starts programs that can be ended with them.
#[test]
fn programs_start_with_no_signal_blocked_or_ignored() {
    if !in_child("programs_start_with_no_signal_blocked_or_ignored") {
        return;
    }
    // SAFETY: this child's own signal state.
    unsafe {
        let mut blocked: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut blocked);
        libc::sigaddset(&mut blocked, libc::SIGTERM);
        libc::sigaddset(&mut blocked, libc::SIGHUP);
        libc::pthread_sigmask(libc::SIG_BLOCK, &blocked, std::ptr::null_mut());
        libc::signal(libc::SIGINT, libc::SIG_IGN);
    }
    let term = 1u64 << (libc::SIGTERM - 1);
    let hup = 1u64 << (libc::SIGHUP - 1);
    let interrupt = 1u64 << (libc::SIGINT - 1);
    let event_loop = EventLoop::new().unwrap();
    let process = Process::with_loop(&event_loop);
    assert!(process.start("cat", &["/proc/self/status"]));
    assert!(run_until_finished(&event_loop, &process).is_some());
    let status = String::from_utf8(process.standard_output()).unwrap();
    assert_eq!(status_mask(&status, "SigBlk") & (term | hup), 0);
    assert_eq!(status_mask(&status, "SigIgn") & interrupt, 0);

    let directory = TemporaryDirectory::new(std::env::temp_dir(), "signals-").unwrap();
    let path = directory.path().join("status");
    let script = format!("cat /proc/self/status > {0}.part && mv {0}.part {0}", path.display());
    assert!(Process::start_detached("sh", &["-c", &script], "", &[]) > 0);
    let detached = String::from_utf8(wait_for_file(&path)).unwrap();
    assert_eq!(status_mask(&detached, "SigBlk") & (term | hup), 0);
    assert_eq!(status_mask(&detached, "SigIgn") & interrupt, 0);
}

// A reader that went: EPIPE, and the process carries on.
#[test]
fn writes_to_a_closed_pipe_without_sigpipe() {
    let mut fds = [0; 2];
    // SAFETY: plain system calls on our own descriptors.
    unsafe {
        assert_eq!(libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC), 0);
        libc::close(fds[0]);
    }
    let error = write_without_sigpipe(fds[1], b"lost").unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::EPIPE));
    unsafe { libc::close(fds[1]) };
}
