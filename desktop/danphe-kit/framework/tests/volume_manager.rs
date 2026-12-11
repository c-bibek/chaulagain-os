// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! UDisks2 volume discovery, mount/unmount/eject, encrypted unlock/lock, and
//! system mount-point filtering against a stand-in UDisks2 service.

#![cfg(feature = "files")]

mod support;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use danphe_base::EventLoop;
use danphe_framework::files::VolumeManager;
use danphe_framework::variant::{self, VariantMap};
use support::{Answer, Context, Refusal, StandIn, TestBus, wait_for};
use zbus::zvariant::OwnedValue;

const SERVICE: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

const DISK: &str = "/org/freedesktop/UDisks2/block_devices/sdb1";
const DRIVE_PATH: &str = "/org/freedesktop/UDisks2/drives/usb";
const ENCRYPTED_DISK: &str = "/org/freedesktop/UDisks2/block_devices/sdc1";
const CLEARTEXT_DISK: &str = "/org/freedesktop/UDisks2/block_devices/dm_2d0";
const ENCRYPTED_DRIVE: &str = "/org/freedesktop/UDisks2/drives/usb_encrypted";

fn nul_bytes(text: &str) -> Vec<u8> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    bytes
}

fn empty_mount_points() -> OwnedValue {
    variant::bytes_list(&[])
}

fn mount_points(point: &str) -> OwnedValue {
    variant::bytes_list(&[nul_bytes(point)])
}

fn record_and_answer(context: &mut Context<'_>, call: &support::Call, reply_mount: Option<&str>) -> Answer {
    if call.interactive {
        let count = context
            .state
            .values
            .get("non_interactive")
            .and_then(|v| variant::get::<i32>(v))
            .unwrap_or(0);
        if count == 0 {
            context.state.flags.insert("all_interactive".into(), true);
        }
    } else {
        context.state.flags.insert("saw_non_interactive".into(), true);
        context.state.flags.insert("all_interactive".into(), false);
    }

    if call.signature != "a{sv}" {
        return Answer::Error(Refusal::new("org.freedesktop.DBus.Error.InvalidArgs", "Expected options map"));
    }
    if context.state.flag("fail") {
        return Answer::Error(Refusal::new("org.freedesktop.UDisks2.Error.NotAuthorized", "Permission denied"));
    }
    match reply_mount {
        Some(point) => Answer::Reply(vec![variant::string(point)]),
        None => Answer::Reply(Vec::new()),
    }
}

fn setup_fake_udisks(bus: &TestBus) -> StandIn {
    let stand_in = StandIn::new(bus);
    stand_in.declare_real(&[BLOCK, DRIVE, FILESYSTEM, ENCRYPTED]);
    stand_in.manage_objects(ROOT);

    stand_in.with(|state| {
        state.flags.insert("all_interactive".into(), true);

        let mut drive_props = VariantMap::new();
        drive_props.insert("Removable".into(), OwnedValue::from(true));
        drive_props.insert("Ejectable".into(), OwnedValue::from(true));
        drive_props.insert("Optical".into(), OwnedValue::from(true));
        state.objects.entry(DRIVE_PATH.into()).or_default().insert(DRIVE.into(), drive_props);

        let mut block_props = VariantMap::new();
        block_props.insert("Drive".into(), variant::object_path(DRIVE_PATH));
        block_props.insert("PreferredDevice".into(), variant::bytes(&nul_bytes("/dev/sdb1")));
        block_props.insert("IdLabel".into(), variant::string("USB"));
        block_props.insert("Size".into(), OwnedValue::from(4096u64));
        state.objects.entry(DISK.into()).or_default().insert(BLOCK.into(), block_props);

        let mut fs_props = VariantMap::new();
        fs_props.insert("MountPoints".into(), empty_mount_points());
        state.objects.entry(DISK.into()).or_default().insert(FILESYSTEM.into(), fs_props);
    });

    stand_in.method(FILESYSTEM, "Mount", |context, call| {
        if call.path == CLEARTEXT_DISK {
            if call.interactive && !context.state.flag("saw_non_interactive") {
                context.state.flags.insert("all_interactive".into(), true);
            } else if !call.interactive {
                context.state.flags.insert("saw_non_interactive".into(), true);
                context.state.flags.insert("all_interactive".into(), false);
            }
            context.set(CLEARTEXT_DISK, FILESYSTEM, "MountPoints", mount_points("/media/Secret"));
            return Answer::Reply(vec![variant::string("/media/Secret")]);
        }
        record_and_answer(context, call, Some("/media/USB Café"))
    });

    stand_in.method(FILESYSTEM, "Unmount", |context, call| {
        let ans = record_and_answer(context, call, None);
        if matches!(ans, Answer::Reply(_)) && call.path == CLEARTEXT_DISK {
            context.set_after_reply(CLEARTEXT_DISK, FILESYSTEM, "MountPoints", empty_mount_points());
        }
        ans
    });

    stand_in.method(DRIVE, "Eject", |context, call| record_and_answer(context, call, None));
    stand_in.method(DRIVE, "PowerOff", |context, call| record_and_answer(context, call, None));

    stand_in.method(ENCRYPTED, "Unlock", |context, call| {
        if !call.interactive {
            context.state.flags.insert("saw_non_interactive".into(), true);
            context.state.flags.insert("all_interactive".into(), false);
        }
        let passphrase = call.argument::<String>(0);
        if passphrase.as_deref() != Some("secret") {
            let msg = if passphrase.as_deref() == Some("wrong") {
                "Error unlocking /dev/sdc1: Failed to activate device: Operation not permitted"
            } else {
                "Error unlocking /dev/sdc1: Failed to activate device: Incorrect passphrase."
            };
            return Answer::Error(Refusal::new("org.freedesktop.UDisks2.Error.Failed", msg));
        }

        let mut cleartext: BTreeMap<String, VariantMap> = BTreeMap::new();
        let mut block = VariantMap::new();
        block.insert("CryptoBackingDevice".into(), variant::object_path(ENCRYPTED_DISK));
        block.insert("PreferredDevice".into(), variant::bytes(&nul_bytes("/dev/dm-0")));
        block.insert("IdLabel".into(), variant::string("Secret"));
        cleartext.insert(BLOCK.into(), block);

        let mut fs = VariantMap::new();
        fs.insert("MountPoints".into(), empty_mount_points());
        cleartext.insert(FILESYSTEM.into(), fs);

        context.state.objects.insert(CLEARTEXT_DISK.into(), cleartext.clone());
        if let Some(enc) = context.state.objects.get_mut(ENCRYPTED_DISK).and_then(|m| m.get_mut(ENCRYPTED)) {
            enc.insert("CleartextDevice".into(), variant::object_path(CLEARTEXT_DISK));
        }
        context.emit(
            ROOT,
            OBJECT_MANAGER,
            "InterfacesAdded",
            vec![variant::object_path(CLEARTEXT_DISK), variant::map_map(&cleartext)],
        );
        Answer::Reply(vec![variant::object_path(CLEARTEXT_DISK)])
    });

    stand_in.method(ENCRYPTED, "Lock", |context, call| {
        let ans = record_and_answer(context, call, None);
        if matches!(ans, Answer::Reply(_)) {
            context.state.objects.remove(CLEARTEXT_DISK);
            if let Some(enc) = context.state.objects.get_mut(ENCRYPTED_DISK).and_then(|m| m.get_mut(ENCRYPTED)) {
                enc.insert("CleartextDevice".into(), variant::object_path("/"));
            }
            context.emit_after_reply(
                ROOT,
                OBJECT_MANAGER,
                "InterfacesRemoved",
                vec![
                    variant::object_path(CLEARTEXT_DISK),
                    variant::string_list(&[BLOCK.to_owned(), FILESYSTEM.to_owned()]),
                ],
            );
        }
        ans
    });

    assert!(stand_in.serve(SERVICE));
    stand_in
}

fn add_encrypted(stand_in: &StandIn) {
    stand_in.with(|state| {
        let mut drive_props = VariantMap::new();
        drive_props.insert("Removable".into(), OwnedValue::from(true));
        drive_props.insert("Ejectable".into(), OwnedValue::from(true));
        state.objects.entry(ENCRYPTED_DRIVE.into()).or_default().insert(DRIVE.into(), drive_props);

        let mut block_props = VariantMap::new();
        block_props.insert("Drive".into(), variant::object_path(ENCRYPTED_DRIVE));
        block_props.insert("PreferredDevice".into(), variant::bytes(&nul_bytes("/dev/sdc1")));
        block_props.insert("Size".into(), OwnedValue::from(4096u64));
        state.objects.entry(ENCRYPTED_DISK.into()).or_default().insert(BLOCK.into(), block_props);

        let mut enc_props = VariantMap::new();
        enc_props.insert("CleartextDevice".into(), variant::object_path("/"));
        state.objects.entry(ENCRYPTED_DISK.into()).or_default().insert(ENCRYPTED.into(), enc_props);
    });
}

fn method_calls(stand_in: &StandIn) -> Vec<String> {
    stand_in
        .calls()
        .into_iter()
        .filter(|c| c.interface != "org.freedesktop.DBus.ObjectManager" && c.interface != "org.freedesktop.DBus.Properties")
        .map(|c| c.member)
        .collect()
}

#[test]
fn lifecycle_and_operations() {
    let Some(bus) = TestBus::start() else { return };
    let event_loop = EventLoop::new().unwrap();
    let client = bus.client();
    let fake = setup_fake_udisks(&bus);

    let manager = VolumeManager::new(Some(&client));
    let added = Rc::new(RefCell::new(Vec::<String>::new()));
    let changed = Rc::new(RefCell::new(Vec::<String>::new()));
    let removed = Rc::new(RefCell::new(Vec::<String>::new()));
    let done = Rc::new(RefCell::new(Vec::<(String, String, String)>::new()));
    let errors = Rc::new(RefCell::new(Vec::<(String, String, String)>::new()));

    let a = added.clone();
    let _s1 = manager.volume_added.connect(move |id| a.borrow_mut().push(id.clone()));
    let c = changed.clone();
    let _s2 = manager.volume_changed.connect(move |id| c.borrow_mut().push(id.clone()));
    let r = removed.clone();
    let _s3 = manager.volume_removed.connect(move |id| r.borrow_mut().push(id.clone()));
    let d = done.clone();
    let _s4 = manager
        .operation_finished
        .connect(move |(id, op, point)| d.borrow_mut().push((id.clone(), op.clone(), point.clone())));
    let e = errors.clone();
    let _s5 = manager
        .operation_failed
        .connect(move |(id, op, msg)| e.borrow_mut().push((id.clone(), op.clone(), msg.clone())));

    assert!(wait_for(&event_loop, || added.borrow().len() == 1));
    assert_eq!(manager.volume(DISK).device, "/dev/sdb1");
    assert_eq!(manager.volume(DISK).name, "USB");
    assert!(manager.volume(DISK).optical);

    manager.mount(DISK);
    assert!(wait_for(&event_loop, || done.borrow().len() == 1));
    assert_eq!(done.borrow().last().unwrap().2, "/media/USB Café");

    fake.with(|s| s.flags.insert("fail".into(), true));
    manager.unmount(DISK);
    assert!(wait_for(&event_loop, || errors.borrow().len() == 1));
    assert_eq!(done.borrow().len(), 1);

    fake.with(|s| s.flags.insert("fail".into(), false));
    fake.set(DISK, FILESYSTEM, "MountPoints", mount_points("/media/USB Café"));
    assert!(wait_for(&event_loop, || !changed.borrow().is_empty()));
    assert_eq!(manager.volume(DISK).mount_points, vec!["/media/USB Café".to_owned()]);

    fake.with(|s| s.calls.clear());
    manager.eject(DISK);
    assert!(wait_for(&event_loop, || done.borrow().len() == 2));
    assert_eq!(method_calls(&fake), vec!["Unmount", "Eject"]);

    fake.with(|s| {
        s.flags.insert("fail".into(), true);
        s.calls.clear();
    });
    manager.eject(DISK);
    assert!(wait_for(&event_loop, || errors.borrow().len() == 2));
    assert_eq!(method_calls(&fake), vec!["Unmount"]);

    manager.mount("/missing");
    assert_eq!(errors.borrow().len(), 3);

    fake.with(|s| s.flags.insert("fail".into(), false));
    fake.act(|ctx| {
        ctx.set(DRIVE_PATH, DRIVE, "Ejectable", OwnedValue::from(false));
        ctx.set(DRIVE_PATH, DRIVE, "CanPowerOff", OwnedValue::from(true));
    });
    assert!(wait_for(&event_loop, || manager.volume(DISK).can_power_off));

    fake.with(|s| s.calls.clear());
    manager.eject(DISK);
    manager.mount(DISK);
    assert_eq!(errors.borrow().len(), 4);
    assert!(wait_for(&event_loop, || done.borrow().len() == 3));
    assert_eq!(method_calls(&fake), vec!["Unmount", "PowerOff"]);

    fake.release(SERVICE);
    assert!(wait_for(&event_loop, || removed.borrow().len() == 1));
    assert!(manager.volumes().is_empty());

    assert!(fake.serve(SERVICE));
    assert!(wait_for(&event_loop, || added.borrow().len() == 2));

    fake.with(|s| s.objects.remove(DISK));
    fake.emit(
        ROOT,
        OBJECT_MANAGER,
        "InterfacesRemoved",
        vec![variant::object_path(DISK), variant::string_list(&[BLOCK.to_owned(), FILESYSTEM.to_owned()])],
    );
    assert!(wait_for(&event_loop, || removed.borrow().len() == 2));
    assert!(manager.volumes().is_empty());
}

#[test]
fn encrypted_volume_unlocks_mounts_and_locks() {
    let Some(bus) = TestBus::start() else { return };
    let event_loop = EventLoop::new().unwrap();
    let client = bus.client();
    let fake = setup_fake_udisks(&bus);
    add_encrypted(&fake);

    let manager = VolumeManager::new(Some(&client));
    let rejected = Rc::new(RefCell::new(Vec::<String>::new()));
    let done = Rc::new(RefCell::new(Vec::<(String, String, String)>::new()));
    let errors = Rc::new(RefCell::new(Vec::<(String, String, String)>::new()));

    let r = rejected.clone();
    let _s1 = manager.passphrase_rejected.connect(move |id| r.borrow_mut().push(id.clone()));
    let d = done.clone();
    let _s2 = manager
        .operation_finished
        .connect(move |(id, op, point)| d.borrow_mut().push((id.clone(), op.clone(), point.clone())));
    let e = errors.clone();
    let _s3 = manager
        .operation_failed
        .connect(move |(id, op, msg)| e.borrow_mut().push((id.clone(), op.clone(), msg.clone())));

    assert!(wait_for(&event_loop, || !manager.volume(ENCRYPTED_DISK).id.is_empty()));
    let locked = manager.volume(ENCRYPTED_DISK);
    assert!(locked.encrypted);
    assert!(locked.locked());
    assert!(!locked.filesystem);
    assert!(locked.name.ends_with(" Encrypted Volume"), "name was {}", locked.name);

    manager.mount(ENCRYPTED_DISK);
    assert_eq!(errors.borrow().len(), 1);
    assert_eq!(errors.borrow().last().unwrap().1, "mount");

    manager.unlock(ENCRYPTED_DISK, "wrong");
    assert!(wait_for(&event_loop, || rejected.borrow().len() == 1));
    assert_eq!(errors.borrow().len(), 1);
    manager.unlock(ENCRYPTED_DISK, "mistyped");
    assert!(wait_for(&event_loop, || rejected.borrow().len() == 2));
    assert_eq!(errors.borrow().len(), 1);
    assert!(manager.volume(ENCRYPTED_DISK).locked());

    fake.with(|s| s.calls.clear());
    manager.unlock(ENCRYPTED_DISK, "secret");
    assert!(wait_for(&event_loop, || done.borrow().len() == 1));
    assert_eq!(
        done.borrow().last().unwrap(),
        &(ENCRYPTED_DISK.to_owned(), "unlock".to_owned(), "/media/Secret".to_owned())
    );
    assert_eq!(method_calls(&fake), vec!["Unlock", "Mount"]);
    assert!(wait_for(&event_loop, || !manager.volume(ENCRYPTED_DISK).mount_points.is_empty()));

    // The cleartext block is the encrypted volume, not one of its own.
    let unlocked = manager.volume(ENCRYPTED_DISK);
    assert_eq!(unlocked.cleartext, CLEARTEXT_DISK);
    assert!(unlocked.filesystem);
    assert_eq!(unlocked.name, "Secret");
    assert_eq!(unlocked.mount_points, vec!["/media/Secret".to_owned()]);
    assert!(manager.volume(CLEARTEXT_DISK).id.is_empty());
    assert_eq!(manager.volumes().len(), 2);

    fake.with(|s| s.calls.clear());
    manager.unmount(ENCRYPTED_DISK);
    assert!(wait_for(&event_loop, || done.borrow().len() == 2 && manager.volume(ENCRYPTED_DISK).locked()));
    assert_eq!(method_calls(&fake), vec!["Unmount", "Lock"]);

    manager.unlock(ENCRYPTED_DISK, "secret");
    assert!(wait_for(&event_loop, || done.borrow().len() == 3 && !manager.volume(ENCRYPTED_DISK).mount_points.is_empty()));
    fake.with(|s| s.calls.clear());
    manager.eject(ENCRYPTED_DISK);
    assert!(wait_for(&event_loop, || done.borrow().len() == 4));
    assert_eq!(method_calls(&fake), vec!["Unmount", "Lock", "Eject"]);
    assert_eq!(errors.borrow().len(), 1);
    assert!(fake.with(|s| s.flag("all_interactive")));
}

#[test]
fn system_mount_points_are_left_out() {
    let Some(bus) = TestBus::start() else { return };
    let event_loop = EventLoop::new().unwrap();
    let client = bus.client();
    let fake = setup_fake_udisks(&bus);

    fake.with(|state| {
        let mut add = |name: &str, system: bool, point: &str| {
            let path = format!("{ROOT}/block_devices/{name}");
            let mut block = VariantMap::new();
            block.insert("PreferredDevice".into(), variant::bytes(&nul_bytes(&format!("/dev/{name}"))));
            block.insert("IdLabel".into(), variant::string(name));
            block.insert("HintSystem".into(), OwnedValue::from(system));
            block.insert("Size".into(), OwnedValue::from(4096u64));
            let mut fs = VariantMap::new();
            fs.insert("MountPoints".into(), if point.is_empty() { empty_mount_points() } else { mount_points(point) });
            let mut ifaces = BTreeMap::new();
            ifaces.insert(BLOCK.into(), block);
            ifaces.insert(FILESYSTEM.into(), fs);
            state.objects.insert(path, ifaces);
        };
        add("root", true, "/");
        add("efi", true, "/boot/efi");
        add("home", true, "/home");
        add("var", true, "/var");
        add("windows", true, "");
        add("data", true, "/mnt/data");
        add("stick", false, "/run/media/user/Stick");
    });

    let manager = VolumeManager::new(Some(&client));
    let removed = Rc::new(RefCell::new(Vec::<String>::new()));
    let r = removed.clone();
    let _s1 = manager.volume_removed.connect(move |id| r.borrow_mut().push(id.clone()));

    assert!(wait_for(&event_loop, || manager.volumes().len() == 5));
    let names: Vec<String> = manager.volumes().into_iter().map(|v| v.name).collect();
    assert_eq!(names, vec!["data", "root", "USB", "stick", "windows"]);
    // A Windows partition stays: it takes an administrator to mount, nothing more.
    assert!(manager.volume(&format!("{ROOT}/block_devices/windows")).system);
    assert!(!manager.volume(&format!("{ROOT}/block_devices/stick")).system);

    let stick = format!("{ROOT}/block_devices/stick");
    fake.set(&stick, FILESYSTEM, "MountPoints", mount_points("/usr"));
    assert!(wait_for(&event_loop, || removed.borrow().len() == 1));
    assert_eq!(removed.borrow().last().unwrap(), &stick);
}
