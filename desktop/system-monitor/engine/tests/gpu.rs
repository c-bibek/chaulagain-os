// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! GPU accounting from sysfs, DRM client fdinfo, hwmon and NVML.

mod support;

use std::collections::BTreeMap;
use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::os::unix::fs::symlink;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, MutexGuard};

use danphe_system_monitor_engine::nvml_reader::{NvmlMemory, NvmlUtilization};
use danphe_system_monitor_engine::{DrmClient, DrmClients, DrmEngine, Gpu, GpuReader, Metrics, NvmlLoader, NvmlReader, ProcReader};
use support::*;

fn nvml_lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

static LOADS: AtomicI32 = AtomicI32::new(0);
static INITS: AtomicI32 = AtomicI32::new(0);
static CALLS: AtomicI32 = AtomicI32::new(0);
static INIT_FAILS: AtomicBool = AtomicBool::new(false);
static KNOWS_CARD: AtomicBool = AtomicBool::new(true);
static HAS_POWER: AtomicBool = AtomicBool::new(true);
static BUS_ID: Mutex<String> = Mutex::new(String::new());
static DUMMY_HANDLE: AtomicI32 = AtomicI32::new(1);

fn reset_nvml() {
    LOADS.store(0, Ordering::SeqCst);
    INITS.store(0, Ordering::SeqCst);
    CALLS.store(0, Ordering::SeqCst);
    INIT_FAILS.store(false, Ordering::SeqCst);
    KNOWS_CARD.store(true, Ordering::SeqCst);
    HAS_POWER.store(true, Ordering::SeqCst);
    *BUS_ID.lock().unwrap() = String::new();
}

unsafe extern "C" fn fake_init() -> c_int {
    INITS.fetch_add(1, Ordering::SeqCst);
    if INIT_FAILS.load(Ordering::SeqCst) { 1 } else { 0 }
}

unsafe extern "C" fn fake_shutdown() -> c_int {
    0
}

unsafe extern "C" fn fake_handle(id: *const c_char, device: *mut *mut c_void) -> c_int {
    CALLS.fetch_add(1, Ordering::SeqCst);
    // SAFETY: `id` is a valid C string passed by NvmlReader.
    *BUS_ID.lock().unwrap() = unsafe { CStr::from_ptr(id) }.to_string_lossy().into_owned();
    if !KNOWS_CARD.load(Ordering::SeqCst) {
        return 6;
    }
    // SAFETY: `device` is a valid out pointer.
    unsafe { *device = std::ptr::addr_of!(DUMMY_HANDLE) as *mut c_void };
    0
}

unsafe extern "C" fn fake_name(_device: *mut c_void, name: *mut c_char, length: c_uint) -> c_int {
    CALLS.fetch_add(1, Ordering::SeqCst);
    let text = b"NVIDIA GeForce RTX 4050 Laptop GPU\0";
    let copy = text.len().min(length as usize);
    if copy > 0 {
        // SAFETY: `name` has room for `length` bytes.
        unsafe { std::ptr::copy_nonoverlapping(text.as_ptr() as *const c_char, name, copy) };
        if copy == length as usize {
            unsafe { *name.add(copy - 1) = 0 };
        }
    }
    0
}

unsafe extern "C" fn fake_utilization(_device: *mut c_void, utilization: *mut NvmlUtilization) -> c_int {
    CALLS.fetch_add(1, Ordering::SeqCst);
    // SAFETY: `utilization` is a valid out pointer.
    unsafe { *utilization = NvmlUtilization { gpu: 63, memory: 20 } };
    0
}

unsafe extern "C" fn fake_encoder(_device: *mut c_void, value: *mut c_uint, period: *mut c_uint) -> c_int {
    CALLS.fetch_add(1, Ordering::SeqCst);
    // SAFETY: `value` and `period` are valid out pointers.
    unsafe {
        *value = 12;
        *period = 167000;
    }
    0
}

unsafe extern "C" fn fake_decoder(_device: *mut c_void, value: *mut c_uint, period: *mut c_uint) -> c_int {
    CALLS.fetch_add(1, Ordering::SeqCst);
    // SAFETY: `value` and `period` are valid out pointers.
    unsafe {
        *value = 340;
        *period = 167000;
    }
    0
}

unsafe extern "C" fn fake_memory(_device: *mut c_void, memory: *mut NvmlMemory) -> c_int {
    CALLS.fetch_add(1, Ordering::SeqCst);
    // SAFETY: `memory` is a valid out pointer.
    unsafe { *memory = NvmlMemory { total: 6 << 30, free: 5 << 30, used: 1 << 30 } };
    0
}

unsafe extern "C" fn fake_temperature(_device: *mut c_void, sensor: c_int, value: *mut c_uint) -> c_int {
    CALLS.fetch_add(1, Ordering::SeqCst);
    if sensor != 0 {
        return 2;
    }
    // SAFETY: `value` is a valid out pointer.
    unsafe { *value = 55 };
    0
}

unsafe extern "C" fn fake_clock(_device: *mut c_void, clock_type: c_int, value: *mut c_uint) -> c_int {
    CALLS.fetch_add(1, Ordering::SeqCst);
    let mhz = match clock_type {
        0 => 1755,
        2 => 8001,
        _ => return 2,
    };
    // SAFETY: `value` is a valid out pointer.
    unsafe { *value = mhz };
    0
}

unsafe extern "C" fn fake_power(_device: *mut c_void, milliwatts: *mut c_uint) -> c_int {
    CALLS.fetch_add(1, Ordering::SeqCst);
    // SAFETY: `milliwatts` is a valid out pointer.
    unsafe { *milliwatts = 14520 };
    0
}

fn fake_nvml_loader() -> NvmlLoader {
    Box::new(|| {
        LOADS.fetch_add(1, Ordering::SeqCst);
        Some(Box::new(|symbol: &str| match symbol {
            "nvmlInit_v2" => fake_init as *mut c_void,
            "nvmlShutdown" => fake_shutdown as *mut c_void,
            "nvmlDeviceGetHandleByPciBusId_v2" => fake_handle as *mut c_void,
            "nvmlDeviceGetName" => fake_name as *mut c_void,
            "nvmlDeviceGetUtilizationRates" => fake_utilization as *mut c_void,
            "nvmlDeviceGetEncoderUtilization" => fake_encoder as *mut c_void,
            "nvmlDeviceGetDecoderUtilization" => fake_decoder as *mut c_void,
            "nvmlDeviceGetMemoryInfo" => fake_memory as *mut c_void,
            "nvmlDeviceGetTemperature" => fake_temperature as *mut c_void,
            "nvmlDeviceGetClockInfo" => fake_clock as *mut c_void,
            "nvmlDeviceGetPowerUsage" if HAS_POWER.load(Ordering::SeqCst) => fake_power as *mut c_void,
            _ => std::ptr::null_mut(),
        }))
    })
}

fn add_nvidia_card(sys: &str, status: &str) {
    let device = format!("{sys}/class/drm/card1/device");
    std::fs::create_dir_all(format!("{device}/drm/card1")).unwrap();
    std::fs::create_dir_all(format!("{device}/drm/renderD129")).unwrap();
    assert!(write_file(&format!("{device}/uevent"), "DRIVER=nvidia\nPCI_CLASS=30000\nPCI_SLOT_NAME=0000:01:00.0\n"));
    assert!(write_file(&format!("{device}/power/runtime_status"), status));
    std::fs::create_dir_all(format!("{sys}/bus/pci/drivers/nvidia")).unwrap();
    symlink(format!("{sys}/bus/pci/drivers/nvidia"), format!("{device}/driver")).unwrap();
}

fn sample_gpus(reader: &mut GpuReader) -> Metrics {
    let mut metrics = Metrics::default();
    reader.sample(&mut metrics, &[], 1.0);
    metrics
}

#[test]
fn gpu_accounting() {
    let directory = temporary_directory();
    let proc = format!("{}/proc", path_of(&directory));
    let sys = format!("{}/sys", path_of(&directory));
    assert!(write_file(&format!("{proc}/stat"), "cpu 1 0 1 98 0 0 0 0\n"));
    assert!(write_file(&format!("{proc}/meminfo"), "MemTotal: 1000 kB\n"));
    {
        let mut reader = ProcReader::new(&proc, &sys);
        assert!(!reader.sample().metrics.gpu_available);
    }

    let first = format!("{sys}/class/drm/card0/device");
    assert!(write_file(&format!("{first}/gpu_busy_percent"), "37\n"));
    assert!(write_file(&format!("{first}/mem_info_vram_used"), "1024\n"));
    assert!(write_file(&format!("{first}/mem_info_vram_total"), "4096\n"));
    assert!(write_file(&format!("{first}/product_name"), "Fixture Graphics\n"));
    assert!(write_file(&format!("{first}/power/runtime_status"), "active\n"));
    assert!(write_file(&format!("{first}/hwmon/hwmon4/temp1_input"), "41500\n"));
    assert!(write_file(&format!("{first}/hwmon/hwmon4/freq1_input"), "800000000\n"));
    std::fs::create_dir_all(format!("{sys}/bus/pci/drivers/fixturegpu")).unwrap();
    symlink(format!("{sys}/bus/pci/drivers/fixturegpu"), format!("{first}/driver")).unwrap();
    let second = format!("{sys}/class/drm/card1/device");
    assert!(write_file(&format!("{second}/boot_vga"), "1\n"));
    assert!(write_file(&format!("{second}/power/runtime_status"), "suspended\n"));
    assert!(write_file(&format!("{second}/hwmon/hwmon5/temp1_input"), "60000\n"));
    std::fs::create_dir_all(format!("{sys}/class/drm/card0-eDP-1/device/hwmon/hwmon6")).unwrap();
    assert!(write_file(&format!("{sys}/class/drm/card0-eDP-1/device/gpu_busy_percent"), "99\n"));
    assert!(write_file(&format!("{sys}/class/drm/card2/device/vendor"), "0x1234\n"));

    let mut reader = ProcReader::new(&proc, &sys);
    let metrics = reader.sample().metrics;
    assert_eq!(metrics.gpus.len(), 2);

    // The boot display GPU is listed first; it is suspended and is not read.
    let suspended = &metrics.gpus[0];
    assert!(!suspended.active);
    assert!(suspended.has_temperature);
    assert_eq!(suspended.temperature, -1.0);
    assert!(!suspended.has_busy);

    let active = &metrics.gpus[1];
    assert_eq!(active.name, "Fixture Graphics");
    assert_eq!(active.driver, "fixturegpu");
    assert_eq!(active.busy, 37);
    assert_eq!(active.temperature, 41.5);
    assert_eq!(active.frequency, 800.0);
    assert_eq!(active.vram_used, 1024);
    assert_eq!(active.vram_total, 4096);

    // The overview prefers a GPU with an activity counter.
    assert!(metrics.gpu_available);
    assert!(metrics.gpu_has_busy);
    assert_eq!(metrics.gpu_name, "Fixture Graphics");
    assert_eq!(metrics.gpu_percent, 37.0);
    assert_eq!(metrics.gpu_temperature, 41.5);
}

#[test]
fn drm_client_accounting() {
    let render = GpuReader::parse_drm_fdinfo(
        b"pos:\t0\ndrm-driver:\ti915\ndrm-client-id:\t12\ndrm-engine-render:\t1000 ns\ndrm-engine-video:\t400 ns\ndrm-engine-capacity-video:\t2\n",
    );
    assert_eq!(render.id, "12");
    assert_eq!(render.engines.len(), 2);
    assert_eq!(render.engines["render"].busy_time, 1000);
    assert_eq!(render.engines["video"].capacity, 2);
    let cycles = GpuReader::parse_drm_fdinfo(b"drm-client-id:\t3\ndrm-cycles-rcs:\t50\ndrm-total-cycles-rcs:\t200\n");
    assert!(cycles.engines["rcs"].has_cycles);
    assert_eq!(cycles.engines["rcs"].total_cycles, 200);
    assert!(GpuReader::parse_drm_fdinfo(b"pos:\t0\nflags:\t02100002\n").engines.is_empty());

    // Clients add up per engine; the busiest engine, over its capacity, is the activity.
    let client = |id: &str, render: u64, video: u64| DrmClient {
        id: id.into(),
        engines: BTreeMap::from([
            (
                "render".into(),
                DrmEngine { busy_time: render, cycles: 0, total_cycles: 0, capacity: 1, has_time: true, has_cycles: false },
            ),
            (
                "video".into(),
                DrmEngine { busy_time: video, cycles: 0, total_cycles: 0, capacity: 2, has_time: true, has_cycles: false },
            ),
        ]),
    };
    let before: DrmClients = [("1".into(), client("1", 0, 0)), ("2".into(), client("2", 0, 0))].into();
    let after: DrmClients =
        [("1".into(), client("1", 200, 900)), ("2".into(), client("2", 100, 900)), ("3".into(), client("3", 1000, 0))].into();
    assert_eq!(GpuReader::drm_busy(&after, &before, 1000.0), 90.0);
    assert_eq!(GpuReader::drm_busy(&after, &DrmClients::new(), 1000.0), 0.0);
    assert_eq!(GpuReader::drm_busy(&[("1".into(), client("1", 5000, 0))].into(), &before, 1000.0), 100.0);

    let directory = temporary_directory();
    let proc = format!("{}/proc", path_of(&directory));
    let sys = format!("{}/sys", path_of(&directory));
    assert!(write_file(&format!("{proc}/stat"), "cpu 1 0 1 98 0 0 0 0\n"));
    assert!(write_file(&format!("{proc}/meminfo"), "MemTotal: 1000 kB\n"));
    assert!(write_file(&format!("{proc}/200/stat"), process_stat(200, "client", 0, 1000, 0)));
    assert!(write_file(&format!("{proc}/200/status"), format!("Uid:\t{0}\t{0}\t{0}\t{0}\n", uid())));
    std::fs::create_dir_all(format!("{proc}/200/fd")).unwrap();
    symlink("/dev/dri/renderD130", format!("{proc}/200/fd/7")).unwrap();
    symlink("/dev/dri/renderD130", format!("{proc}/200/fd/8")).unwrap();
    symlink("/dev/null", format!("{proc}/200/fd/9")).unwrap();
    let device = format!("{sys}/class/drm/card3/device");
    std::fs::create_dir_all(format!("{device}/drm/card3")).unwrap();
    std::fs::create_dir_all(format!("{device}/drm/renderD130")).unwrap();
    assert!(write_file(&format!("{device}/product_name"), "Client Graphics\n"));

    // A card without a counter or a temperature stays hidden until a client reports busyness.
    assert!(write_file(&format!("{proc}/200/fdinfo/7"), "pos:\t0\n"));
    assert!(write_file(&format!("{proc}/200/fdinfo/8"), "pos:\t0\n"));
    let mut reader = ProcReader::new(&proc, &sys);
    assert!(!reader.sample().metrics.gpu_available);

    // A descriptor duplicated by the client counts once.
    let first_info = "drm-client-id:\t5\ndrm-cycles-rcs:\t100\ndrm-total-cycles-rcs:\t1000\n";
    assert!(write_file(&format!("{proc}/200/fdinfo/7"), first_info));
    assert!(write_file(&format!("{proc}/200/fdinfo/8"), first_info));
    let mut metrics = reader.sample().metrics;
    assert!(metrics.gpu_has_busy);
    assert_eq!(metrics.gpu_name, "Client Graphics");
    assert_eq!(metrics.gpu_percent, 0.0);

    let second_info = "drm-client-id:\t5\ndrm-cycles-rcs:\t400\ndrm-total-cycles-rcs:\t2000\n";
    assert!(write_file(&format!("{proc}/200/fdinfo/7"), second_info));
    assert!(write_file(&format!("{proc}/200/fdinfo/8"), second_info));
    metrics = reader.sample().metrics;
    assert_eq!(metrics.gpu_percent, 30.0);

    // A descriptor a running process opens later is found within five samples.
    symlink("/dev/dri/renderD130", format!("{proc}/200/fd/10")).unwrap();
    let mut busy = 0.0;
    for sample in 1..=7 {
        if busy != 0.0 {
            break;
        }
        assert!(write_file(
            &format!("{proc}/200/fdinfo/10"),
            format!("drm-client-id:\t6\ndrm-cycles-rcs:\t{}\ndrm-total-cycles-rcs:\t{}\n", sample * 500, sample * 1000),
        ));
        busy = reader.sample().metrics.gpu_percent;
    }
    assert_eq!(busy, 50.0);

    // A suspended card's clients are not read.
    assert!(write_file(&format!("{device}/power/runtime_status"), "suspended\n"));
    metrics = reader.sample().metrics;
    assert!(metrics.gpu_has_busy);
    assert_eq!(metrics.gpu_percent, 0.0);
}

#[test]
fn nvidia_through_library() {
    let _guard = nvml_lock();
    reset_nvml();
    let directory = temporary_directory();
    let proc = format!("{}/proc", path_of(&directory));
    let sys = format!("{}/sys", path_of(&directory));
    std::fs::create_dir_all(&proc).unwrap();
    add_nvidia_card(&sys, "suspended\n");
    let mut reader = GpuReader::new(&proc, &sys, Some(fake_nvml_loader()));

    // A card suspended from the start is listed powered off, and the library is not even opened.
    let mut metrics = sample_gpus(&mut reader);
    assert_eq!(metrics.gpus.len(), 1);
    assert!(!metrics.gpus[0].active);
    assert!(metrics.gpus[0].has_busy);
    assert_eq!(metrics.gpus[0].driver, "nvidia");
    assert_eq!(LOADS.load(Ordering::SeqCst), 0);

    // Once it is awake, everything comes from the library, converted to the monitor's units.
    assert!(write_file(&format!("{sys}/class/drm/card1/device/power/runtime_status"), "active\n"));
    metrics = sample_gpus(&mut reader);
    assert_eq!(LOADS.load(Ordering::SeqCst), 1);
    assert_eq!(INITS.load(Ordering::SeqCst), 1);
    assert_eq!(*BUS_ID.lock().unwrap(), "0000:01:00.0");
    assert_eq!(metrics.gpus.len(), 1);
    let mut gpu = &metrics.gpus[0];
    assert_eq!(gpu.id, "card1");
    assert_eq!(gpu.name, "NVIDIA GeForce RTX 4050 Laptop GPU");
    assert!(gpu.active);
    assert!(gpu.has_busy);
    assert_eq!(gpu.busy, 63);
    assert!(gpu.has_encoder);
    assert_eq!(gpu.encoder, 12);
    assert!(gpu.has_decoder);
    assert_eq!(gpu.decoder, 100);
    assert!(gpu.has_vram);
    assert_eq!(gpu.vram_used, 1 << 30);
    assert_eq!(gpu.vram_total, 6 << 30);
    assert!(gpu.has_temperature);
    assert_eq!(gpu.temperature, 55.0);
    assert!(gpu.has_frequency);
    assert_eq!(gpu.frequency, 1755.0);
    assert!(gpu.has_memory_frequency);
    assert_eq!(gpu.memory_frequency, 8001.0);
    assert!(gpu.has_power);
    assert_eq!(gpu.power, 14.52);
    assert!(metrics.gpu_has_busy);
    assert_eq!(metrics.gpu_percent, 63.0);

    // Suspended again, the card is not asked anything; it keeps its rows and its name.
    assert!(write_file(&format!("{sys}/class/drm/card1/device/power/runtime_status"), "suspended\n"));
    let calls = CALLS.load(Ordering::SeqCst);
    metrics = sample_gpus(&mut reader);
    assert_eq!(CALLS.load(Ordering::SeqCst), calls);
    assert_eq!(metrics.gpus.len(), 1);
    gpu = &metrics.gpus[0];
    assert!(!gpu.active);
    assert_eq!(gpu.name, "NVIDIA GeForce RTX 4050 Laptop GPU");
    assert!(gpu.has_power);
    assert_eq!(gpu.busy, 0);
    assert_eq!(gpu.temperature, -1.0);
    assert_eq!(gpu.power, 0.0);

    assert!(write_file(&format!("{sys}/class/drm/card1/device/power/runtime_status"), "active\n"));
    sample_gpus(&mut reader);
    assert_eq!(LOADS.load(Ordering::SeqCst), 1);
    assert_eq!(INITS.load(Ordering::SeqCst), 1);
}

#[test]
fn nvidia_without_library() {
    let _guard = nvml_lock();
    reset_nvml();
    let directory = temporary_directory();
    let proc = format!("{}/proc", path_of(&directory));
    let sys = format!("{}/sys", path_of(&directory));
    std::fs::create_dir_all(&proc).unwrap();
    add_nvidia_card(&sys, "active\n");

    // Without the library the card has nothing to show, as before; it is not tried again.
    let loads = std::sync::Arc::new(AtomicI32::new(0));
    let loads_clone = loads.clone();
    let mut missing = GpuReader::new(
        &proc,
        &sys,
        Some(Box::new(move || {
            loads_clone.fetch_add(1, Ordering::SeqCst);
            None
        })),
    );
    for _ in 0..3 {
        assert!(sample_gpus(&mut missing).gpus.is_empty());
    }
    assert_eq!(loads.load(Ordering::SeqCst), 1);

    // Nor when it cannot be initialised, or does not know the card.
    INIT_FAILS.store(true, Ordering::SeqCst);
    let mut failing = GpuReader::new(&proc, &sys, Some(fake_nvml_loader()));
    assert!(sample_gpus(&mut failing).gpus.is_empty());
    assert!(sample_gpus(&mut failing).gpus.is_empty());
    assert_eq!(INITS.load(Ordering::SeqCst), 1);

    reset_nvml();
    KNOWS_CARD.store(false, Ordering::SeqCst);
    let mut unknown = GpuReader::new(&proc, &sys, Some(fake_nvml_loader()));
    assert!(sample_gpus(&mut unknown).gpus.is_empty());
    let calls = CALLS.load(Ordering::SeqCst);
    assert!(sample_gpus(&mut unknown).gpus.is_empty());
    assert_eq!(CALLS.load(Ordering::SeqCst), calls);

    // A function the library lacks leaves only its row out.
    reset_nvml();
    HAS_POWER.store(false, Ordering::SeqCst);
    let mut partial = GpuReader::new(&proc, &sys, Some(fake_nvml_loader()));
    let metrics = sample_gpus(&mut partial);
    assert_eq!(metrics.gpus.len(), 1);
    assert!(!metrics.gpus[0].has_power);
    assert!(metrics.gpus[0].has_busy);

    // A library file that is not there fails once.
    let mut absent = NvmlReader::new(Some(NvmlReader::library(&format!("{}/libnvidia-ml.so.1", path_of(&directory)))));
    let mut gpu = Gpu::default();
    assert!(!absent.sample("0000:01:00.0", &mut gpu));
    assert!(absent.failed());
    assert!(!gpu.has_busy);
}

#[test]
fn hwmon_power_and_memory_clock() {
    let directory = temporary_directory();
    let proc = format!("{}/proc", path_of(&directory));
    let sys = format!("{}/sys", path_of(&directory));
    std::fs::create_dir_all(&proc).unwrap();
    let first = format!("{sys}/class/drm/card0/device");
    assert!(write_file(&format!("{first}/boot_vga"), "1\n"));
    assert!(write_file(&format!("{first}/gpu_busy_percent"), "5\n"));
    assert!(write_file(&format!("{first}/hwmon/hwmon2/power1_average"), "15250000\n"));
    assert!(write_file(&format!("{first}/hwmon/hwmon2/power1_input"), "99000000\n"));
    assert!(write_file(&format!("{first}/hwmon/hwmon2/freq2_input"), "1000000000\n"));
    let second = format!("{sys}/class/drm/card1/device");
    assert!(write_file(&format!("{second}/gpu_busy_percent"), "0\n"));
    assert!(write_file(&format!("{second}/hwmon/hwmon3/power1_input"), "7500000\n"));
    let third = format!("{sys}/class/drm/card2/device");
    assert!(write_file(&format!("{third}/gpu_busy_percent"), "0\n"));
    assert!(write_file(&format!("{third}/hwmon/hwmon4/temp1_input"), "40000\n"));
    assert!(write_file(&format!("{third}/power/runtime_status"), "suspended\n"));
    assert!(write_file(&format!("{third}/hwmon/hwmon4/power1_input"), "7500000\n"));

    let mut reader = GpuReader::new(&proc, &sys, None);
    let metrics = sample_gpus(&mut reader);
    assert_eq!(metrics.gpus.len(), 3);

    // The average is preferred where both are there; microwatts become watts, hertz megahertz.
    let averaged = &metrics.gpus[0];
    assert_eq!(averaged.id, "card0");
    assert!(averaged.has_power);
    assert_eq!(averaged.power, 15.25);
    assert!(averaged.has_memory_frequency);
    assert_eq!(averaged.memory_frequency, 1000.0);
    assert!(!averaged.has_encoder);
    assert!(!averaged.has_decoder);

    let instant = &metrics.gpus[1];
    assert!(instant.has_power);
    assert_eq!(instant.power, 7.5);
    assert!(!instant.has_memory_frequency);

    let suspended = &metrics.gpus[2];
    assert!(!suspended.active);
    assert!(suspended.has_power);
    assert_eq!(suspended.power, 0.0);

    // Without a hardware monitor, neither is shown.
    let bare = format!("{}/bare", path_of(&directory));
    assert!(write_file(&format!("{bare}/class/drm/card0/device/gpu_busy_percent"), "5\n"));
    let mut plain = GpuReader::new(&proc, &bare, None);
    let none = sample_gpus(&mut plain);
    assert_eq!(none.gpus.len(), 1);
    assert!(!none.gpus[0].has_power);
    assert!(!none.gpus[0].has_memory_frequency);
}
