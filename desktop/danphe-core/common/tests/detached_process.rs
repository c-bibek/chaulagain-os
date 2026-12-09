// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Starting a program on its own.

use std::path::Path;
use std::time::{Duration, Instant};

use danphe_base::EventLoop;
use danphe_core_common::Environment;
use danphe_core_common::detached_process::start_detached;

fn path_only() -> Environment {
    [("PATH".into(), "/usr/bin:/bin".into())].into_iter().collect()
}

fn wait_for(mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    done()
}

// The trimmed output `script` wrote to `name` in `folder`, once it has.
fn output_of(folder: &Path, script: &str, name: &str, environment: &Environment) -> String {
    let path = folder.join(name);
    let written = folder.join(format!("{name}.done"));
    let command = [
        "sh".to_owned(),
        "-c".to_owned(),
        format!("{{ {script}; }} > {}; mv {} {}", path.display(), path.display(), written.display()),
    ];
    assert!(start_detached(&command, folder.to_str().unwrap(), environment) > 0);
    assert!(wait_for(|| written.exists()));
    std::fs::read_to_string(&written).unwrap().trim_end_matches('\n').to_owned()
}

#[test]
fn a_raised_score_is_inherited_unchanged() {
    // Raising it needs no privilege; the test cannot go below 0 without one.
    std::fs::write("/proc/self/oom_score_adj", "250").unwrap();
    assert_eq!(std::fs::read_to_string("/proc/self/oom_score_adj").unwrap(), "250\n");
    let folder = tempfile::tempdir().unwrap();
    assert_eq!(output_of(folder.path(), "cat /proc/self/oom_score_adj", "score", &path_only()), "250");
}

#[test]
fn the_program_runs_where_and_as_asked() {
    let folder = tempfile::tempdir().unwrap();
    let canonical = std::fs::canonicalize(folder.path()).unwrap();
    assert_eq!(output_of(folder.path(), "pwd", "directory", &path_only()), canonical.to_str().unwrap());
    let mut environment = path_only();
    environment.insert("ONLY".into(), "value".into());
    assert_eq!(
        output_of(folder.path(), "echo \"$ONLY\"; env | grep -c ^HOME=", "environment", &environment),
        "value\n0"
    );
    // In a session of its own, with no signal blocked.
    let session = |stat: &str| stat.rsplit(')').next().unwrap().split_whitespace().nth(3).unwrap().to_owned();
    let own = std::fs::read_to_string("/proc/self/stat").unwrap();
    let child = output_of(folder.path(), "cat /proc/$$/stat", "session", &path_only());
    assert_ne!(session(&child), session(&own));
    assert_eq!(session(&child), child.split_whitespace().next().unwrap(), "the program leads its session");
    assert_eq!(output_of(folder.path(), "grep ^SigBlk /proc/self/status", "blocked", &path_only()), "SigBlk:\t0000000000000000");
}

#[test]
fn a_failed_start_is_reported() {
    let folder = tempfile::tempdir().unwrap();
    let directory = folder.path().to_str().unwrap();
    assert_eq!(start_detached(&["/nonexistent/program"], directory, &Environment::new()), -1);
    let missing = format!("{directory}/missing");
    assert_eq!(start_detached(&["sh", "-c", "true"], &missing, &path_only()), -1);
    assert_eq!(start_detached::<&str>(&[], directory, &Environment::new()), -1);
    assert_eq!(start_detached(&[""], directory, &Environment::new()), -1);
}

fn is_zombie_or_gone(pid: i32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Err(_) => true,
        Ok(stat) => stat.rsplit(')').next().is_some_and(|rest| rest.trim_start().starts_with('Z')),
    }
}

#[test]
fn the_end_is_collected_on_the_loop() {
    let event_loop = EventLoop::new().unwrap();
    let pid = start_detached(&["true"], "", &path_only());
    assert!(pid > 0);
    assert!(wait_for(|| is_zombie_or_gone(pid)));
    let deadline = Instant::now() + Duration::from_secs(5);
    while Path::new(&format!("/proc/{pid}")).exists() && Instant::now() < deadline {
        event_loop.turn(Some(Duration::from_millis(50)));
    }
    assert!(!Path::new(&format!("/proc/{pid}")).exists(), "the program was not collected");
}

#[test]
fn without_a_loop_the_end_is_collected_all_the_same() {
    let pid = std::thread::spawn(|| start_detached(&["true"], "", &path_only())).join().unwrap();
    assert!(pid > 0);
    assert!(wait_for(|| !Path::new(&format!("/proc/{pid}")).exists()), "the program was not collected");
}
