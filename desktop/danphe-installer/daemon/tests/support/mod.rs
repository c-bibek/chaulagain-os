// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What the service's tests share: a disk the commands act on in memory, a
//! polkit and a logind answering on the test's end of a bus-less
//! connection with the types the real ones take, and values written out
//! with their D-Bus types, as dbus-contract.txt has them.

#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use danphe_installer_service::commands::{Ended, Runner};
use danphe_installer_service::InstallerService;
use futures_lite::{FutureExt, StreamExt, future};
use zbus::message::Type as MessageType;
use zbus::zvariant::{Array, Dict, OwnedValue, Signature, Value};
use zbus::{Connection, Message, MessageStream};

pub const BUS_NAME: &str = "org.danphe.Installer";
pub const PATH: &str = "/org/danphe/Installer";
pub const INTERFACE: &str = "org.danphe.Installer";

// ---------------------------------------------------------------------------
// Values with their types.

pub fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' | '"' => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out += &format!("\\x{:02x}", c as u32),
            c => out.push(c),
        }
    }
    out + "\""
}

// printf's %.17g, as the C++ side writes doubles.
fn g17(value: f64) -> String {
    let mut buffer = [0u8; 64];
    let format = c"%.17g";
    // SAFETY: the buffer is large enough for any %.17g, and snprintf stops at
    // its size anyway.
    let length = unsafe { libc::snprintf(buffer.as_mut_ptr().cast(), buffer.len(), format.as_ptr(), value) };
    String::from_utf8_lossy(&buffer[..length as usize]).into_owned()
}

pub fn describe(value: &Value<'_>) -> String {
    match value {
        Value::Bool(value) => format!("b:{value}"),
        Value::U8(value) => format!("y:{value}"),
        Value::I16(value) => format!("n:{value}"),
        Value::U16(value) => format!("q:{value}"),
        Value::I32(value) => format!("i:{value}"),
        Value::U32(value) => format!("u:{value}"),
        Value::I64(value) => format!("x:{value}"),
        Value::U64(value) => format!("t:{value}"),
        Value::F64(value) => format!("d:{}", g17(*value)),
        Value::Str(text) => format!("s:{}", quote(text.as_str())),
        Value::ObjectPath(path) => format!("o:{}", quote(path.as_str())),
        Value::Signature(signature) => format!("g:{}", quote(&signature.to_string())),
        Value::Value(inner) => format!("v:{}", describe(inner)),
        Value::Array(array) => {
            let elements: Vec<String> = array.inner().iter().map(describe).collect();
            format!("{}[{}]", array.signature(), elements.join(", "))
        }
        Value::Dict(dict) => {
            let entries: Vec<String> =
                dict.iter().map(|(key, value)| format!("{{{}, {}}}", describe(key), describe(value))).collect();
            format!("{}[{}]", dict.signature(), entries.join(", "))
        }
        Value::Structure(structure) => {
            let fields: Vec<String> = structure.fields().iter().map(describe).collect();
            format!("({})", fields.join(", "))
        }
        Value::Fd(_) => "h:?".into(),
    }
}

/// Reads what [`describe`] writes, arrays and dicts of the basic types.
pub struct Parser<'a> {
    text: &'a [u8],
    at: usize,
}

impl<'a> Parser<'a> {
    pub fn new(text: &'a str) -> Self {
        Parser { text: text.as_bytes(), at: 0 }
    }

    fn expect(&mut self, what: &[u8]) {
        assert!(self.text[self.at..].starts_with(what), "expected {:?} at {} of {}", what, self.at, String::from_utf8_lossy(self.text));
        self.at += what.len();
    }

    fn until(&mut self, stop: impl Fn(u8) -> bool) -> &'a [u8] {
        let start = self.at;
        while self.at < self.text.len() && !stop(self.text[self.at]) {
            self.at += 1;
        }
        &self.text[start..self.at]
    }

    pub fn quoted(&mut self) -> Vec<u8> {
        self.expect(b"\"");
        let mut out = Vec::new();
        loop {
            let c = self.text[self.at];
            self.at += 1;
            match c {
                b'"' => return out,
                b'\\' => {
                    let escaped = self.text[self.at];
                    self.at += 1;
                    if escaped == b'x' {
                        let hex = std::str::from_utf8(&self.text[self.at..self.at + 2]).unwrap();
                        out.push(u8::from_str_radix(hex, 16).unwrap());
                        self.at += 2;
                    } else {
                        out.push(escaped);
                    }
                }
                other => out.push(other),
            }
        }
    }

    fn number<T: std::str::FromStr>(&mut self) -> T
    where
        T::Err: std::fmt::Debug,
    {
        let digits = self.until(|c| !(c.is_ascii_digit() || c == b'-'));
        std::str::from_utf8(digits).unwrap().parse().unwrap()
    }

    fn list<T>(&mut self, mut element: impl FnMut(&mut Self) -> T) -> Vec<T> {
        self.expect(b"[");
        let mut items = Vec::new();
        while self.text[self.at] != b']' {
            items.push(element(self));
            if self.text[self.at] == b',' {
                self.expect(b", ");
            }
        }
        self.expect(b"]");
        items
    }

    pub fn value(&mut self) -> Value<'static> {
        if self.text[self.at] == b'a' {
            let signature = std::str::from_utf8(self.until(|c| c == b'[')).unwrap().to_owned();
            let signature = Signature::try_from(signature.as_str()).unwrap();
            return match &signature {
                Signature::Dict { key, value } => {
                    let (key, value) = (key.signature().clone(), value.signature().clone());
                    let mut dict = Dict::new(&key, &value);
                    for (k, v) in self.list(|parser| {
                        parser.expect(b"{");
                        let k = parser.value();
                        parser.expect(b", ");
                        let v = parser.value();
                        parser.expect(b"}");
                        (k, v)
                    }) {
                        dict.append(k, v).unwrap();
                    }
                    Value::Dict(dict)
                }
                Signature::Array(child) => {
                    let mut array = Array::new(child.signature());
                    for element in self.list(Parser::value) {
                        array.append(element).unwrap();
                    }
                    Value::Array(array)
                }
                other => panic!("not an array: {other}"),
            };
        }
        let code = self.text[self.at];
        self.at += 1;
        self.expect(b":");
        match code {
            b'b' => {
                let word = self.until(|c| !c.is_ascii_alphabetic());
                Value::Bool(word == b"true")
            }
            b'i' => Value::I32(self.number()),
            b'u' => Value::U32(self.number()),
            b'x' => Value::I64(self.number()),
            b't' => Value::U64(self.number()),
            b's' => Value::from(String::from_utf8(self.quoted()).unwrap()),
            b'o' => Value::ObjectPath(String::from_utf8(self.quoted()).unwrap().try_into().unwrap()),
            b'v' => Value::Value(Box::new(self.value())),
            other => panic!("type {} not read here", other as char),
        }
    }
}

pub fn parse(text: &str) -> Value<'static> {
    let mut parser = Parser::new(text);
    let value = parser.value();
    assert_eq!(parser.at, text.len(), "left over in {text}");
    value
}

/// The signature of a message's body as it came on the wire: "s" and a
/// single "(s)" apart.
pub fn raw_signature(message: &Message) -> String {
    let bytes: &[u8] = message.data().bytes();
    let little = bytes[0] == b'l';
    let number = |at: usize| -> u32 {
        let field: [u8; 4] = bytes[at..at + 4].try_into().unwrap();
        if little { u32::from_le_bytes(field) } else { u32::from_be_bytes(field) }
    };
    let align = |at: usize, to: usize| at.div_ceil(to) * to;
    let fields_end = 16 + number(12) as usize;
    let mut at = 16;
    while at < fields_end {
        at = align(at, 8);
        let code = bytes[at];
        let type_length = bytes[at + 1] as usize;
        let kind = &bytes[at + 2..at + 2 + type_length];
        at += 2 + type_length + 1;
        match kind {
            b"g" => {
                let length = bytes[at] as usize;
                let value = &bytes[at + 1..at + 1 + length];
                if code == 8 {
                    return String::from_utf8(value.to_vec()).unwrap();
                }
                at += 1 + length + 1;
            }
            b"s" | b"o" => {
                at = align(at, 4);
                at += 4 + number(at) as usize + 1;
            }
            b"u" => at = align(at, 4) + 4,
            other => panic!("header field type {other:?}"),
        }
    }
    String::new()
}

/// The body's bytes after the header, as marshalled.
pub fn body_bytes(message: &Message) -> Vec<u8> {
    message.body().data().bytes().to_vec()
}

// ---------------------------------------------------------------------------
// A disk the commands act on in memory.

#[derive(Clone, Debug, Default)]
pub struct FakePartition {
    pub number: u32,
    pub start: u64,
    pub size: u64,
    pub type_: String,
    pub name: String,
}

#[derive(Debug, Default)]
pub struct FakeDisk {
    pub table: String,
    pub partitions: Vec<FakePartition>,
    // By node: file system type, label, UUID.
    pub file_systems: BTreeMap<String, (String, String, String)>,
}

/// One command the installation ran: its words and its input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    pub command: Vec<String>,
    pub input: String,
}

pub struct FakeRunner {
    /// The disk the commands partition, such as /dev/loop7.
    pub disk: String,
    /// Where partition nodes appear, as udev would make them.
    pub host: PathBuf,
    pub state: Mutex<FakeDisk>,
    pub ran: Mutex<Vec<Ran>>,
    /// Commands whose words start with one of these fail with exit code 1.
    pub failing: Mutex<Vec<Vec<String>>>,
    /// The output of dpkg-query in the target.
    pub dpkg: Mutex<String>,
}

fn gpt_type(code: &str) -> String {
    match code {
        "U" => "C12A7328-F81F-11D2-BA4B-00A0C93EC93B".into(),
        "L" => "0FC63DAF-8483-4772-8E79-3D69D8477DE4".into(),
        "S" => "0657FD6D-A4AB-43C4-84E5-0933C84B4F4F".into(),
        other => other.to_uppercase(),
    }
}

impl FakeRunner {
    pub fn new(disk: &str, host: &Path) -> Arc<FakeRunner> {
        Arc::new(FakeRunner {
            disk: disk.into(),
            host: host.into(),
            state: Mutex::default(),
            ran: Mutex::default(),
            failing: Mutex::default(),
            dpkg: Mutex::new("ii  live-boot\nii  danphe-installer:amd64\nun  live-config\n".into()),
        })
    }

    pub fn node(&self, number: u32) -> String {
        let p = if self.disk.ends_with(|c: char| c.is_ascii_digit()) { "p" } else { "" };
        format!("{}{p}{number}", self.disk)
    }

    pub fn ran(&self) -> Vec<Ran> {
        self.ran.lock().unwrap().clone()
    }

    pub fn commands(&self) -> Vec<String> {
        self.ran().into_iter().map(|ran| ran.command.join(" ")).collect()
    }

    pub fn make_node(&self, number: u32) {
        let node = self.host.join(self.node(number).trim_start_matches('/'));
        fs::create_dir_all(node.parent().unwrap()).unwrap();
        fs::write(node, "").unwrap();
    }

    pub fn sfdisk_json(&self) -> String {
        let state = self.state.lock().unwrap();
        if state.table.is_empty() {
            return String::new();
        }
        let partitions: Vec<String> = state
            .partitions
            .iter()
            .map(|p| {
                format!(
                    "{{\"node\": \"{}\", \"start\": {}, \"size\": {}, \"type\": \"{}\"}}",
                    self.node(p.number),
                    p.start,
                    p.size,
                    if state.table == "gpt" { gpt_type(&p.type_) } else { p.type_.clone() }
                )
            })
            .collect();
        format!(
            "{{\"partitiontable\": {{\"label\": \"{}\", \"id\": \"X\", \"device\": \"{}\", \"unit\": \"sectors\", \
             \"sectorsize\": 512, \"partitions\": [{}]}}}}\n",
            state.table,
            self.disk,
            partitions.join(", ")
        )
    }

    fn lsblk_json(&self) -> String {
        let state = self.state.lock().unwrap();
        let children: Vec<String> = state
            .partitions
            .iter()
            .map(|p| {
                let node = self.node(p.number);
                let (fs_type, label) = state
                    .file_systems
                    .get(&node)
                    .map(|(t, l, _)| (format!("\"{t}\""), if l.is_empty() { "null".into() } else { format!("\"{l}\"") }))
                    .unwrap_or(("null".into(), "null".into()));
                format!("{{\"path\": \"{node}\", \"fstype\": {fs_type}, \"label\": {label}}}")
            })
            .collect();
        format!(
            "{{\"blockdevices\": [{{\"path\": \"{}\", \"fstype\": null, \"label\": null, \"children\": [{}]}}]}}\n",
            self.disk,
            children.join(", ")
        )
    }

    // The value after `flag` in a sfdisk line such as "start=2048, size=8".
    fn field(line: &str, name: &str) -> String {
        line.trim()
            .split(", ")
            .find_map(|part| part.strip_prefix(&format!("{name}=")))
            .unwrap_or_default()
            .trim_matches('"')
            .to_owned()
    }

    fn act(&self, words: &[String], input: &str) -> (i32, String) {
        let word = |index: usize| words.get(index).map(String::as_str).unwrap_or_default();
        match word(0) {
            "sfdisk" if words.iter().any(|w| w == "--json") => (0, self.sfdisk_json()),
            "sfdisk" if word(1) == "--wipe" => {
                let mut state = self.state.lock().unwrap();
                state.table = "gpt".into();
                state.partitions.clear();
                (0, format!("Checking that no-one is using this disk right now ... OK\r\nCreated a new GPT disklabel.\n"))
            }
            "sfdisk" if word(1) == "--delete" => {
                let mut state = self.state.lock().unwrap();
                let numbers: Vec<u32> = words[3..].iter().map(|n| n.parse().unwrap()).collect();
                state.partitions.retain(|p| !numbers.contains(&p.number));
                (0, String::new())
            }
            "sfdisk" if word(1) == "--append" => {
                let number = {
                    let mut state = self.state.lock().unwrap();
                    let number = (1..).find(|n| !state.partitions.iter().any(|p| p.number == *n)).unwrap();
                    state.partitions.push(FakePartition {
                        number,
                        start: FakeRunner::field(input, "start").parse().unwrap(),
                        size: FakeRunner::field(input, "size").parse().unwrap(),
                        type_: FakeRunner::field(input, "type"),
                        name: FakeRunner::field(input, "name"),
                    });
                    state.partitions.sort_by_key(|p| p.start);
                    number
                };
                self.make_node(number);
                (0, format!("Created a new partition {number}.\n"))
            }
            "wipefs" => {
                let mut state = self.state.lock().unwrap();
                state.table.clear();
                state.partitions.clear();
                (0, String::new())
            }
            program if program.starts_with("mkfs.") || program == "mkswap" => {
                let fs_type = program.strip_prefix("mkfs.").unwrap_or("swap").to_owned();
                let label = words.iter().position(|w| w == "-L" || w == "-n").map(|i| words[i + 1].clone()).unwrap_or_default();
                let device = words.last().unwrap().clone();
                let uuid = format!("UUID-{}", device.rsplit('/').next().unwrap());
                self.state.lock().unwrap().file_systems.insert(device, (fs_type, label, uuid));
                (0, "50%\r100%\rdone\n".into())
            }
            "blkid" => {
                let device = words.last().unwrap();
                let state = self.state.lock().unwrap();
                match state.file_systems.get(device) {
                    Some((_, _, uuid)) => (0, format!("{uuid}\n")),
                    None => (2, String::new()),
                }
            }
            "unsquashfs" => {
                let target = PathBuf::from(word(4));
                for (path, contents) in [
                    ("etc/group", "root:x:0:\nsudo:x:27:\naudio:x:29:\nnetdev:x:100:\n"),
                    ("etc/os-release", "ID=debian\nVERSION_CODENAME=trixie\n"),
                    ("etc/default/useradd", "SHELL=/bin/sh\n"),
                    ("usr/share/danphe/avatars/city-night.jpg", "picture"),
                    ("usr/sbin/locale-gen", "#!/bin/sh\n"),
                    ("var/lib/dbus/.keep", ""),
                    ("etc/machine-id", "live\n"),
                    ("etc/NetworkManager/system-connections/.keep", ""),
                    ("usr/lib/live/boot/x", "x"),
                ] {
                    let file = target.join(path);
                    fs::create_dir_all(file.parent().unwrap()).unwrap();
                    fs::write(file, contents).unwrap();
                }
                (0, "Parallel unsquashfs: Using 2 processors\n0\n25\n100\n".into())
            }
            "chroot" if word(2) == "dpkg-query" => (1, self.dpkg.lock().unwrap().clone()),
            "chroot" if word(2) == "apt-get" && words.last().is_some_and(|w| w == "update") => {
                let lists = PathBuf::from(word(1)).join("var/lib/apt/lists");
                fs::create_dir_all(&lists).unwrap();
                fs::write(lists.join("_run_live_medium_dists_trixie_InRelease"), "x").unwrap();
                fs::write(lists.join("deb.debian.org_debian_dists_trixie_InRelease"), "x").unwrap();
                (0, String::new())
            }
            "chroot" if word(2) == "useradd" => {
                let home = PathBuf::from(word(1)).join("home").join(words.last().unwrap());
                fs::create_dir_all(home).unwrap();
                (0, String::new())
            }
            "systemd-machine-id-setup" => {
                let root = word(1).strip_prefix("--root=").unwrap().to_owned();
                fs::write(PathBuf::from(root).join("etc/machine-id"), "new\n").unwrap();
                (0, "Initializing machine ID from random generator.\n".into())
            }
            _ => (0, String::new()),
        }
    }
}

impl Runner for FakeRunner {
    fn run(&self, command: &[OsString], input: &[u8], output: &mut dyn FnMut(&[u8])) -> io::Result<Ended> {
        let words: Vec<String> = command.iter().map(|word| word.to_string_lossy().into_owned()).collect();
        let input = String::from_utf8_lossy(input).into_owned();
        self.ran.lock().unwrap().push(Ran { command: words.clone(), input: input.clone() });
        if self.failing.lock().unwrap().iter().any(|prefix| words.starts_with(prefix)) {
            output(b"line one\nline two\rline three\nline four\nline five\n");
            return Ok(Ended::Exited(1));
        }
        let (code, text) = self.act(&words, &input);
        output(text.as_bytes());
        Ok(Ended::Exited(code))
    }

    fn output(&self, program: &str, arguments: &[&OsStr], _timeout: Duration) -> Option<Vec<u8>> {
        let mut words = vec![program.to_owned()];
        words.extend(arguments.iter().map(|word| word.to_string_lossy().into_owned()));
        self.ran.lock().unwrap().push(Ran { command: words, input: String::new() });
        match program {
            "sfdisk" => Some(self.sfdisk_json().into_bytes()),
            "lsblk" => Some(self.lsblk_json().into_bytes()),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// The live system's files.

/// A scratch live system: its sysfs with the test disk, its passwd, zone
/// and locale lists, and the target and log of the installation.
pub struct Scratch {
    pub root: danphe_base::file::TemporaryDirectory,
}

impl Scratch {
    pub fn new(disk_name: &str, sectors: u64) -> Scratch {
        let root = danphe_base::file::TemporaryDirectory::new(std::env::temp_dir(), "installer-host-").unwrap();
        let scratch = Scratch { root };
        scratch.write(&format!("sys/block/{disk_name}/size"), &format!("{sectors}\n"));
        scratch.write("etc/passwd", "root:x:0:0:root:/root:/bin/bash\nuser:x:1000:1000::/home/user:/bin/bash\n");
        scratch.write("usr/share/i18n/SUPPORTED", "de_DE.UTF-8 UTF-8\nen_US.UTF-8 UTF-8\n");
        scratch.write("usr/share/zoneinfo/Asia/Singapore", "TZif");
        scratch.write("medium/live/filesystem.squashfs", "hsqs");
        scratch.write("proc/swaps", "Filename\tType\tSize\tUsed\tPriority\n/dev/zram0 partition 100 0 100\n");
        scratch.write("proc/self/mounts", "sysfs /sys sysfs rw 0 0\n");
        scratch.write("etc/default/locale", "LANG=en_US.UTF-8\n");
        scratch.write("etc/default/keyboard", "XKBLAYOUT=\"us\"\n");
        fs::create_dir_all(scratch.path("target")).unwrap();
        fs::create_dir_all(scratch.path("dev")).unwrap();
        scratch
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.root.path().join(relative)
    }

    pub fn write(&self, relative: &str, contents: &str) {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    pub fn settings(&self, disk: &str) -> danphe_installer_service::Settings {
        let mut settings = danphe_installer_service::Settings::default();
        settings.paths.host = self.root.path().to_owned();
        settings.paths.squashfs = self.path("medium/live/filesystem.squashfs");
        settings.paths.medium = self.path("medium");
        settings.paths.target = self.path("target");
        settings.paths.log = self.path("installer.log");
        settings.test_disks = vec![disk.to_owned()];
        settings
    }
}

// ---------------------------------------------------------------------------
// The bus: the service's end and the test's, with polkit and logind there.

/// One thing the service sent, in the order it sent them.
#[derive(Clone, Debug)]
pub struct Sent {
    pub kind: &'static str,
    pub member: String,
    pub signature: String,
    pub message: Message,
}

/// How the stand-in polkit answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolkitAnswer {
    Yes,
    No,
    Error,
}

#[derive(Clone)]
pub struct System {
    pub connection: Connection,
    pub sent: Arc<Mutex<Vec<Sent>>>,
    pub polkit: Arc<Mutex<(PolkitAnswer, Duration)>>,
    /// The read ends of the pipes logind handed out.
    pub inhibitors: Arc<Mutex<Vec<OwnedFd>>>,
}

fn pipe() -> (OwnedFd, OwnedFd) {
    let mut ends = [0; 2];
    // SAFETY: room for the two descriptors.
    assert_eq!(unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
    // SAFETY: new descriptors of ours.
    unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) }
}

/// Whether the descriptor logind handed out last is still open anywhere.
pub fn held(read_end: &OwnedFd) -> bool {
    let mut descriptor = libc::pollfd { fd: read_end.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: one valid pollfd.
    unsafe { libc::poll(&mut descriptor, 1, 0) == 0 }
}

impl System {
    pub fn sent(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }

    /// The service's calls and signals, as "call Inhibit", "signal Progress".
    pub fn log(&self) -> Vec<String> {
        self.sent().iter().map(|sent| format!("{} {}", sent.kind, sent.member)).collect()
    }

    pub fn set_polkit(&self, answer: PolkitAnswer, delay: Duration) {
        *self.polkit.lock().unwrap() = (answer, delay);
    }

    // polkit's and logind's answers, with the types the laptop's have:
    // CheckAuthorization (sa{sv})sa{ss}us -> (bba{ss}), Inhibit ssss -> h.
    async fn answer(&self, message: Message) {
        let header = message.header();
        let member = header.member().map(|m| m.to_string()).unwrap_or_default();
        let signature = raw_signature(&message);
        match (header.interface().map(|i| i.as_str()), member.as_str()) {
            (Some("org.freedesktop.PolicyKit1.Authority"), "CheckAuthorization") => {
                assert_eq!(header.path().map(|p| p.as_str()), Some("/org/freedesktop/PolicyKit1/Authority"));
                assert_eq!(header.destination().map(|d| d.to_string()).as_deref(), Some("org.freedesktop.PolicyKit1"));
                assert_eq!(signature, "(sa{sv})sa{ss}us", "polkit takes no other types");
                let (answer, delay) = *self.polkit.lock().unwrap();
                async_io::Timer::after(delay).await;
                match answer {
                    PolkitAnswer::Error => {
                        let _ = self.connection.reply_error(&header, "org.freedesktop.PolicyKit1.Error.Failed", &"The stand-in refuses").await;
                    }
                    answer => {
                        let result = (answer == PolkitAnswer::Yes, false, HashMap::<String, String>::new());
                        // One struct, as polkitd answers.
                        let _ = self.connection.reply(&header, &(result,)).await;
                    }
                }
            }
            (Some("org.freedesktop.login1.Manager"), "Inhibit") => {
                assert_eq!(header.path().map(|p| p.as_str()), Some("/org/freedesktop/login1"));
                assert_eq!(header.destination().map(|d| d.to_string()).as_deref(), Some("org.freedesktop.login1"));
                assert_eq!(signature, "ssss", "logind takes no other types");
                let (read, write) = pipe();
                self.inhibitors.lock().unwrap().push(read);
                let fd = zbus::zvariant::OwnedFd::from(write);
                let _ = self.connection.reply(&header, &(fd,)).await;
            }
            _ => {}
        }
    }
}

/// The service's end and the test's end of one connection; polkit and
/// logind answer at the test's.
pub async fn connect(service: &InstallerService) -> (Connection, System) {
    let (service_end, test_end) = UnixStream::pair().unwrap();
    let service_end = zbus::connection::Builder::unix_stream(service_end).server(zbus::Guid::generate()).unwrap().p2p();
    let service_end = service.serve_at(service_end).unwrap().build();
    let test_end = zbus::connection::Builder::unix_stream(test_end).p2p().build();
    let (service_end, test_end) = future::zip(service_end, test_end).await;
    let (service_end, test_end) = (service_end.unwrap(), test_end.unwrap());

    let system = System {
        connection: test_end.clone(),
        sent: Arc::default(),
        polkit: Arc::new(Mutex::new((PolkitAnswer::Yes, Duration::ZERO))),
        inhibitors: Arc::default(),
    };
    let listener = system.clone();
    let mut stream = MessageStream::from(&test_end);
    test_end
        .executor()
        .spawn(
            async move {
                while let Some(Ok(message)) = stream.next().await {
                    let header = message.header();
                    let member = header.member().map(|m| m.to_string()).unwrap_or_default();
                    let kind = match message.message_type() {
                        MessageType::MethodCall => "call",
                        MessageType::Signal => "signal",
                        MessageType::MethodReturn => "reply",
                        MessageType::Error => "error",
                    };
                    let signature = raw_signature(&message);
                    listener.sent.lock().unwrap().push(Sent { kind, member, signature, message: message.clone() });
                    if kind == "call" {
                        let answering = listener.clone();
                        listener.connection.executor().spawn(async move { answering.answer(message).await }, "answer").detach();
                    }
                }
            },
            "system",
        )
        .detach();
    (service_end, system)
}

/// The reply to a call of the service, or the error's name and text.
pub async fn call<B>(connection: &Connection, method: &str, body: &B) -> Result<Message, (String, String)>
where
    B: serde::ser::Serialize + zbus::zvariant::DynamicType,
{
    match connection.call_method(Some(BUS_NAME), PATH, Some(INTERFACE), method, body).await {
        Ok(reply) => Ok(reply),
        Err(zbus::Error::MethodError(name, text, _)) => Err((name.to_string(), text.unwrap_or_default())),
        Err(error) => panic!("{method}: {error}"),
    }
}

pub async fn within<T>(limit: Duration, work: impl std::future::Future<Output = T>) -> T {
    let late = async {
        async_io::Timer::after(limit).await;
        None
    };
    async { Some(work.await) }.or(late).await.expect("timed out")
}

/// Waits until `done` holds, up to five seconds.
pub async fn until(mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..1000 {
        if done() {
            return true;
        }
        async_io::Timer::after(Duration::from_millis(5)).await;
    }
    done()
}

pub fn owned(value: Value<'_>) -> OwnedValue {
    value.try_to_owned().unwrap()
}
