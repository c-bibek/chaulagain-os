// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A disk's partitions as sfdisk and lsblk tell them, and the file systems
//! the service can make.

use std::ffi::{CString, OsStr};
use std::path::Path;
use std::time::Duration;

use danphe_installer_common::partitioning::{DiskLayout, ExistingPartition, FILE_SYSTEMS};
use danphe_installer_common::text;
use serde_json::Value as Json;

use crate::commands::Runner;

/// How long sfdisk and lsblk may take to answer.
const QUESTION_TIMEOUT: Duration = Duration::from_secs(10);

// A JSON number as a whole number, rounded, as the window's JSON reader
// reads numbers: as doubles, the ends of the range kept.
fn to_int(value: &Json, fallback: i64) -> i64 {
    let Some(number) = value.as_f64().filter(|number| number.is_finite()) else { return fallback };
    if number >= 9_223_372_036_854_775_807.0 {
        return i64::MAX;
    }
    if number <= -9_223_372_036_854_775_808.0 {
        return i64::MIN;
    }
    number.round() as i64
}

fn to_string(value: &Json) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn member<'a>(value: &'a Json, key: &str) -> &'a Json {
    value.get(key).unwrap_or(&Json::Null)
}

fn elements(value: &Json) -> &[Json] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

// The partition number at the end of a device node: 2 for /dev/sda2 and
// /dev/nvme0n1p2.
fn number_of(node: &str) -> i32 {
    let digits = node.bytes().rev().take_while(u8::is_ascii_digit).count();
    text::to_number(&node.as_bytes()[node.len() - digits..]).unwrap_or(0)
}

/// The table and partitions of sfdisk --json, sizes in bytes; none when
/// the text is not sfdisk's.
pub fn parse_sfdisk(json: &[u8]) -> Option<DiskLayout> {
    let document: Json = serde_json::from_slice(json).ok()?;
    let table = member(&document, "partitiontable");
    if !table.is_object() {
        return None;
    }
    let sector_size = to_int(member(table, "sectorsize"), 512) as u64;
    let mut layout = DiskLayout {
        disk: to_string(member(table, "device")),
        table: to_string(member(table, "label")),
        sector_size,
        ..DiskLayout::default()
    };
    for entry in elements(member(table, "partitions")) {
        let path = to_string(member(entry, "node"));
        layout.partitions.push(ExistingPartition {
            number: number_of(&path),
            path,
            start: (to_int(member(entry, "start"), 0) as u64).wrapping_mul(sector_size),
            size: (to_int(member(entry, "size"), 0) as u64).wrapping_mul(sector_size),
            type_: to_string(member(entry, "type")).to_ascii_lowercase(),
            ..ExistingPartition::default()
        });
    }
    Some(layout)
}

// lsblk nests partitions under their disk, or lists them beside it.
fn add_device_file_systems(layout: &mut DiskLayout, devices: &Json) {
    for device in elements(devices) {
        let path = to_string(member(device, "path"));
        for partition in layout.partitions.iter_mut().filter(|partition| partition.path == path) {
            partition.fs_type = to_string(member(device, "fstype"));
            partition.label = to_string(member(device, "label"));
        }
        add_device_file_systems(layout, member(device, "children"));
    }
}

/// Adds the file systems and labels of lsblk --json --bytes --output
/// PATH,FSTYPE,LABEL to the partitions.
pub fn add_file_systems(layout: &mut DiskLayout, lsblk_json: &[u8]) {
    if let Ok(document) = serde_json::from_slice::<Json>(lsblk_json) {
        add_device_file_systems(layout, member(&document, "blockdevices"));
    }
}

/// The disk as it is now; a disk without a partition table has none and no
/// partitions. None when sysfs under `sys` does not know the disk.
pub fn read_layout(disk: &str, sys: &Path, runner: &dyn Runner) -> Option<DiskLayout> {
    let name = disk.rsplit('/').next().unwrap_or(disk);
    let size = std::fs::read(sys.join("block").join(name).join("size")).unwrap_or_default();
    let sectors: u64 = text::to_number(&size).filter(|&sectors| sectors != 0)?;

    let mut layout = DiskLayout::default();
    let disk_argument = OsStr::new(disk);
    if let Some(output) = runner.output("sfdisk", &[OsStr::new("--json"), disk_argument], QUESTION_TIMEOUT) {
        if let Some(parsed) = parse_sfdisk(&output) {
            layout = parsed;
        }
    }
    layout.disk = disk.to_owned();
    // The kernel counts 512-byte sectors here whatever the device's own.
    layout.size = sectors.wrapping_mul(512);
    let arguments = ["--json", "--bytes", "--output", "PATH,FSTYPE,LABEL"].map(OsStr::new);
    if let Some(output) = runner.output("lsblk", &[&arguments[..], &[disk_argument]].concat(), QUESTION_TIMEOUT) {
        add_file_systems(&mut layout, &output);
    }
    Some(layout)
}

/// The program that makes the file system, with its arguments before the
/// device.
pub fn mkfs_command(fs_type: &str, label: &str) -> Vec<String> {
    let mut command: Vec<String> = match fs_type {
        "ext4" => vec!["mkfs.ext4", "-F", "-q"],
        "btrfs" => vec!["mkfs.btrfs", "-f", "-q"],
        "xfs" => vec!["mkfs.xfs", "-f", "-q"],
        "vfat" => vec!["mkfs.vfat", "-F", "32"],
        _ => vec!["mkswap"],
    }
    .into_iter()
    .map(String::from)
    .collect();
    if !label.is_empty() {
        command.push(if fs_type == "vfat" { "-n" } else { "-L" }.into());
        command.push(label.into());
    }
    command
}

fn is_executable(path: &str) -> bool {
    let Ok(path) = CString::new(path) else { return false };
    // SAFETY: a valid C string.
    unsafe { libc::access(path.as_ptr(), libc::X_OK) == 0 }
}

/// The file systems of [`FILE_SYSTEMS`] whose tools are installed.
pub fn available_file_systems() -> Vec<String> {
    FILE_SYSTEMS
        .iter()
        .filter(|fs_type| {
            let program = &mkfs_command(fs_type, "")[0];
            is_executable(&format!("/usr/sbin/{program}")) || is_executable(&format!("/sbin/{program}"))
        })
        .map(|fs_type| fs_type.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // partitioning_test.cpp's Layout.parse.
    #[test]
    fn parses_sfdisk_and_lsblk() {
        let sfdisk = br#"{
   "partitiontable": {
      "label": "gpt", "id": "X", "device": "/dev/nvme0n1", "unit": "sectors",
      "firstlba": 2048, "lastlba": 1000215182, "sectorsize": 512,
      "partitions": [
         {"node": "/dev/nvme0n1p1", "start": 2048, "size": 1048576, "type": "C12A7328-F81F-11D2-BA4B-00A0C93EC93B", "uuid": "A"},
         {"node": "/dev/nvme0n1p2", "start": 1050624, "size": 999161856, "type": "0FC63DAF-8483-4772-8E79-3D69D8477DE4", "uuid": "B"}
      ]
   }
}"#;
        let mut layout = parse_sfdisk(sfdisk).unwrap();
        assert_eq!(layout.table, "gpt");
        assert_eq!(layout.partitions.len(), 2);
        assert_eq!(layout.partitions[1].number, 2);
        assert_eq!(layout.partitions[1].start, 1050624 * 512);
        assert_eq!(layout.partitions[0].type_, "c12a7328-f81f-11d2-ba4b-00a0c93ec93b");

        add_file_systems(
            &mut layout,
            br#"{"blockdevices": [{"path": "/dev/nvme0n1", "fstype": null, "label": null,
        "children": [{"path": "/dev/nvme0n1p1", "fstype": "vfat", "label": null},
                     {"path": "/dev/nvme0n1p2", "fstype": "ext4", "label": "root"}]}]}"#,
        );
        assert_eq!(layout.partitions[0].fs_type, "vfat");
        assert_eq!(layout.partitions[1].label, "root");

        // Partitions beside the disk rather than under it.
        layout.partitions[1].fs_type.clear();
        add_file_systems(
            &mut layout,
            br#"{"blockdevices": [{"path": "/dev/nvme0n1", "fstype": null, "label": null},
        {"path": "/dev/nvme0n1p2", "fstype": "btrfs", "label": null}]}"#,
        );
        assert_eq!(layout.partitions[1].fs_type, "btrfs");
        assert!(parse_sfdisk(b"sfdisk: failed").is_none());
    }

    // An MBR table with 4096-byte sectors, and numbers the reader rounds.
    #[test]
    fn parses_other_sector_sizes_and_types() {
        let layout = parse_sfdisk(
            br#"{"partitiontable": {"label": "dos", "device": "/dev/sdb", "sectorsize": 4096,
               "partitions": [{"node": "/dev/sdb1", "start": 256, "size": 2.6, "type": "83"},
                              {"node": "/dev/sdb12", "start": 1000, "size": 10, "type": "EF"}]}}"#,
        )
        .unwrap();
        assert_eq!(layout.table, "dos");
        assert_eq!(layout.sector_size, 4096);
        assert_eq!(layout.partitions[0].start, 256 * 4096);
        assert_eq!(layout.partitions[0].size, 3 * 4096);
        assert_eq!(layout.partitions[1].number, 12);
        assert_eq!(layout.partitions[1].type_, "ef");
        assert_eq!(parse_sfdisk(br#"{"partitiontable": {}}"#).unwrap().sector_size, 512);
        assert!(parse_sfdisk(br#"{"partitiontable": 3}"#).is_none());
        assert_eq!(number_of("/dev/sda"), 0);
        assert_eq!(number_of(""), 0);
    }

    #[test]
    fn mkfs_commands() {
        assert_eq!(mkfs_command("ext4", "Danphe"), ["mkfs.ext4", "-F", "-q", "-L", "Danphe"]);
        assert_eq!(mkfs_command("vfat", "EFI"), ["mkfs.vfat", "-F", "32", "-n", "EFI"]);
        assert_eq!(mkfs_command("btrfs", ""), ["mkfs.btrfs", "-f", "-q"]);
        assert_eq!(mkfs_command("xfs", ""), ["mkfs.xfs", "-f", "-q"]);
        assert_eq!(mkfs_command("swap", ""), ["mkswap"]);
        assert_eq!(mkfs_command("ntfs", ""), ["mkswap"]);
    }
}
