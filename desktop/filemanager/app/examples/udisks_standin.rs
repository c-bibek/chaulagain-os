// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A stand-in for the disks service on a bus of its own, for the window comparison: a mounted memory stick and
//! the root volume, with the real service's D-Bus types.
//!   udisks_standin BUS_ADDRESS

#[path = "../../core/tests/support/mod.rs"]
mod support;

use danphe_framework::variant::{self, VariantMap};
use support::StandIn;
use zbus::zvariant::OwnedValue;

const SERVICE: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";

fn mount_points(path: &str) -> OwnedValue {
    let mut bytes = path.as_bytes().to_vec();
    bytes.push(0);
    variant::bytes_list(&[bytes])
}

fn main() {
    let address = std::env::args().nth(1).expect("the bus address");
    let stand_in = StandIn::at_address(&address);
    stand_in.declare_real(&[BLOCK, DRIVE, FILESYSTEM, ENCRYPTED]);
    stand_in.manage_objects(ROOT);
    stand_in.with(|state| {
        let mut drive = VariantMap::new();
        drive.insert("Removable".into(), OwnedValue::from(true));
        state.objects.entry(format!("{ROOT}/drives/usb")).or_default().insert(DRIVE.into(), drive);

        let stick = format!("{ROOT}/block_devices/sdb1");
        let mut block = VariantMap::new();
        block.insert("Drive".into(), variant::object_path(&format!("{ROOT}/drives/usb")));
        block.insert("IdLabel".into(), variant::string("Stick"));
        state.objects.entry(stick.clone()).or_default().insert(BLOCK.into(), block);
        let mut filesystem = VariantMap::new();
        filesystem.insert("MountPoints".into(), mount_points("/media/Stick"));
        state.objects.entry(stick).or_default().insert(FILESYSTEM.into(), filesystem);

        for (name, mount_point) in [("Root", "/"), ("Data", "/data")] {
            let path = format!("{ROOT}/block_devices/{name}");
            let mut block = VariantMap::new();
            block.insert("IdLabel".into(), variant::string(name));
            block.insert("HintSystem".into(), OwnedValue::from(true));
            state.objects.entry(path.clone()).or_default().insert(BLOCK.into(), block);
            let mut filesystem = VariantMap::new();
            filesystem.insert("MountPoints".into(), mount_points(mount_point));
            state.objects.entry(path).or_default().insert(FILESYSTEM.into(), filesystem);
        }
    });
    assert!(stand_in.serve(SERVICE), "the disks service name is free");
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}
