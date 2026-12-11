// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The sidebar's places: favourites, the path bar's crumbs, and disks.

mod common;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use common::support::{Answer, Refusal, StandIn, TestBus};
use common::{Directory, event_loop, run_until, url, write_file};
use danphe_filemanager_core::path_bar_model::path_crumbs;
use danphe_filemanager_core::places::PlacesModel;
use danphe_filemanager_core::standard_folders::{home_path, standard_folder_name};
use danphe_framework::bus::Bus;
use danphe_framework::variant::{self, VariantMap};
use zbus::zvariant::OwnedValue;

#[test]
fn favorites_add_move_remove_and_persist() {
    let _event_loop = event_loop();
    let config = Directory::new();
    let folders = Directory::new();
    let settings = config.file_path("filemanager.conf");
    assert!(write_file(&settings, "[Sidebar]\nfavorites=\n"));
    std::fs::create_dir_all(folders.file_path("first")).unwrap();
    std::fs::create_dir_all(folders.file_path("second")).unwrap();
    let first = url(&folders.file_path("first"));
    let second = url(&folders.file_path("second"));

    let check_trash = |places: &PlacesModel| {
        let trash = places.at(places.favorite_count());
        assert_eq!(trash.url, "trash:///");
        assert!(trash.category.is_empty());
        assert!(!trash.is_device());
    };

    let model = PlacesModel::new(false, &settings, None);
    assert_eq!(model.favorite_count(), 0);
    check_trash(&model);
    assert!(!model.can_add_favorites(&[]));
    assert!(!model.add_favorites(&["https://example.com".to_owned()], 0));
    assert!(!model.add_favorites(&[first.clone(), url(&folders.file_path("missing"))], 0));
    assert_eq!(model.favorite_count(), 0);
    assert!(model.add_favorites(&[first.clone(), second.clone()], 0));
    assert_eq!(model.favorite_count(), 2);
    check_trash(&model);
    // Already there: nothing is added twice.
    assert!(model.add_favorites(&[first.clone()], 0));
    assert_eq!(model.favorite_count(), 2);

    assert!(!model.move_favorite(2, 0));
    assert!(!model.move_favorite(0, 3));
    assert!(model.move_favorite(0, 2));
    assert_eq!(model.at(0).url, second);
    assert!(model.move_favorite(1, 0));
    assert_eq!(model.at(0).url, first);
    assert!(model.move_favorite(0, 1));
    model.remove_favorite(0);
    assert_eq!(model.favorite_count(), 1);
    // Removing a favourite leaves the folder alone.
    assert!(std::fs::metadata(folders.file_path("first")).unwrap().is_dir());

    {
        let restored = PlacesModel::new(false, &settings, None);
        assert_eq!(restored.favorite_count(), 1);
        check_trash(&restored);
        assert_eq!(restored.at(0).url, second);
    }
    model.remove_favorite(0);
    let empty = PlacesModel::new(false, &settings, None);
    assert_eq!(empty.favorite_count(), 0);
    check_trash(&empty);
}

#[test]
fn path_crumbs_name_home_and_standard_folders() {
    let _event_loop = event_loop();
    let home = home_path();
    let (crumbs, _) = path_crumbs(&url(&format!("{home}/a/b")));
    assert!(crumbs.len() >= 3);
    assert_eq!(crumbs.first().unwrap().name, "Home");
    assert_eq!(crumbs[crumbs.len() - 2].name, "a");
    assert_eq!(crumbs.last().unwrap().name, "b");
    assert_eq!(standard_folder_name(&home), "Home");
    assert!(standard_folder_name(&format!("{home}/surely-not-a-standard-folder")).is_empty());
}

const SERVICE: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const STICK: &str = "/org/freedesktop/UDisks2/block_devices/sdb1";
const CLEARTEXT: &str = "/org/freedesktop/UDisks2/block_devices/dm_2d0";

fn path_bytes(path: &str) -> Vec<u8> {
    let mut bytes = path.as_bytes().to_vec();
    bytes.push(0);
    bytes
}

fn mount_points(path: &str) -> OwnedValue {
    if path.is_empty() { variant::bytes_list(&[]) } else { variant::bytes_list(&[path_bytes(path)]) }
}

fn row_of(places: &PlacesModel, udi: &str) -> i32 {
    (0..places.count()).find(|row| places.at(*row).udi == udi).unwrap_or(-1)
}

#[test]
fn encrypted_and_internal_disks() {
    let event_loop = event_loop();
    let Some(bus) = TestBus::start() else { return };
    let client: Bus = bus.client();
    Bus::set_session(Some(client.clone()));
    let stand_in = StandIn::new(&bus);
    stand_in.declare_real(&[BLOCK, DRIVE, FILESYSTEM, ENCRYPTED]);
    stand_in.manage_objects(ROOT);

    stand_in.with(|state| {
        let mut drive = VariantMap::new();
        drive.insert("Removable".into(), OwnedValue::from(true));
        state.objects.entry(format!("{ROOT}/drives/usb")).or_default().insert(DRIVE.into(), drive);

        let mut block = VariantMap::new();
        block.insert("Drive".into(), variant::object_path(&format!("{ROOT}/drives/usb")));
        block.insert("IdLabel".into(), variant::string("Stick"));
        state.objects.entry(STICK.into()).or_default().insert(BLOCK.into(), block);
        let mut encrypted = VariantMap::new();
        encrypted.insert("CleartextDevice".into(), variant::object_path("/"));
        state.objects.entry(STICK.into()).or_default().insert(ENCRYPTED.into(), encrypted);

        for (name, mount_point) in [("Windows", ""), ("Root", "/"), ("Boot", "/boot/efi")] {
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

    stand_in.method(ENCRYPTED, "Unlock", |context, call| {
        if call.argument::<String>(0).as_deref() != Some("secret") {
            return Answer::Error(Refusal::new(
                "org.freedesktop.UDisks2.Error.Failed",
                "Error unlocking /dev/sdb1: Failed to activate device: Operation not permitted",
            ));
        }
        let mut cleartext: BTreeMap<String, VariantMap> = BTreeMap::new();
        let mut block = VariantMap::new();
        block.insert("CryptoBackingDevice".into(), variant::object_path(STICK));
        cleartext.insert(BLOCK.into(), block);
        let mut filesystem = VariantMap::new();
        filesystem.insert("MountPoints".into(), mount_points(""));
        cleartext.insert(FILESYSTEM.into(), filesystem);
        context.state.objects.insert(CLEARTEXT.into(), cleartext.clone());
        if let Some(encrypted) = context.state.objects.get_mut(STICK).and_then(|object| object.get_mut(ENCRYPTED)) {
            encrypted.insert("CleartextDevice".into(), variant::object_path(CLEARTEXT));
        }
        context.emit(
            ROOT,
            OBJECT_MANAGER,
            "InterfacesAdded",
            vec![variant::object_path(CLEARTEXT), variant::map_map(&cleartext)],
        );
        Answer::Reply(vec![variant::object_path(CLEARTEXT)])
    });
    stand_in.method(FILESYSTEM, "Mount", |context, call| {
        if call.path == CLEARTEXT {
            context.set(CLEARTEXT, FILESYSTEM, "MountPoints", mount_points("/media/Stick"));
        }
        Answer::Reply(vec![variant::string("/media/Stick")])
    });
    assert!(stand_in.serve(SERVICE));

    let config = Directory::new();
    let places = PlacesModel::new(true, &config.file_path("filemanager.conf"), Some(client));
    assert!(run_until(&event_loop, || row_of(&places, STICK) >= 0, 5000));

    let stick_row = row_of(&places, STICK);
    let windows_row = row_of(&places, &format!("{ROOT}/block_devices/Windows"));
    assert!(windows_row >= 0);
    assert!(stick_row < windows_row);
    assert_eq!(places.at(stick_row).category, "Locations");
    assert!(places.at(stick_row).locked);
    assert!(places.at(stick_row).setup_needed());
    assert_eq!(places.at(windows_row).category, "Internal Drives");
    assert!(places.at(windows_row).setup_needed());
    let root_row = row_of(&places, &format!("{ROOT}/block_devices/Root"));
    assert!(root_row >= 0);
    assert_eq!(places.at(root_row).category, "Internal Drives");
    assert_eq!(places.at(root_row).display_name(), "Computer");
    assert_eq!(row_of(&places, &format!("{ROOT}/block_devices/Boot")), -1);

    let asked: Rc<RefCell<Vec<(String, String)>>> = Rc::new(RefCell::new(Vec::new()));
    let unlock_failures: Rc<RefCell<Vec<(String, bool)>>> = Rc::new(RefCell::new(Vec::new()));
    let opened: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let failed: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let unlocked: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let (a, o, f, u, l) = (asked.clone(), opened.clone(), failed.clone(), unlocked.clone(), unlock_failures.clone());
    let _s1 = places.passphrase_requested.connect(move |(udi, name): &(String, String)| a.borrow_mut().push((udi.clone(), name.clone())));
    let _s2 = places.device_setup_done.connect(move |path: &String| o.borrow_mut().push(path.clone()));
    let _s3 = places.device_operation_failed.connect(move |message: &String| f.borrow_mut().push(message.clone()));
    let _s4 = places.unlocked.connect(move |udi: &String| u.borrow_mut().push(udi.clone()));
    let _s5 = places.unlock_failed.connect(move |(udi, wrong): &(String, bool)| l.borrow_mut().push((udi.clone(), *wrong)));

    places.request_setup(stick_row);
    assert_eq!(asked.borrow().len(), 1);
    assert_eq!(asked.borrow().last().unwrap(), &(STICK.to_owned(), "Stick".to_owned()));

    // A wrong passphrase is told to the dialog that sent it; nothing asks anew.
    places.answer_passphrase(STICK, "wrong");
    assert!(run_until(&event_loop, || unlock_failures.borrow().len() == 1, 5000));
    assert_eq!(unlock_failures.borrow().last().unwrap(), &(STICK.to_owned(), true));
    assert_eq!(asked.borrow().len(), 1);

    places.answer_passphrase(STICK, "secret");
    assert!(run_until(&event_loop, || opened.borrow().len() == 1, 5000));
    assert_eq!(opened.borrow().last().unwrap(), "/media/Stick");
    assert_eq!(*unlocked.borrow(), vec![STICK.to_owned()]);
    assert!(run_until(&event_loop, || !places.at(row_of(&places, STICK)).locked, 5000));
    let stick = places.at(row_of(&places, STICK));
    assert!(!stick.setup_needed());
    assert_eq!(stick.path(), "/media/Stick");
    assert_eq!(unlock_failures.borrow().len(), 1);
    assert!(failed.borrow().is_empty());
}
