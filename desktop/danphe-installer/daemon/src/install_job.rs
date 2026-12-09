// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Puts the live system on a disk: partitions it as planned, formats and
//! mounts the partitions, copies the live image, sets up the user and the
//! machine, swaps the live packages for a boot loader and unmounts
//! everything again. Runs commands one after the other and blocks, so it
//! belongs on a thread of its own.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use danphe_base::file::{error_text, write_atomically};
use danphe_installer_common::installer::{
    Options, STAGE_BOOTLOADER, STAGE_CONFIGURE, STAGE_COPY, STAGE_FINISH, STAGE_PREPARE,
};
use danphe_installer_common::partitioning::{MOUNT_BIOS_BOOT, MOUNT_SWAP, PartitionPlan, partition_type};
use danphe_installer_common::text;

use crate::commands::{Ended, Runner};
use crate::disks::is_on_disk;
use crate::layout::{mkfs_command, parse_sfdisk};
use crate::plan;

// How much of the whole each stage has done when it ends.
const PREPARED: f64 = 0.04;
const COPIED: f64 = 0.70;
const CONFIGURED: f64 = 0.82;
const BOOTABLE: f64 = 0.92;

/// The pictures a new account gets one of, installed with the wallpapers.
const PRESET_PICTURES: &str = "/usr/share/danphe/avatars";

/// The lines kept for the error message of a command that failed.
const ERROR_LINES: usize = 4;

/// Where the installation reads and writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    pub squashfs: PathBuf,
    /// Where the medium's package pool is.
    pub medium: PathBuf,
    pub target: PathBuf,
    pub log: PathBuf,
    /// Off, the firmware's boot entries stay as they are; only the
    /// removable media path boots the disk.
    pub nvram: bool,
    /// Where the live system's own files are read from, its sysfs, procfs
    /// and device nodes included: "/" but in tests.
    pub host: PathBuf,
}

impl Default for Paths {
    fn default() -> Self {
        Paths {
            squashfs: "/run/live/medium/live/filesystem.squashfs".into(),
            medium: "/run/live/medium".into(),
            target: "/run/danphe-installer/target".into(),
            log: "/var/log/danphe-installer.log".into(),
            nvram: true,
            host: "/".into(),
        }
    }
}

impl Paths {
    /// A file of the live system.
    pub fn host(&self, path: impl AsRef<Path>) -> PathBuf {
        let path = path.as_ref();
        if self.host == Path::new("/") { path.to_path_buf() } else { self.host.join(path.strip_prefix("/").unwrap_or(path)) }
    }
}

/// A stage of the installation and the fraction done of the whole.
pub type Progress = Arc<dyn Fn(&str, f64) + Send + Sync>;

// A partition the system mounts or swaps to.
struct Target {
    device: String,
    mount_point: String,
    fs_type: String,
    format: bool,
}

pub struct InstallJob {
    paths: Paths,
    options: Options,
    plan: PartitionPlan,
    runner: Arc<dyn Runner>,
    on_progress: Option<Progress>,
    uefi: bool,
    // The EFI system partition was formatted, so nothing else boots from it.
    fresh_esp: bool,
    targets: Vec<Target>,
    mounts: Vec<OsString>,
    error: String,
    log: Option<File>,
}

// The arguments of a command.
fn arguments<const N: usize>(words: [&dyn AsRef<OsStr>; N]) -> Vec<OsString> {
    words.iter().map(|word| word.as_ref().to_owned()).collect()
}

// The command as a shell would take it, for the log.
fn quoted(command: &[OsString]) -> Vec<u8> {
    let mut text = Vec::new();
    for argument in command {
        if !text.is_empty() {
            text.push(b' ');
        }
        let argument = argument.as_bytes();
        let plain = !argument.is_empty() && !argument.iter().any(|c| b" \t\n'\"\\$`*?&;|<>()".contains(c));
        if plain {
            text.extend_from_slice(argument);
        } else {
            text.push(b'\'');
            text.extend_from_slice(&text::replace_all(argument, b"'", b"'\\''"));
            text.push(b'\'');
        }
    }
    text
}

// GECOS fields are separated by commas and records by colons.
fn gecos(full_name: &str) -> String {
    full_name.chars().filter(|c| !matches!(c, ':' | ',' | '\n' | '\r')).collect()
}

unsafe extern "C" {
    fn tzset();
}

// The time as ctime(3) writes it, in the local time zone, with its newline.
fn ctime_now() -> String {
    let mut buffer = [0 as libc::c_char; 64];
    // SAFETY: time and ctime_r write only to what they are given; the buffer
    // is larger than the 26 bytes ctime_r writes.
    unsafe {
        tzset();
        let now = libc::time(std::ptr::null_mut());
        if libc::ctime_r(&now, buffer.as_mut_ptr()).is_null() {
            return String::new();
        }
        std::ffi::CStr::from_ptr(buffer.as_ptr()).to_string_lossy().into_owned()
    }
}

// A random index below `count`.
fn random_index(count: usize) -> usize {
    let bytes = danphe_base::uuid::Uuid::generate();
    let mut value = [0u8; 8];
    value.copy_from_slice(&bytes.bytes()[..8]);
    (u64::from_le_bytes(value) % count as u64) as usize
}

fn concat(base: &Path, path: impl AsRef<OsStr>) -> PathBuf {
    let mut joined = base.as_os_str().to_owned();
    joined.push(path);
    PathBuf::from(joined)
}

// As remove(2) does: a file, a link or an empty folder.
fn remove(path: &Path) {
    if fs::remove_file(path).is_err() {
        let _ = fs::remove_dir(path);
    }
}

// The folder with everything in it, or the file or link that is there.
fn remove_all(path: &Path) {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => {
            let _ = fs::remove_dir_all(path);
        }
        Ok(_) => {
            let _ = fs::remove_file(path);
        }
        Err(_) => {}
    }
}

// A regular file's contents and mode, over what is at `to`.
fn copy_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let metadata = fs::metadata(from)?;
    if !metadata.is_file() {
        return Err(std::io::Error::from_raw_os_error(libc::EOPNOTSUPP));
    }
    fs::copy(from, to).map(|_| ())
}

fn words<'a>(words: &[&'a str]) -> Vec<&'a OsStr> {
    words.iter().map(|word| OsStr::new(*word)).collect()
}

fn chmod(path: &Path, mode: u32) {
    let _ = fs::set_permissions(path, Permissions::from_mode(mode));
}

impl InstallJob {
    pub fn new(paths: Paths, options: Options, plan: PartitionPlan, runner: Arc<dyn Runner>) -> InstallJob {
        InstallJob {
            paths,
            options,
            plan,
            runner,
            on_progress: None,
            uefi: false,
            fresh_esp: false,
            targets: Vec::new(),
            mounts: Vec::new(),
            error: String::new(),
            log: None,
        }
    }

    /// Called with each stage and the fraction done of the whole.
    pub fn set_progress(&mut self, progress: Progress) {
        self.on_progress = Some(progress);
    }

    /// Empty when the system was installed, what went wrong otherwise.
    pub fn run(&mut self) -> String {
        self.log = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o666)
            .custom_flags(libc::O_CLOEXEC)
            .open(&self.paths.log)
            .ok();
        if let Some(log) = &self.log {
            let _ = log.set_permissions(Permissions::from_mode(0o600));
        }
        let header = format!("Installing on {} at {}", self.options.disk, ctime_now());
        self.log(header.as_bytes());

        self.uefi = self.paths.host("/sys/firmware/efi").exists();
        let installed = self.install();
        self.unmount_all();
        if installed {
            self.log(b"Installed.\n");
            self.progress(STAGE_FINISH, 1.0);
            return String::new();
        }
        let failed = format!("Failed: {}\n", self.error);
        self.log(failed.as_bytes());
        self.error.clone()
    }

    /// Sets the system below the root to start in the locale, once
    /// locale-gen has made it.
    pub fn write_language(root: &Path, locale: &str) -> bool {
        let default_locale = concat(root, "/etc/default/locale");
        let locale_gen = concat(root, "/etc/locale.gen");
        let current = |path: &Path| fs::read(path).unwrap_or_default();
        if write_atomically(&default_locale, plan::default_locale(&current(&default_locale), locale)).is_err()
            || write_atomically(&locale_gen, plan::locale_gen(&current(&locale_gen), locale)).is_err()
        {
            return false;
        }
        chmod(&default_locale, 0o644);
        chmod(&locale_gen, 0o644);
        true
    }

    fn install(&mut self) -> bool {
        self.progress(STAGE_PREPARE, 0.0);
        if !self.paths.squashfs.exists() {
            let message = format!("The live system image {} is missing.", self.paths.squashfs.display());
            return self.fail(message);
        }
        if !self.release_disk() || !self.partition() {
            return false;
        }

        self.progress(STAGE_COPY, PREPARED);
        let progress = self.on_progress.clone();
        let mut copied = |line: &[u8]| {
            if let (Some(fraction), Some(progress)) = (plan::unsquashfs_progress(line), &progress) {
                progress(STAGE_COPY, PREPARED + (COPIED - PREPARED) * fraction);
            }
        };
        let command = arguments([&"unsquashfs", &"-f", &"-percentage", &"-d", &self.paths.target, &self.paths.squashfs]);
        if !self.exec(&command, b"", Some(&mut copied), None) {
            return false;
        }

        self.progress(STAGE_CONFIGURE, COPIED);
        if !self.mount_chroot_file_systems() || !self.configure() || !self.create_user() || !self.remove_live_packages() {
            return false;
        }

        self.progress(STAGE_BOOTLOADER, CONFIGURED);
        if !self.install_bootloader() {
            return false;
        }

        self.progress(STAGE_FINISH, BOOTABLE);
        if !self.chroot(&["update-initramfs", "-u", "-k", "all"], b"", None) {
            return false;
        }
        self.copy_log();
        self.exec(&arguments([&"sync"]), b"", None, None)
    }

    // Nothing on the disk may stay in use: what the live session mounted
    // from it or swaps to.
    fn release_disk(&mut self) -> bool {
        let disk = self.options.disk.clone();
        if let Ok(swaps) = fs::read(self.paths.host("/proc/swaps")) {
            for line in text::split(&swaps, b'\n') {
                let fields = text::split_whitespace(line);
                if let Some(device) = fields.first().filter(|device| is_on_disk(device, &disk)) {
                    let command = arguments([&"swapoff", &OsStr::from_bytes(device)]);
                    if !self.exec(&command, b"", None, None) {
                        return false;
                    }
                }
            }
        }

        let mut mount_points = Vec::new();
        if let Ok(mounts) = fs::read(self.paths.host("/proc/self/mounts")) {
            for line in text::split(&mounts, b'\n') {
                let fields = text::split_whitespace(line);
                if fields.len() > 1 && is_on_disk(fields[0], &disk) {
                    mount_points.push(OsString::from_vec(text::replace_all(fields[1], b"\\040", b" ")));
                }
            }
        }
        // Inner mounts first.
        mount_points.sort_by(|a, b| b.len().cmp(&a.len()));
        for mount_point in mount_points {
            if !self.exec(&arguments([&"umount", &mount_point]), b"", None, None) {
                return false;
            }
        }
        true
    }

    fn partition(&mut self) -> bool {
        let disk = self.options.disk.clone();
        let sector = self.plan.layout().sector_size;
        if self.plan.has_new_table()
            && (!self.exec(&arguments([&"wipefs", &"--all", &"--force", &disk]), b"", None, None)
                || !self.exec(&arguments([&"sfdisk", &"--wipe", &"always", &disk]), b"label: gpt\n", None, None))
        {
            return false;
        }
        if !self.plan.deleted().is_empty() {
            let mut command = arguments([&"sfdisk", &"--delete", &disk]);
            command.extend(self.plan.deleted().iter().map(|number| OsString::from(number.to_string())));
            if !self.exec(&command, b"", None, None) {
                return false;
            }
        }
        let gpt = self.plan.table() == "gpt";
        let new_partitions: Vec<_> = self.plan.partitions().iter().filter(|p| p.is_new()).cloned().collect();
        for partition in new_partitions {
            let name = match partition.mount_point.as_str() {
                _ if !gpt => "",
                "/boot/efi" => "EFI",
                "/" => "Danphe",
                MOUNT_BIOS_BOOT => "BIOS",
                _ => "",
            };
            // A sector size of 0 never comes from sfdisk; the starts stay 0
            // rather than stop the service.
            let line = plan::new_partition(
                partition.start.checked_div(sector).unwrap_or(0),
                partition.size.checked_div(sector).unwrap_or(0),
                partition_type(&partition.mount_point),
                name,
            );
            let command = arguments([&"sfdisk", &"--append", &"--wipe-partitions", &"always", &disk]);
            if !self.exec(&command, line.as_bytes(), None, None) {
                return false;
            }
        }
        self.exec(&arguments([&"udevadm", &"settle", &"--timeout=10"]), b"", None, None);

        // New partitions are numbered by sfdisk; their starts find them
        // again.
        let mut json = Vec::new();
        if !self.exec(&arguments([&"sfdisk", &"--json", &disk]), b"", None, Some(&mut json)) {
            return false;
        }
        let Some(written) = parse_sfdisk(&json) else {
            return self.fail("The new partition table cannot be read.".into());
        };
        let planned: Vec<_> = self.plan.partitions().to_vec();
        for partition in planned {
            if partition.mount_point.is_empty() || partition.mount_point == MOUNT_BIOS_BOOT {
                continue;
            }
            let mut device = partition.path.clone();
            for existing in written.partitions.iter().filter(|existing| existing.start == partition.start) {
                device = existing.path.clone();
            }
            if device.is_empty() {
                return self.fail("A new partition is missing from the partition table.".into());
            }
            self.targets.push(Target {
                device,
                mount_point: partition.mount_point.clone(),
                fs_type: partition.fs_type.clone(),
                format: partition.format,
            });
        }

        for index in 0..self.targets.len() {
            let device = self.targets[index].device.clone();
            // udev may still be making the nodes of a disk it was not
            // watching.
            let node = self.paths.host(&device);
            for _ in 0..50 {
                if node.exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if !node.exists() {
                return self.fail(format!("The partition {device} did not appear."));
            }
            let target = &self.targets[index];
            if !target.format {
                continue;
            }
            let label = match target.mount_point.as_str() {
                "/" => "Danphe",
                "/boot/efi" => "EFI",
                _ => "",
            };
            let mut command: Vec<OsString> = mkfs_command(&target.fs_type, label).into_iter().map(OsString::from).collect();
            command.push(device.clone().into());
            let esp = target.mount_point == "/boot/efi";
            if !self.exec(&command, b"", None, None) {
                return false;
            }
            if esp {
                self.fresh_esp = true;
            }
        }

        let _ = fs::create_dir_all(&self.paths.target);
        let mount_points: Vec<&str> = self.targets.iter().map(|target| target.mount_point.as_str()).collect();
        let order = plan::mount_order(&mount_points);
        for index in order {
            let (device, mount_point) = (self.targets[index].device.clone(), self.targets[index].mount_point.clone());
            if mount_point == MOUNT_SWAP {
                continue;
            }
            let directory = if mount_point == "/" { self.paths.target.clone() } else { self.in_target(&mount_point) };
            let _ = fs::create_dir_all(&directory);
            if !self.mount(&[OsStr::new(&device)], directory.as_os_str()) {
                return false;
            }
        }
        true
    }

    fn mount_chroot_file_systems(&mut self) -> bool {
        let _ = fs::create_dir_all(self.in_target("/run/udev"));
        let target = |path: &str| self.in_target(path).into_os_string();
        let (proc, sys, dev, pts, run) =
            (target("/proc"), target("/sys"), target("/dev"), target("/dev/pts"), target("/run"));
        if !self.mount(&words(&["-t", "proc", "proc"]), &proc)
            || !self.mount(&words(&["-t", "sysfs", "sysfs"]), &sys)
            || !self.mount(&words(&["--bind", "/dev"]), &dev)
            || !self.mount(&words(&["--bind", "/dev/pts"]), &pts)
            || !self.mount(&words(&["-t", "tmpfs", "tmpfs"]), &run)
        {
            return false;
        }
        let udev = self.in_target("/run/udev");
        let _ = fs::create_dir_all(&udev);
        if !self.mount(&words(&["--bind", "/run/udev"]), udev.as_os_str()) {
            return false;
        }
        // Without it the boot loader's packages cannot add a boot entry;
        // left out when no entry is wanted, so that nothing can.
        if self.uefi && self.paths.nvram && self.paths.host("/sys/firmware/efi/efivars").exists() {
            let efivars = self.in_target("/sys/firmware/efi/efivars");
            if !self.mount(&words(&["-t", "efivarfs", "efivarfs"]), efivars.as_os_str()) {
                return false;
            }
        }
        true
    }

    fn configure(&mut self) -> bool {
        let mut mounts = Vec::new();
        for index in 0..self.targets.len() {
            let device = self.targets[index].device.clone();
            let uuid = self.uuid_of(&device);
            if uuid.is_empty() {
                return self.fail(format!("The file system on {device} has no UUID."));
            }
            let target = &self.targets[index];
            mounts.push(plan::Mount { uuid, mount_point: target.mount_point.clone(), fs_type: target.fs_type.clone() });
        }
        let host_name = self.options.host_name.clone();
        if !self.write_file("/etc/fstab", plan::fstab(&mounts).as_bytes(), 0o644)
            || !self.write_file("/etc/hostname", format!("{host_name}\n").as_bytes(), 0o644)
            || !self.write_file("/etc/hosts", plan::hosts(&host_name).as_bytes(), 0o644)
        {
            return false;
        }

        let localtime = self.in_target("/etc/localtime");
        remove(&localtime);
        if let Err(error) = symlink(format!("/usr/share/zoneinfo/{}", self.options.time_zone), &localtime) {
            return self.fail(format!("Cannot set the time zone: {}", error_text(&error)));
        }

        // The language and keyboard the live system was started with, then
        // the language chosen.
        for path in ["/etc/default/locale", "/etc/locale.gen", "/etc/default/keyboard"] {
            let source = self.paths.host(path);
            if source.exists() {
                let _ = copy_file(&source, &self.in_target(path));
            }
        }
        let language = self.options.language.clone();
        if !language.is_empty() && !InstallJob::write_language(&self.paths.target, &language) {
            return self.fail(format!("Cannot set the language to {language}."));
        }
        if self.in_target("/usr/sbin/locale-gen").exists() && !self.chroot(&["locale-gen"], b"", None) {
            return false;
        }

        // A machine of its own, not the live image's.
        remove(&self.in_target("/etc/machine-id"));
        remove(&self.in_target("/var/lib/dbus/machine-id"));
        let mut root = OsString::from("--root=");
        root.push(&self.paths.target);
        if !self.exec(&arguments([&"systemd-machine-id-setup", &root]), b"", None, None) {
            return false;
        }
        if self.in_target("/var/lib/dbus").exists() {
            let _ = symlink("/etc/machine-id", self.in_target("/var/lib/dbus/machine-id"));
        }

        // Networks joined while trying the system, Wi-Fi passwords included.
        let connections = "/etc/NetworkManager/system-connections";
        let (from, to) = (self.paths.host(connections), self.in_target(connections));
        if from.is_dir() && to.is_dir() {
            for entry in fs::read_dir(&from).into_iter().flatten().flatten() {
                let destination = concat(&to, {
                    let mut name = OsString::from("/");
                    name.push(entry.file_name());
                    name
                });
                if entry.path().is_file() && copy_file(&entry.path(), &destination).is_ok() {
                    chmod(&destination, 0o600);
                }
            }
        }
        true
    }

    fn create_user(&mut self) -> bool {
        let group_file = fs::read(self.in_target("/etc/group")).unwrap_or_default();
        let groups = plan::existing_groups(&group_file, &plan::USER_GROUPS);
        let mut command =
            vec!["useradd".to_owned(), "--create-home".into(), "--shell".into(), "/bin/bash".into(), "--comment".into()];
        command.push(gecos(&self.options.full_name));
        if !groups.is_empty() {
            command.push("--groups".into());
            command.push(groups.join(","));
        }
        command.push(self.options.user_name.clone());
        let command: Vec<&str> = command.iter().map(String::as_str).collect();
        if !self.chroot(&command, b"", None) {
            return false;
        }
        let input = format!("{}:{}\n", self.options.user_name, self.options.password);
        if !self.chroot(&["chpasswd"], input.as_bytes(), None) {
            return false;
        }
        self.set_user_picture()
    }

    // One of the presets, copied and recorded where the account service
    // keeps an account's picture, as its SetIconFile leaves them.
    fn set_user_picture(&mut self) -> bool {
        let presets = self.in_target(PRESET_PICTURES);
        let pictures: Vec<PathBuf> = fs::read_dir(&presets)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_file())
            .collect();
        if pictures.is_empty() {
            return true;
        }
        let mut picture = pictures[random_index(pictures.len())].clone();
        // The one chosen, when the installed system has it.
        let chosen = presets.join(&self.options.picture);
        if !self.options.picture.is_empty() && chosen.is_file() {
            picture = chosen;
        }

        let icons = "/var/lib/AccountsService/icons";
        let users = "/var/lib/AccountsService/users";
        let _ = fs::create_dir_all(self.in_target(icons));
        let _ = fs::create_dir_all(self.in_target(users));
        chmod(&self.in_target(users), 0o700);
        let icon = format!("{icons}/{}", self.options.user_name);
        if let Err(error) = copy_file(&picture, &self.in_target(&icon)) {
            return self.fail(format!("Cannot set the account picture: {}", error_text(&error)));
        }
        chmod(&self.in_target(&icon), 0o644);
        let user_file = format!("{users}/{}", self.options.user_name);
        self.write_file(&user_file, plan::accounts_service_user(&icon).as_bytes(), 0o600)
    }

    fn remove_live_packages(&mut self) -> bool {
        let mut query = vec!["dpkg-query", "-W", "-f", "${db:Status-Abbrev} ${Package}\\n"];
        query.extend(plan::LIVE_PACKAGES);
        let mut output = Vec::new();
        // dpkg-query fails for the names it does not know, which most are.
        self.chroot(&query, b"", Some(&mut output));
        let installed = plan::installed_packages(&output);
        if !installed.is_empty() {
            let mut purge = vec!["apt-get", "--yes", "purge"];
            purge.extend(installed.iter().map(String::as_str));
            if !self.chroot(&purge, b"", None) {
                return false;
            }
        }
        remove_all(&self.in_target("/usr/lib/live"));
        true
    }

    fn install_bootloader(&mut self) -> bool {
        // The live image carries the boot loader's programs; the packages
        // that keep it up to date come from the medium's pool where it has
        // one.
        let missing = self.missing_packages(&plan::bootloader_packages(self.uefi));
        if !missing.is_empty() && concat(&self.paths.medium, "/dists").is_dir() {
            if !self.install_packages_from_medium(&missing) {
                return false;
            }
        } else if !missing.is_empty() {
            let message = format!("The medium has no package pool; {} stay uninstalled.\n", missing.join(" "));
            self.log(message.as_bytes());
        }

        let mut command: Vec<String>;
        if self.uefi {
            command = vec![
                "grub-install".into(),
                format!("--target={}", plan::efi_target()),
                "--efi-directory=/boot/efi".into(),
                "--bootloader-id=debian".into(),
                "--recheck".into(),
            ];
            // The removable media path boots firmware that forgets its
            // entries; on a shared EFI system partition it belongs to the
            // other system.
            if self.fresh_esp {
                command.push("--force-extra-removable".into());
            }
            if !self.paths.nvram {
                command.push("--no-nvram".into());
            }
        } else {
            command = vec!["grub-install".into(), "--target=i386-pc".into(), "--recheck".into(), self.options.disk.clone()];
        }
        let command: Vec<&str> = command.iter().map(String::as_str).collect();
        if !self.chroot(&command, b"", None) {
            return false;
        }
        // The boot menu lists the other systems on this computer.
        let _ = fs::create_dir_all(self.in_target("/etc/default/grub.d"));
        if !self.write_file("/etc/default/grub.d/danphe-installer.cfg", b"GRUB_DISABLE_OS_PROBER=false\n", 0o644) {
            return false;
        }
        self.chroot(&["update-grub"], b"", None)
    }

    // The medium carries the packages the live system lacks, as a
    // repository of its own; nothing is downloaded.
    fn install_packages_from_medium(&mut self, packages: &[String]) -> bool {
        let mount_point = self.in_target("/run/live/medium");
        let _ = fs::create_dir_all(&mount_point);
        let medium = self.paths.medium.clone();
        if !self.mount(&[OsStr::new("--bind"), medium.as_os_str()], mount_point.as_os_str()) {
            return false;
        }

        let codename = plan::codename(&fs::read(self.in_target("/etc/os-release")).unwrap_or_default());
        let list = "/etc/apt/sources.list.d/danphe-installer-medium.list";
        let mut line = b"deb [trusted=yes] file:/run/live/medium ".to_vec();
        line.extend_from_slice(&codename);
        line.extend_from_slice(b" main\n");
        if codename.is_empty() || !self.write_file(list, &line, 0o644) {
            return self.fail("Cannot add the live medium's packages.".into());
        }
        let source_list = format!("Dir::Etc::SourceList={list}");
        let only_medium = ["-o", source_list.as_str(), "-o", "Dir::Etc::SourceParts=-", "-o", "APT::Get::List-Cleanup=0"];

        let mut update = vec!["apt-get"];
        update.extend(only_medium);
        update.push("update");
        let mut install = vec!["apt-get"];
        install.extend(only_medium);
        install.extend(["--yes", "--no-install-recommends", "install"]);
        install.extend(packages.iter().map(String::as_str));
        let installed = self.chroot(&update, b"", None) && self.chroot(&install, b"", None);

        remove(&self.in_target(list));
        for entry in fs::read_dir(self.in_target("/var/lib/apt/lists")).into_iter().flatten().flatten() {
            if entry.file_name().as_bytes().starts_with(b"_run_live_medium_") {
                remove(&entry.path());
            }
        }
        installed
    }

    fn copy_log(&mut self) {
        if let Some(log) = &mut self.log {
            let _ = log.flush();
        }
        let _ = fs::create_dir_all(self.in_target("/var/log/installer"));
        let destination = self.in_target("/var/log/installer/danphe-installer.log");
        if copy_file(&self.paths.log, &destination).is_ok() {
            chmod(&destination, 0o600);
        }
    }

    fn unmount_all(&mut self) {
        for mount_point in std::mem::take(&mut self.mounts).into_iter().rev() {
            if !self.exec(&arguments([&"umount", &mount_point]), b"", None, None) {
                self.exec(&arguments([&"umount", &"--lazy", &mount_point]), b"", None, None);
            }
        }
    }

    // The program with its arguments, its input on stdin; every line it
    // writes to stdout or stderr is logged, added to `output` and passed to
    // `line`.
    fn exec(
        &mut self,
        command: &[OsString],
        input: &[u8],
        mut line: Option<&mut dyn FnMut(&[u8])>,
        mut output: Option<&mut Vec<u8>>,
    ) -> bool {
        let mut entry = b"$ ".to_vec();
        entry.extend_from_slice(&quoted(command));
        entry.push(b'\n');
        self.log(&entry);

        let runner = self.runner.clone();
        let log = &mut self.log;
        let mut pending = Vec::new();
        let mut tail: VecDeque<Vec<u8>> = VecDeque::new();
        let mut take_line = |text: Vec<u8>| {
            if text.is_empty() {
                return;
            }
            if let Some(log) = log.as_mut() {
                let mut logged = text.clone();
                logged.push(b'\n');
                let _ = log.write_all(&logged);
            }
            if let Some(output) = output.as_deref_mut() {
                output.extend_from_slice(&text);
                output.push(b'\n');
            }
            if let Some(line) = line.as_deref_mut() {
                line(&text);
            }
            tail.push_back(text);
            if tail.len() > ERROR_LINES {
                tail.pop_front();
            }
        };
        let ended = runner.run(command, input, &mut |chunk| {
            for &byte in chunk {
                // unsquashfs and mkfs redraw their progress with carriage
                // returns.
                if byte == b'\n' || byte == b'\r' {
                    take_line(std::mem::take(&mut pending));
                } else {
                    pending.push(byte);
                }
            }
        });
        take_line(std::mem::take(&mut pending));

        let name = command.first().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let mut message = match ended {
            Ok(Ended::Exited(0)) => return true,
            Err(error) => return self.fail(format!("Cannot start {name}: {}", error_text(&error))),
            Ok(Ended::Exited(code)) => format!("{name} failed with exit code {code}"),
            Ok(Ended::Signaled) => format!("{name} failed"),
        };
        if !tail.is_empty() {
            let lines: Vec<String> = tail.iter().map(|line| String::from_utf8_lossy(line).into_owned()).collect();
            message += &format!(":\n{}", lines.join("\n"));
        }
        self.fail(message)
    }

    fn chroot(&mut self, command: &[&str], input: &[u8], output: Option<&mut Vec<u8>>) -> bool {
        let mut full = vec![OsString::from("chroot"), self.paths.target.clone().into_os_string()];
        full.extend(command.iter().map(OsString::from));
        self.exec(&full, input, None, output)
    }

    fn mount(&mut self, arguments: &[&OsStr], mount_point: &OsStr) -> bool {
        let mut command = vec![OsString::from("mount")];
        command.extend(arguments.iter().map(|argument| argument.to_os_string()));
        command.push(mount_point.to_os_string());
        if !self.exec(&command, b"", None, None) {
            return false;
        }
        self.mounts.push(mount_point.to_os_string());
        true
    }

    fn missing_packages(&mut self, packages: &[&str]) -> Vec<String> {
        let mut query = vec!["dpkg-query", "-W", "-f", "${db:Status-Abbrev} ${Package}\\n"];
        query.extend(packages);
        let mut output = Vec::new();
        self.chroot(&query, b"", Some(&mut output));
        let installed = plan::installed_packages(&output);
        let missing = packages.iter().filter(|package| !installed.iter().any(|name| name == *package)).map(|p| p.to_string());
        let missing = missing.collect();
        self.error.clear();
        missing
    }

    fn uuid_of(&mut self, device: &str) -> String {
        let mut output = Vec::new();
        let command = arguments([&"blkid", &"--match-tag", &"UUID", &"--output", &"value", &device]);
        if !self.exec(&command, b"", None, Some(&mut output)) {
            return String::new();
        }
        String::from_utf8_lossy(text::trimmed(&output)).into_owned()
    }

    // A file below the target, written whole or not at all.
    fn write_file(&mut self, path: &str, contents: &[u8], mode: u32) -> bool {
        let file = self.in_target(path);
        if write_atomically(&file, contents).is_err() {
            return self.fail(format!("Cannot write {path}."));
        }
        chmod(&file, mode);
        true
    }

    fn in_target(&self, path: impl AsRef<OsStr>) -> PathBuf {
        concat(&self.paths.target, path)
    }

    fn progress(&self, stage: &str, fraction: f64) {
        if let Some(progress) = &self.on_progress {
            progress(stage, fraction);
        }
    }

    fn fail(&mut self, message: String) -> bool {
        self.error = message;
        false
    }

    fn log(&mut self, text: &[u8]) {
        if let Some(log) = &mut self.log {
            let _ = log.write_all(text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_logged_as_a_shell_takes_them() {
        let command = arguments([&"dpkg-query", &"-f", &"${Package}\\n", &"", &"it's", &"plain-word"]);
        assert_eq!(quoted(&command), b"dpkg-query -f '${Package}\\n' '' 'it'\\''s' plain-word".to_vec());
    }

    #[test]
    fn gecos_drops_separators() {
        assert_eq!(gecos("Rai, Sita: \"x\"\r\n"), "Rai Sita \"x\"");
    }

    #[test]
    fn ctime_ends_in_a_newline() {
        let now = ctime_now();
        assert_eq!(now.len(), 25, "{now:?}");
        assert!(now.ends_with('\n'));
    }

    #[test]
    fn host_paths_are_below_the_host_root() {
        let mut paths = Paths::default();
        assert_eq!(paths.host("/proc/swaps"), Path::new("/proc/swaps"));
        paths.host = "/tmp/root".into();
        assert_eq!(paths.host("/proc/swaps"), Path::new("/tmp/root/proc/swaps"));
        assert_eq!(paths.host("/dev/loop7p1"), Path::new("/tmp/root/dev/loop7p1"));
    }

    // plan_test.cpp's Plan.writeLanguage.
    #[test]
    fn write_language_sets_the_language_and_keeps_the_locales_made() {
        let root = danphe_base::file::TemporaryDirectory::new(std::env::temp_dir(), "installer-root-").unwrap();
        let root = root.path();
        fs::create_dir_all(root.join("etc/default")).unwrap();
        write_atomically(root.join("etc/default/locale"), "LANG=en_US.UTF-8\n").unwrap();
        write_atomically(root.join("etc/locale.gen"), "en_US.UTF-8 UTF-8\n").unwrap();
        let read = |path: &str| fs::read_to_string(root.join(path)).unwrap();

        assert!(InstallJob::write_language(root, "ko_KR.UTF-8"));
        assert_eq!(read("etc/default/locale"), "LANG=ko_KR.UTF-8\n");
        assert_eq!(read("etc/locale.gen"), "en_US.UTF-8 UTF-8\nko_KR.UTF-8 UTF-8\n");

        // A second choice replaces the system language; both locales are
        // made.
        assert!(InstallJob::write_language(root, "fr_FR.UTF-8"));
        assert_eq!(read("etc/default/locale"), "LANG=fr_FR.UTF-8\n");
        assert_eq!(read("etc/locale.gen"), "en_US.UTF-8 UTF-8\nko_KR.UTF-8 UTF-8\nfr_FR.UTF-8 UTF-8\n");
        let mode = |path: &str| fs::metadata(root.join(path)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode("etc/default/locale"), 0o644);
        assert_eq!(mode("etc/locale.gen"), 0o644);
    }
}
