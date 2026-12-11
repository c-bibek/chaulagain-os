// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The monitor: samples the system on a thread at the chosen interval,
//! names processes after their desktop entries, groups them into
//! applications, keeps a minute of history, and ends processes.

use std::cell::{Cell, Ref, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use danphe_base::Signal;
use danphe_base::i18n::{format, tr, tr_noop};
use danphe_base::locale::Locale;
use danphe_base::thread_pool::{Job, run_in_thread};
use danphe_base::timer::Timer;

use crate::disk_reader::DiskReader;
use crate::fileutil::{file_name, read_file};
use crate::metrics::{Metrics, ProcessRecord, Volume};
use crate::preferences::Preferences;
use crate::proc_reader::{ProcReader, Snapshot};
use crate::process_list::ProcessList;

// Programs and application ids no process has named for this many samples
// are looked up again if they return; titles some programs set make the
// set unbounded.
const RETAINED_SAMPLES: u64 = 60;

/// A desktop entry as the monitor names processes after it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesktopApplication {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub no_display: bool,
    pub hidden: bool,
}

type Resolve = Box<dyn Fn(&str, &str) -> Option<DesktopApplication>>;
type ById = Box<dyn Fn(&str) -> Option<DesktopApplication>>;

/// Finds the desktop entries processes belong to.
#[derive(Default)]
pub struct ApplicationLookup {
    /// The entry of a program, by its file name and path, as a window of
    /// it would be.
    pub resolve: Option<Resolve>,
    pub by_id: Option<ById>,
}

/// A GPU's activity and temperature, as History keeps them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuHistory {
    pub id: String,
    pub percent: Vec<f64>,
    pub temperature: Vec<f64>,
}

/// The last minute of the system-wide measurements, one value per sample.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct History {
    /// Milliseconds since the monitor started.
    pub timestamps: Vec<i64>,
    pub cpu_percent: Vec<f64>,
    pub memory_percent: Vec<f64>,
    pub download: Vec<f64>,
    pub upload: Vec<f64>,
    pub disk_read: Vec<f64>,
    pub disk_write: Vec<f64>,
    /// One per GPU, in the order of Metrics::gpus.
    pub gpus: Vec<GpuHistory>,
}

#[derive(Clone, Default)]
struct Application {
    id: String,
    name: String,
    icon: String,
    // The sample that last named it.
    seen: u64,
}

struct Inner {
    lookup: ApplicationLookup,
    preferences: String,
    processes: ProcessList,
    applications: ProcessList,
    scope: Cell<i32>,
    application_ids: RefCell<HashMap<String, Application>>,
    programs: RefCell<HashMap<String, Application>>,
    samples: Cell<u64>,
    reader: Arc<Mutex<ProcReader>>,
    sample_job: RefCell<Job>,
    volume_job: RefCell<Job>,
    volumes: RefCell<Vec<Volume>>,
    timer: Timer,
    baseline_timer: Timer,
    metrics: RefCell<Metrics>,
    history: RefCell<History>,
    history_clock: Instant,
    error: RefCell<String>,
    ready: Cell<bool>,
    updated: Signal<()>,
    interval_changed: Signal<()>,
    scope_changed: Signal<()>,
}

/// The monitor. Cheap to clone; clones share it.
#[derive(Clone)]
pub struct Monitor(Rc<Inner>);

fn uid() -> u32 {
    // SAFETY: getuid cannot fail.
    unsafe { libc::getuid() }
}

fn own_pid() -> i32 {
    std::process::id() as i32
}

fn exited_text() -> String {
    tr("The process has already exited.")
}

fn error_text(error: i32) -> String {
    // SAFETY: strerror returns a string that stays valid until the next
    // call on this thread; it is copied at once.
    unsafe { std::ffi::CStr::from_ptr(libc::strerror(error)).to_string_lossy().into_owned() }
}

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

impl Monitor {
    /// Reads and writes its preferences in the file, when one is given;
    /// samples the system's /proc and /sys unless given a reader.
    pub fn new(lookup: ApplicationLookup, preferences: &str, reader: Option<ProcReader>) -> Monitor {
        let saved = if preferences.is_empty() { Preferences::default() } else { Preferences::load(preferences) };
        let reader = reader.unwrap_or_else(|| ProcReader::new("/proc", "/sys"));
        let inner = Rc::new(Inner {
            lookup,
            preferences: preferences.to_owned(),
            processes: ProcessList::new(),
            applications: ProcessList::new(),
            scope: Cell::new(saved.scope),
            application_ids: RefCell::new(HashMap::new()),
            programs: RefCell::new(HashMap::new()),
            samples: Cell::new(0),
            reader: Arc::new(Mutex::new(reader)),
            sample_job: RefCell::new(Job::default()),
            volume_job: RefCell::new(Job::default()),
            volumes: RefCell::new(Vec::new()),
            timer: Timer::new(),
            baseline_timer: Timer::new(),
            metrics: RefCell::new(Metrics { memory: ProcReader::parse_memory(b""), ..Metrics::default() }),
            history: RefCell::new(History::default()),
            history_clock: Instant::now(),
            error: RefCell::new(String::new()),
            ready: Cell::new(false),
            updated: Signal::new(),
            interval_changed: Signal::new(),
            scope_changed: Signal::new(),
        });
        inner.timer.set_interval(Duration::from_millis(saved.interval as u64));
        inner.processes.set_all_users(saved.scope == 2);
        inner.processes.set_sorting(&saved.sort_column, saved.sort_ascending);
        inner.applications.set_sorting(&saved.sort_column, saved.sort_ascending);

        let monitor = Monitor(inner);
        let weak = Rc::downgrade(&monitor.0);
        monitor.0.timer.set_on_timeout(move || {
            if let Some(inner) = weak.upgrade() {
                Monitor(inner).sample();
            }
        });
        monitor.0.baseline_timer.set_single_shot(true);
        let weak = Rc::downgrade(&monitor.0);
        monitor.0.baseline_timer.set_on_timeout(move || {
            if let Some(inner) = weak.upgrade() {
                Monitor(inner).sample();
            }
        });
        monitor.0.timer.start();
        monitor.sample();
        monitor
    }

    fn weak(&self) -> Weak<Inner> {
        Rc::downgrade(&self.0)
    }

    pub fn metrics(&self) -> Ref<'_, Metrics> {
        self.0.metrics.borrow()
    }

    pub fn history(&self) -> Ref<'_, History> {
        self.0.history.borrow()
    }

    pub fn processes(&self) -> &ProcessList {
        &self.0.processes
    }

    pub fn applications(&self) -> &ProcessList {
        &self.0.applications
    }

    /// Index of the process list's segment: applications, own processes,
    /// all processes.
    pub fn scope(&self) -> i32 {
        self.0.scope.get()
    }

    pub fn set_scope(&self, scope: i32) {
        let scope = scope.clamp(0, 2);
        if self.0.scope.get() == scope {
            return;
        }
        self.0.scope.set(scope);
        self.0.processes.set_all_users(scope == 2);
        self.save_preferences();
        self.0.scope_changed.fire();
    }

    pub fn ready(&self) -> bool {
        self.0.ready.get()
    }

    pub fn error(&self) -> String {
        self.0.error.borrow().clone()
    }

    /// Milliseconds: 1000, 2000 or 5000.
    pub fn interval(&self) -> i32 {
        self.0.timer.interval().as_millis() as i32
    }

    pub fn set_interval(&self, interval: i32) {
        if !matches!(interval, 1000 | 2000 | 5000) || interval == self.interval() {
            return;
        }
        self.0.timer.start_with(Duration::from_millis(interval as u64));
        self.save_preferences();
        self.0.interval_changed.fire();
        self.0.updated.fire();
    }

    pub fn history_duration(&self) -> i32 {
        60
    }

    /// After every published sample, and after the interval changed.
    pub fn updated(&self) -> &Signal<()> {
        &self.0.updated
    }

    pub fn interval_changed(&self) -> &Signal<()> {
        &self.0.interval_changed
    }

    pub fn scope_changed(&self) -> &Signal<()> {
        &self.0.scope_changed
    }

    fn sample(&self) {
        // A hung network mount blocks statfs; it must not stall the other
        // measurements.
        if !self.0.volume_job.borrow().is_pending() {
            let weak = self.weak();
            let job = run_in_thread(
                || DiskReader::volumes("/proc/self/mountinfo"),
                move |volumes| {
                    if let Some(inner) = weak.upgrade() {
                        *inner.volumes.borrow_mut() = volumes;
                    }
                },
            );
            *self.0.volume_job.borrow_mut() = job;
        }

        if self.0.sample_job.borrow().is_pending() {
            return;
        }
        let reader = self.0.reader.clone();
        let weak = self.weak();
        let job = run_in_thread(
            move || reader.lock().unwrap_or_else(|error| error.into_inner()).sample(),
            move |snapshot| {
                if let Some(inner) = weak.upgrade() {
                    Monitor(inner).accept_sample(snapshot);
                }
            },
        );
        *self.0.sample_job.borrow_mut() = job;
    }

    fn accept_sample(&self, snapshot: Snapshot) {
        if snapshot.baseline {
            // Rates need a previous sample; publish from the next one.
            self.0.baseline_timer.start_with(Duration::from_millis(250));
            return;
        }
        let timestamp = self.0.history_clock.elapsed().as_millis() as i64;
        self.publish(snapshot, timestamp);
    }

    /// Takes in a recorded sample as if it had just been read, at the
    /// timestamp (milliseconds since the monitor started): for tests and
    /// comparisons, which also stop the sampling first.
    pub fn replay(&self, snapshot: Snapshot, timestamp: i64) {
        if snapshot.baseline {
            return;
        }
        self.publish(snapshot, timestamp);
    }

    /// Stops sampling, for a monitor that is only given recorded samples.
    pub fn stop_sampling(&self) {
        self.0.timer.stop();
        self.0.baseline_timer.stop();
        self.0.sample_job.borrow_mut().cancel();
        self.0.volume_job.borrow_mut().cancel();
    }

    /// The mounted file systems the next sample lists, for recorded samples.
    pub fn set_volumes(&self, volumes: Vec<Volume>) {
        *self.0.volumes.borrow_mut() = volumes;
    }

    fn publish(&self, mut snapshot: Snapshot, timestamp: i64) {
        *self.0.error.borrow_mut() = snapshot.error.clone();
        if snapshot.available {
            self.0.ready.set(true);
            {
                let mut metrics = self.0.metrics.borrow_mut();
                *metrics = std::mem::take(&mut snapshot.metrics);
                metrics.volumes = self.0.volumes.borrow().clone();
            }
            self.0.samples.set(self.0.samples.get() + 1);
            for process in &mut snapshot.processes {
                self.identify(process);
            }
            let applications = self.group_applications(&snapshot.processes);
            self.0.applications.apply(applications);
            let samples = self.0.samples.get();
            let fresh = |entry: &Application| samples - entry.seen <= RETAINED_SAMPLES;
            self.0.programs.borrow_mut().retain(|_, entry| fresh(entry));
            self.0.application_ids.borrow_mut().retain(|_, entry| fresh(entry));
            self.0.processes.apply(snapshot.processes);
            self.record_history(timestamp);
        }
        self.0.updated.fire();
    }

    fn record_history(&self, timestamp: i64) {
        let metrics = self.0.metrics.borrow();
        let mut guard = self.0.history.borrow_mut();
        let history = &mut *guard;
        history.timestamps.push(timestamp);
        history.cpu_percent.push(metrics.cpu_percent);
        history.memory_percent.push(metrics.memory.percent);
        history.download.push(metrics.download);
        history.upload.push(metrics.upload);
        history.disk_read.push(metrics.disk_read);
        history.disk_write.push(metrics.disk_write);
        // A GPU listed later starts with an idle past.
        let length = history.timestamps.len();
        let mut gpus = Vec::new();
        for gpu in &metrics.gpus {
            let known = history.gpus.iter().position(|series| series.id == gpu.id);
            let mut series = match known {
                Some(index) => std::mem::take(&mut history.gpus[index]),
                None => GpuHistory::default(),
            };
            series.id = gpu.id.clone();
            series.percent.resize(length - 1, 0.0);
            series.temperature.resize(length - 1, 0.0);
            series.percent.push(f64::from(gpu.busy));
            series.temperature.push(gpu.temperature.max(0.0));
            gpus.push(series);
        }
        history.gpus = gpus;

        // Retain the sample before the visible window to interpolate its
        // left edge.
        let cutoff = timestamp - i64::from(self.history_duration()) * 1000;
        while history.timestamps.len() > 2 && history.timestamps[1] < cutoff {
            for series in [
                &mut history.cpu_percent,
                &mut history.memory_percent,
                &mut history.download,
                &mut history.upload,
                &mut history.disk_read,
                &mut history.disk_write,
            ] {
                series.remove(0);
            }
            for gpu in &mut history.gpus {
                gpu.percent.remove(0);
                gpu.temperature.remove(0);
            }
            history.timestamps.remove(0);
        }
    }

    /// Desktop entries changed: processes are named again.
    pub fn applications_changed(&self) {
        self.0.programs.borrow_mut().clear();
        self.0.application_ids.borrow_mut().clear();
    }

    fn describe_entry(entry: Option<DesktopApplication>) -> Application {
        // Hidden entries (portals, handlers) are no application, and their
        // names ("Portal") would disguise the process behind them.
        match entry {
            Some(entry) if !entry.no_display && !entry.hidden => {
                Application { id: entry.id, name: entry.name, icon: entry.icon, seen: 0 }
            }
            _ => Application::default(),
        }
    }

    fn identify(&self, process: &mut ProcessRecord) {
        if process.program.is_empty() {
            return;
        }

        let application = {
            let mut programs = self.0.programs.borrow_mut();
            if !programs.contains_key(&process.program) {
                // A process has no app id; its own name stands in for one,
                // so the application's entry outranks web apps or
                // shortcuts launching it.
                let name = file_name(&process.program);
                let entry = self.0.lookup.resolve.as_ref().and_then(|resolve| resolve(name, &process.program));
                programs.insert(process.program.clone(), Monitor::describe_entry(entry));
            }
            let application = programs.get_mut(&process.program).expect("just added");
            application.seen = self.0.samples.get();
            application.clone()
        };
        process.app_id = application.id;
        if !application.name.is_empty() {
            process.display_name = application.name;
        }
        if !application.icon.is_empty() {
            process.icon_name = application.icon;
        }
        if !process.helper_type.is_empty() {
            // TRANSLATORS: a browser's helper process, such as "Browser (Renderer)".
            process.display_name = format(
                &tr("{name} ({helper})"),
                &[("name", &process.display_name), ("helper", &ProcReader::helper_name(&process.helper_type))],
            );
        }
    }

    fn group_applications(&self, processes: &[ProcessRecord]) -> Vec<ProcessRecord> {
        let uid = uid();
        let rows: HashMap<i32, usize> =
            processes.iter().enumerate().rev().map(|(index, process)| (process.pid, index)).collect();
        let row = |pid: i32| rows.get(&pid).copied();

        // A process with a desktop entry of its own is that application;
        // one without joins its nearest such ancestor, then the application
        // cgroup a launcher put it in. A browser started from a terminal
        // stays apart.
        let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for (i, process) in processes.iter().enumerate() {
            if process.uid != uid || process.kernel_thread {
                continue;
            }

            let mut id = process.app_id.clone();
            let mut ancestor = row(process.parent_pid);
            let mut depth = 0;
            while id.is_empty() && depth < 64 {
                let Some(index) = ancestor else { break };
                let parent = &processes[index];
                if parent.uid != uid || parent.pid <= 1 {
                    break;
                }
                id = parent.app_id.clone();
                ancestor = row(parent.parent_pid);
                depth += 1;
            }
            if id.is_empty() && !process.scope_id.is_empty() {
                let mut ids = self.0.application_ids.borrow_mut();
                if !ids.contains_key(&process.scope_id) {
                    let entry = self.0.lookup.by_id.as_ref().and_then(|by_id| by_id(&process.scope_id));
                    ids.insert(process.scope_id.clone(), Monitor::describe_entry(entry));
                }
                let scope = ids.get_mut(&process.scope_id).expect("just added");
                scope.seen = self.0.samples.get();
                id = scope.id.clone();
            }
            if id.is_empty() {
                continue;
            }
            let group = groups.entry(id.clone()).or_default();
            if group.is_empty() {
                order.push(id);
            }
            group.push(i);
        }

        let mut applications = Vec::new();
        for id in &order {
            let indexes = &groups[id];
            let pids: HashSet<i32> = indexes.iter().map(|&index| processes[index].pid).collect();

            // The oldest process the application started itself stands for it.
            let mut main: Option<&ProcessRecord> = None;
            for &index in indexes {
                let process = &processes[index];
                if pids.contains(&process.parent_pid) {
                    continue;
                }
                let own = process.app_id == *id;
                let main_own = main.is_some_and(|main| main.app_id == *id);
                if main.is_none()
                    || (own && !main_own)
                    || (own == main_own && process.start_ticks < main.map_or(0, |main| main.start_ticks))
                {
                    main = Some(process);
                }
            }
            // Reused pids can make every process the parent of another;
            // take the oldest.
            if main.is_none() {
                for &index in indexes {
                    let process = &processes[index];
                    if main.is_none_or(|main| process.start_ticks < main.start_ticks) {
                        main = Some(process);
                    }
                }
            }
            let main = main.expect("a group has a process");

            let application = {
                let mut ids = self.0.application_ids.borrow_mut();
                if !ids.contains_key(id) {
                    let entry = self.0.lookup.by_id.as_ref().and_then(|by_id| by_id(id));
                    let application = match entry {
                        Some(entry) => Application { id: entry.id, name: entry.name, icon: entry.icon, seen: 0 },
                        None => Application {
                            id: id.clone(),
                            name: main.display_name.clone(),
                            icon: main.icon_name.clone(),
                            seen: 0,
                        },
                    };
                    ids.insert(id.clone(), application);
                }
                let application = ids.get_mut(id).expect("just added");
                application.seen = self.0.samples.get();
                application.clone()
            };

            let mut group = main.clone();
            group.app_id = id.clone();
            group.display_name =
                if application.name.is_empty() { main.display_name.clone() } else { application.name };
            group.icon_name = if application.icon.is_empty() { main.icon_name.clone() } else { application.icon };
            group.cpu = 0.0;
            group.memory = 0;
            group.read_rate = 0.0;
            group.write_rate = 0.0;
            group.threads = 0;
            group.io_available = false;
            group.members.clear();
            for &index in indexes {
                let process = &processes[index];
                group.cpu += process.cpu;
                group.memory = group.memory.wrapping_add(process.memory);
                group.threads = group.threads.wrapping_add(process.threads);
                if process.io_available {
                    group.io_available = true;
                    group.read_rate += process.read_rate;
                    group.write_rate += process.write_rate;
                }
                group.members.push(process.clone());
            }
            group.cpu = group.cpu.min(100.0);
            applications.push(group);
        }

        applications.sort_by_key(|application| application.pid);
        applications
    }

    /// Whether the person may end the process, or every process of the
    /// application.
    pub fn can_manage(process: &ProcessRecord) -> bool {
        if process.members.is_empty() {
            return process.uid == uid() && process.pid > 1 && process.pid != own_pid();
        }
        process.members.iter().all(Monitor::can_manage)
    }

    /// The process, while it is the one that started then.
    pub fn process(&self, pid: i32, start_ticks: u64) -> Option<Rc<ProcessRecord>> {
        self.0.processes.find(pid).filter(|record| record.start_ticks == start_ticks)
    }

    /// The application led by the process, while it is the one that started then.
    pub fn application(&self, pid: i32, start_ticks: u64) -> Option<Rc<ProcessRecord>> {
        self.0.applications.find(pid).filter(|record| record.start_ticks == start_ticks)
    }

    /// An error message, or empty once the signal went out.
    pub fn end_application(&self, pid: i32, start_ticks: u64, force: bool) -> String {
        let Some(record) = self.application(pid, start_ticks) else {
            return tr("The application has already quit.");
        };
        if !Monitor::can_manage(&record) {
            return tr("This application cannot be quit here.");
        }

        // Asking only the processes the application started lets it close
        // its own children; forcing it stops every one of them.
        let pids: HashSet<i32> = record.members.iter().map(|member| member.pid).collect();
        let mut error = String::new();
        let mut signalled = false;
        for member in &record.members {
            if !force && pids.contains(&member.parent_pid) {
                continue;
            }
            let result = Monitor::signal_process(member.pid, member.start_ticks, force);
            if result.is_empty() {
                signalled = true;
            } else if result != exited_text() && error.is_empty() {
                error = result;
            }
        }
        if !error.is_empty() {
            return error;
        }
        if !signalled {
            return tr("The application has already quit.");
        }
        self.sample();
        String::new()
    }

    pub fn end_process(&self, pid: i32, start_ticks: u64, force: bool) -> String {
        let result = Monitor::signal_process(pid, start_ticks, force);
        if result.is_empty() {
            self.sample();
        }
        result
    }

    /// Sends SIGTERM, or SIGKILL when forced, to the process while it is
    /// the one that started then; an error message, or empty.
    pub fn signal_process(pid: i32, start_ticks: u64, force: bool) -> String {
        if pid <= 1 || pid == own_pid() {
            return tr("This process cannot be ended here.");
        }

        // A pidfd binds the signal to this process even if its PID is reused.
        // SAFETY: pidfd_open takes a PID and flags and returns a descriptor
        // we own, or -1.
        let descriptor = unsafe { libc::syscall(libc::SYS_pidfd_open, libc::c_long::from(pid), 0 as libc::c_long) } as i32;
        if descriptor < 0 {
            let error = errno();
            return if error == libc::ESRCH {
                exited_text()
            } else {
                format(&tr("Unable to open the process: {error}"), &[("error", &error_text(error))])
            };
        }

        let mut record = ProcessRecord::default();
        let mut error = String::new();
        if !ProcReader::parse_process(&read_file(&format!("/proc/{pid}/stat")), &mut record, 1)
            || record.start_ticks != start_ticks
        {
            error = exited_text();
        } else {
            let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
            // SAFETY: the descriptor is ours; no siginfo, no flags.
            let sent = unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    libc::c_long::from(descriptor),
                    libc::c_long::from(signal),
                    std::ptr::null::<libc::siginfo_t>(),
                    0 as libc::c_long,
                )
            };
            if sent != 0 {
                let failure = errno();
                error = if failure == libc::ESRCH {
                    exited_text()
                } else if failure == libc::EPERM {
                    tr("You can only end your own processes.")
                } else {
                    format(&tr("Unable to end the process: {error}"), &[("error", &error_text(failure))])
                };
            }
        }
        // SAFETY: closing the descriptor we own.
        unsafe { libc::close(descriptor) };
        error
    }

    pub fn sort_by(&self, column: &str) {
        self.0.processes.sort_by(column);
        self.0.applications.sort_by(column);
        self.save_preferences();
    }

    fn save_preferences(&self) {
        if self.0.preferences.is_empty() {
            return;
        }
        Preferences {
            interval: self.interval(),
            scope: self.0.scope.get(),
            sort_column: self.0.processes.sort_column(),
            sort_ascending: self.0.processes.ascending(),
        }
        .save(&self.0.preferences);
    }

    pub fn format_bytes(bytes: f64) -> String {
        const UNITS: [&str; 5] = [tr_noop("B"), tr_noop("KiB"), tr_noop("MiB"), tr_noop("GiB"), tr_noop("TiB")];
        let mut unit = 0;
        let mut bytes = bytes.max(0.0);
        while bytes >= 1024.0 && unit < 4 {
            bytes /= 1024.0;
            unit += 1;
        }
        // TRANSLATORS: a size, such as "1.5 MiB".
        format(
            &tr("{value} {unit}"),
            &[
                ("value", &Locale::system().to_string_double(bytes, if unit == 0 { 0 } else { 1 })),
                ("unit", &tr(UNITS[unit])),
            ],
        )
    }

    pub fn format_rate(bytes: f64) -> String {
        format(&tr("{size}/s"), &[("size", &Monitor::format_bytes(bytes))])
    }

    pub fn format_percent(percent: f64) -> String {
        Locale::system().to_string_double(percent, 1) + "%"
    }

    pub fn format_temperature(celsius: f64) -> String {
        Locale::system().to_string_double(celsius, 0) + " °C"
    }

    pub fn format_power(watts: f64) -> String {
        Locale::system().to_string_double(watts, 1) + " W"
    }

    /// Abbreviated to its two largest units, such as "2 h 5 min".
    pub fn format_duration(seconds: i64) -> String {
        let seconds = seconds.max(0);
        let days = (seconds / 86400).to_string();
        let hours = (seconds / 3600 % 24).to_string();
        let minutes = (seconds / 60 % 60).to_string();
        if seconds >= 86400 {
            // TRANSLATORS: days and hours, such as "3 d 4 h".
            return format(&tr("{days} d {hours} h"), &[("days", &days), ("hours", &hours)]);
        }
        if seconds >= 3600 {
            // TRANSLATORS: hours and minutes, such as "2 h 5 min".
            return format(&tr("{hours} h {minutes} min"), &[("hours", &hours), ("minutes", &minutes)]);
        }
        if seconds >= 60 {
            return format(&tr("{minutes} min"), &[("minutes", &minutes)]);
        }
        format(&tr("{seconds} s"), &[("seconds", &seconds.to_string())])
    }
}
