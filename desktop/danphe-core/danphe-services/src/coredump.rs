// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One systemd-coredump journal entry. The stack trace is what
//! systemd-coredump unwound when it took the dump: exported symbols only,
//! no source lines.

use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    pub function: String,
    pub module: String,
    pub address: u64,
    /// From the start of the module; only with a module.
    pub offset: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Thread {
    pub id: String,
    pub frames: Vec<Frame>,
}

#[derive(Clone, Debug, Default)]
pub struct Coredump {
    pub pid: u32,
    pub signal: i32,
    pub signal_name: String,
    pub executable: String,
    pub command_line: String,
    pub user_unit: String,
    pub cgroup: String,
    /// Milliseconds since the epoch; 0 when unknown.
    pub time: i64,
    /// The crashing thread comes first.
    pub threads: Vec<Thread>,
}

const SCOPE_PREFIX: &str = "app-danphe-";
const SCOPE_SUFFIX: &str = ".scope";

// A number in `radix`, digits only, the whole text.
fn number<T: num::FromStrRadix>(text: &str, radix: u32) -> Option<T> {
    if text.is_empty() || !text.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    T::from_str_radix(text, radix)
}

mod num {
    pub trait FromStrRadix: Sized {
        fn from_str_radix(text: &str, radix: u32) -> Option<Self>;
    }

    macro_rules! radix {
        ($($kind:ty),*) => {$(
            impl FromStrRadix for $kind {
                fn from_str_radix(text: &str, radix: u32) -> Option<Self> {
                    <$kind>::from_str_radix(text, radix).ok()
                }
            }
        )*};
    }

    radix!(u8, u32, i32, i64, u64);
}

// The scope name without its prefix and suffix: <escaped id>-<pid>.
fn scope_instance(unit: &str) -> &str {
    unit.strip_prefix(SCOPE_PREFIX).and_then(|rest| rest.strip_suffix(SCOPE_SUFFIX)).unwrap_or("")
}

// Reverses systemd's unit name escaping, \xNN for each byte of UTF-8.
fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut result = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() && bytes[i + 1] == b'x' {
            if let Some(byte) = std::str::from_utf8(&bytes[i + 2..i + 4]).ok().and_then(|hex| number::<u8>(hex, 16)) {
                result.push(byte);
                i += 4;
                continue;
            }
        }
        result.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&result).into_owned()
}

unsafe extern "C" {
    // The C++ runtime's demangler; the program links the C++ runtime for
    // its drawing library already.
    fn __cxa_demangle(
        mangled: *const libc::c_char,
        output: *mut libc::c_char,
        length: *mut libc::size_t,
        status: *mut libc::c_int,
    ) -> *mut libc::c_char;
}

/// A C++ symbol as people read it; anything else as it is.
pub fn demangle(symbol: &str) -> String {
    if !symbol.starts_with("_Z") {
        return symbol.to_owned();
    }
    let Ok(mangled) = std::ffi::CString::new(symbol) else { return symbol.to_owned() };
    let mut status: libc::c_int = 0;
    // SAFETY: a valid C string; the result is malloc'ed and freed below.
    let name = unsafe { __cxa_demangle(mangled.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), &mut status) };
    if status != 0 || name.is_null() {
        return symbol.to_owned();
    }
    // SAFETY: a NUL-terminated string from the demangler, freed once copied.
    let result = unsafe { std::ffi::CStr::from_ptr(name).to_string_lossy().into_owned() };
    unsafe { libc::free(name.cast()) };
    result
}

// "Stack trace of thread <digits>:"
fn thread_line(line: &str) -> Option<&str> {
    let id = line.strip_prefix("Stack trace of thread ")?.strip_suffix(':')?;
    (!id.is_empty() && id.bytes().all(|c| c.is_ascii_digit())).then_some(id)
}

fn is_space(c: char) -> bool {
    c.is_ascii_whitespace() || c == '\x0b'
}

// "#3  0x00007fe7198dbede name (module + 0xdbede)"; the module part is
// missing for an address no mapping covers.
fn frame_line(line: &str) -> Option<Frame> {
    let rest = line.strip_prefix('#')?;
    let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    if digits == 0 {
        return None;
    }
    let rest = &rest[digits..];
    let trimmed = rest.trim_start_matches(is_space);
    if trimmed.len() == rest.len() {
        return None;
    }
    let rest = trimmed.strip_prefix("0x")?;
    let hex = rest.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(rest.len());
    if hex == 0 {
        return None;
    }
    let address = u64::from_str_radix(&rest[..hex], 16).ok()?;
    let rest = &rest[hex..];
    let trimmed = rest.trim_start_matches(is_space);
    if trimmed.len() == rest.len() || trimmed.is_empty() {
        return None;
    }
    let symbol_end = trimmed.find(is_space).unwrap_or(trimmed.len());
    let symbol = &trimmed[..symbol_end];
    let rest = &trimmed[symbol_end..];
    let mut frame = Frame { address, ..Frame::default() };
    if symbol != "n/a" {
        frame.function = demangle(symbol);
    }
    if rest.is_empty() {
        return Some(frame);
    }
    // Spaces, then the module in parentheses, which end the line.
    let inner = rest.trim_start_matches(is_space).strip_prefix('(')?.strip_suffix(')')?;
    let (module, offset) = match inner.rfind(" + 0x") {
        Some(at) if !inner[at + 5..].is_empty() && inner[at + 5..].bytes().all(|c| c.is_ascii_hexdigit()) => {
            (&inner[..at], Some(&inner[at + 5..]))
        }
        _ => (inner, None),
    };
    if module != "n/a" {
        frame.module = module.to_owned();
        if let Some(offset) = offset {
            frame.offset = u64::from_str_radix(offset, 16).unwrap_or(0);
        }
    }
    Some(frame)
}

// The local time as ISO 8601 writes it without a zone: 2026-10-06T12:34:56.
fn iso_time(milliseconds: i64) -> String {
    let seconds = (milliseconds / 1000) as libc::time_t;
    // SAFETY: localtime_r fills our own struct.
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&seconds, &mut local) };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        local.tm_year + 1900,
        local.tm_mon + 1,
        local.tm_mday,
        local.tm_hour,
        local.tm_min,
        local.tm_sec
    )
}

impl Coredump {
    /// The desktop entry id of an application the runtime started, from the
    /// app-danphe-<id>-<pid>.scope it runs in; empty for anything else.
    pub fn application_id(&self) -> String {
        let instance = scope_instance(&self.user_unit);
        match instance.rfind('-') {
            Some(dash) if dash > 0 => unescape(&instance[..dash]),
            _ => String::new(),
        }
    }

    /// The pid the runtime started the application with.
    pub fn application_pid(&self) -> u32 {
        let instance = scope_instance(&self.user_unit);
        match instance.rfind('-') {
            Some(dash) if dash > 0 => number::<u32>(&instance[dash + 1..], 10).unwrap_or(0),
            _ => 0,
        }
    }

    pub fn signal_description(&self) -> String {
        let description = if self.signal > 0 {
            // SAFETY: strsignal returns a string the C library keeps; copied at once.
            let text = unsafe { libc::strsignal(self.signal) };
            if text.is_null() { String::new() } else { unsafe { std::ffi::CStr::from_ptr(text) }.to_string_lossy().into_owned() }
        } else {
            String::new()
        };
        if self.signal_name.is_empty() {
            return description;
        }
        if description.is_empty() {
            return self.signal_name.clone();
        }
        format!("{description} ({})", self.signal_name)
    }

    /// Plain text for the clipboard.
    pub fn report(&self, name: &str) -> String {
        let mut text = format!("{name} quit unexpectedly\n");
        text.push_str(&format!("Executable: {}\n", self.executable));
        if !self.command_line.is_empty() {
            text.push_str(&format!("Command line: {}\n", self.command_line));
        }
        text.push_str(&format!("Signal: {}\n", self.signal_description()));
        if self.time > 0 {
            text.push_str(&format!("Time: {}\n", iso_time(self.time)));
        }
        for thread in &self.threads {
            text.push_str(&format!("\nThread {}:\n", thread.id));
            for (i, frame) in thread.frames.iter().enumerate() {
                let function = if frame.function.is_empty() { "??" } else { frame.function.as_str() };
                if frame.module.is_empty() {
                    text.push_str(&format!("#{i} 0x{:016x} {function}\n", frame.address));
                } else {
                    text.push_str(&format!("#{i} 0x{:016x} {function} ({} + 0x{:x})\n", frame.address, frame.module, frame.offset));
                }
            }
        }
        text
    }

    pub fn parse_stack_trace(message: &str) -> Vec<Thread> {
        let mut threads: Vec<Thread> = Vec::new();
        for line in message.split('\n') {
            let line = line.trim_matches(is_space);
            if let Some(id) = thread_line(line) {
                threads.push(Thread { id: id.to_owned(), frames: Vec::new() });
                continue;
            }
            let Some(thread) = threads.last_mut() else { continue };
            if let Some(frame) = frame_line(line) {
                thread.frames.push(frame);
            }
        }
        threads
    }

    /// Names the frames systemd-coredump left without a module, in code the
    /// program loaded other than as ELF, from the journal entry the program
    /// logged before it died: the symbols of its frames as "<address>
    /// <name>" lines and its modules as "<start> <end> <path>" lines,
    /// addresses in hexadecimal.
    pub fn add_program_symbols(&mut self, symbols: &str, modules: &str) {
        let mut names: BTreeMap<u64, String> = BTreeMap::new();
        for line in symbols.split('\n') {
            let Some(space) = line.find(' ') else { continue };
            if let Some(address) = number::<u64>(&line[..space], 16) {
                names.insert(address, line[space + 1..].to_owned());
            }
        }
        let mut ranges: Vec<(u64, u64, String)> = Vec::new();
        for line in modules.split('\n') {
            let Some(first) = line.find(' ') else { continue };
            let Some(second) = line[first + 1..].find(' ').map(|at| at + first + 1) else { continue };
            let (Some(start), Some(end)) = (number::<u64>(&line[..first], 16), number::<u64>(&line[first + 1..second], 16))
            else {
                continue;
            };
            if end <= start {
                continue;
            }
            let path = &line[second + 1..];
            let name = std::path::Path::new(path).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            ranges.push((start, end, name));
        }
        for thread in &mut self.threads {
            for frame in &mut thread.frames {
                if !frame.module.is_empty() {
                    continue;
                }
                if let Some((start, _, name)) = ranges.iter().find(|(start, end, _)| frame.address >= *start && frame.address < *end) {
                    frame.module = name.clone();
                    frame.offset = frame.address - start;
                }
                if frame.function.is_empty() {
                    if let Some(name) = names.get(&frame.address) {
                        frame.function = demangle(name);
                    }
                }
            }
        }
    }
}
