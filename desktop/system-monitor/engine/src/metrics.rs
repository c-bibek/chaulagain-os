// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The system-wide measurements of one sample, and one process.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryMetrics {
    pub total: u64,
    pub used: u64,
    pub available: u64,
    pub cache: u64,
    pub percent: f64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub swap_percent: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetworkInterface {
    pub name: String,
    pub state: String,
    pub address: String,
    pub download: f64,
    pub upload: f64,
    pub received: u64,
    pub sent: u64,
    pub physical: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Disk {
    pub name: String,
    pub model: String,
    pub read: f64,
    pub write: f64,
    pub size: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Volume {
    pub mount: String,
    pub device: String,
    pub kind: String,
    pub total: u64,
    pub available: u64,
    pub used: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gpu {
    /// The card's DRM name, such as "card1", which stays while the card is there.
    pub id: String,
    pub name: String,
    pub driver: String,
    pub active: bool,
    pub has_busy: bool,
    pub busy: i32,
    pub has_temperature: bool,
    /// Celsius; -1 when unknown.
    pub temperature: f64,
    /// Clocks in MHz.
    pub has_frequency: bool,
    pub frequency: f64,
    pub has_memory_frequency: bool,
    pub memory_frequency: f64,
    pub has_vram: bool,
    pub vram_used: u64,
    pub vram_total: u64,
    pub has_encoder: bool,
    pub encoder: i32,
    pub has_decoder: bool,
    pub decoder: i32,
    /// Watts.
    pub has_power: bool,
    pub power: f64,
}

impl Default for Gpu {
    fn default() -> Self {
        Gpu {
            id: String::new(),
            name: String::new(),
            driver: String::new(),
            active: false,
            has_busy: false,
            busy: 0,
            has_temperature: false,
            temperature: -1.0,
            has_frequency: false,
            frequency: 0.0,
            has_memory_frequency: false,
            memory_frequency: 0.0,
            has_vram: false,
            vram_used: 0,
            vram_total: 0,
            has_encoder: false,
            encoder: 0,
            has_decoder: false,
            decoder: 0,
            has_power: false,
            power: 0.0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Processor {
    /// The kernel's number, which skips offline processors.
    pub number: i32,
    pub usage: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metrics {
    pub memory: MemoryMetrics,

    pub cpu_percent: f64,
    pub cores: Vec<Processor>,
    pub cpu_name: String,
    pub process_count: i32,

    pub download: f64,
    pub upload: f64,
    pub received: u64,
    pub sent: u64,
    pub interfaces: Vec<NetworkInterface>,

    pub disk_read: f64,
    pub disk_write: f64,
    pub disks: Vec<Disk>,
    pub volumes: Vec<Volume>,

    pub gpus: Vec<Gpu>,
    pub gpu_available: bool,
    pub gpu_name: String,
    pub gpu_has_busy: bool,
    pub gpu_has_temperature: bool,
    pub gpu_percent: f64,
    pub gpu_temperature: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProcessRecord {
    pub pid: i32,
    pub parent_pid: i32,
    pub uid: u32,
    pub name: String,
    pub display_name: String,
    pub icon_name: String,
    pub user: String,
    pub command: String,
    pub executable: String,
    pub program: String,
    pub scope_id: String,
    /// A multi-process browser's helper type, such as renderer; empty for
    /// other processes.
    pub helper_type: String,
    pub app_id: String,
    pub state: String,
    pub threads: i32,
    pub nice: i32,
    pub start_ticks: u64,
    pub cpu_ticks: u64,
    pub rss: u64,
    /// PSS when it could be read, resident memory otherwise.
    pub memory: u64,
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub pss: u64,
    pub pss_time: i64,
    pub pss_available: bool,
    pub io_available: bool,
    pub kernel_thread: bool,
    pub scope_settled: bool,
    pub cpu: f64,
    pub read_rate: f64,
    pub write_rate: f64,
    /// Set on application groups only: every process the application owns.
    pub members: Vec<ProcessRecord>,
}
