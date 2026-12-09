// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A disk as it is and the partitions it will have. A plan is edited in
//! memory; nothing touches the disk until the service installs it.
//!
//! Sizes and starts are in bytes. Arithmetic on them wraps as unsigned
//! 64-bit numbers do, so that no start or size a caller sends can stop the
//! service.

use std::collections::BTreeSet;

use danphe_base::i18n::{format, tr};
use zbus::zvariant::Value;

use crate::variant::{self, VariantMap, value, value_or};

pub const MIB: u64 = 1 << 20;
/// The least for the system partition, the system and its updates.
pub const MINIMUM_ROOT_SIZE: u64 = 12_000_000_000;
pub const MINIMUM_ESP_SIZE: u64 = 32 * MIB;
pub const ESP_SIZE: u64 = 512 * MIB;

/// What a partition is for, besides a directory: swap, or the space the
/// boot loader's core takes on a GPT disk booted by a BIOS.
pub const MOUNT_SWAP: &str = "swap";
pub const MOUNT_BIOS_BOOT: &str = "bios-boot";

const BIOS_BOOT_TYPE: &str = "21686148-6449-6e6f-744e-656564454649";

/// The mount points a partition can be given, in the order offered.
pub const MOUNT_POINTS: [&str; 10] =
    ["/", "/boot/efi", "/home", "/boot", "/var", "/opt", "/srv", "/tmp", MOUNT_SWAP, MOUNT_BIOS_BOOT];
/// The file systems a partition can be formatted with, in the order offered.
pub const FILE_SYSTEMS: [&str; 5] = ["ext4", "btrfs", "xfs", "vfat", "swap"];

fn align_up(value: u64) -> u64 {
    value.wrapping_add(MIB - 1) / MIB * MIB
}

fn align_down(value: u64) -> u64 {
    value / MIB * MIB
}

// Kept as they are, these hold data worth keeping; anything else is part of
// the system and starts empty.
fn can_keep(mount_point: &str) -> bool {
    mount_point == "/home" || mount_point == "/boot/efi" || mount_point == MOUNT_SWAP
}

fn is_linux_file_system(fs_type: &str) -> bool {
    matches!(fs_type, "ext4" | "btrfs" | "xfs")
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExistingPartition {
    pub number: i32,
    pub path: String,
    pub start: u64,
    pub size: u64,
    /// A GPT type GUID or an MBR type such as "83", lower case.
    pub type_: String,
    pub fs_type: String,
    pub label: String,
}

/// A disk as sfdisk and lsblk see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskLayout {
    pub disk: String,
    pub size: u64,
    pub sector_size: u64,
    /// "gpt", "dos", or empty without a partition table.
    pub table: String,
    pub partitions: Vec<ExistingPartition>,
}

impl Default for DiskLayout {
    fn default() -> Self {
        DiskLayout { disk: String::new(), size: 0, sector_size: 512, table: String::new(), partitions: Vec::new() }
    }
}

impl DiskLayout {
    /// GetLayout's answer.
    pub fn to_map(&self) -> VariantMap {
        let partitions: Vec<VariantMap> = self
            .partitions
            .iter()
            .map(|partition| {
                variant::map([
                    ("number", Value::I32(partition.number)),
                    ("path", Value::from(partition.path.as_str())),
                    ("start", Value::U64(partition.start)),
                    ("size", Value::U64(partition.size)),
                    ("type", Value::from(partition.type_.as_str())),
                    ("fsType", Value::from(partition.fs_type.as_str())),
                    ("label", Value::from(partition.label.as_str())),
                ])
            })
            .collect();
        variant::map([
            ("disk", Value::from(self.disk.as_str())),
            ("size", Value::U64(self.size)),
            ("sectorSize", Value::U64(self.sector_size)),
            ("table", Value::from(self.table.as_str())),
            ("partitions", variant::maps_value(&partitions)),
        ])
    }

    /// The layout in GetLayout's answer; none without a disk, its size or a
    /// sector size.
    pub fn from_map(map: &VariantMap) -> Option<DiskLayout> {
        let mut layout = DiskLayout {
            disk: value(map, "disk"),
            size: value(map, "size"),
            sector_size: value_or(map, "sectorSize", 512),
            table: value(map, "table"),
            partitions: Vec::new(),
        };
        if layout.disk.is_empty() || layout.size == 0 || layout.sector_size == 0 {
            return None;
        }
        for entry in value::<Vec<VariantMap>>(map, "partitions") {
            layout.partitions.push(ExistingPartition {
                number: value(&entry, "number"),
                path: value(&entry, "path"),
                start: value(&entry, "start"),
                size: value(&entry, "size"),
                type_: value(&entry, "type"),
                fs_type: value(&entry, "fsType"),
                label: value(&entry, "label"),
            });
        }
        Some(layout)
    }
}

/// One partition as it will be: one there now that is kept, or a new one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlannedPartition {
    /// 0 for a new partition.
    pub number: i32,
    pub start: u64,
    pub size: u64,
    /// Empty when nothing is mounted from it.
    pub mount_point: String,
    /// Always for a new partition with a file system.
    pub format: bool,
    /// What it is formatted with; what it has when kept.
    pub fs_type: String,
    /// The existing partition's, for showing it.
    pub path: String,
    pub label: String,
    pub existing_fs_type: String,
    pub type_: String,
}

impl PlannedPartition {
    pub fn is_new(&self) -> bool {
        self.number == 0
    }
}

/// Unused space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Region {
    pub start: u64,
    pub size: u64,
}

/// The changes to make to one disk, kept as the partitions it will have.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PartitionPlan {
    layout: DiskLayout,
    new_table: bool,
    deleted: Vec<i32>,
    partitions: Vec<PlannedPartition>,
}

impl PartitionPlan {
    /// The disk as it is, every partition kept.
    pub fn new(layout: DiskLayout) -> PartitionPlan {
        let partitions = layout
            .partitions
            .iter()
            .map(|existing| PlannedPartition {
                number: existing.number,
                start: existing.start,
                size: existing.size,
                fs_type: existing.fs_type.clone(),
                path: existing.path.clone(),
                label: existing.label.clone(),
                existing_fs_type: existing.fs_type.clone(),
                type_: existing.type_.clone(),
                ..PlannedPartition::default()
            })
            .collect();
        let mut plan = PartitionPlan { layout, new_table: false, deleted: Vec::new(), partitions };
        plan.sort();
        plan
    }

    /// A new GPT table with an EFI system partition, or a BIOS boot
    /// partition, and the rest for the system.
    pub fn erase_disk(layout: DiskLayout, uefi: bool) -> PartitionPlan {
        let mut plan = PartitionPlan::new(layout);
        plan.clear_table();
        let start = plan.first_usable();
        if uefi {
            plan.add(start, ESP_SIZE, "/boot/efi", "vfat");
        } else {
            plan.add(start, MIB, MOUNT_BIOS_BOOT, "");
        }
        // A disk too small for any room left has no system partition, which
        // problem() names.
        if let Some(rest) = plan.free_regions().last().copied() {
            plan.add(rest.start, rest.size, "/", "ext4");
        }
        plan
    }

    pub fn layout(&self) -> &DiskLayout {
        &self.layout
    }

    pub fn has_new_table(&self) -> bool {
        self.new_table
    }

    /// "gpt" or "dos"; empty while the disk has none and none is planned.
    pub fn table(&self) -> &str {
        if self.new_table { "gpt" } else { &self.layout.table }
    }

    /// By start.
    pub fn partitions(&self) -> &[PlannedPartition] {
        &self.partitions
    }

    /// Existing partitions to delete.
    pub fn deleted(&self) -> &[i32] {
        &self.deleted
    }

    fn first_usable(&self) -> u64 {
        MIB
    }

    fn last_usable(&self) -> u64 {
        // The backup GPT header and table take the disk's last sectors.
        align_down(if self.table() == "gpt" { self.layout.size.wrapping_sub(MIB) } else { self.layout.size })
    }

    /// Unused space of at least a MiB, its edges on whole MiBs.
    pub fn free_regions(&self) -> Vec<Region> {
        let mut regions = Vec::new();
        if self.table().is_empty() {
            return regions;
        }
        let last = self.last_usable();
        let mut add_gap = |from: u64, to: u64| {
            let start = align_up(from);
            let end = align_down(to);
            if end > start && end - start >= MIB {
                regions.push(Region { start, size: end - start });
            }
        };
        let mut cursor = self.first_usable();
        for partition in &self.partitions {
            add_gap(cursor, partition.start.min(last));
            cursor = cursor.max(partition.start.wrapping_add(partition.size));
        }
        add_gap(cursor, last);
        regions
    }

    /// Deletes everything for an empty GPT table.
    pub fn clear_table(&mut self) {
        self.new_table = true;
        self.deleted.clear();
        self.partitions.clear();
    }

    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.partitions.len() {
            return false;
        }
        let partition = self.partitions.remove(index);
        if !partition.is_new() {
            self.deleted.push(partition.number);
        }
        true
    }

    /// A new partition at the start of a free region; the size is rounded
    /// down to whole MiBs and cut to the region. False when there is no room
    /// there.
    pub fn add(&mut self, start: u64, size: u64, mount_point: &str, fs_type: &str) -> bool {
        for region in self.free_regions() {
            let end = region.start + region.size;
            if start < region.start || start >= end {
                continue;
            }
            let aligned = align_up(start);
            if aligned >= end {
                return false;
            }
            let length = align_down(size).min(end - aligned);
            if length < MIB {
                return false;
            }
            let fs_type = if mount_point == MOUNT_BIOS_BOOT { "" } else { fs_type };
            self.partitions.push(PlannedPartition {
                start: aligned,
                size: length,
                mount_point: mount_point.to_owned(),
                format: !fs_type.is_empty(),
                fs_type: fs_type.to_owned(),
                ..PlannedPartition::default()
            });
            self.sort();
            return true;
        }
        false
    }

    /// An existing partition's use; a new one keeps being formatted.
    pub fn assign(&mut self, index: usize, mount_point: &str, format: bool, fs_type: &str) -> bool {
        let Some(partition) = self.partitions.get_mut(index) else { return false };
        partition.mount_point = mount_point.to_owned();
        let fs_type = if mount_point == MOUNT_BIOS_BOOT { "" } else { fs_type };
        if partition.is_new() || (format && !partition.mount_point.is_empty()) {
            partition.fs_type = fs_type.to_owned();
            partition.format = !partition.fs_type.is_empty();
        } else {
            partition.fs_type = partition.existing_fs_type.clone();
            partition.format = false;
        }
        true
    }

    /// What keeps the plan from being installed, for the person; empty when
    /// nothing does.
    pub fn problem(&self, uefi: bool) -> String {
        if self.table().is_empty() {
            return tr("The disk has no partition table. Create one first.");
        }
        if self.table() == "dos" && self.partitions.len() > 4 {
            return tr("A disk with an MBR partition table holds at most four partitions.");
        }

        let mut used = BTreeSet::new();
        let mut root = None;
        let mut esp = None;
        let mut bios_boot = None;
        for partition in &self.partitions {
            let mount_point = partition.mount_point.as_str();
            if mount_point.is_empty() {
                continue;
            }
            if !MOUNT_POINTS.contains(&mount_point) {
                return format(&tr("“{mount}” is not a mount point the system can use."), &[("mount", mount_point)]);
            }
            if !used.insert(mount_point) {
                return format(&tr("Two partitions are given “{mount}”."), &[("mount", mount_point)]);
            }
            match mount_point {
                "/" => root = Some(partition),
                "/boot/efi" => esp = Some(partition),
                MOUNT_BIOS_BOOT => bios_boot = Some(partition),
                _ => {}
            }

            if mount_point == MOUNT_BIOS_BOOT {
                if self.table() != "gpt" {
                    return tr("Only a disk with a GPT partition table needs a BIOS boot partition.");
                }
                if !partition.is_new() && partition.type_ != BIOS_BOOT_TYPE {
                    return tr("Only a new partition, or one made for it, can be the BIOS boot partition.");
                }
                continue;
            }
            if !partition.format && !can_keep(mount_point) {
                return format(&tr("The partition for “{mount}” must be formatted."), &[("mount", mount_point)]);
            }
            let fs_type = partition.fs_type.as_str();
            let fits = match mount_point {
                "/boot/efi" => fs_type == "vfat",
                MOUNT_SWAP => fs_type == "swap",
                _ => is_linux_file_system(fs_type),
            };
            if !fits && partition.format {
                return format(
                    &tr("“{type}” cannot be used for “{mount}”."),
                    &[("type", fs_type), ("mount", mount_point)],
                );
            }
            if !fits && fs_type.is_empty() {
                return format(
                    &tr("The partition for “{mount}” holds no file system; format it to use it there."),
                    &[("mount", mount_point)],
                );
            }
            if !fits {
                return format(
                    &tr("The partition for “{mount}” holds “{type}”; format it to use it there."),
                    &[("mount", mount_point), ("type", fs_type)],
                );
            }
        }

        let Some(root) = root else {
            return format(&tr("Choose a partition for the system: give one the mount point “{mount}”."), &[("mount", "/")]);
        };
        if root.size < MINIMUM_ROOT_SIZE {
            let gigabytes = (MINIMUM_ROOT_SIZE / 1_000_000_000).to_string();
            return format(
                &tr("The partition for “{mount}” needs at least {size} GB."),
                &[("mount", "/"), ("size", &gigabytes)],
            );
        }
        if uefi && esp.is_none() {
            return format(
                &tr("Choose an EFI system partition: give one the mount point “{mount}”."),
                &[("mount", "/boot/efi")],
            );
        }
        if esp.is_some_and(|esp| esp.size < MINIMUM_ESP_SIZE) {
            return tr("The EFI system partition needs at least 32 MB.");
        }
        if !uefi && self.table() == "gpt" && bios_boot.is_none() {
            return tr("Add a 1 MB partition used as BIOS boot, for the boot loader.");
        }
        String::new()
    }

    /// The partitions that will be erased, by path; a deleted partition the
    /// disk does not list is an empty path.
    pub fn erased_partitions(&self) -> Vec<String> {
        let mut erased = Vec::new();
        let path_of = |number: i32| {
            self.layout.partitions.iter().find(|p| p.number == number).map(|p| p.path.clone()).unwrap_or_default()
        };
        if self.new_table {
            erased.extend(self.layout.partitions.iter().map(|partition| partition.path.clone()));
        }
        erased.extend(self.deleted.iter().map(|&number| path_of(number)));
        erased.extend(self.partitions.iter().filter(|p| !p.is_new() && p.format).map(|p| p.path.clone()));
        erased
    }

    /// The plan as Install takes it.
    pub fn to_map(&self) -> VariantMap {
        let partitions: Vec<VariantMap> = self
            .partitions
            .iter()
            .map(|partition| {
                variant::map([
                    ("number", Value::I32(partition.number)),
                    ("start", Value::U64(partition.start)),
                    ("size", Value::U64(partition.size)),
                    ("mountPoint", Value::from(partition.mount_point.as_str())),
                    ("format", Value::Bool(partition.format)),
                    ("fsType", Value::from(partition.fs_type.as_str())),
                ])
            })
            .collect();
        variant::map([
            ("newTable", Value::Bool(self.new_table)),
            ("deleted", variant::int32s_value(&self.deleted)),
            ("partitions", variant::maps_value(&partitions)),
        ])
    }

    /// The plan sent as [`to_map`](Self::to_map) made again on the disk as
    /// it is now; none when it does not fit that disk.
    pub fn from_map(map: &VariantMap, layout: DiskLayout) -> Option<PartitionPlan> {
        let mut plan = PartitionPlan::new(layout);
        if value::<bool>(map, "newTable") {
            plan.clear_table();
        }
        for number in value::<Vec<i32>>(map, "deleted") {
            let found = plan.index_of(number);
            match found {
                Some(index) if number > 0 => {
                    plan.remove(index);
                }
                _ => return None,
            }
        }

        let entries = value::<Vec<VariantMap>>(map, "partitions");
        // The new partitions first, so that the indexes found for existing
        // ones stay.
        for entry in entries.iter().filter(|entry| value::<i32>(entry, "number") == 0) {
            let start: u64 = value(entry, "start");
            let size: u64 = value(entry, "size");
            let mount_point: String = value(entry, "mountPoint");
            let fs_type: String = value(entry, "fsType");
            if !plan.add(start, size, &mount_point, &fs_type) {
                return None;
            }
            let added = plan.partitions.iter().find(|partition| partition.start == start);
            if !added.is_some_and(|added| added.size == size && added.is_new()) {
                return None;
            }
        }
        let mut existing = 0;
        for entry in &entries {
            let number: i32 = value(entry, "number");
            if number == 0 {
                continue;
            }
            let index = plan.index_of(number)?;
            let found = &plan.partitions[index];
            if found.start != value::<u64>(entry, "start") || found.size != value::<u64>(entry, "size") {
                return None;
            }
            let mount_point: String = value(entry, "mountPoint");
            let fs_type: String = value(entry, "fsType");
            plan.assign(index, &mount_point, value(entry, "format"), &fs_type);
            existing += 1;
        }
        let kept = plan.partitions.iter().filter(|partition| !partition.is_new()).count();
        if existing != kept {
            return None;
        }
        Some(plan)
    }

    fn index_of(&self, number: i32) -> Option<usize> {
        self.partitions.iter().position(|partition| partition.number == number)
    }

    fn sort(&mut self) {
        self.partitions.sort_by_key(|partition| partition.start);
    }
}

/// The partition type sfdisk takes for a new partition used for this, on a
/// GPT or an MBR table alike.
pub fn partition_type(mount_point: &str) -> &'static str {
    match mount_point {
        MOUNT_BIOS_BOOT => BIOS_BOOT_TYPE,
        "/boot/efi" => "U",
        MOUNT_SWAP => "S",
        _ => "L",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    // A 100 GB disk with an EFI system partition, another system and free space
    // after it.
    fn shared_disk() -> DiskLayout {
        let partition = |number: i32, path: &str, start, size, type_: &str, fs_type: &str, label: &str| {
            ExistingPartition {
                number,
                path: path.into(),
                start,
                size,
                type_: type_.into(),
                fs_type: fs_type.into(),
                label: label.into(),
            }
        };
        DiskLayout {
            disk: "/dev/sda".into(),
            size: 100 * GB,
            sector_size: 512,
            table: "gpt".into(),
            partitions: vec![
                partition(1, "/dev/sda1", MIB, 100 * MIB, "c12a7328-f81f-11d2-ba4b-00a0c93ec93b", "vfat", "SYSTEM"),
                partition(2, "/dev/sda2", 101 * MIB, 40 * GB, "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7", "ntfs", "Other"),
            ],
        }
    }

    // partitioning_test.cpp's Partitioning.eraseDisk.
    #[test]
    fn erase_disk() {
        let uefi = PartitionPlan::erase_disk(shared_disk(), true);
        assert!(uefi.has_new_table());
        assert_eq!(uefi.partitions().len(), 2);
        assert_eq!(uefi.partitions()[0].mount_point, "/boot/efi");
        assert_eq!(uefi.partitions()[0].start, MIB);
        assert_eq!(uefi.partitions()[0].size, ESP_SIZE);
        assert_eq!(uefi.partitions()[1].mount_point, "/");
        assert_eq!(uefi.partitions()[1].start, MIB + ESP_SIZE);
        // Up to the last whole MiB before the backup GPT.
        assert_eq!(uefi.partitions()[1].start + uefi.partitions()[1].size, (100 * GB / MIB - 1) * MIB);
        assert_eq!(uefi.problem(true), "");
        assert_eq!(uefi.erased_partitions(), ["/dev/sda1", "/dev/sda2"]);

        let bios = PartitionPlan::erase_disk(shared_disk(), false);
        assert_eq!(bios.partitions().len(), 2);
        assert_eq!(bios.partitions()[0].mount_point, MOUNT_BIOS_BOOT);
        assert_eq!(bios.partitions()[0].size, MIB);
        assert!(bios.partitions()[0].fs_type.is_empty());
        assert_eq!(bios.problem(false), "");
    }

    // partitioning_test.cpp: beside another system.
    #[test]
    fn beside_another_system() {
        let mut plan = PartitionPlan::new(shared_disk());
        let free = plan.free_regions();
        assert_eq!(free.len(), 1);
        assert_eq!(free[0].start, 101 * MIB + 40 * GB / MIB * MIB + MIB);
        assert_ne!(plan.problem(true), "");

        // The free space for the system, the EFI system partition shared.
        assert!(plan.add(free[0].start, free[0].size, "/", "ext4"));
        assert_eq!(plan.problem(true), "Choose an EFI system partition: give one the mount point “/boot/efi”.");
        assert!(plan.assign(0, "/boot/efi", false, ""));
        assert_eq!(plan.problem(true), "");
        assert!(!plan.partitions()[0].format);
        assert_eq!(plan.partitions()[0].fs_type, "vfat");
        assert!(plan.erased_partitions().is_empty());
        assert!(plan.free_regions().is_empty());

        // The other system's partition given to the system unformatted.
        assert!(plan.assign(1, "/home", false, ""));
        assert_eq!(plan.problem(true), "The partition for “/home” holds “ntfs”; format it to use it there.");
        assert!(plan.assign(1, "/home", true, "ext4"));
        assert_eq!(plan.problem(true), "");
        assert_eq!(plan.erased_partitions(), ["/dev/sda2"]);
    }

    // Partitioning.rules.
    #[test]
    fn rules() {
        let mut plan = PartitionPlan::new(shared_disk());
        assert!(plan.remove(1));
        assert_eq!(plan.deleted(), [2]);
        let free = plan.free_regions()[0];

        // Too small for the system.
        assert!(plan.add(free.start, 5 * GB, "/", "ext4"));
        assert!(plan.assign(0, "/boot/efi", false, ""));
        assert_eq!(plan.problem(true), "The partition for “/” needs at least 12 GB.");
        assert!(plan.remove(1));

        assert!(plan.add(free.start, 20 * GB, "/", "ext4"));
        assert_eq!(plan.problem(true), "");
        let next = plan.free_regions()[0].start;
        assert!(plan.add(next, 4 * GB, "/", "xfs"));
        assert_eq!(plan.problem(true), "Two partitions are given “/”.");
        assert!(plan.assign(2, "swap", true, "ext4"));
        assert_eq!(plan.problem(true), "“ext4” cannot be used for “swap”.");
        assert!(plan.assign(2, "swap", true, "swap"));
        assert_eq!(plan.problem(true), "");
        // A GPT disk booted by a BIOS needs a place for the boot loader.
        assert_eq!(plan.problem(false), "Add a 1 MB partition used as BIOS boot, for the boot loader.");

        // A kept ESP may stay; a kept system partition may not.
        assert!(plan.assign(0, "/", false, ""));
        assert!(plan.assign(1, "/home", true, "ext4"));
        assert_eq!(plan.problem(true), "The partition for “/” must be formatted.");

        // Nothing fits where a partition is.
        assert!(!plan.add(MIB, GB, "/var", "ext4"));
    }

    // Partitioning.noTable.
    #[test]
    fn no_table() {
        let layout = DiskLayout { disk: "/dev/vda".into(), size: 50 * GB, ..DiskLayout::default() };
        let mut plan = PartitionPlan::new(layout);
        assert!(plan.free_regions().is_empty());
        assert_eq!(plan.problem(true), "The disk has no partition table. Create one first.");
        plan.clear_table();
        assert_eq!(plan.table(), "gpt");
        assert_eq!(plan.free_regions().len(), 1);
    }

    // Partitioning.roundTrip.
    #[test]
    fn round_trip() {
        let mut plan = PartitionPlan::new(shared_disk());
        assert!(plan.assign(0, "/boot/efi", false, ""));
        let free = plan.free_regions()[0];
        assert!(plan.add(free.start, 30 * GB, "/", "btrfs"));
        let next = plan.free_regions()[0].start;
        assert!(plan.add(next, 8 * GB, "swap", "swap"));

        let back = PartitionPlan::from_map(&plan.to_map(), shared_disk()).unwrap();
        assert_eq!(back.partitions().len(), plan.partitions().len());
        for (back, planned) in back.partitions().iter().zip(plan.partitions()) {
            assert_eq!(back.start, planned.start);
            assert_eq!(back.size, planned.size);
            assert_eq!(back.mount_point, planned.mount_point);
            assert_eq!(back.format, planned.format);
            assert_eq!(back.fs_type, planned.fs_type);
        }

        // A disk that changed since is refused.
        let mut changed = shared_disk();
        changed.partitions[1].size += GB;
        assert!(PartitionPlan::from_map(&plan.to_map(), changed).is_none());
        let mut fewer = shared_disk();
        fewer.partitions.pop();
        assert!(PartitionPlan::from_map(&plan.to_map(), fewer).is_none());

        let layout = DiskLayout::from_map(&shared_disk().to_map()).unwrap();
        assert_eq!(layout.partitions.len(), 2);
        assert_eq!(layout.partitions[1].label, "Other");
        assert_eq!(layout, shared_disk());
    }

    // What C++ left undefined: no room at all for the system on a tiny disk
    // erased whole. The plan has no system partition, which problem() names.
    #[test]
    fn a_disk_too_small_for_anything_has_no_system_partition() {
        let tiny = DiskLayout { disk: "/dev/loop9".into(), size: 2 * MIB, ..DiskLayout::default() };
        let plan = PartitionPlan::erase_disk(tiny, false);
        assert!(plan.partitions().is_empty());
        assert_eq!(plan.problem(false), "Choose a partition for the system: give one the mount point “/”.");
    }

    // Starts and sizes a caller sends wrap instead of stopping the service.
    #[test]
    fn starts_and_sizes_at_the_ends_of_the_range_are_refused_quietly() {
        let mut plan = PartitionPlan::new(shared_disk());
        assert!(!plan.add(u64::MAX, u64::MAX, "/", "ext4"));
        let free = plan.free_regions()[0];
        assert!(plan.add(free.start, u64::MAX, "/", "ext4"));
        // A GPT disk smaller than the backup table: its last usable byte
        // wraps around, as it did in C++.
        let tiny = DiskLayout { disk: "/dev/loop9".into(), size: 4096, table: "gpt".into(), ..DiskLayout::default() };
        assert_eq!(PartitionPlan::new(tiny).free_regions(), [Region { start: MIB, size: u64::MAX - MIB * 2 + 1 }]);
    }
}
