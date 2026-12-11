// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One sample of the system from /proc and /sys: CPU and memory, every
//! process, and through the other readers the network, disks and GPUs.
//! The roots are paths, so tests and comparisons read a recorded tree.

use std::collections::HashMap;
use std::time::Instant;

use danphe_base::i18n::tr;

use crate::disk_reader::DiskReader;
use crate::fileutil::{
    byte_rate, counter_delta, directory_entries, file_exists, file_name, file_name_bytes, parse_signed,
    parse_unsigned, read_file, split, split_fields, sym_link_target, to_unsigned, trimmed, valid_utf8,
};
use crate::gpu_reader::GpuReader;
use crate::metrics::{MemoryMetrics, Metrics, Processor, ProcessRecord};
use crate::network_reader::NetworkReader;
use crate::nvml_reader::{NvmlLoader, NvmlReader};

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct CpuCounters {
    pub total: u64,
    pub idle: u64,
}

/// What the details of one process read beyond its sample.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessExtras {
    /// -1 when the descriptors cannot be listed, as another user's cannot.
    pub open_files: i32,
    /// The last component of its cgroup, such as a launcher's scope.
    pub unit: String,
}

impl Default for ProcessExtras {
    fn default() -> Self {
        ProcessExtras { open_files: -1, unit: String::new() }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub available: bool,
    pub baseline: bool,
    pub error: String,
    pub metrics: Metrics,
    pub processes: Vec<ProcessRecord>,
}

pub struct ProcReader {
    proc_root: String,
    clock: Instant,
    previous_time: i64,
    has_previous_sample: bool,
    page_size: i64,
    uid: u32,
    previous_cpu: HashMap<String, CpuCounters>,
    previous_processes: HashMap<i32, ProcessRecord>,
    users: HashMap<u32, String>,
    cpu_name: String,
    networks: NetworkReader,
    disks: DiskReader,
    gpus: GpuReader,
}

// python, perl, ruby and lua with any version suffix, and a few more.
fn is_script_interpreter(name: &[u8]) -> bool {
    for versioned in [&b"python"[..], b"perl", b"ruby", b"lua"] {
        if let Some(rest) = name.strip_prefix(versioned) {
            if rest.iter().all(|&c| c.is_ascii_digit() || c == b'.') {
                return true;
            }
        }
    }
    [&b"node"[..], b"nodejs", b"gjs", b"sh", b"bash", b"dash"].contains(&name)
}

fn parse_int(text: &[u8]) -> Option<i32> {
    i32::try_from(parse_signed(text)?).ok()
}

fn to_int(text: &[u8]) -> i32 {
    parse_int(text).unwrap_or(0)
}

fn field<'a>(fields: &[&'a [u8]], index: usize) -> &'a [u8] {
    fields.get(index).copied().unwrap_or(b"")
}

fn hex_value(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

impl ProcReader {
    pub fn new(proc_root: &str, sys_root: &str) -> ProcReader {
        ProcReader::with_nvml(proc_root, sys_root, Some(NvmlReader::system_library()))
    }

    /// With the NVIDIA library opened by `nvml`.
    pub fn with_nvml(proc_root: &str, sys_root: &str, nvml: Option<NvmlLoader>) -> ProcReader {
        // SAFETY: getuid cannot fail; sysconf only reads.
        let (uid, page_size) = unsafe { (libc::getuid(), libc::sysconf(libc::_SC_PAGESIZE)) };
        let mut cpu_name = String::new();
        let cpu_info = read_file(&format!("{proc_root}/cpuinfo"));
        for line in split(&cpu_info, b'\n') {
            if line.starts_with(b"model name") || line.starts_with(b"Hardware") {
                let value = match line.iter().position(|&c| c == b':') {
                    Some(colon) => &line[colon + 1..],
                    None => line,
                };
                cpu_name = valid_utf8(trimmed(value));
                break;
            }
        }
        if cpu_name.is_empty() {
            // SAFETY: uname fills the zeroed struct we own.
            unsafe {
                let mut system: libc::utsname = std::mem::zeroed();
                if libc::uname(&mut system) == 0 {
                    let machine = std::ffi::CStr::from_ptr(system.machine.as_ptr()).to_string_lossy().into_owned();
                    cpu_name = if machine == "aarch64" { "arm64".to_owned() } else { machine };
                }
            }
        }
        ProcReader {
            proc_root: proc_root.to_owned(),
            clock: Instant::now(),
            previous_time: 0,
            has_previous_sample: false,
            page_size: if page_size > 0 { page_size } else { 4096 },
            uid,
            previous_cpu: HashMap::new(),
            previous_processes: HashMap::new(),
            users: HashMap::new(),
            cpu_name,
            networks: NetworkReader::new(proc_root, sys_root),
            disks: DiskReader::new(proc_root, sys_root),
            gpus: GpuReader::new(proc_root, sys_root, nvml),
        }
    }

    pub fn parse_cpu(line: &[u8]) -> CpuCounters {
        let values = split_fields(line);
        let mut result = CpuCounters::default();
        if values.len() < 5 || !values[0].starts_with(b"cpu") {
            return result;
        }
        // Guest counters are already included in user and nice time.
        for value in &values[1..values.len().min(9)] {
            result.total = result.total.wrapping_add(to_unsigned(value));
        }
        result.idle = to_unsigned(values[4]);
        if values.len() > 5 {
            result.idle = result.idle.wrapping_add(to_unsigned(values[5]));
        }
        result
    }

    pub fn cpu_usage(current: &CpuCounters, previous: &CpuCounters) -> f64 {
        let total = counter_delta(current.total, previous.total);
        let idle = counter_delta(current.idle, previous.idle);
        if total > 0 { 100.0 * (total - idle.min(total)) as f64 / total as f64 } else { 0.0 }
    }

    pub fn parse_memory(contents: &[u8]) -> MemoryMetrics {
        let mut values: HashMap<Vec<u8>, u64> = HashMap::new();
        for line in split(contents, b'\n') {
            let parts = split_fields(line);
            if parts.len() >= 2 {
                values.insert(parts[0][..parts[0].len() - 1].to_vec(), to_unsigned(parts[1]).wrapping_mul(1024));
            }
        }
        let value = |key: &str, fallback: u64| values.get(key.as_bytes()).copied().unwrap_or(fallback);

        let mut memory = MemoryMetrics { total: value("MemTotal", 0), ..MemoryMetrics::default() };
        memory.cache = value("Cached", 0).wrapping_add(value("SReclaimable", 0));
        let fallback = value("MemFree", 0)
            .wrapping_add(value("Buffers", 0))
            .wrapping_add(memory.cache)
            .wrapping_sub(memory.cache.min(value("Shmem", 0)));
        memory.available = memory.total.min(value("MemAvailable", fallback));
        memory.used = memory.total - memory.available;
        memory.percent =
            if memory.total > 0 { 100.0 * (memory.total - memory.available) as f64 / memory.total as f64 } else { 0.0 };
        memory.swap_total = value("SwapTotal", 0);
        memory.swap_used = memory.swap_total - memory.swap_total.min(value("SwapFree", 0));
        memory.swap_percent =
            if memory.swap_total > 0 { 100.0 * memory.swap_used as f64 / memory.swap_total as f64 } else { 0.0 };
        memory
    }

    /// Fills the record from /proc/<pid>/stat; false when the contents are
    /// no process's, or name none (PID 0, no start time).
    pub fn parse_process(contents: &[u8], process: &mut ProcessRecord, page_size: i64) -> bool {
        let opening = contents.iter().position(|&c| c == b'(');
        let closing = contents.iter().rposition(|&c| c == b')');
        let (Some(opening), Some(closing)) = (opening, closing) else { return false };
        if opening < 1 || closing <= opening {
            return false;
        }

        let values = split_fields(&contents[closing + 1..]);
        if values.len() < 22 {
            return false;
        }

        let pid = parse_int(trimmed(&contents[..opening]));
        process.pid = pid.unwrap_or(0);
        process.name = valid_utf8(&contents[opening + 1..closing]);
        process.state = String::from_utf8_lossy(values[0]).into_owned();
        process.parent_pid = to_int(values[1]);
        process.kernel_thread = parse_unsigned(values[6])
            .is_some_and(|flags| flags <= u64::from(u32::MAX) && flags & 0x0020_0000 != 0); // PF_KTHREAD
        process.cpu_ticks = to_unsigned(values[11]).wrapping_add(to_unsigned(values[12]));
        process.nice = to_int(values[16]);
        process.threads = to_int(values[17]);
        let start = parse_unsigned(values[19]);
        process.start_ticks = start.unwrap_or(0);
        process.rss = (parse_signed(values[21]).unwrap_or(0).max(0) as u64).wrapping_mul(page_size as u64);
        process.memory = process.rss;
        pid.is_some() && start.is_some() && process.pid > 0
    }

    pub fn state_name(state: &str) -> String {
        match state {
            "R" => tr("Running"),
            "S" | "I" => tr("Sleeping"),
            "D" => tr("Waiting for I/O"),
            "T" | "t" => tr("Stopped"),
            "Z" => tr("Zombie"),
            _ => state.to_owned(),
        }
    }

    /// The effective user from /proc/<pid>/status.
    pub fn parse_uid(status: &[u8]) -> Option<u32> {
        for line in split(status, b'\n') {
            if !line.starts_with(b"Uid:") {
                continue;
            }
            // Real, effective, saved and filesystem IDs; ownership follows
            // the effective one.
            return parse_unsigned(field(&split_fields(line), 2)).and_then(|value| u32::try_from(value).ok());
        }
        None
    }

    /// A multi-process browser rewrites a helper's title as one argument
    /// joined by spaces; this splits it again.
    pub fn command_arguments(command_line: &[u8], executable: &str) -> Vec<u8> {
        let mut prefix = executable.as_bytes().to_vec();
        prefix.push(b' ');
        let first_null = command_line.iter().position(|&c| c == 0);
        let single = command_line.is_empty() || first_null == Some(command_line.len() - 1);
        if executable.is_empty() || !single || !command_line.starts_with(&prefix) {
            return command_line.to_vec();
        }
        command_line.iter().map(|&c| if c == b' ' { 0 } else { c }).collect()
    }

    /// The program a process names its application by.
    pub fn application_program(command_line: &[u8]) -> String {
        let arguments = split(command_line, 0);
        let mut program: &[u8] = field(&arguments, 0);

        // A script started through its shebang runs as the interpreter,
        // which would match every application written in that language.
        // The script names the application; inline code (-c, -e) or a
        // module names none.
        if is_script_interpreter(file_name_bytes(program)) {
            program = b"";
            for argument in &arguments[1..] {
                if argument.is_empty() || *argument == b"-c" || *argument == b"-e" || *argument == b"-m" {
                    break;
                }
                if argument.starts_with(b"-") {
                    continue;
                }
                program = argument;
                break;
            }
        }
        valid_utf8(program)
    }

    /// A multi-process browser starts its helpers from its own binary
    /// with --type= first, so every helper would otherwise carry the
    /// browser's name.
    pub fn helper_type(command_line: &[u8]) -> String {
        let arguments = split(command_line, 0);
        let Some(kind) = field(&arguments, 1).strip_prefix(b"--type=") else { return String::new() };
        for argument in &arguments {
            if kind == b"renderer" && *argument == b"--extension-process" {
                return "extension".to_owned();
            }
            if kind == b"utility" {
                if let Some(sub_type) = argument.strip_prefix(b"--utility-sub-type=") {
                    return valid_utf8(sub_type);
                }
            }
        }
        valid_utf8(kind)
    }

    pub fn helper_name(kind: &str) -> String {
        match kind {
            "renderer" => tr("Renderer"),
            "extension" => tr("Extension"),
            "gpu-process" => tr("GPU"),
            "zygote" => tr("Zygote"),
            "network.mojom.NetworkService" => tr("Network"),
            "audio.mojom.AudioService" => tr("Audio"),
            "storage.mojom.StorageService" => tr("Storage"),
            "video_capture.mojom.VideoCaptureService" => tr("Video Capture"),
            _ if kind == "utility" || kind.contains(".mojom.") => tr("Utility"),
            _ => kind.to_owned(),
        }
    }

    /// The application id a launcher's scope or service names.
    pub fn scope_application(cgroup: &[u8]) -> String {
        let mut path: &[u8] = b"";
        for line in split(cgroup, b'\n') {
            if let Some(rest) = line.strip_prefix(b"0::") {
                path = rest;
            }
        }

        // Launchers name units app[-<launcher>]-<id>-<random>.scope or
        // app[-<launcher>]-<id>[@<random>].service, with '-' in the id
        // escaped.
        let unit = file_name_bytes(path);
        if !unit.starts_with(b"app-") {
            return String::new();
        }
        let id: &[u8] = if let Some(name) = unit.strip_suffix(b".scope") {
            let parts = split(name, b'-');
            if parts.len() < 3 {
                return String::new();
            }
            parts[parts.len() - 2]
        } else if let Some(name) = unit.strip_suffix(b".service") {
            let parts = split(name, b'-');
            if parts.len() < 2 {
                return String::new();
            }
            let id = parts[parts.len() - 1];
            match id.iter().position(|&c| c == b'@') {
                Some(instance) => &id[..instance],
                None => id,
            }
        } else {
            return String::new();
        };

        let mut unescaped = Vec::with_capacity(id.len());
        let mut i = 0;
        while i < id.len() {
            if id[i] == b'\\' && i + 3 < id.len() && id[i + 1] == b'x' {
                if let (Some(high), Some(low)) = (hex_value(id[i + 2]), hex_value(id[i + 3])) {
                    unescaped.push(high * 16 + low);
                    i += 4;
                    continue;
                }
            }
            unescaped.push(id[i]);
            i += 1;
        }
        valid_utf8(&unescaped)
    }

    /// The proportional set size, in bytes, from smaps_rollup: false when
    /// it has none, which leaves `pss` as it was, or an unreadable one,
    /// which sets it to 0.
    pub fn parse_pss(rollup: &[u8], pss: &mut u64) -> bool {
        for line in split(rollup, b'\n') {
            if line.starts_with(b"Pss:") {
                let value = parse_unsigned(field(&split_fields(line), 1));
                *pss = value.map_or(0, |value| value.wrapping_mul(1024));
                return value.is_some();
            }
        }
        false
    }

    /// The last component of the process's cgroup.
    pub fn cgroup_unit(cgroup: &[u8]) -> String {
        for line in split(cgroup, b'\n') {
            if let Some(path) = line.strip_prefix(b"0::") {
                return valid_utf8(file_name_bytes(path));
            }
        }
        String::new()
    }

    /// Seconds since the epoch, from btime; 0 when it is missing.
    pub fn boot_time(stat: &[u8]) -> i64 {
        for line in split(stat, b'\n') {
            if line.starts_with(b"btime ") {
                return parse_signed(field(&split_fields(line), 1)).unwrap_or(0);
            }
        }
        0
    }

    /// Nothing when the PID no longer belongs to the process that started then.
    pub fn read_extras(proc_root: &str, pid: i32, start_ticks: u64) -> ProcessExtras {
        let path = format!("{proc_root}/{pid}");
        let mut extras = ProcessExtras::default();
        if let Ok(entries) = std::fs::read_dir(format!("{path}/fd")) {
            extras.open_files =
                entries.filter_map(Result::ok).filter(|entry| !entry.file_name().to_string_lossy().starts_with('.')).count()
                    as i32;
        }
        extras.unit = ProcReader::cgroup_unit(&read_file(&format!("{path}/cgroup")));

        let mut verified = ProcessRecord::default();
        if !ProcReader::parse_process(&read_file(&format!("{path}/stat")), &mut verified, 1)
            || verified.start_ticks != start_ticks
        {
            return ProcessExtras::default();
        }
        extras
    }

    fn read_identity(path: &str, process: &mut ProcessRecord) {
        process.executable = valid_utf8(&sym_link_target(&format!("{path}/exe")));
        let mut executable = process.executable.clone();
        if executable.ends_with(" (deleted)") && !file_exists(&executable) {
            executable.truncate(executable.len() - 10);
        }

        let command_line = read_file(&format!("{path}/cmdline"));
        let arguments = ProcReader::command_arguments(&command_line, &executable);
        process.program =
            if command_line.is_empty() { executable.clone() } else { ProcReader::application_program(&arguments) };
        process.helper_type = ProcReader::helper_type(&arguments);
        let command: Vec<u8> = command_line.iter().map(|&c| if c == 0 { b' ' } else { c }).collect();
        process.command = valid_utf8(trimmed(&command));

        let executable_name = file_name(&executable);
        process.display_name =
            if executable_name.is_empty() { process.name.clone() } else { executable_name.to_owned() };
        process.icon_name = "application-x-executable".to_owned();
    }

    fn user_name(&mut self, uid: u32) -> String {
        self.users
            .entry(uid)
            .or_insert_with(|| {
                let mut buffer = vec![0 as libc::c_char; 16384];
                // SAFETY: getpwuid_r fills the zeroed entry and our buffer
                // of the size given.
                unsafe {
                    let mut entry: libc::passwd = std::mem::zeroed();
                    let mut result: *mut libc::passwd = std::ptr::null_mut();
                    let error = libc::getpwuid_r(uid, &mut entry, buffer.as_mut_ptr(), buffer.len(), &mut result);
                    if error == 0 && !result.is_null() {
                        valid_utf8(std::ffi::CStr::from_ptr(entry.pw_name).to_bytes())
                    } else {
                        uid.to_string()
                    }
                }
            })
            .clone()
    }

    fn owner(path: &str) -> Option<u32> {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).ok().map(|metadata| metadata.uid())
    }

    /// Reads the system once. The first sample is the baseline that rates
    /// and CPU shares need.
    pub fn sample(&mut self) -> Snapshot {
        let mut snapshot = Snapshot::default();
        let stat = read_file(&format!("{}/stat", self.proc_root));
        let memory = read_file(&format!("{}/meminfo", self.proc_root));
        if !stat.starts_with(b"cpu ") || memory.is_empty() {
            snapshot.error = tr("System information is unavailable.");
            return snapshot;
        }

        let now = self.clock.elapsed().as_nanos() as i64;
        let elapsed = if self.has_previous_sample { (now - self.previous_time) as f64 / 1e9 } else { 0.0 };
        let metrics = &mut snapshot.metrics;
        metrics.memory = ProcReader::parse_memory(&memory);
        let mut cpus = HashMap::new();
        for line in split(&stat, b'\n') {
            if !line.starts_with(b"cpu") {
                continue;
            }
            let name = String::from_utf8_lossy(split_fields(line)[0]).into_owned();
            let counters = ProcReader::parse_cpu(line);
            let usage = self.previous_cpu.get(&name).map_or(0.0, |previous| ProcReader::cpu_usage(&counters, previous));
            if name == "cpu" {
                metrics.cpu_percent = usage;
            } else {
                metrics.cores.push(Processor { number: to_int(&name.as_bytes()[3..]), usage });
            }
            cpus.insert(name, counters);
        }
        metrics.cpu_name = self.cpu_name.clone();

        let counter = |counters: &HashMap<String, CpuCounters>| counters.get("cpu").map_or(0, |cpu| cpu.total);
        let total_delta = counter_delta(counter(&cpus), counter(&self.previous_cpu));
        let mut processes: HashMap<i32, ProcessRecord> = HashMap::new();
        for directory in directory_entries(&self.proc_root) {
            if parse_int(directory.as_bytes()).is_none() {
                continue;
            }

            let path = format!("{}/{directory}", self.proc_root);
            let mut process = ProcessRecord::default();
            if !ProcReader::parse_process(&read_file(&format!("{path}/stat")), &mut process, self.page_size) {
                continue;
            }

            // A non-dumpable process's directory belongs to root, so status
            // has to name the owner of a root-owned one. It is costly to
            // generate.
            process.uid = ProcReader::owner(&path).unwrap_or(u32::MAX - 1);
            if process.uid == 0 && !process.kernel_thread {
                match ProcReader::parse_uid(&read_file(&format!("{path}/status"))) {
                    Some(uid) => process.uid = uid,
                    None => continue,
                }
            }
            process.user = self.user_name(process.uid);

            let io = read_file(&format!("{path}/io"));
            let (mut has_read, mut has_write) = (false, false);
            for line in split(&io, b'\n') {
                let values = split_fields(line);
                if values.len() < 2 {
                    continue;
                }
                if values[0] == b"read_bytes:" {
                    process.read_bytes = to_unsigned(values[1]);
                    has_read = true;
                } else if values[0] == b"write_bytes:" {
                    process.write_bytes = to_unsigned(values[1]);
                    has_write = true;
                }
            }
            process.io_available = has_read && has_write;

            // Identity is read once per program. A second stat read proves
            // the files above did not come from a process that reused the PID.
            let previous = self.previous_processes.get(&process.pid);
            let same_process =
                previous.is_some_and(|previous| previous.pid == process.pid && previous.start_ticks == process.start_ticks);
            // An exec keeps the PID and start time; the name it changes
            // tells the new program.
            match previous {
                Some(previous) if same_process && previous.name == process.name => {
                    process.executable = previous.executable.clone();
                    process.program = previous.program.clone();
                    process.command = previous.command.clone();
                    process.helper_type = previous.helper_type.clone();
                    process.display_name = previous.display_name.clone();
                    process.icon_name = previous.icon_name.clone();
                    process.scope_id = previous.scope_id.clone();
                    process.pss = previous.pss;
                    process.pss_time = previous.pss_time;
                    process.pss_available = previous.pss_available;
                    // The launcher moves a new process into its scope after
                    // starting it, so the first read can predate that; the
                    // second one settles.
                    process.scope_settled = true;
                    if !previous.scope_settled && process.uid == self.uid && !process.kernel_thread {
                        process.scope_id = ProcReader::scope_application(&read_file(&format!("{path}/cgroup")));
                    }
                }
                _ => {
                    ProcReader::read_identity(&path, &mut process);
                    if process.uid == self.uid && !process.kernel_thread {
                        process.scope_id = ProcReader::scope_application(&read_file(&format!("{path}/cgroup")));
                    }
                    let mut verified = ProcessRecord::default();
                    if !ProcReader::parse_process(&read_file(&format!("{path}/stat")), &mut verified, self.page_size)
                        || verified.start_ticks != process.start_ticks
                    {
                        continue;
                    }
                }
            }
            if same_process {
                let previous = &self.previous_processes[&process.pid];
                if total_delta > 0 {
                    process.cpu = (100.0 * counter_delta(process.cpu_ticks, previous.cpu_ticks) as f64
                        / total_delta as f64)
                        .min(100.0);
                }
                if previous.io_available && process.io_available {
                    process.read_rate = byte_rate(process.read_bytes, previous.read_bytes, elapsed);
                    process.write_rate = byte_rate(process.write_bytes, previous.write_bytes, elapsed);
                }
            }
            processes.insert(process.pid, process.clone());
            snapshot.processes.push(process);
        }
        snapshot.processes.sort_by_key(|process| process.pid);
        snapshot.metrics.process_count = snapshot.processes.len() as i32;

        // PSS counts shared pages once across processes. Only the user's
        // own processes can be read, and the kernel walks every page table
        // to report it, so it is refreshed every few seconds rather than
        // on every sample.
        for process in &mut snapshot.processes {
            if process.uid != self.uid || process.kernel_thread {
                process.pss_available = false;
                continue;
            }
            if !process.pss_available || now - process.pss_time >= 5_000_000_000 {
                process.pss_available = ProcReader::parse_pss(
                    &read_file(&format!("{}/{}/smaps_rollup", self.proc_root, process.pid)),
                    &mut process.pss,
                );
                process.pss_time = now;
                if let Some(retained) = processes.get_mut(&process.pid) {
                    retained.pss = process.pss;
                    retained.pss_time = process.pss_time;
                    retained.pss_available = process.pss_available;
                }
            }
            if process.pss_available {
                process.memory = process.pss;
            }
        }

        self.networks.sample(&mut snapshot.metrics, elapsed);
        self.disks.sample(&mut snapshot.metrics, elapsed);
        self.gpus.sample(&mut snapshot.metrics, &snapshot.processes, elapsed);

        self.previous_cpu = cpus;
        self.previous_processes = processes;
        self.previous_time = now;
        snapshot.baseline = !self.has_previous_sample;
        self.has_previous_sample = true;
        snapshot.available = true;
        snapshot
    }
}
