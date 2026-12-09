// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The files and inputs an installation writes, apart from the commands
//! that write them. Files are bytes: what the live system has is kept as it
//! is.

use std::collections::BTreeSet;

use danphe_installer_common::partitioning::MOUNT_SWAP;
use danphe_installer_common::text;

/// One file system the installed system mounts, or swaps to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    pub uuid: String,
    /// A directory, or swap.
    pub mount_point: String,
    pub fs_type: String,
}

/// The mounts by UUID, the root first.
pub fn fstab(mounts: &[Mount]) -> String {
    let mut text = String::from("# <file system> <mount point> <type> <options> <dump> <pass>\n");
    let mount_points: Vec<&str> = mounts.iter().map(|mount| mount.mount_point.as_str()).collect();
    for index in mount_order(&mount_points) {
        let mount = &mounts[index];
        let device = format!("UUID={}", mount.uuid);
        if mount.mount_point == MOUNT_SWAP {
            text += &format!("{device} none swap sw 0 0\n");
        } else if mount.fs_type == "vfat" {
            text += &format!("{device} {} vfat umask=0077 0 1\n", mount.mount_point);
        } else {
            // fsck checks ext4 only: the root first, the rest after it.
            let pass = if mount.fs_type != "ext4" {
                "0"
            } else if mount.mount_point == "/" {
                "1"
            } else {
                "2"
            };
            text += &format!("{device} {} {} defaults,noatime 0 {pass}\n", mount.mount_point, mount.fs_type);
        }
    }
    text
}

/// sfdisk --append's input for one partition, in sectors; GPT partitions
/// get the name.
pub fn new_partition(start_sector: u64, size_sectors: u64, type_: &str, name: &str) -> String {
    let mut line = format!("start={start_sector}, size={size_sectors}, type={type_}");
    if !name.is_empty() {
        line += &format!(", name=\"{name}\"");
    }
    line + "\n"
}

/// The indexes of the mount points in the order to mount them: each after
/// the one it is inside, swap last.
pub fn mount_order(mount_points: &[&str]) -> Vec<usize> {
    let depth = |index: usize| {
        let mount_point = mount_points[index];
        if mount_point == MOUNT_SWAP {
            1000
        } else if mount_point == "/" {
            0
        } else {
            mount_point.bytes().filter(|&c| c == b'/').count()
        }
    };
    let mut order: Vec<usize> = (0..mount_points.len()).collect();
    order.sort_by_key(|&index| depth(index));
    order
}

pub fn hosts(host_name: &str) -> String {
    format!(
        "127.0.0.1\tlocalhost\n127.0.1.1\t{host_name}\n\n::1\t\tlocalhost ip6-localhost ip6-loopback\n\
         ff02::1\t\tip6-allnodes\nff02::2\t\tip6-allrouters\n"
    )
}

/// /etc/default/locale with the system's language set to the locale, such
/// as "de_DE.UTF-8"; the variables of other categories stay.
pub fn default_locale(file: &[u8], locale: &str) -> Vec<u8> {
    let mut text = format!("LANG={locale}\n").into_bytes();
    for line in text::split(file, b'\n') {
        // Each of these would put the messages in another language.
        let other_language = [&b"LANG="[..], b"LANGUAGE=", b"LC_ALL=", b"LC_MESSAGES="]
            .iter()
            .any(|prefix| line.starts_with(prefix));
        if line.is_empty() || other_language {
            continue;
        }
        text.extend_from_slice(line);
        text.push(b'\n');
    }
    text
}

/// /etc/locale.gen with the locale's line in UTF-8 enabled, added when it
/// is missing.
pub fn locale_gen(file: &[u8], locale: &str) -> Vec<u8> {
    let entry: [&[u8]; 2] = [locale.as_bytes(), b"UTF-8"];
    let body = file.strip_suffix(b"\n").unwrap_or(file);
    let mut text = Vec::new();
    let mut enabled = false;
    let lines = if body.is_empty() { Vec::new() } else { text::split(body, b'\n') };
    for line in lines {
        let start = line.iter().position(|&c| c != b'#').unwrap_or(line.len());
        if !enabled && text::split_whitespace(&line[start..]) == entry {
            text.extend_from_slice(format!("{locale} UTF-8\n").as_bytes());
            enabled = true;
            continue;
        }
        text.extend_from_slice(line);
        text.push(b'\n');
    }
    if !enabled {
        text.extend_from_slice(format!("{locale} UTF-8\n").as_bytes());
    }
    text
}

/// The account-pictures service's file for an account whose picture is
/// the icon.
pub fn accounts_service_user(icon: &str) -> String {
    format!("[User]\nIcon={icon}\nSystemAccount=false\n")
}

/// The groups of `wanted` that the group file lists, in order.
pub fn existing_groups(group_file: &[u8], wanted: &[&str]) -> Vec<String> {
    let listed: BTreeSet<&[u8]> = text::split(group_file, b'\n')
        .into_iter()
        .filter_map(|line| line.iter().position(|&c| c == b':').map(|colon| &line[..colon]))
        .collect();
    wanted.iter().filter(|group| listed.contains(group.as_bytes())).map(|group| group.to_string()).collect()
}

/// The groups a new user joins when the system has them.
pub const USER_GROUPS: [&str; 11] =
    ["sudo", "adm", "audio", "video", "plugdev", "netdev", "bluetooth", "lpadmin", "scanner", "cdrom", "dip"];

/// The packages only a live system needs.
pub const LIVE_PACKAGES: [&str; 12] = [
    "live-boot",
    "live-boot-doc",
    "live-boot-initramfs-tools",
    "live-config",
    "live-config-doc",
    "live-config-systemd",
    "live-tools",
    "live-task-localisation",
    "live-task-recommended",
    "danphe-installer",
    "calamares",
    "calamares-settings-debian",
];

/// The installed packages of dpkg-query -W -f '${db:Status-Abbrev} ${Package}\n'.
pub fn installed_packages(output: &[u8]) -> Vec<String> {
    let mut packages = Vec::new();
    for line in text::split(output, b'\n') {
        let fields = text::split_whitespace(line);
        if fields.len() == 2 && fields[0] == b"ii" {
            let name = fields[1].split(|&c| c == b':').next().unwrap_or_default();
            packages.push(String::from_utf8_lossy(name).into_owned());
        }
    }
    packages
}

/// The packages that install and update the boot loader, beside the
/// programs the live image has.
pub fn bootloader_packages(uefi: bool) -> Vec<&'static str> {
    if cfg!(target_arch = "aarch64") {
        vec!["grub-efi-arm64"]
    } else if uefi {
        vec!["grub-efi-amd64"]
    } else {
        vec!["grub-pc"]
    }
}

/// grub-install's --target for this processor's UEFI.
pub fn efi_target() -> &'static str {
    if cfg!(target_arch = "aarch64") { "arm64-efi" } else { "x86_64-efi" }
}

/// A percentage line of unsquashfs -percentage, as a fraction.
pub fn unsquashfs_progress(line: &[u8]) -> Option<f64> {
    let percent: i32 = text::to_number(text::trimmed(line))?;
    (0..=100).contains(&percent).then(|| f64::from(percent) / 100.0)
}

/// The VERSION_CODENAME of an os-release file.
pub fn codename(os_release: &[u8]) -> Vec<u8> {
    for line in text::split(os_release, b'\n') {
        if let Some(value) = line.strip_prefix(b"VERSION_CODENAME=") {
            return value.iter().copied().filter(|&c| c != b'"').collect();
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(bytes: Vec<u8>) -> String {
        String::from_utf8(bytes).unwrap()
    }

    // plan_test.cpp's Plan.newPartition.
    #[test]
    fn new_partition_lines() {
        assert_eq!(new_partition(2048, 1048576, "U", "EFI"), "start=2048, size=1048576, type=U, name=\"EFI\"\n");
        assert_eq!(new_partition(4096, 100, "L", ""), "start=4096, size=100, type=L\n");
    }

    // Plan.fstab.
    #[test]
    fn fstab_lists_the_root_first_and_swap_last() {
        let mount = |uuid: &str, mount_point: &str, fs_type: &str| Mount {
            uuid: uuid.into(),
            mount_point: mount_point.into(),
            fs_type: fs_type.into(),
        };
        let text = fstab(&[
            mount("S", "swap", "swap"),
            mount("H", "/home", "btrfs"),
            mount("E", "/boot/efi", "vfat"),
            mount("R", "/", "ext4"),
            mount("V", "/var", "ext4"),
        ]);
        assert_eq!(
            text,
            "# <file system> <mount point> <type> <options> <dump> <pass>\n\
             UUID=R / ext4 defaults,noatime 0 1\n\
             UUID=H /home btrfs defaults,noatime 0 0\n\
             UUID=V /var ext4 defaults,noatime 0 2\n\
             UUID=E /boot/efi vfat umask=0077 0 1\n\
             UUID=S none swap sw 0 0\n"
        );
    }

    // Plan.mountOrder.
    #[test]
    fn mount_order_puts_each_after_the_one_it_is_inside() {
        assert_eq!(mount_order(&["/boot/efi", "swap", "/", "/boot", "/home"]), [2, 3, 4, 0, 1]);
    }

    // Plan.groups.
    #[test]
    fn groups_the_system_has() {
        let groups = b"root:x:0:\nsudo:x:27:\naudio:x:29:\nnetdev:x:100:\n";
        assert_eq!(existing_groups(groups, &USER_GROUPS), ["sudo", "audio", "netdev"]);
    }

    // Plan.accountsServiceUser.
    #[test]
    fn accounts_service_user_file() {
        assert_eq!(
            accounts_service_user("/var/lib/AccountsService/icons/alice"),
            "[User]\nIcon=/var/lib/AccountsService/icons/alice\nSystemAccount=false\n"
        );
    }

    // Plan.installedPackages.
    #[test]
    fn installed_packages_of_dpkg_query() {
        let output = b"ii  live-boot\nun  live-tools\nii  danphe-installer:amd64\nrc  live-config\n";
        assert_eq!(installed_packages(output), ["live-boot", "danphe-installer"]);
    }

    // Plan.unsquashfsProgress.
    #[test]
    fn unsquashfs_percentages() {
        assert_eq!(unsquashfs_progress(b"42"), Some(0.42));
        assert_eq!(unsquashfs_progress(b"100"), Some(1.0));
        assert_eq!(unsquashfs_progress(b"Parallel unsquashfs: Using 16 processors"), None);
        assert_eq!(unsquashfs_progress(b"140"), None);
        assert_eq!(unsquashfs_progress(b"-1"), None);
        assert_eq!(unsquashfs_progress(b" 7 "), Some(0.07));
    }

    // Plan.codename.
    #[test]
    fn codename_of_os_release() {
        assert_eq!(codename(b"PRETTY_NAME=\"Debian GNU/Linux 13 (trixie)\"\nVERSION_CODENAME=trixie\n"), b"trixie");
        assert_eq!(codename(b"VERSION_CODENAME=\"trixie\"\n"), b"trixie");
        assert_eq!(codename(b"ID=debian\n"), b"");
    }

    // Plan.defaultLocale.
    #[test]
    fn default_locale_sets_the_language_only() {
        assert_eq!(text(default_locale(b"", "de_DE.UTF-8")), "LANG=de_DE.UTF-8\n");
        assert_eq!(text(default_locale(b"LANG=en_US.UTF-8\n", "ja_JP.UTF-8")), "LANG=ja_JP.UTF-8\n");
        assert_eq!(
            text(default_locale(
                b"#  File generated by update-locale\nLANG=en_US.UTF-8\nLANGUAGE=en_US:en\n\
                  LC_TIME=en_SG.UTF-8\nLC_MESSAGES=en_US.UTF-8\nLC_ALL=C\n",
                "zh_TW.UTF-8"
            )),
            "LANG=zh_TW.UTF-8\n#  File generated by update-locale\nLC_TIME=en_SG.UTF-8\n"
        );
    }

    // Plan.localeGen.
    #[test]
    fn locale_gen_enables_or_adds_the_locale() {
        assert_eq!(text(locale_gen(b"", "de_DE.UTF-8")), "de_DE.UTF-8 UTF-8\n");
        assert_eq!(text(locale_gen(b"en_US.UTF-8 UTF-8\n", "de_DE.UTF-8")), "en_US.UTF-8 UTF-8\nde_DE.UTF-8 UTF-8\n");
        assert_eq!(
            text(locale_gen(
                b"# This file lists locales\n\n# de_DE ISO-8859-1\n#  de_DE.UTF-8   UTF-8\nen_US.UTF-8 UTF-8\n",
                "de_DE.UTF-8"
            )),
            "# This file lists locales\n\n# de_DE ISO-8859-1\nde_DE.UTF-8 UTF-8\nen_US.UTF-8 UTF-8\n"
        );
        assert_eq!(text(locale_gen(b"en_US.UTF-8 UTF-8\n", "en_US.UTF-8")), "en_US.UTF-8 UTF-8\n");
        // Without a newline at the end, and with blank lines only.
        assert_eq!(text(locale_gen(b"en_US.UTF-8 UTF-8", "de_DE.UTF-8")), "en_US.UTF-8 UTF-8\nde_DE.UTF-8 UTF-8\n");
        assert_eq!(text(locale_gen(b"\n\n", "de_DE.UTF-8")), "\n\nde_DE.UTF-8 UTF-8\n");
    }

    #[test]
    fn hosts_file() {
        assert_eq!(
            hosts("sita-pc"),
            "127.0.0.1\tlocalhost\n127.0.1.1\tsita-pc\n\n::1\t\tlocalhost ip6-localhost ip6-loopback\n\
             ff02::1\t\tip6-allnodes\nff02::2\t\tip6-allrouters\n"
        );
    }

    #[test]
    fn boot_loader_packages_and_target() {
        assert_eq!(bootloader_packages(true), ["grub-efi-amd64"]);
        assert_eq!(bootloader_packages(false), ["grub-pc"]);
        assert_eq!(efi_target(), "x86_64-efi");
    }
}
