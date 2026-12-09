// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The whole disks the system can go on, as sysfs lists them, and the names
//! of their partitions.

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use danphe_installer_common::text;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Disk {
    /// As /dev/<name>.
    pub path: String,
    pub model: String,
    pub size: u64,
    pub removable: bool,
}

fn read_simplified(path: &Path) -> Vec<u8> {
    fs::read(path).map(|contents| text::simplified(&contents)).unwrap_or_default()
}

fn is_skipped_name(name: &[u8]) -> bool {
    [&b"loop"[..], b"ram", b"zram", b"sr", b"fd", b"dm-", b"md", b"nbd"].iter().any(|prefix| name.starts_with(prefix))
}

/// The whole disks the system can go on, from sysfs under `sys`: no loop,
/// RAM, optical, mapped or read-only devices, and not `excluded` (a name
/// such as "sda"), the disk the live system runs from. Fixed disks first,
/// each kind by path.
pub fn list_disks(sys: &Path, excluded: &[u8]) -> Vec<Disk> {
    let mut disks = Vec::new();
    let Ok(entries) = fs::read_dir(sys.join("block")) else { return disks };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.as_bytes();
        if is_skipped_name(name) || name == excluded {
            continue;
        }
        let directory = entry.path();
        if read_simplified(&directory.join("ro")) == b"1" {
            continue;
        }
        let sectors: Option<u64> = text::to_number(&read_simplified(&directory.join("size")));
        let Some(sectors) = sectors.filter(|&sectors| sectors != 0) else { continue };

        // The kernel counts 512-byte sectors here whatever the device's own.
        let mut removable = read_simplified(&directory.join("removable")) == b"1";
        if fs::canonicalize(&directory).is_ok_and(|device| device.as_os_str().as_bytes().windows(4).any(|w| w == b"/usb"))
        {
            removable = true;
        }
        let vendor = read_simplified(&directory.join("device/vendor"));
        let mut model = read_simplified(&directory.join("device/model"));
        if !vendor.is_empty() && vendor != b"ATA" && !model.starts_with(&vendor) {
            let mut named = vendor.clone();
            named.push(b' ');
            named.extend_from_slice(&model);
            model = named;
        }
        let model = text::simplified(&model);
        disks.push(Disk {
            path: format!("/dev/{}", String::from_utf8_lossy(name)),
            model: String::from_utf8_lossy(&model).into_owned(),
            size: sectors.wrapping_mul(512),
            removable,
        });
    }
    disks.sort_by(|a, b| a.removable.cmp(&b.removable).then_with(|| a.path.cmp(&b.path)));
    disks
}

/// The name of the whole disk holding the file system mounted at `path`,
/// such as "sda" for a medium on sda1; empty when it is on no disk.
pub fn disk_of_mount(path: &Path, sys: &Path) -> Vec<u8> {
    let Ok(metadata) = fs::metadata(path) else { return Vec::new() };
    let device = metadata.dev();
    let (major, minor) = (libc::major(device), libc::minor(device));
    if major == 0 {
        return Vec::new();
    }
    let Ok(mut device) = fs::canonicalize(sys.join(format!("dev/block/{major}:{minor}"))) else { return Vec::new() };
    if device.join("partition").exists() {
        device.pop();
    }
    device.file_name().map(|name| name.as_bytes().to_vec()).unwrap_or_default()
}

fn ends_in_digit(disk: &str) -> bool {
    disk.bytes().last().is_some_and(|c| c.is_ascii_digit())
}

/// The path of partition `number` on `disk`: /dev/sda2, /dev/nvme0n1p2.
pub fn partition_path(disk: &str, number: i32) -> String {
    format!("{disk}{}{number}", if ends_in_digit(disk) { "p" } else { "" })
}

/// The device is the disk or one of its partitions; /dev/sda1 is on
/// /dev/sda, /dev/loop10 is not on /dev/loop1.
pub fn is_on_disk(device: &[u8], disk: &str) -> bool {
    let disk_bytes = disk.as_bytes();
    if device == disk_bytes {
        return true;
    }
    let Some(mut number) = device.strip_prefix(disk_bytes).filter(|_| !disk.is_empty()) else { return false };
    if ends_in_digit(disk) {
        let Some(rest) = number.strip_prefix(b"p") else { return false };
        number = rest;
    }
    !number.is_empty() && number.iter().all(u8::is_ascii_digit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    // disks_test.cpp's Disks.list.
    #[test]
    fn lists_whole_writable_disks_fixed_ones_first() {
        let sys = danphe_base::file::TemporaryDirectory::new("/tmp", "installer-test").unwrap();
        let block = sys.path().join("block");
        write(&block.join("nvme0n1/size"), "1000215216\n");
        write(&block.join("nvme0n1/ro"), "0\n");
        write(&block.join("nvme0n1/removable"), "0\n");
        write(&block.join("nvme0n1/device/model"), "Fast  SSD 512GB   \n");
        write(&block.join("sda/size"), "60000000\n");
        write(&block.join("sda/removable"), "1\n");
        write(&block.join("sda/device/vendor"), "Acme \n");
        write(&block.join("sda/device/model"), "Ultra\n");
        write(&block.join("sdb/size"), "60000000\n");
        write(&block.join("loop0/size"), "100\n");
        write(&block.join("zram0/size"), "100\n");
        write(&block.join("sr0/size"), "100\n");
        write(&block.join("sdc/size"), "100\n");
        write(&block.join("sdc/ro"), "1\n");
        write(&block.join("sdd/size"), "0\n");

        let disks = list_disks(sys.path(), b"sdb");
        assert_eq!(disks.len(), 2);
        assert_eq!(disks[0].path, "/dev/nvme0n1");
        assert_eq!(disks[0].model, "Fast SSD 512GB");
        assert_eq!(disks[0].size, 1000215216 * 512);
        assert!(!disks[0].removable);
        assert_eq!(disks[1].path, "/dev/sda");
        assert_eq!(disks[1].model, "Acme Ultra");
        assert!(disks[1].removable);
    }

    // A disk on USB is removable whatever it says, and an ATA vendor is
    // left out of the name.
    #[test]
    fn usb_disks_are_removable_and_ata_is_no_vendor() {
        let sys = danphe_base::file::TemporaryDirectory::new("/tmp", "installer-test").unwrap();
        let usb = sys.path().join("devices/pci0000:00/usb2/2-1/block/sdb");
        write(&usb.join("size"), "1000\n");
        write(&usb.join("removable"), "0\n");
        write(&usb.join("device/vendor"), "ATA\n");
        write(&usb.join("device/model"), "Portable  SSD\n");
        fs::create_dir_all(sys.path().join("block")).unwrap();
        std::os::unix::fs::symlink(&usb, sys.path().join("block/sdb")).unwrap();
        let disks = list_disks(sys.path(), b"");
        assert_eq!(disks, [Disk { path: "/dev/sdb".into(), model: "Portable SSD".into(), size: 512_000, removable: true }]);
        assert!(list_disks(&sys.path().join("missing"), b"").is_empty());
    }

    // Plan.partitionPaths.
    #[test]
    fn partition_paths() {
        assert_eq!(partition_path("/dev/sda", 2), "/dev/sda2");
        assert_eq!(partition_path("/dev/nvme0n1", 1), "/dev/nvme0n1p1");
        assert_eq!(partition_path("/dev/mmcblk0", 2), "/dev/mmcblk0p2");
        assert_eq!(partition_path("/dev/loop7", 2), "/dev/loop7p2");
    }

    // Plan.onDisk.
    #[test]
    fn devices_on_a_disk() {
        assert!(is_on_disk(b"/dev/sda", "/dev/sda"));
        assert!(is_on_disk(b"/dev/sda1", "/dev/sda"));
        assert!(is_on_disk(b"/dev/sda12", "/dev/sda"));
        assert!(!is_on_disk(b"/dev/sdaa", "/dev/sda"));
        assert!(!is_on_disk(b"/dev/sdb1", "/dev/sda"));
        assert!(is_on_disk(b"/dev/nvme0n1p2", "/dev/nvme0n1"));
        assert!(!is_on_disk(b"/dev/nvme0n10", "/dev/nvme0n1"));
        assert!(!is_on_disk(b"/dev/loop10", "/dev/loop1"));
        assert!(is_on_disk(b"/dev/loop1p1", "/dev/loop1"));
        assert!(!is_on_disk(b"/dev/loop1p", "/dev/loop1"));
        assert!(!is_on_disk(b"/dev/sda1", ""));
        assert!(is_on_disk(b"", ""));
    }

    #[test]
    fn the_disk_of_a_mount() {
        // /proc is on no disk.
        assert_eq!(disk_of_mount(Path::new("/proc"), Path::new("/sys")), b"");
        assert_eq!(disk_of_mount(Path::new("/nonexistent"), Path::new("/sys")), b"");
    }
}
