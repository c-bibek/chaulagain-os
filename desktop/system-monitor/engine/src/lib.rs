// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What the Danphe System Monitor measures, apart from its window: CPU,
//! memory, disks, network and GPUs from /proc and /sys, every process
//! named after its desktop entry and grouped into applications, a minute
//! of history, and ending processes.
//!
//! - [`ProcReader`]: one sample of the system, from roots tests can point
//!   at a recorded tree.
//! - [`Monitor`]: samples on a thread at the chosen interval and keeps
//!   what the window shows.
//! - [`ProcessList`]: the processes or applications shown, filtered and sorted.

pub mod disk_reader;
pub mod fileutil;
pub mod gpu_reader;
pub mod metrics;
pub mod monitor;
pub mod network_reader;
pub mod nvml_reader;
pub mod preferences;
pub mod proc_reader;
pub mod process_list;
pub mod textutil;

pub use disk_reader::DiskReader;
pub use gpu_reader::{DrmClient, DrmClients, DrmEngine, GpuReader};
pub use metrics::{Disk, Gpu, MemoryMetrics, Metrics, NetworkInterface, ProcessRecord, Processor, Volume};
pub use monitor::{ApplicationLookup, DesktopApplication, GpuHistory, History, Monitor};
pub use nvml_reader::{NvmlLoader, NvmlReader, NvmlSymbols};
pub use preferences::Preferences;
pub use proc_reader::{CpuCounters, ProcReader, ProcessExtras, Snapshot};
pub use process_list::ProcessList;
