// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The graphics cards: their activity, temperature, clocks, video memory
//! and power from sysfs; from the DRM clients' fdinfo where a card has no
//! activity counter; from the NVIDIA library for that driver's cards.

use std::collections::{BTreeMap, HashMap};

use crate::fileutil::{
    counter_delta, directory_entries, file_exists, file_name_bytes, parse_signed, parse_unsigned, read_file, split,
    split_fields, sym_link_target, to_unsigned, trimmed, valid_utf8,
};
use crate::metrics::{Gpu, Metrics, ProcessRecord};
use crate::nvml_reader::{NvmlLoader, NvmlReader};

/// One engine of a DRM client's fdinfo: busy time in nanoseconds, or busy
/// and total GPU cycles where the driver counts those instead.
#[derive(Clone, Debug, PartialEq)]
pub struct DrmEngine {
    pub busy_time: u64,
    pub cycles: u64,
    pub total_cycles: u64,
    pub capacity: i32,
    pub has_time: bool,
    pub has_cycles: bool,
}

impl Default for DrmEngine {
    fn default() -> Self {
        DrmEngine { busy_time: 0, cycles: 0, total_cycles: 0, capacity: 1, has_time: false, has_cycles: false }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DrmClient {
    pub id: String,
    pub engines: BTreeMap<String, DrmEngine>,
}

pub type DrmClients = HashMap<String, DrmClient>;

#[derive(Copy, Clone, PartialEq, Eq)]
enum Nvml {
    // Not an NVIDIA card, or the library does not know it.
    None,
    // Not read yet: the card has been suspended since it was found.
    Unknown,
    Known,
}

struct Card {
    id: String,
    device: String,
    hwmon: String,
    name: String,
    driver: String,
    pci_slot: String,
    // power1_average or power1_input, in microwatts.
    power_file: String,
    nodes: Vec<String>,
    clients: DrmClients,
    primary: bool,
    has_busy: bool,
    has_client_busy: bool,
    has_temperature: bool,
    has_frequency: bool,
    has_memory_frequency: bool,
    has_vram: bool,
    nvml: Nvml,
    // What the library reported last, whose has-flags stay while the card
    // is suspended.
    nvml_sample: Gpu,
}

// The DRM descriptors a process held when they were last listed.
#[derive(Clone, Default)]
struct Descriptors {
    start_ticks: u64,
    nodes: Vec<(String, usize)>,
}

pub struct GpuReader {
    proc_root: String,
    sys_root: String,
    uid: u32,
    cards: Vec<Card>,
    nvml: NvmlReader,
    node_owners: HashMap<Vec<u8>, usize>,
    descriptors: HashMap<i32, Descriptors>,
    samples: u64,
    scanned: bool,
}

fn is_directory(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

// Subdirectories, by name.
fn subdirectories(path: &str) -> Vec<String> {
    let mut names: Vec<String> =
        directory_entries(path).into_iter().filter(|name| is_directory(&format!("{path}/{name}"))).collect();
    names.sort();
    names
}

fn is_card(name: &str) -> bool {
    name.len() > 4 && name.starts_with("card") && name[4..].bytes().all(|c| c.is_ascii_digit())
}

impl GpuReader {
    pub fn new(proc_root: &str, sys_root: &str, nvml: Option<NvmlLoader>) -> GpuReader {
        GpuReader {
            proc_root: proc_root.to_owned(),
            sys_root: sys_root.to_owned(),
            // SAFETY: getuid cannot fail.
            uid: unsafe { libc::getuid() },
            cards: Vec::new(),
            nvml: NvmlReader::new(nvml),
            node_owners: HashMap::new(),
            descriptors: HashMap::new(),
            samples: 0,
            scanned: false,
        }
    }

    fn scan(&mut self) {
        self.scanned = true;
        let drm = format!("{}/class/drm", self.sys_root);
        for entry in subdirectories(&drm) {
            if !is_card(&entry) {
                continue;
            }
            let device = format!("{drm}/{entry}/device");
            let monitors = subdirectories(&format!("{device}/hwmon"));
            let hwmon = monitors.first().map(|first| format!("{device}/hwmon/{first}")).unwrap_or_default();
            let mut card = Card {
                id: entry.clone(),
                has_busy: file_exists(&format!("{device}/gpu_busy_percent")),
                has_temperature: false,
                has_frequency: false,
                has_memory_frequency: false,
                power_file: String::new(),
                has_vram: file_exists(&format!("{device}/mem_info_vram_total")),
                hwmon,
                device,
                name: String::new(),
                driver: String::new(),
                pci_slot: String::new(),
                nodes: Vec::new(),
                clients: DrmClients::new(),
                primary: false,
                has_client_busy: false,
                nvml: Nvml::None,
                nvml_sample: Gpu::default(),
            };
            if !card.hwmon.is_empty() {
                card.has_temperature = file_exists(&format!("{}/temp1_input", card.hwmon));
                card.has_frequency = file_exists(&format!("{}/freq1_input", card.hwmon));
                card.has_memory_frequency = file_exists(&format!("{}/freq2_input", card.hwmon));
                for power in ["/power1_average", "/power1_input"] {
                    if file_exists(&format!("{}{power}", card.hwmon)) {
                        card.power_file = format!("{}{power}", card.hwmon);
                        break;
                    }
                }
            }
            for node in subdirectories(&format!("{}/drm", card.device)) {
                if node.starts_with("card") || node.starts_with("renderD") {
                    card.nodes.push(node);
                }
            }
            if !card.has_busy && !card.has_temperature && card.nodes.is_empty() {
                continue;
            }

            let mut driver = String::new();
            let uevent = read_file(&format!("{}/uevent", card.device));
            for line in split(&uevent, b'\n') {
                if let Some(slot) = line.strip_prefix(b"PCI_SLOT_NAME=") {
                    card.pci_slot = String::from_utf8_lossy(slot).into_owned();
                } else if let Some(name) = line.strip_prefix(b"DRIVER=") {
                    driver = valid_utf8(name);
                }
            }
            card.primary = trimmed(&read_file(&format!("{}/boot_vga", card.device))) == b"1";
            card.driver = valid_utf8(file_name_bytes(&sym_link_target(&format!("{}/driver", card.device))));
            if card.driver.is_empty() {
                card.driver = driver;
            }
            if card.driver == "nvidia" {
                card.nvml = Nvml::Unknown;
            }
            card.name = valid_utf8(trimmed(&read_file(&format!("{}/product_name", card.device))));
            if card.name.is_empty() {
                card.name = GpuReader::pci_name(
                    trimmed(&read_file(&format!("{}/vendor", card.device))),
                    trimmed(&read_file(&format!("{}/device", card.device))),
                );
            }
            if card.name.is_empty() {
                card.name = if card.driver.is_empty() { entry.clone() } else { card.driver.clone() };
            }
            self.cards.push(card);
        }
        // The boot display's card first, the others in their order.
        self.cards.sort_by_key(|card| !card.primary);
        for (index, card) in self.cards.iter().enumerate() {
            if card.has_busy {
                continue;
            }
            for node in &card.nodes {
                self.node_owners.entry(format!("/dev/dri/{node}").into_bytes()).or_insert(index);
            }
        }
    }

    // The card's name in the PCI id database, from its vendor and device ids.
    fn pci_name(vendor: &[u8], device: &[u8]) -> String {
        let lower = |text: &[u8]| -> Vec<u8> {
            text.strip_prefix(b"0x").unwrap_or(text).iter().map(u8::to_ascii_lowercase).collect()
        };
        let vendor_id = lower(vendor);
        let device_id = lower(device);
        if vendor_id.len() != 4 || device_id.len() != 4 {
            return String::new();
        }
        let mut vendor_prefix = vendor_id.clone();
        vendor_prefix.extend_from_slice(b"  ");
        let mut device_prefix = b"\t".to_vec();
        device_prefix.extend_from_slice(&device_id);
        device_prefix.extend_from_slice(b"  ");
        for path in ["/usr/share/misc/pci.ids", "/usr/share/hwdata/pci.ids"] {
            let ids = read_file(path);
            if ids.is_empty() {
                continue;
            }
            let mut in_vendor = false;
            for line in split(&ids, b'\n') {
                if line.is_empty() || line[0] == b'#' {
                    continue;
                }
                if line[0] != b'\t' {
                    if in_vendor {
                        return String::new();
                    }
                    in_vendor = line.starts_with(&vendor_prefix);
                } else if in_vendor && line.starts_with(&device_prefix) {
                    return valid_utf8(trimmed(&line[7..]));
                }
            }
            return String::new();
        }
        String::new()
    }

    pub fn parse_drm_fdinfo(contents: &[u8]) -> DrmClient {
        let mut client = DrmClient::default();
        let mut capacities: BTreeMap<String, i32> = BTreeMap::new();
        for line in split(contents, b'\n') {
            let Some(colon) = line.iter().position(|&c| c == b':') else { continue };
            let key = String::from_utf8_lossy(&line[..colon]).into_owned();
            let values = split_fields(&line[colon + 1..]);
            let value: &[u8] = values.first().copied().unwrap_or(b"");
            if key == "drm-client-id" {
                client.id = String::from_utf8_lossy(value).into_owned();
                continue;
            }
            let Some(number) = parse_unsigned(value) else { continue };
            if let Some(name) = key.strip_prefix("drm-engine-capacity-") {
                capacities.insert(name.to_owned(), (number as i32).max(1));
            } else if let Some(name) = key.strip_prefix("drm-engine-") {
                let engine = client.engines.entry(name.to_owned()).or_default();
                engine.busy_time = number;
                engine.has_time = true;
            } else if let Some(name) = key.strip_prefix("drm-total-cycles-") {
                client.engines.entry(name.to_owned()).or_default().total_cycles = number;
            } else if let Some(name) = key.strip_prefix("drm-cycles-") {
                let engine = client.engines.entry(name.to_owned()).or_default();
                engine.cycles = number;
                engine.has_cycles = true;
            }
        }
        for (name, engine) in client.engines.iter_mut() {
            engine.capacity = capacities.get(name).copied().unwrap_or(1);
        }
        client
    }

    /// The share of the interval the busiest engine worked, in percent.
    pub fn drm_busy(current: &DrmClients, previous: &DrmClients, elapsed_time: f64) -> f64 {
        let mut loads: BTreeMap<String, f64> = BTreeMap::new();
        let mut capacities: BTreeMap<String, i32> = BTreeMap::new();
        for (key, client) in current {
            // A new client's counters include work done before the interval.
            let Some(earlier) = previous.get(key) else { continue };
            for (name, engine) in &client.engines {
                let before = earlier.engines.get(name).cloned().unwrap_or_default();
                let mut load = 0.0;
                if engine.has_cycles && before.has_cycles && engine.total_cycles > before.total_cycles {
                    load = counter_delta(engine.cycles, before.cycles) as f64
                        / (engine.total_cycles - before.total_cycles) as f64;
                } else if engine.has_time && before.has_time && elapsed_time > 0.0 {
                    load = counter_delta(engine.busy_time, before.busy_time) as f64 / elapsed_time;
                }
                *loads.entry(name.clone()).or_insert(0.0) += load;
                let capacity = capacities.get(name).copied().unwrap_or(1);
                capacities.insert(name.clone(), capacity.max(engine.capacity));
            }
        }

        // The busiest engine sets the GPU's activity.
        let mut busy: f64 = 0.0;
        for (name, load) in &loads {
            busy = busy.max(load / f64::from(capacities[name]));
        }
        (100.0 * busy).clamp(0.0, 100.0)
    }

    fn drm_descriptors(&self, path: &str) -> Vec<(String, usize)> {
        use std::os::unix::ffi::OsStrExt;
        let mut nodes = Vec::new();
        let Ok(entries) = std::fs::read_dir(format!("{path}/fd")) else { return nodes };
        for entry in entries.filter_map(Result::ok) {
            let Ok(target) = std::fs::read_link(entry.path()) else { continue };
            let target = target.as_os_str().as_bytes();
            if target.is_empty() || target.len() >= 256 {
                continue;
            }
            if let Some(&card) = self.node_owners.get(target) {
                nodes.push((entry.file_name().to_string_lossy().into_owned(), card));
            }
        }
        nodes
    }

    fn drm_clients(&mut self, processes: &[ProcessRecord], wanted: &[bool]) -> Vec<DrmClients> {
        let mut clients = vec![DrmClients::new(); self.cards.len()];
        if !wanted.contains(&true) {
            return clients;
        }

        self.samples += 1;
        let mut listed = HashMap::new();
        for process in processes {
            // Another user's descriptors cannot be inspected.
            if process.uid != self.uid || process.kernel_thread {
                continue;
            }

            // Listing descriptors costs about 10 µs each, so a process's
            // are listed when it appears and every fifth sample after,
            // spread across processes.
            let path = format!("{}/{}", self.proc_root, process.pid);
            let mut descriptors = self.descriptors.get(&process.pid).cloned().unwrap_or_default();
            if descriptors.start_ticks != process.start_ticks
                || self.samples.wrapping_add(process.pid as u64) % 5 == 0
            {
                descriptors = Descriptors { start_ticks: process.start_ticks, nodes: self.drm_descriptors(&path) };
            }

            for (descriptor, card) in &descriptors.nodes {
                if !wanted[*card] {
                    continue;
                }
                // A closed descriptor's number may now name another file,
                // which has no DRM fdinfo.
                let client = GpuReader::parse_drm_fdinfo(&read_file(&format!("{path}/fdinfo/{descriptor}")));
                if client.engines.is_empty() {
                    continue;
                }
                // Descriptors shared through fork or dup belong to one client.
                let key =
                    if client.id.is_empty() { format!("{}:{descriptor}", process.pid) } else { client.id.clone() };
                clients[*card].insert(key, client);
            }
            listed.insert(process.pid, descriptors);
        }
        self.descriptors = listed;
        clients
    }

    // An NVIDIA card as the library reported it; a suspended card is not read.
    fn nvml_gpu(card: &Card, active: bool) -> Gpu {
        let mut gpu = card.nvml_sample.clone();
        gpu.id = card.id.clone();
        gpu.name = card.name.clone();
        gpu.driver = card.driver.clone();
        gpu.active = active;
        // The library reports activity for every card; the rest is known
        // once the card was read.
        if card.nvml == Nvml::Unknown {
            gpu.has_busy = true;
        }
        if !active {
            gpu.busy = 0;
            gpu.temperature = -1.0;
            gpu.frequency = 0.0;
            gpu.memory_frequency = 0.0;
            gpu.vram_used = 0;
            gpu.vram_total = 0;
            gpu.encoder = 0;
            gpu.decoder = 0;
            gpu.power = 0.0;
        }
        gpu
    }

    pub fn sample(&mut self, metrics: &mut Metrics, processes: &[ProcessRecord], elapsed: f64) {
        if !self.scanned {
            self.scan();
        }

        // Reading a runtime-suspended GPU's counters would wake it up.
        let mut active = vec![false; self.cards.len()];
        let mut client_counted = vec![false; self.cards.len()];
        for index in 0..self.cards.len() {
            let card = &mut self.cards[index];
            active[index] = trimmed(&read_file(&format!("{}/power/runtime_status", card.device))) != b"suspended";
            if card.nvml != Nvml::None && active[index] {
                let mut sample = Gpu::default();
                if self.nvml.sample(&card.pci_slot, &mut sample) {
                    card.nvml = Nvml::Known;
                    if !sample.name.is_empty() {
                        card.name = sample.name.clone();
                    }
                    card.nvml_sample = sample;
                } else {
                    card.nvml = Nvml::None;
                }
            }
            if card.nvml == Nvml::Unknown && self.nvml.failed() {
                card.nvml = Nvml::None;
            }
            client_counted[index] = active[index] && !card.has_busy && !card.nodes.is_empty() && card.nvml == Nvml::None;
        }
        let mut clients = self.drm_clients(processes, &client_counted);

        let mut gpus = Vec::new();
        for index in 0..self.cards.len() {
            let card = &mut self.cards[index];
            if card.nvml != Nvml::None {
                gpus.push(GpuReader::nvml_gpu(card, active[index]));
                continue;
            }

            let mut busy = 0;
            // Without a device-wide counter, activity sums the busy time
            // that DRM fdinfo reports for each of the user's clients.
            if client_counted[index] {
                if !clients[index].is_empty() {
                    card.has_client_busy = true;
                }
                busy = GpuReader::drm_busy(&clients[index], &card.clients, elapsed * 1e9).round() as i32;
                card.clients = std::mem::take(&mut clients[index]);
            }
            if !card.has_busy && !card.has_client_busy && !card.has_temperature {
                continue;
            }

            let mut gpu = Gpu {
                id: card.id.clone(),
                name: card.name.clone(),
                driver: card.driver.clone(),
                active: active[index],
                has_busy: card.has_busy || card.has_client_busy,
                has_temperature: card.has_temperature,
                has_frequency: card.has_frequency,
                has_memory_frequency: card.has_memory_frequency,
                has_vram: card.has_vram,
                has_power: !card.power_file.is_empty(),
                ..Gpu::default()
            };
            if active[index] && card.has_busy {
                let value = parse_signed(trimmed(&read_file(&format!("{}/gpu_busy_percent", card.device))));
                busy = value.unwrap_or(0).clamp(0, 100) as i32;
            }
            gpu.busy = busy;
            if active[index] && card.has_temperature {
                if let Some(value) = parse_signed(trimmed(&read_file(&format!("{}/temp1_input", card.hwmon)))) {
                    gpu.temperature = value as f64 / 1000.0;
                }
            }
            if active[index] && card.has_frequency {
                gpu.frequency = to_unsigned(trimmed(&read_file(&format!("{}/freq1_input", card.hwmon)))) as f64 / 1e6;
            }
            if active[index] && card.has_memory_frequency {
                gpu.memory_frequency =
                    to_unsigned(trimmed(&read_file(&format!("{}/freq2_input", card.hwmon)))) as f64 / 1e6;
            }
            if active[index] && gpu.has_power {
                gpu.power = to_unsigned(trimmed(&read_file(&card.power_file))) as f64 / 1e6;
            }
            if active[index] && card.has_vram {
                gpu.vram_used = to_unsigned(trimmed(&read_file(&format!("{}/mem_info_vram_used", card.device))));
                gpu.vram_total = to_unsigned(trimmed(&read_file(&format!("{}/mem_info_vram_total", card.device))));
            }
            gpus.push(gpu);
        }

        // The overview follows the primary GPU, or the first one with an
        // activity counter.
        let mut main = gpus.first();
        if let Some(first_busy) = gpus.iter().find(|gpu| gpu.has_busy) {
            if !main.is_some_and(|main| main.has_busy) {
                main = Some(first_busy);
            }
        }
        metrics.gpu_available = !gpus.is_empty();
        metrics.gpu_name = main.map(|gpu| gpu.name.clone()).unwrap_or_default();
        metrics.gpu_has_busy = main.is_some_and(|gpu| gpu.has_busy);
        metrics.gpu_has_temperature = main.is_some_and(|gpu| gpu.has_temperature);
        metrics.gpu_percent = main.map_or(0.0, |gpu| f64::from(gpu.busy));
        metrics.gpu_temperature = main.map_or(0.0, |gpu| gpu.temperature.max(0.0));
        metrics.gpus = gpus;
    }
}
