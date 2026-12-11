// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The NVIDIA driver's management library, which reports what that
//! driver's cards expose no counters for in sysfs. It is opened the first
//! time a card is read; once opening or initialising it fails, it is not
//! tried again.

use std::collections::HashMap;
use std::ffi::{CString, c_char, c_int, c_uint, c_ulonglong, c_void};
use std::sync::Arc;

use crate::fileutil::{trimmed, valid_utf8};
use crate::metrics::Gpu;

/// A function of the library by its name; null when the library has none.
pub type NvmlSymbols = Box<dyn Fn(&str) -> *mut c_void + Send>;
/// Opens the library: its functions, or nothing when it cannot be opened.
pub type NvmlLoader = Box<dyn FnMut() -> Option<NvmlSymbols> + Send>;

// The library's C interface, as its header declares it; a test compares
// them with the header where it is installed.
pub const NVML_SUCCESS: c_int = 0;
pub const NVML_TEMPERATURE_GPU: c_int = 0;
pub const NVML_CLOCK_GRAPHICS: c_int = 0;
pub const NVML_CLOCK_MEM: c_int = 2;

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct NvmlUtilization {
    pub gpu: c_uint,
    pub memory: c_uint,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct NvmlMemory {
    pub total: c_ulonglong,
    pub free: c_ulonglong,
    pub used: c_ulonglong,
}

type Device = *mut c_void;

#[derive(Default)]
struct Functions {
    init: Option<unsafe extern "C" fn() -> c_int>,
    shutdown: Option<unsafe extern "C" fn() -> c_int>,
    handle_by_pci_bus_id: Option<unsafe extern "C" fn(*const c_char, *mut Device) -> c_int>,
    name: Option<unsafe extern "C" fn(Device, *mut c_char, c_uint) -> c_int>,
    utilization: Option<unsafe extern "C" fn(Device, *mut NvmlUtilization) -> c_int>,
    encoder: Option<unsafe extern "C" fn(Device, *mut c_uint, *mut c_uint) -> c_int>,
    decoder: Option<unsafe extern "C" fn(Device, *mut c_uint, *mut c_uint) -> c_int>,
    memory: Option<unsafe extern "C" fn(Device, *mut NvmlMemory) -> c_int>,
    temperature: Option<unsafe extern "C" fn(Device, c_int, *mut c_uint) -> c_int>,
    clock: Option<unsafe extern "C" fn(Device, c_int, *mut c_uint) -> c_int>,
    power: Option<unsafe extern "C" fn(Device, *mut c_uint) -> c_int>,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum State {
    Unloaded,
    Ready,
    Failed,
}

// A device handle the library gave; used only on the sampling thread.
#[derive(Copy, Clone)]
struct Handle(Device);
// SAFETY: the library's handles are plain identifiers it hands out and
// accepts on any thread; the reader is used by one thread at a time.
unsafe impl Send for Handle {}

pub struct NvmlReader {
    loader: Option<NvmlLoader>,
    // Holds the library open.
    symbols: Option<NvmlSymbols>,
    functions: Option<Functions>,
    state: State,
    // None for a card the library does not know.
    devices: HashMap<String, Option<Handle>>,
}

// Keeps a dlopen()ed library open while its functions may be called.
struct Library(*mut c_void);
// SAFETY: a library handle may be used and closed from any thread.
unsafe impl Send for Library {}
unsafe impl Sync for Library {}

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: the handle dlopen returned, closed once.
        unsafe { libc::dlclose(self.0) };
    }
}

impl NvmlReader {
    pub fn new(loader: Option<NvmlLoader>) -> NvmlReader {
        NvmlReader { loader, symbols: None, functions: None, state: State::Unloaded, devices: HashMap::new() }
    }

    /// Opens the shared library at the path.
    pub fn library(path: &str) -> NvmlLoader {
        let path = path.to_owned();
        Box::new(move || {
            let name = CString::new(path.as_str()).ok()?;
            // SAFETY: opening a library by name.
            let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if handle.is_null() {
                return None;
            }
            let library = Arc::new(Library(handle));
            Some(Box::new(move |symbol: &str| {
                let Ok(symbol) = CString::new(symbol) else { return std::ptr::null_mut() };
                // SAFETY: a lookup in the open library.
                unsafe { libc::dlsym(library.0, symbol.as_ptr()) }
            }) as NvmlSymbols)
        })
    }

    pub fn system_library() -> NvmlLoader {
        NvmlReader::library("libnvidia-ml.so.1")
    }

    /// Opening or initialising the library failed.
    pub fn failed(&self) -> bool {
        self.state == State::Failed
    }

    fn load(&mut self) -> bool {
        if self.state != State::Unloaded {
            return self.state == State::Ready;
        }
        self.state = State::Failed;
        let symbols = self.loader.as_mut().and_then(|loader| loader());
        let Some(symbols) = symbols else { return false };
        let find = |name: &str| {
            let found = symbols(name);
            (!found.is_null()).then_some(found)
        };
        // SAFETY: each pointer is the library's function of that name,
        // whose C signature the field's type spells.
        let functions = unsafe {
            Functions {
                init: find("nvmlInit_v2").map(|f| std::mem::transmute(f)),
                shutdown: find("nvmlShutdown").map(|f| std::mem::transmute(f)),
                handle_by_pci_bus_id: find("nvmlDeviceGetHandleByPciBusId_v2").map(|f| std::mem::transmute(f)),
                name: find("nvmlDeviceGetName").map(|f| std::mem::transmute(f)),
                utilization: find("nvmlDeviceGetUtilizationRates").map(|f| std::mem::transmute(f)),
                encoder: find("nvmlDeviceGetEncoderUtilization").map(|f| std::mem::transmute(f)),
                decoder: find("nvmlDeviceGetDecoderUtilization").map(|f| std::mem::transmute(f)),
                memory: find("nvmlDeviceGetMemoryInfo").map(|f| std::mem::transmute(f)),
                temperature: find("nvmlDeviceGetTemperature").map(|f| std::mem::transmute(f)),
                clock: find("nvmlDeviceGetClockInfo").map(|f| std::mem::transmute(f)),
                power: find("nvmlDeviceGetPowerUsage").map(|f| std::mem::transmute(f)),
            }
        };
        let (Some(init), Some(_)) = (functions.init, functions.handle_by_pci_bus_id) else { return false };
        // SAFETY: the library's initialisation, called once.
        if unsafe { init() } != NVML_SUCCESS {
            return false;
        }
        self.symbols = Some(symbols);
        self.functions = Some(functions);
        self.state = State::Ready;
        true
    }

    /// Fills the measurements of the card at the PCI address, such as
    /// "0000:01:00.0", and the has-flags of those it reports; false when
    /// the library or the card is unavailable.
    pub fn sample(&mut self, pci_slot: &str, gpu: &mut Gpu) -> bool {
        if pci_slot.is_empty() || !self.load() {
            return false;
        }
        let Some(functions) = self.functions.as_ref() else { return false };
        let handle = *self.devices.entry(pci_slot.to_owned()).or_insert_with(|| {
            let Ok(slot) = CString::new(pci_slot) else { return None };
            let mut handle: Device = std::ptr::null_mut();
            let lookup = functions.handle_by_pci_bus_id.expect("checked when loaded");
            // SAFETY: the library fills the handle it is given.
            let found = unsafe { lookup(slot.as_ptr(), &mut handle) } == NVML_SUCCESS;
            (found && !handle.is_null()).then_some(Handle(handle))
        });
        let Some(Handle(handle)) = handle else { return false };

        // SAFETY (each call below): a device handle the library gave and
        // buffers of the sizes its header declares.
        let mut name = [0 as c_char; 96];
        if let Some(read_name) = functions.name {
            if unsafe { read_name(handle, name.as_mut_ptr(), name.len() as c_uint) } == NVML_SUCCESS {
                let bytes: Vec<u8> = name.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
                let text = valid_utf8(trimmed(&bytes));
                if !text.is_empty() {
                    gpu.name = text;
                }
            }
        }
        let mut utilization = NvmlUtilization::default();
        gpu.has_busy = functions.utilization.is_some_and(|f| unsafe { f(handle, &mut utilization) } == NVML_SUCCESS);
        if gpu.has_busy {
            gpu.busy = utilization.gpu.min(100) as i32;
        }

        let (mut value, mut period): (c_uint, c_uint) = (0, 0);
        gpu.has_encoder = functions.encoder.is_some_and(|f| unsafe { f(handle, &mut value, &mut period) } == NVML_SUCCESS);
        if gpu.has_encoder {
            gpu.encoder = value.min(100) as i32;
        }
        gpu.has_decoder = functions.decoder.is_some_and(|f| unsafe { f(handle, &mut value, &mut period) } == NVML_SUCCESS);
        if gpu.has_decoder {
            gpu.decoder = value.min(100) as i32;
        }

        let mut memory = NvmlMemory::default();
        gpu.has_vram = functions.memory.is_some_and(|f| unsafe { f(handle, &mut memory) } == NVML_SUCCESS);
        if gpu.has_vram {
            gpu.vram_used = memory.used;
            gpu.vram_total = memory.total;
        }
        gpu.has_temperature = functions
            .temperature
            .is_some_and(|f| unsafe { f(handle, NVML_TEMPERATURE_GPU, &mut value) } == NVML_SUCCESS);
        if gpu.has_temperature {
            gpu.temperature = f64::from(value);
        }
        gpu.has_frequency =
            functions.clock.is_some_and(|f| unsafe { f(handle, NVML_CLOCK_GRAPHICS, &mut value) } == NVML_SUCCESS);
        if gpu.has_frequency {
            gpu.frequency = f64::from(value);
        }
        gpu.has_memory_frequency =
            functions.clock.is_some_and(|f| unsafe { f(handle, NVML_CLOCK_MEM, &mut value) } == NVML_SUCCESS);
        if gpu.has_memory_frequency {
            gpu.memory_frequency = f64::from(value);
        }
        gpu.has_power = functions.power.is_some_and(|f| unsafe { f(handle, &mut value) } == NVML_SUCCESS);
        if gpu.has_power {
            gpu.power = f64::from(value) / 1000.0;
        }
        true
    }
}

impl Drop for NvmlReader {
    fn drop(&mut self) {
        if self.state == State::Ready {
            if let Some(shutdown) = self.functions.as_ref().and_then(|functions| functions.shutdown) {
                // SAFETY: the library was initialised and is still open.
                unsafe { shutdown() };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    // The constants and structures above against the library's header:
    // a C program prints the header's own values. Without the header the
    // check is skipped; with it, a program that does not build fails it.
    #[test]
    fn bindings_match_the_header() {
        let Some(header) = ["/usr/include/nvml.h", "/usr/local/cuda/include/nvml.h"]
            .into_iter()
            .find(|path| std::path::Path::new(path).exists())
        else {
            eprintln!("skipped: the NVIDIA management library's header is not installed");
            return;
        };
        let directory = std::env::temp_dir().join(format!("monitor-nvml-check-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let source = directory.join("check.c");
        std::fs::write(
            &source,
            format!(
                r#"
#include <stddef.h>
#include <stdio.h>
#include "{header}"
int main(void)
{{
    printf("%d %d %d %d\n", (int)NVML_SUCCESS, (int)NVML_TEMPERATURE_GPU, (int)NVML_CLOCK_GRAPHICS, (int)NVML_CLOCK_MEM);
    printf("%zu %zu %zu\n", sizeof(nvmlUtilization_t), offsetof(nvmlUtilization_t, gpu), offsetof(nvmlUtilization_t, memory));
    printf("%zu %zu %zu %zu\n", sizeof(nvmlMemory_t), offsetof(nvmlMemory_t, total), offsetof(nvmlMemory_t, free),
           offsetof(nvmlMemory_t, used));
    return 0;
}}
"#
            ),
        )
        .unwrap();
        let program = directory.join("check");
        let built = Command::new("cc").arg(&source).arg("-o").arg(&program).status().expect("a C compiler");
        assert!(built.success(), "the NVML check does not build");
        let output = Command::new(&program).output().unwrap();
        let _ = std::fs::remove_dir_all(&directory);
        let expected = format!(
            "{} {} {} {}\n{} {} {}\n{} {} {} {}\n",
            NVML_SUCCESS,
            NVML_TEMPERATURE_GPU,
            NVML_CLOCK_GRAPHICS,
            NVML_CLOCK_MEM,
            std::mem::size_of::<NvmlUtilization>(),
            std::mem::offset_of!(NvmlUtilization, gpu),
            std::mem::offset_of!(NvmlUtilization, memory),
            std::mem::size_of::<NvmlMemory>(),
            std::mem::offset_of!(NvmlMemory, total),
            std::mem::offset_of!(NvmlMemory, free),
            std::mem::offset_of!(NvmlMemory, used),
        );
        assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
    }
}
