// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! USB video class interfaces. An interface that is not authorized has no
//! driver, so its /dev/video nodes, and every stream on them, are gone
//! until it is authorized again.

use std::ffi::OsString;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::files::{child, create, read_trimmed};
use danphe_base::file::error_text;

const VIDEO_CLASS: &[u8] = b"0e";

pub struct UsbCameras {
    sysfs: PathBuf,
}

impl UsbCameras {
    /// The cameras under `sysfs`, "/sys" on a running system.
    pub fn new(sysfs: impl Into<PathBuf>) -> Self {
        UsbCameras { sysfs: sysfs.into() }
    }

    pub fn set_authorized(&self, authorized: bool) {
        let devices = child(&self.sysfs, "bus/usb/devices");
        let value: &[u8] = if authorized { b"1" } else { b"0" };

        let mut names: Vec<OsString> = match std::fs::read_dir(&devices) {
            Ok(entries) => entries.filter_map(Result::ok).map(|entry| entry.file_name()).collect(),
            Err(_) => Vec::new(),
        };
        // Interfaces are named <bus>-<port>:<configuration>.<interface>; in
        // order, a camera's control interface comes before the streaming
        // ones its driver claims.
        names.sort();

        let mut probe = Vec::new();
        for name in names {
            if !name.as_bytes().contains(&b':') {
                continue;
            }
            let interface = child(&devices, &name);
            if read_trimmed(&child(&interface, "bInterfaceClass")) != VIDEO_CLASS {
                continue;
            }
            let attribute = child(&interface, "authorized");
            if read_trimmed(&attribute) == value {
                continue;
            }
            if write_attribute(&attribute, value) && authorized {
                probe.push(name);
            }
        }

        // An interface authorized again gets no driver until probed.
        let drivers_probe = child(&self.sysfs, "bus/usb/drivers_probe");
        for name in probe {
            write_attribute(&drivers_probe, name.as_bytes());
        }
    }
}

// One write, as sysfs takes an attribute.
fn write_attribute(path: &Path, value: &[u8]) -> bool {
    let written = create(path, 0o666).and_then(|mut file| match file.write(value)? {
        length if length == value.len() => Ok(()),
        _ => Err(io::Error::last_os_error()),
    });
    if let Err(error) = written {
        warning!("danphe-privacy: cannot write {} {}", path.display(), error_text(&error));
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    // A camera's control and streaming interfaces, a keyboard, and the
    // camera's device.
    fn sysfs() -> tempfile::TempDir {
        let sysfs = tempfile::tempdir().unwrap();
        let devices = sysfs.path().join("bus/usb/devices");
        for (name, class) in [("3-4:1.0", Some("0e")), ("3-4:1.1", Some("0e")), ("1-1:1.0", Some("03")), ("3-4", None)] {
            let device = devices.join(name);
            fs::create_dir_all(&device).unwrap();
            if let Some(class) = class {
                fs::write(device.join("bInterfaceClass"), format!("{class}\n")).unwrap();
            }
            fs::write(device.join("authorized"), "1\n").unwrap();
        }
        fs::write(sysfs.path().join("bus/usb/drivers_probe"), "").unwrap();
        sysfs
    }

    fn authorized(sysfs: &Path, name: &str) -> String {
        fs::read_to_string(sysfs.join("bus/usb/devices").join(name).join("authorized")).unwrap().trim().to_owned()
    }

    fn probed(sysfs: &Path) -> String {
        fs::read_to_string(sysfs.join("bus/usb/drivers_probe")).unwrap().trim().to_owned()
    }

    #[test]
    fn off_touches_only_video_interfaces() {
        let sysfs = sysfs();
        UsbCameras::new(sysfs.path()).set_authorized(false);

        assert_eq!(authorized(sysfs.path(), "3-4:1.0"), "0");
        assert_eq!(authorized(sysfs.path(), "3-4:1.1"), "0");
        assert_eq!(authorized(sysfs.path(), "1-1:1.0"), "1");
        assert_eq!(authorized(sysfs.path(), "3-4"), "1");
        assert_eq!(probed(sysfs.path()), "");
    }

    #[test]
    fn on_authorizes_and_probes() {
        let sysfs = sysfs();
        let cameras = UsbCameras::new(sysfs.path());
        cameras.set_authorized(false);
        cameras.set_authorized(true);

        assert_eq!(authorized(sysfs.path(), "3-4:1.0"), "1");
        assert_eq!(authorized(sysfs.path(), "3-4:1.1"), "1");
        // The file keeps only the last write: the streaming interface, after
        // its control one.
        assert_eq!(probed(sysfs.path()), "3-4:1.1");
    }

    #[test]
    fn on_leaves_authorized_interfaces_alone() {
        let sysfs = sysfs();
        UsbCameras::new(sysfs.path()).set_authorized(true);

        assert_eq!(probed(sysfs.path()), "");
    }

    #[test]
    fn without_usb_nothing_happens() {
        let sysfs = tempfile::tempdir().unwrap();
        UsbCameras::new(sysfs.path()).set_authorized(false);
        UsbCameras::new(sysfs.path()).set_authorized(true);
        assert!(!sysfs.path().join("bus").exists());
    }
}
