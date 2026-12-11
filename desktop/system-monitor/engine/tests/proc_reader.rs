// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Reading /proc: CPU and memory accounting, process files, PID reuse,
//! devices, volumes, scopes, PSS and the details' extras.

mod support;

use std::os::unix::fs::symlink;
use std::time::Duration;

use danphe_system_monitor_engine::fileutil::{read_file, valid_utf8};
use danphe_system_monitor_engine::{CpuCounters, DiskReader, ProcReader, ProcessList, ProcessRecord};
use support::*;

#[test]
fn cpu_accounting() {
    let cpu = ProcReader::parse_cpu(b"cpu 100 20 30 800 40 5 3 2 50 10");
    assert_eq!(cpu.total, 1000);
    assert_eq!(cpu.idle, 840);
    let counters = |total, idle| CpuCounters { total, idle };
    assert_eq!(ProcReader::cpu_usage(&counters(2000, 1700), &counters(1000, 850)), 15.0);
    assert_eq!(ProcReader::cpu_usage(&counters(1000, 800), &counters(1000, 800)), 0.0);
    assert_eq!(ProcReader::cpu_usage(&counters(10, 5), &counters(1000, 800)), 0.0);
    assert_eq!(ProcReader::cpu_usage(&counters(1100, 790), &counters(1000, 800)), 100.0);
}

#[test]
fn memory_accounting() {
    let memory = ProcReader::parse_memory(
        b"MemTotal: 1000 kB\nMemAvailable: 600 kB\nMemFree: 100 kB\nCached: 200 kB\nSReclaimable: 50 kB\n\
          SwapTotal: 500 kB\nSwapFree: 300 kB\n",
    );
    assert_eq!(memory.used, 400 * 1024);
    assert_eq!(memory.percent, 40.0);
    assert_eq!(memory.swap_used, 200 * 1024);
    let fallback = ProcReader::parse_memory(
        b"MemTotal: 1000 kB\nMemFree: 100 kB\nBuffers: 50 kB\nCached: 200 kB\nSReclaimable: 50 kB\nShmem: 30 kB\n",
    );
    assert_eq!(fallback.available, 370 * 1024);
    assert_eq!(ProcReader::parse_memory(b"").percent, 0.0);
    assert_eq!(ProcReader::parse_memory(b"MemTotal: 100 kB\nMemAvailable: 200 kB\n").used, 0);
}

#[test]
fn process_names_and_fields() {
    let mut process = ProcessRecord::default();
    assert!(ProcReader::parse_process(process_stat(123, "worker (pool) 3", 25, 999, 0).as_bytes(), &mut process, 4096));
    assert_eq!(process.pid, 123);
    assert_eq!(process.parent_pid, 42);
    assert_eq!(process.name, "worker (pool) 3");
    assert_eq!(process.cpu_ticks, 25);
    assert_eq!(process.start_ticks, 999);
    assert_eq!(process.rss, 7 * 4096);
    assert_eq!(process.memory, process.rss);
    assert_eq!(process.threads, 3);
    assert_eq!(process.nice, 5);
    assert!(!process.kernel_thread);
    assert!(ProcReader::parse_process(process_stat(2, "kthreadd", 0, 1, 0x0020_8040).as_bytes(), &mut process, 4096));
    assert!(process.kernel_thread);
    assert!(!ProcReader::parse_process(b"123 (short) R 1", &mut process, 4096));
    assert!(!ProcReader::parse_process(b"broken", &mut process, 4096));

    assert_eq!(ProcReader::parse_uid(b"Name:\tagent\nUmask:\t0077\nUid:\t1000\t1001\t1000\t1001\n"), Some(1001));
    assert_eq!(ProcReader::parse_uid(b"Name:\tagent\n"), None);

    let browser_path = "/usr/lib/browser/browser";
    assert_eq!(ProcReader::application_program(&command_line(&[browser_path, "--type=renderer"])), browser_path);
    assert_eq!(
        ProcReader::application_program(&command_line(&["/usr/bin/python3", "-u", "/usr/bin/fixture-app", "--flag"])),
        "/usr/bin/fixture-app"
    );
    assert_eq!(ProcReader::application_program(&command_line(&["sh", "-c", "fixture-app"])), "");

    let title = command_line(&["/usr/lib/browser/browser --type=renderer --lang=en-US"]);
    assert_eq!(
        ProcReader::command_arguments(&title, browser_path),
        command_line(&[browser_path, "--type=renderer", "--lang=en-US"])
    );
    assert_eq!(ProcReader::command_arguments(&title, "/usr/bin/other"), title);
    let separate = command_line(&[browser_path, "--user-data-dir=/tmp/a b"]);
    assert_eq!(ProcReader::command_arguments(&separate, browser_path), separate);
    assert_eq!(ProcReader::helper_type(&ProcReader::command_arguments(&title, browser_path)), "renderer");

    assert_eq!(ProcReader::helper_type(&command_line(&[browser_path])), "");
    assert_eq!(ProcReader::helper_type(&command_line(&[browser_path, "--type=gpu-process", "--lang=en-US"])), "gpu-process");
    assert_eq!(
        ProcReader::helper_type(&command_line(&[browser_path, "--type=renderer", "--extension-process"])),
        "extension"
    );
    assert_eq!(
        ProcReader::helper_type(&command_line(&[
            browser_path,
            "--type=utility",
            "--utility-sub-type=network.mojom.NetworkService"
        ])),
        "network.mojom.NetworkService"
    );
    assert_eq!(ProcReader::helper_type(&command_line(&["/usr/bin/fixture-app", "--verbose", "--type=renderer"])), "");
    assert_eq!(ProcReader::helper_name("gpu-process"), "GPU");
    assert_eq!(ProcReader::helper_name("network.mojom.NetworkService"), "Network");
    assert_eq!(ProcReader::helper_name("unzip.mojom.Unzipper"), "Utility");
    assert_eq!(ProcReader::helper_name("broker"), "broker");

    let mut helper = record(11, "fixture", 0.0);
    helper.program = "/opt/fixture/fixture-app".into();
    helper.helper_type = "renderer".into();
    assert_eq!(ProcessList::program_name(&helper), "fixture-app (Renderer)");
}

#[test]
fn sampling_and_pid_reuse() {
    let directory = temporary_directory();
    let proc = format!("{}/proc", path_of(&directory));
    let sys = format!("{}/sys", path_of(&directory));
    assert!(write_file(&format!("{proc}/stat"), "cpu 100 0 50 850 0 0 0 0\ncpu0 100 0 50 850 0 0 0 0\n"));
    assert!(write_file(&format!("{proc}/meminfo"), "MemTotal: 1000 kB\nMemAvailable: 600 kB\n"));
    assert!(write_file(&format!("{proc}/123/stat"), process_stat(123, "sample", 20, 1000, 0)));
    assert!(write_file(&format!("{proc}/123/status"), format!("Uid:\t{0}\t{0}\t{0}\t{0}\n", uid())));
    symlink("/usr/bin/fixture-tool (deleted)", format!("{proc}/123/exe")).unwrap();
    let mut reader = ProcReader::new(&proc, &sys);
    let first = reader.sample();
    assert!(first.available);
    assert!(first.baseline);
    assert_eq!(first.processes.len(), 1);
    assert_eq!(first.processes[0].uid, uid());
    assert!(!first.processes[0].kernel_thread);
    assert_eq!(first.processes[0].cpu, 0.0);
    assert_eq!(first.processes[0].display_name, "fixture-tool");
    assert!(!first.processes[0].io_available);

    assert!(write_file(&format!("{proc}/stat"), "cpu 200 0 100 1700 0 0 0 0\ncpu0 200 0 100 1700 0 0 0 0\n"));
    assert!(write_file(&format!("{proc}/123/stat"), process_stat(123, "sample", 70, 1000, 0)));
    let second = reader.sample();
    assert!(!second.baseline);
    assert_eq!(second.metrics.cpu_percent, 15.0);
    assert_eq!(second.processes[0].cpu, 5.0);

    // An exec keeps the PID and start time; the new name reads the new program.
    std::fs::remove_file(format!("{proc}/123/exe")).unwrap();
    symlink("/usr/bin/other-tool", format!("{proc}/123/exe")).unwrap();
    assert!(write_file(&format!("{proc}/stat"), "cpu 250 0 125 2125 0 0 0 0\ncpu0 250 0 125 2125 0 0 0 0\n"));
    assert!(write_file(&format!("{proc}/123/stat"), process_stat(123, "other-tool", 95, 1000, 0)));
    let execed = reader.sample();
    assert_eq!(execed.processes[0].display_name, "other-tool");
    assert_eq!(execed.processes[0].cpu, 5.0);

    assert!(write_file(&format!("{proc}/stat"), "cpu 300 0 150 2550 0 0 0 0\n"));
    assert!(write_file(&format!("{proc}/123/stat"), process_stat(123, "replacement", 9999, 2000, 0)));
    let reused = reader.sample();
    assert_eq!(reused.processes[0].cpu, 0.0);
    assert_eq!(reused.processes[0].name, "replacement");
}

#[test]
fn offline_processors() {
    let directory = temporary_directory();
    let proc = format!("{}/proc", path_of(&directory));
    assert!(write_file(&format!("{proc}/meminfo"), "MemTotal: 1000 kB\n"));
    assert!(write_file(&format!("{proc}/stat"), "cpu 0 0 0 200 0 0 0 0\ncpu0 0 0 0 100 0 0 0 0\ncpu2 0 0 0 100 0 0 0 0\n"));
    let mut reader = ProcReader::new(&proc, &format!("{}/sys", path_of(&directory)));
    reader.sample();
    assert!(write_file(
        &format!("{proc}/stat"),
        "cpu 100 0 0 300 0 0 0 0\ncpu0 0 0 0 200 0 0 0 0\ncpu2 100 0 0 100 0 0 0 0\n"
    ));
    let sample = reader.sample();
    assert_eq!(sample.metrics.cores.len(), 2);
    assert_eq!(sample.metrics.cores[0].number, 0);
    assert_eq!(sample.metrics.cores[0].usage, 0.0);
    assert_eq!(sample.metrics.cores[1].number, 2);
    assert_eq!(sample.metrics.cores[1].usage, 100.0);
}

#[test]
fn device_accounting() {
    let directory = temporary_directory();
    let proc = format!("{}/proc", path_of(&directory));
    let sys = format!("{}/sys", path_of(&directory));
    assert!(write_file(&format!("{proc}/stat"), "cpu 1 0 1 98 0 0 0 0\n"));
    assert!(write_file(&format!("{proc}/meminfo"), "MemTotal: 1000 kB\n"));
    std::fs::create_dir_all(format!("{sys}/class/net/test0/device")).unwrap();
    std::fs::create_dir_all(format!("{sys}/block/sda/device")).unwrap();
    let network = "test0: 1000 0 0 0 0 0 0 0 2000 0 0 0 0 0 0 0\n\
                   lo: 5000 0 0 0 0 0 0 0 5000 0 0 0 0 0 0 0\n\
                   veth0: 9000 0 0 0 0 0 0 0 9000 0 0 0 0 0 0 0\n";
    assert!(write_file(&format!("{proc}/net/dev"), network));
    assert!(write_file(&format!("{proc}/diskstats"), "8 0 sda 0 0 100 0 0 0 200 0 0 0 0\n8 1 sda1 0 0 100 0 0 0 200 0 0 0 0\n"));
    let mut reader = ProcReader::new(&proc, &sys);
    let first = reader.sample();
    assert_eq!(first.metrics.received, 1000);
    assert_eq!(first.metrics.interfaces.len(), 2);
    assert_eq!(first.metrics.disks.len(), 1);
    assert_eq!(first.metrics.disk_read, 0.0);
    std::thread::sleep(Duration::from_millis(20));
    assert!(write_file(&format!("{proc}/net/dev"), "test0: 3000 0 0 0 0 0 0 0 4000 0 0 0 0 0 0 0\n"));
    assert!(write_file(&format!("{proc}/diskstats"), "8 0 sda 0 0 200 0 0 0 400 0 0 0 0\n"));
    let second = reader.sample();
    assert!(second.metrics.download > 0.0);
    assert!(second.metrics.disk_read > 0.0);
    assert!(write_file(&format!("{proc}/net/dev"), "test0: 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n"));
    assert_eq!(reader.sample().metrics.download, 0.0);
}

#[test]
fn unavailable_proc() {
    let directory = temporary_directory();
    let mut reader = ProcReader::new(&path_of(&directory), &path_of(&directory));
    let snapshot = reader.sample();
    assert!(!snapshot.available);
    assert!(!snapshot.error.is_empty());
}

#[test]
fn volumes() {
    assert_eq!(DiskReader::unescape_path(b"/media/My\\040Disk"), b"/media/My Disk");
    let volumes = DiskReader::volumes("/proc/self/mountinfo");
    assert!(!volumes.is_empty());
    assert!(volumes.iter().any(|volume| volume.mount == "/"));
    for volume in &volumes {
        assert_ne!(volume.kind, "tmpfs");
        assert!(!(volume.mount.starts_with("/proc") || volume.mount.starts_with("/sys") || volume.mount.starts_with("/dev/")));
        assert!(volume.total > 0);
        assert!(volume.used <= volume.total);
    }
}

#[test]
fn scopes_and_pss() {
    assert_eq!(
        ProcReader::scope_application(
            b"0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-danphe-danphe\\x2dterminal-2091752.scope\n"
        ),
        "danphe-terminal"
    );
    assert_eq!(ProcReader::scope_application(b"0::/user.slice/app.slice/app-org.example.Viewer-12.scope"), "org.example.Viewer");
    assert_eq!(
        ProcReader::scope_application(b"0::/app.slice/app-launcher-org.example.Editor@3a9f.service"),
        "org.example.Editor"
    );
    assert_eq!(ProcReader::scope_application(b"0::/app.slice/app-org.example.Player.service"), "org.example.Player");
    assert_eq!(ProcReader::scope_application(b"0::/user.slice/user-1000.slice/session-580.scope"), "");
    assert_eq!(ProcReader::scope_application(b"0::/app.slice/xdg-desktop-portal-danphe.service"), "");
    assert_eq!(ProcReader::scope_application(b"0::/app.slice/app-broken.scope"), "");
    assert_eq!(ProcReader::scope_application(b""), "");

    let mut pss = 0;
    assert!(ProcReader::parse_pss(
        b"55d0-7ffd ---p 00000000 00:00 0 [rollup]\nRss: 161924 kB\nPss: 99783 kB\nPss_Dirty: 42360 kB\n",
        &mut pss
    ));
    assert_eq!(pss, 99783 * 1024);
    assert!(!ProcReader::parse_pss(b"Rss: 10 kB\n", &mut pss));
}

#[test]
fn sampled_scopes_and_pss() {
    let directory = temporary_directory();
    let proc = format!("{}/proc", path_of(&directory));
    assert!(write_file(&format!("{proc}/stat"), "cpu 100 0 50 850 0 0 0 0\n"));
    assert!(write_file(&format!("{proc}/meminfo"), "MemTotal: 1000 kB\nMemAvailable: 600 kB\n"));
    assert!(write_file(&format!("{proc}/100/stat"), process_stat(100, "viewer", 0, 1000, 0)));
    assert!(write_file(&format!("{proc}/100/status"), format!("Uid:\t{0}\t{0}\t{0}\t{0}\n", uid())));
    assert!(write_file(&format!("{proc}/100/cgroup"), "0::/user.slice/user-1000.slice/session-2.scope\n"));
    assert!(write_file(&format!("{proc}/100/smaps_rollup"), "Pss: 300 kB\n"));
    assert!(write_file(&format!("{proc}/200/stat"), process_stat(200, "tool", 0, 1000, 0)));
    assert!(write_file(&format!("{proc}/200/status"), format!("Uid:\t{0}\t{0}\t{0}\t{0}\n", uid())));
    assert!(write_file(&format!("{proc}/200/smaps_rollup"), "Pss: 50 kB\n"));
    assert!(write_file(&format!("{proc}/400/stat"), process_stat(400, "locked", 0, 1000, 0)));
    assert!(write_file(&format!("{proc}/400/status"), format!("Uid:\t{0}\t{0}\t{0}\t{0}\n", uid())));
    let mut reader = ProcReader::new(&proc, &format!("{}/sys", path_of(&directory)));
    let mut snapshot = reader.sample();
    assert_eq!(snapshot.processes.len(), 3);
    assert!(snapshot.processes[0].scope_id.is_empty());

    // Every process of the user is measured; an unreadable one keeps its
    // resident memory.
    assert!(snapshot.processes[0].pss_available);
    assert_eq!(snapshot.processes[0].memory, 300 * 1024);
    assert!(snapshot.processes[1].pss_available);
    assert_eq!(snapshot.processes[1].memory, 50 * 1024);
    assert!(!snapshot.processes[2].pss_available);
    assert!(snapshot.processes[2].rss > 0);
    assert_eq!(snapshot.processes[2].memory, snapshot.processes[2].rss);

    // The launcher adopts the process into its scope after the first read.
    assert!(write_file(
        &format!("{proc}/100/cgroup"),
        "0::/user.slice/app.slice/app-danphe-org.example.Viewer-100.scope\n"
    ));
    snapshot = reader.sample();
    assert_eq!(snapshot.processes[0].scope_id, "org.example.Viewer");

    // Settled processes keep their scope and, for a few seconds, their
    // PSS; new processes are measured at once.
    assert!(write_file(&format!("{proc}/100/cgroup"), "0::/elsewhere.scope\n"));
    assert!(write_file(&format!("{proc}/100/smaps_rollup"), "Pss: 400 kB\n"));
    let child = process_stat(300, "helper", 0, 1100, 0).replacen(" S 42 ", " S 200 ", 1);
    assert!(write_file(&format!("{proc}/300/stat"), child));
    assert!(write_file(&format!("{proc}/300/status"), format!("Uid:\t{0}\t{0}\t{0}\t{0}\n", uid())));
    assert!(write_file(&format!("{proc}/300/smaps_rollup"), "Pss: 20 kB\n"));
    snapshot = reader.sample();
    assert_eq!(snapshot.processes.len(), 4);
    assert_eq!(snapshot.processes[0].scope_id, "org.example.Viewer");
    assert_eq!(snapshot.processes[0].memory, 300 * 1024);
    assert_eq!(snapshot.processes[1].memory, 50 * 1024);
    assert_eq!(snapshot.processes[2].parent_pid, 200);
    assert_eq!(snapshot.processes[2].memory, 20 * 1024);
}

#[test]
fn details_extras() {
    assert_eq!(
        ProcReader::cgroup_unit(
            b"0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-danphe-danphe\\x2dterminal-2091752.scope\n"
        ),
        "app-danphe-danphe\\x2dterminal-2091752.scope"
    );
    assert_eq!(ProcReader::cgroup_unit(b"12:cpu:/legacy\n0::/init.scope\n"), "init.scope");
    assert_eq!(ProcReader::cgroup_unit(b"0::/\n"), "");
    assert_eq!(ProcReader::cgroup_unit(b""), "");
    assert_eq!(ProcReader::boot_time(b"cpu 1 2 3 4\nintr 5\nbtime 1763500000\nprocesses 9\n"), 1763500000);
    assert_eq!(ProcReader::boot_time(b"cpu 1 2 3 4\n"), 0);
    assert_eq!(ProcReader::boot_time(b"btime soon\n"), 0);

    let directory = temporary_directory();
    let proc = format!("{}/proc", path_of(&directory));
    assert!(write_file(&format!("{proc}/100/stat"), process_stat(100, "viewer", 0, 1000, 0)));
    assert!(write_file(&format!("{proc}/100/cgroup"), "0::/user.slice/app.slice/app-org.example.Viewer-100.scope\n"));
    for descriptor in ["0", "1", "2", "7"] {
        assert!(write_file(&format!("{proc}/100/fd/{descriptor}"), ""));
    }
    let mut extras = ProcReader::read_extras(&proc, 100, 1000);
    assert_eq!(extras.open_files, 4);
    assert_eq!(extras.unit, "app-org.example.Viewer-100.scope");

    // Another user's descriptors cannot be listed; a reused PID tells nothing.
    std::fs::remove_dir_all(format!("{proc}/100/fd")).unwrap();
    extras = ProcReader::read_extras(&proc, 100, 1000);
    assert_eq!(extras.open_files, -1);
    assert_eq!(extras.unit, "app-org.example.Viewer-100.scope");
    extras = ProcReader::read_extras(&proc, 100, 2000);
    assert_eq!(extras.open_files, -1);
    assert_eq!(extras.unit, "");

    // The test's own descriptors, through the real files.
    let mut own = ProcessRecord::default();
    assert!(ProcReader::parse_process(&read_file("/proc/self/stat"), &mut own, 1));
    extras = ProcReader::read_extras("/proc", own_pid(), own.start_ticks);
    assert!(extras.open_files >= 3);
    assert!(ProcReader::boot_time(&read_file("/proc/stat")) > 0);
    // Text from the system is made valid UTF-8 where it is shown.
    assert_eq!(valid_utf8(b"name\xff"), "name\u{FFFD}");
}
