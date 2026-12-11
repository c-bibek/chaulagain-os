// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The physical disks and their traffic, from /proc/diskstats, and the
//! mounted file systems a person stores files on, from mountinfo.

use std::collections::HashMap;
use std::ffi::CString;

use crate::fileutil::{byte_rate, file_exists, read_file, split, split_fields, to_unsigned, trimmed, valid_utf8};
use crate::metrics::{Disk, Metrics, Volume};

pub struct DiskReader {
    proc_root: String,
    sys_root: String,
    previous: HashMap<String, (u64, u64)>,
}

impl DiskReader {
    pub fn new(proc_root: &str, sys_root: &str) -> DiskReader {
        DiskReader { proc_root: proc_root.to_owned(), sys_root: sys_root.to_owned(), previous: HashMap::new() }
    }

    pub fn sample(&mut self, metrics: &mut Metrics, elapsed: f64) {
        let mut disks = HashMap::new();
        let mut devices = Vec::new();
        let (mut disk_read, mut disk_write) = (0.0, 0.0);
        let statistics = read_file(&format!("{}/diskstats", self.proc_root));
        for line in split(&statistics, b'\n') {
            let values = split_fields(line);
            if values.len() < 14 {
                continue;
            }
            let name = valid_utf8(values[2]);
            let path = format!("{}/block/{name}", self.sys_root);
            if !file_exists(&format!("{path}/device")) {
                continue;
            }
            let read_bytes = to_unsigned(values[5]).wrapping_mul(512);
            let write_bytes = to_unsigned(values[9]).wrapping_mul(512);
            disks.insert(name.clone(), (read_bytes, write_bytes));
            let previous = self.previous.get(&name);
            let disk = Disk {
                model: valid_utf8(trimmed(&read_file(&format!("{path}/device/model")))),
                read: previous.map_or(0.0, |previous| byte_rate(read_bytes, previous.0, elapsed)),
                write: previous.map_or(0.0, |previous| byte_rate(write_bytes, previous.1, elapsed)),
                size: to_unsigned(trimmed(&read_file(&format!("{path}/size")))).wrapping_mul(512),
                name,
            };
            disk_read += disk.read;
            disk_write += disk.write;
            devices.push(disk);
        }
        metrics.disk_read = disk_read;
        metrics.disk_write = disk_write;
        metrics.disks = devices;
        self.previous = disks;
    }

    /// A mountinfo path with its octal escapes decoded.
    pub fn unescape_path(path: &[u8]) -> Vec<u8> {
        let octal = |index: usize| index < path.len() && (b'0'..=b'7').contains(&path[index]);
        let mut result = Vec::with_capacity(path.len());
        let mut i = 0;
        while i < path.len() {
            if path[i] == b'\\' && octal(i + 1) && octal(i + 2) && octal(i + 3) {
                let value = u32::from(path[i + 1] - b'0') * 64 + u32::from(path[i + 2] - b'0') * 8
                    + u32::from(path[i + 3] - b'0');
                result.push(value as u8);
                i += 4;
            } else {
                result.push(path[i]);
                i += 1;
            }
        }
        result
    }

    /// The mounted file systems a person stores files on, from mountinfo
    /// (the process's own, /proc/self/mountinfo, in the program).
    pub fn volumes(mount_info: &str) -> Vec<Volume> {
        struct Mount {
            id: u64,
            point: Vec<u8>,
            kind: Vec<u8>,
            device: Vec<u8>,
        }

        // The file systems a person would look for: none under /dev, /proc,
        // /sys, /var/run or /var/lock, no initrd rootfs, nothing hidden
        // under a later mount.
        let mut mounts = Vec::new();
        let contents = read_file(mount_info);
        for line in split(&contents, b'\n') {
            let fields = split(line, b' ');
            let mut separator = 6;
            while separator < fields.len() && fields[separator] != b"-" {
                separator += 1;
            }
            if separator + 2 >= fields.len() {
                continue;
            }
            let mount = Mount {
                id: to_unsigned(fields[0]),
                point: DiskReader::unescape_path(fields[4]),
                kind: fields[separator + 1].to_vec(),
                device: DiskReader::unescape_path(fields[separator + 2]),
            };
            let mut special = mount.kind == b"rootfs";
            for parent in [&b"/dev"[..], b"/proc", b"/sys", b"/var/run", b"/var/lock"] {
                special = special || is_within(parent, &mount.point);
            }
            if !special {
                mounts.push(mount);
            }
        }

        let mut volumes = Vec::new();
        for (index, mount) in mounts.iter().enumerate() {
            let id = mount_id(&mount.point);
            if id == 0 {
                let covered = mounts[index + 1..].iter().any(|later| is_within(&later.point, &mount.point));
                if covered {
                    continue;
                }
            } else if id != mount.id {
                continue;
            }

            let Some(info) = statvfs(&mount.point) else { continue };
            let total = (info.f_blocks as u64).wrapping_mul(info.f_frsize as u64);
            if total == 0 {
                continue;
            }
            if mount.kind == b"tmpfs"
                || mount.kind == b"devtmpfs"
                || mount.kind == b"squashfs"
                || mount.point.starts_with(b"/proc")
                || mount.point.starts_with(b"/sys")
            {
                continue;
            }
            volumes.push(Volume {
                mount: valid_utf8(&mount.point),
                device: valid_utf8(&mount.device),
                kind: valid_utf8(&mount.kind),
                total,
                available: (info.f_bavail as u64).wrapping_mul(info.f_frsize as u64),
                used: total.wrapping_sub((info.f_bfree as u64).wrapping_mul(info.f_frsize as u64)),
            });
        }
        volumes
    }
}

fn is_within(parent: &[u8], path: &[u8]) -> bool {
    path == parent || (path.starts_with(parent) && path.get(parent.len()) == Some(&b'/'))
}

// The mount a path is on now, which a later mount over it changes; 0 when
// unknown.
fn mount_id(path: &[u8]) -> u64 {
    let Ok(path) = CString::new(path) else { return 0 };
    // SAFETY: statx writes into the zeroed struct we own.
    unsafe {
        let mut info: libc::statx = std::mem::zeroed();
        if libc::statx(
            libc::AT_FDCWD,
            path.as_ptr(),
            libc::AT_NO_AUTOMOUNT | libc::AT_STATX_DONT_SYNC,
            libc::STATX_MNT_ID,
            &mut info,
        ) != 0
            || info.stx_mask & libc::STATX_MNT_ID == 0
        {
            return 0;
        }
        info.stx_mnt_id
    }
}

fn statvfs(path: &[u8]) -> Option<libc::statvfs> {
    let path = CString::new(path).ok()?;
    // SAFETY: statvfs writes into the zeroed struct we own.
    unsafe {
        let mut info: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(path.as_ptr(), &mut info) == 0).then_some(info)
    }
}
