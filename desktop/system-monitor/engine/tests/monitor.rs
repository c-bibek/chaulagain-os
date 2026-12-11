// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The process lists, ending processes, naming and grouping them after
//! desktop entries, the history, the preferences and the formats.

mod support;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_system_monitor_engine::fileutil::{canonical_path, file_name, read_file};
use danphe_system_monitor_engine::{ApplicationLookup, DesktopApplication, Monitor, ProcReader, ProcessList, ProcessRecord};
use support::*;

const WAIT: Duration = Duration::from_millis(5000);

fn event_loop() -> EventLoop {
    EventLoop::current().unwrap_or_else(|| EventLoop::new().expect("an event loop"))
}

#[test]
fn updates_keep_identity() {
    let list = ProcessList::new();
    list.apply(vec![record(10, "first", 0.0), record(20, "second", 0.0)]);
    list.apply(vec![record(5, "new", 0.0), record(20, "second", 30.0)]);
    assert_eq!(list.processes().len(), 2);
    assert!(list.find(10).is_none());
    let second = list.find(20).expect("found");
    assert_eq!(second.name, "second");
    assert_eq!(second.cpu, 30.0);
    list.apply(Vec::new());
    assert!(list.find(20).is_none());
    assert_eq!(list.count(), 0);
}

#[test]
fn filtering_and_sorting() {
    let list = ProcessList::new();
    let mut foreign = record(30, "foreign", 90.0);
    foreign.uid = uid() + 1;
    list.apply(vec![record(10, "Terminal", 10.0), record(20, "Browser", 30.0), foreign]);
    assert_eq!(list.count(), 2);
    assert_eq!(list.at(0).unwrap().pid, 20);
    list.set_search("terminal");
    assert_eq!(list.count(), 1);
    list.set_search("--example");
    assert_eq!(list.count(), 2);
    list.set_search("20");
    assert_eq!(list.count(), 1);
    list.set_search("");
    list.set_all_users(true);
    assert_eq!(list.count(), 3);
    assert_eq!(list.at(0).unwrap().pid, 30);
    list.sort_by("pid");
    assert_eq!(list.at(0).unwrap().pid, 10);
    list.sort_by("pid");
    assert_eq!(list.at(0).unwrap().pid, 30);
    assert_eq!(list.index_of(20), Some(1));
    assert!(list.at(100).is_none());
    list.sort_by("name");
    assert_eq!(list.at(0).unwrap().display_name, "Browser");
    assert!(list.ascending());
}

#[test]
fn search_folds_case() {
    let list = ProcessList::new();
    list.apply(vec![record(10, "Ärger", 0.0)]);
    list.set_search("ärger");
    assert_eq!(list.count(), 1);
    list.set_search("  ÄRGER ");
    assert_eq!(list.count(), 1);
}

fn terminate_child(force: bool) {
    let _serial = serial();
    let mut child = Child::new(&["/usr/bin/sleep", "30"], false);
    assert!(child.pid() > 0);
    let mut process = ProcessRecord::default();
    assert!(ProcReader::parse_process(&read_file(&format!("/proc/{}/stat", child.pid())), &mut process, 1));
    assert_eq!(Monitor::signal_process(child.pid(), process.start_ticks, force), "");
    assert!(child.wait_for_finished(Duration::from_millis(3000)));
}

#[test]
fn terminate_child_asking() {
    terminate_child(false);
}

#[test]
fn terminate_child_forcing() {
    terminate_child(true);
}

#[test]
fn reject_reused_and_protected_pid() {
    let _serial = serial();
    assert!(!Monitor::signal_process(1, 0, false).is_empty());
    assert!(!Monitor::signal_process(own_pid(), 0, false).is_empty());
    let mut child = Child::new(&["/usr/bin/sleep", "30"], false);
    assert!(!Monitor::signal_process(child.pid(), 0, true).is_empty());
    assert!(child.running());
}

#[test]
fn reject_foreign_process() {
    // kthreadd belongs to root; the kernel refuses the signal, not the monitor.
    let stat = read_file("/proc/2/stat");
    if stat.is_empty() || uid() == 0 {
        eprintln!("skipped: needs an unprivileged user and a visible kthreadd");
        return;
    }
    let mut process = ProcessRecord::default();
    assert!(ProcReader::parse_process(&stat, &mut process, 1));
    assert_eq!(Monitor::signal_process(2, process.start_ticks, false), "You can only end your own processes.");
}

#[test]
fn desktop_identity() {
    let _serial = serial();
    let _loop = event_loop();
    let program = own_executable();
    let fixture = FixtureApplications {
        entries: vec![
            (application("a-fixture-shortcut", "Fixture Shortcut", ""), program.clone()),
            (application(file_name(&program), "Fixture Application", "fixture-icon"), program.clone()),
        ],
    };

    let monitor = Monitor::new(fixture.lookup(), "", None);
    assert!(run_until(|| monitor.processes().index_of(own_pid()).is_some(), WAIT));
    let own = monitor.processes().find(own_pid()).expect("this process");
    assert_eq!(own.display_name, "Fixture Application");
    assert_eq!(own.icon_name, "fixture-icon");
}

#[test]
fn application_groups() {
    let _serial = serial();
    let _loop = event_loop();
    let program = own_executable();
    let mut fixture = FixtureApplications {
        entries: vec![(application(file_name(&program), "Fixture Application", "fixture-icon"), program.clone())],
    };
    // A program of its own: any other sleep of the user's would join the
    // application.
    let directory = temporary_directory();
    let sleeper = format!("{}/fixture-sleeper", path_of(&directory));
    std::fs::copy("/usr/bin/sleep", &sleeper).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&sleeper, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    fixture.entries.push((application("fixture-standalone", "Fixture Standalone", ""), sleeper.clone()));
    let hidden = DesktopApplication { no_display: true, ..application("cat", "Fixture Hidden", "") };
    fixture.entries.push((hidden, "/usr/bin/cat".into()));

    let mut helper = Child::new(&["/bin/sh", "-c", "read line"], true);
    let mut separate = Child::new(&[&sleeper, "30"], false);
    let mut handler = Child::new(&["/usr/bin/cat"], true);

    let monitor = Monitor::new(fixture.lookup(), "", None);
    let applications = monitor.applications();
    assert!(run_until(
        || applications.index_of(own_pid()).is_some() && applications.index_of(separate.pid()).is_some(),
        WAIT
    ));

    // The helper has no entry of its own and the handler only a hidden
    // one, so both join their parent; the second program has a listed
    // entry and stays apart even though this process started it.
    let own = applications.at(applications.index_of(own_pid()).unwrap()).expect("the application");
    assert_eq!(own.display_name, "Fixture Application");
    assert_eq!(own.icon_name, "fixture-icon");
    assert_eq!(own.members.len(), 3);
    let pids: Vec<i32> = own.members.iter().map(|member| member.pid).collect();
    let names: Vec<String> = own.members.iter().map(ProcessList::program_name).collect();
    let memory: f64 = own.members.iter().map(|member| member.memory as f64).sum();
    assert!(names.contains(&file_name(&program).to_owned()));
    // Inline shell code names no program; the executable behind /bin/sh does.
    assert!(names.contains(&file_name(&canonical_path("/bin/sh")).to_owned()));
    assert!(names.contains(&"cat".to_owned()));
    let mut expected = vec![own_pid(), helper.pid(), handler.pid()];
    expected.sort();
    assert_eq!(pids, expected);
    assert_eq!(own.memory as f64, memory);
    assert!(memory > 0.0);
    let led = monitor.application(own_pid(), own.start_ticks).expect("led by this process");
    assert!(!Monitor::can_manage(&led));

    // A hidden entry claims no name or icon for its process.
    let processes = monitor.processes();
    assert!(run_until(|| processes.index_of(handler.pid()).is_some(), WAIT));
    let handled = processes.find(handler.pid()).expect("the handler");
    assert_eq!(handled.display_name, "cat");
    assert_eq!(handled.icon_name, "application-x-executable");

    applications.set_search(&helper.pid().to_string());
    assert_eq!(applications.count(), 1);
    applications.set_search("");

    let other = applications.at(applications.index_of(separate.pid()).unwrap()).expect("the other application");
    assert_eq!(other.display_name, "Fixture Standalone");
    assert_eq!(other.members.len(), 1);
    let start = other.start_ticks;
    let standalone = monitor.application(separate.pid(), start).expect("standalone");
    assert!(Monitor::can_manage(&standalone));
    assert!(!monitor.end_application(separate.pid(), 1, false).is_empty());
    assert!(separate.running());
    assert_eq!(monitor.end_application(separate.pid(), start, false), "");
    assert!(separate.wait_for_finished(Duration::from_millis(3000)));

    helper.close_input();
    handler.close_input();
    assert!(helper.wait_for_finished(Duration::from_millis(3000)));
    assert!(handler.wait_for_finished(Duration::from_millis(3000)));
}

#[test]
fn first_published_sample() {
    let _loop = event_loop();
    let monitor = Monitor::new(ApplicationLookup::default(), "", None);
    let first_history = Rc::new(Cell::new(-1));
    let (seen, watched) = (first_history.clone(), monitor.clone());
    let _subscription = monitor.updated().connect(move |_| {
        if seen.get() < 0 && watched.ready() {
            seen.set(watched.history().timestamps.len() as i32);
        }
    });
    assert!(run_until(|| monitor.ready(), WAIT));
    // The baseline sample only primes the counters and never reaches the
    // history.
    assert_eq!(first_history.get(), 1);
    assert!(monitor.metrics().memory.total > 0);
}

#[test]
fn interval_preserves_history() {
    let _loop = event_loop();
    let monitor = Monitor::new(ApplicationLookup::default(), "", None);
    assert!(run_until(|| monitor.ready(), WAIT));
    let history = monitor.history().clone();
    assert!(!history.cpu_percent.is_empty());
    for interval in [2000, 5000, 1000, 5000] {
        monitor.set_interval(interval);
        assert_eq!(monitor.interval(), interval);
        assert_eq!(monitor.history_duration(), 60);
    }
    monitor.set_interval(42);
    assert_eq!(monitor.interval(), 5000);
    let timestamps = monitor.history().timestamps.clone();
    assert!(timestamps.len() >= history.timestamps.len());
    assert_eq!(timestamps[0], history.timestamps[0]);
}

#[test]
fn history_per_gpu() {
    let _loop = event_loop();
    let directory = temporary_directory();
    let sys = format!("{}/sys", path_of(&directory));
    assert!(write_file(&format!("{sys}/class/drm/card0/device/gpu_busy_percent"), "20\n"));
    assert!(write_file(&format!("{sys}/class/drm/card1/device/boot_vga"), "1\n"));
    assert!(write_file(&format!("{sys}/class/drm/card1/device/gpu_busy_percent"), "80\n"));
    assert!(write_file(&format!("{sys}/class/drm/card1/device/hwmon/hwmon0/temp1_input"), "45000\n"));

    let monitor = Monitor::new(ApplicationLookup::default(), "", Some(ProcReader::new("/proc", &sys)));
    assert!(run_until(|| monitor.history().timestamps.len() >= 2, WAIT));
    let history = monitor.history();
    assert_eq!(history.gpus.len(), 2);
    assert_eq!(history.gpus[0].id, "card1");
    assert_eq!(history.gpus[1].id, "card0");
    for gpu in &history.gpus {
        assert_eq!(gpu.percent.len(), history.timestamps.len());
        assert_eq!(gpu.temperature.len(), history.timestamps.len());
    }
    assert_eq!(*history.gpus[0].percent.last().unwrap(), 80.0);
    assert_eq!(*history.gpus[0].temperature.last().unwrap(), 45.0);
    assert_eq!(*history.gpus[1].percent.last().unwrap(), 20.0);
    assert_eq!(*history.gpus[1].temperature.last().unwrap(), 0.0);
}

#[test]
fn remembered_preferences() {
    let _loop = event_loop();
    let directory = temporary_directory();
    let file = format!("{}/danphe/system-monitor.conf", path_of(&directory));
    assert!(write_file(&file, "[WindowSize]\nMain=@Size(840 600)\n"));
    {
        let monitor = Monitor::new(ApplicationLookup::default(), &file, None);
        assert_eq!(monitor.interval(), 1000);
        assert_eq!(monitor.scope(), 1);
        assert!(!monitor.processes().all_users());
        assert_eq!(monitor.processes().sort_column(), "cpu");
        assert!(!monitor.processes().ascending());
        monitor.set_scope(2);
        monitor.set_interval(5000);
        monitor.sort_by("memory");
        monitor.sort_by("memory");
    }

    let monitor = Monitor::new(ApplicationLookup::default(), &file, None);
    assert_eq!(monitor.interval(), 5000);
    assert_eq!(monitor.scope(), 2);
    assert!(monitor.processes().all_users());
    for list in [monitor.processes(), monitor.applications()] {
        assert_eq!(list.sort_column(), "memory");
        assert!(list.ascending());
    }
    // The window's own keys stay.
    assert!(String::from_utf8_lossy(&read_file(&file)).contains("Main=@Size(840 600)"));
}

#[test]
fn numbers_as_the_locale_writes_them() {
    assert_eq!(Monitor::format_bytes(0.0), "0 B");
    assert_eq!(Monitor::format_bytes(1023.0), "1,023 B");
    assert_eq!(Monitor::format_bytes(1024.0), "1.0 KiB");
    assert_eq!(Monitor::format_bytes(1024.0 * 1023.95), "1,024.0 KiB");
    assert_eq!(Monitor::format_rate(3.5 * 1024.0 * 1024.0), "3.5 MiB/s");
    // Halfway values round away from zero, as the binary value is exactly half.
    assert_eq!(Monitor::format_percent(12.25), "12.3%");
    assert_eq!(Monitor::format_percent(0.15), "0.1%");
    assert_eq!(Monitor::format_percent(99.96), "100.0%");
    assert_eq!(Monitor::format_temperature(41.5), "42 °C");
    assert_eq!(Monitor::format_power(14.52), "14.5 W");
    assert_eq!(Monitor::format_bytes(1023.5), "1,024 B");
}

#[test]
fn durations() {
    assert_eq!(Monitor::format_duration(-5), "0 s");
    assert_eq!(Monitor::format_duration(59), "59 s");
    assert_eq!(Monitor::format_duration(60), "1 min");
    assert_eq!(Monitor::format_duration(3599), "59 min");
    assert_eq!(Monitor::format_duration(3600 + 5 * 60 + 30), "1 h 5 min");
    assert_eq!(Monitor::format_duration(86400 - 1), "23 h 59 min");
    assert_eq!(Monitor::format_duration(3 * 86400 + 4 * 3600 + 59), "3 d 4 h");
}
