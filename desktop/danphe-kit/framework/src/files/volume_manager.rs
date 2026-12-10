// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! UDisks2's block devices, kept up to date from its signals, and mounting,
//! unmounting and ejecting them. Calls never block. Blocks mounted outside
//! /, /media, /run/media and /mnt (the home and boot filesystems) are left
//! out, and an unlocked encrypted volume stands for its cleartext block.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::Signal;
use danphe_base::locale::{DataSizeFormat, Locale};
use zbus::zvariant::{OwnedObjectPath, Value};

use crate::bus::{self, Bus, Match, MatchRule, NameWatch, PendingCall, Proxy};
use crate::i18n::tr;
use crate::variant::{self, FromVariant, VariantMap};

const SERVICE: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

/// A block device as the volume list shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Volume {
    /// The block device's UDisks2 object path.
    pub id: String,
    pub drive: String,
    pub device: String,
    pub name: String,
    pub icon: String,
    pub mount_points: Vec<String>,
    pub size: u64,
    /// The filesystem, of the unlocked cleartext device for an encrypted
    /// volume.
    pub filesystem: bool,
    /// UDisks2's HintSystem: an internal device, which takes an
    /// administrator to mount.
    pub system: bool,
    pub encrypted: bool,
    /// The cleartext block's object path; empty while the volume is locked.
    pub cleartext: String,
    pub optical: bool,
    pub removable: bool,
    pub ejectable: bool,
    pub can_power_off: bool,
}

impl Volume {
    pub fn locked(&self) -> bool {
        self.encrypted && self.cleartext.is_empty()
    }
}

/// Interfaces to their properties.
pub type Interfaces = BTreeMap<String, VariantMap>;
/// Object paths to their interfaces, as GetManagedObjects answers.
pub type Objects = BTreeMap<OwnedObjectPath, Interfaces>;

fn decode_path(bytes: &[u8]) -> String {
    let bytes = bytes.strip_suffix(b"\0").unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

fn is_set(path: &str) -> bool {
    !path.is_empty() && path != "/"
}

fn is_system_mount_point(path: &str) -> bool {
    if path == "/" {
        return false;
    }
    if ["/media/", "/run/media/", "/mnt/"].iter().any(|prefix| path.starts_with(prefix)) {
        return false;
    }
    path != "/mnt"
}

// A property of the map, inside one more variant or not.
fn value<T: FromVariant>(map: &VariantMap, key: &str) -> Option<T> {
    let found: &Value<'_> = map.get(key)?;
    if let Some(direct) = variant::get::<T>(found) {
        return Some(direct);
    }
    match found {
        Value::Value(inner) => variant::get::<T>(inner),
        _ => None,
    }
}

fn flag(map: &VariantMap, key: &str) -> bool {
    value::<bool>(map, key).unwrap_or(false)
}

fn text(map: &VariantMap, key: &str) -> String {
    value::<String>(map, key).unwrap_or_default()
}

fn object(map: &VariantMap, key: &str) -> String {
    value::<OwnedObjectPath>(map, key).map(|path| path.as_str().to_owned()).unwrap_or_default()
}

// One call of an operation.
#[derive(Clone)]
struct Step {
    // Empty for the cleartext block the Unlock before it returned.
    path: String,
    interface: &'static str,
    method: &'static str,
    passphrase: Option<String>,
}

#[derive(Default)]
struct State {
    objects: Objects,
    volumes: BTreeMap<String, Volume>,
    pending: BTreeSet<String>,
    refreshing: bool,
    refresh_again: bool,
    owner_known: bool,
    generation: u64,
    next_call: u64,
}

/// The block devices UDisks2 knows.
pub struct VolumeManager {
    this: Weak<VolumeManager>,
    bus: Option<Bus>,
    state: RefCell<State>,
    calls: RefCell<HashMap<u64, PendingCall>>,
    matches: RefCell<Vec<Match>>,
    owner_watch: RefCell<Option<NameWatch>>,

    pub volume_added: Signal<String>,
    pub volume_removed: Signal<String>,
    pub volume_changed: Signal<String>,
    /// The id, "mount", "unmount", "unlock" or "eject", and the mount point
    /// a mount or unlock chose.
    pub operation_finished: Signal<(String, String, String)>,
    /// The id, the operation and why.
    pub operation_failed: Signal<(String, String, String)>,
    pub passphrase_rejected: Signal<String>,
    pub error_occurred: Signal<String>,
}

impl VolumeManager {
    /// On `bus`, the system bus as a rule.
    pub fn new(bus: Option<&Bus>) -> Rc<VolumeManager> {
        let manager = Rc::new_cyclic(|this: &Weak<VolumeManager>| VolumeManager {
            this: this.clone(),
            bus: bus.cloned(),
            state: RefCell::new(State { next_call: 1, ..State::default() }),
            calls: RefCell::new(HashMap::new()),
            matches: RefCell::new(Vec::new()),
            owner_watch: RefCell::new(None),
            volume_added: Signal::new(),
            volume_removed: Signal::new(),
            volume_changed: Signal::new(),
            operation_finished: Signal::new(),
            operation_failed: Signal::new(),
            passphrase_rejected: Signal::new(),
            error_occurred: Signal::new(),
        });
        let Some(bus) = manager.bus.clone() else { return manager };

        let rules = [
            MatchRule { sender: SERVICE.into(), path: ROOT.into(), interface: OBJECT_MANAGER.into(), member: "InterfacesAdded".into(), ..MatchRule::default() },
            MatchRule { sender: SERVICE.into(), path: ROOT.into(), interface: OBJECT_MANAGER.into(), member: "InterfacesRemoved".into(), ..MatchRule::default() },
            MatchRule {
                sender: SERVICE.into(),
                interface: "org.freedesktop.DBus.Properties".into(),
                member: "PropertiesChanged".into(),
                ..MatchRule::default()
            },
        ];
        for rule in rules {
            let weak = manager.this.clone();
            let subscription = bus::subscribe_from_owner(&bus, &rule, SERVICE, move |_| {
                if let Some(manager) = weak.upgrade() {
                    manager.refresh();
                }
            });
            manager.matches.borrow_mut().push(subscription);
        }

        let weak = manager.this.clone();
        let watch = bus.watch_name(SERVICE, move |owner| {
            let Some(manager) = weak.upgrade() else { return };
            // The first answer is the owner as of now, which the first refresh reads.
            {
                let mut state = manager.state.borrow_mut();
                if !state.owner_known {
                    state.owner_known = true;
                    return;
                }
                state.generation += 1;
                state.objects.clear();
            }
            manager.rebuild();
            if !owner.is_empty() {
                manager.refresh();
            }
        });
        *manager.owner_watch.borrow_mut() = Some(watch);
        manager.refresh();
        manager
    }

    /// In the order of their ids.
    pub fn volumes(&self) -> Vec<Volume> {
        self.state.borrow().volumes.values().cloned().collect()
    }

    /// An empty volume for an unknown id.
    pub fn volume(&self, id: &str) -> Volume {
        self.state.borrow().volumes.get(id).cloned().unwrap_or_default()
    }

    fn next_call(&self) -> u64 {
        let mut state = self.state.borrow_mut();
        let id = state.next_call;
        state.next_call += 1;
        id
    }

    // Drops a finished call's slot.
    fn release(&self, call: u64) {
        let weak = self.this.clone();
        danphe_base::event_loop::post(move || {
            if let Some(manager) = weak.upgrade() {
                manager.calls.borrow_mut().remove(&call);
            }
        });
    }

    fn refresh(&self) {
        let Some(bus) = &self.bus else { return };
        {
            let mut state = self.state.borrow_mut();
            if state.refreshing {
                state.refresh_again = true;
                return;
            }
            state.refreshing = true;
        }
        let generation = self.state.borrow().generation;
        let id = self.next_call();
        let manager = Proxy::new(Some(bus), SERVICE, ROOT, OBJECT_MANAGER);
        let weak = self.this.clone();
        let call = manager.call_async("GetManagedObjects", &(), move |reply| {
            let Some(manager) = weak.upgrade() else { return };
            manager.release(id);
            manager.state.borrow_mut().refreshing = false;
            if generation == manager.state.borrow().generation {
                match &reply {
                    Err(error) => manager.error_occurred.emit(&error.message),
                    Ok(_) => {
                        manager.state.borrow_mut().objects = bus::read::<Objects>(&reply).unwrap_or_default();
                        manager.rebuild();
                    }
                }
            }
            let again = std::mem::take(&mut manager.state.borrow_mut().refresh_again);
            if again {
                manager.refresh();
            }
        });
        self.calls.borrow_mut().insert(id, call);
    }

    fn rebuild(&self) {
        let mut next: BTreeMap<String, Volume> = BTreeMap::new();
        {
            let state = self.state.borrow();
            let objects = &state.objects;
            let empty = VariantMap::new();
            for (path, interfaces) in objects {
                let Some(block) = interfaces.get(BLOCK) else { continue };
                if flag(block, "HintIgnore") || is_set(&object(block, "CryptoBackingDevice")) {
                    continue;
                }
                let mut v = Volume { id: path.as_str().to_owned(), drive: object(block, "Drive"), ..Volume::default() };

                let drive_path = if v.drive.is_empty() { "/".to_owned() } else { v.drive.clone() };
                let drive = OwnedObjectPath::try_from(drive_path)
                    .ok()
                    .and_then(|drive| objects.get(&drive))
                    .and_then(|interfaces| interfaces.get(DRIVE))
                    .unwrap_or(&empty);

                let mut contents = interfaces;
                let mut cleartext_block: Option<&VariantMap> = None;
                if let Some(encrypted) = interfaces.get(ENCRYPTED) {
                    v.encrypted = true;
                    let cleartext = object(encrypted, "CleartextDevice");
                    let found = if is_set(&cleartext) {
                        OwnedObjectPath::try_from(cleartext.clone()).ok().and_then(|path| objects.get(&path))
                    } else {
                        None
                    };
                    if let Some(found) = found {
                        v.cleartext = cleartext;
                        contents = found;
                        cleartext_block = found.get(BLOCK);
                    }
                }

                v.device = decode_path(&value::<Vec<u8>>(block, "PreferredDevice").unwrap_or_default());
                v.size = value::<u64>(block, "Size").unwrap_or(0);
                v.filesystem = contents.contains_key(FILESYSTEM);
                v.system = flag(block, "HintSystem");
                v.optical = flag(drive, "Optical");
                v.removable = flag(drive, "Removable") || text(drive, "ConnectionBus") == "usb";
                v.ejectable = flag(drive, "Ejectable");
                v.can_power_off = flag(drive, "CanPowerOff");

                v.name = text(block, "HintName");
                if v.name.is_empty() {
                    if let Some(cleartext_block) = cleartext_block {
                        v.name = text(cleartext_block, "IdLabel");
                    }
                }
                if v.name.is_empty() {
                    v.name = text(block, "IdLabel");
                }
                if v.name.is_empty() {
                    v.name = if v.size != 0 {
                        // TRANSLATORS: a disk without a label, named by its size, such as "16 GB Volume".
                        let pattern = if v.encrypted { tr("{size} Encrypted Volume") } else { tr("{size} Volume") };
                        let size = Locale::system().formatted_data_size(v.size as i64, 2, DataSizeFormat::Iec);
                        danphe_base::i18n::format(&pattern, &[("size", &size)])
                    } else {
                        v.device.rsplit('/').next().unwrap_or("").to_owned()
                    };
                }

                v.icon = text(block, "HintIconName");
                if v.icon.is_empty() {
                    v.icon = if v.optical {
                        "drive-optical"
                    } else if v.removable {
                        "drive-removable-media"
                    } else {
                        "drive-harddisk"
                    }
                    .to_owned();
                }

                if let Some(filesystem) = contents.get(FILESYSTEM) {
                    for point in value::<Vec<Vec<u8>>>(filesystem, "MountPoints").unwrap_or_default() {
                        let mount_point = decode_path(&point);
                        if !mount_point.is_empty() {
                            v.mount_points.push(mount_point);
                        }
                    }
                }
                if v.mount_points.iter().any(|point| is_system_mount_point(point)) {
                    continue;
                }
                next.insert(v.id.clone(), v);
            }
        }

        let previous = std::mem::replace(&mut self.state.borrow_mut().volumes, next.clone());
        for id in previous.keys() {
            if !next.contains_key(id) {
                self.volume_removed.emit(id);
            }
        }
        for (id, volume) in &next {
            match previous.get(id) {
                None => self.volume_added.emit(id),
                Some(old) if old != volume => self.volume_changed.emit(id),
                _ => {}
            }
        }
    }

    pub fn mount(&self, id: &str) {
        let v = self.volume(id);
        if v.locked() {
            self.operation_failed.emit(&(id.to_owned(), "mount".to_owned(), tr("The device is locked.")));
            return;
        }
        self.start(id, "mount", vec![Step { path: filesystem_path(&v), interface: FILESYSTEM, method: "Mount", passphrase: None }]);
    }

    /// Locks an encrypted volume once its filesystem is unmounted.
    pub fn unmount(&self, id: &str) {
        let v = self.volume(id);
        let mut steps = Vec::new();
        if !v.encrypted || !v.mount_points.is_empty() {
            steps.push(Step { path: filesystem_path(&v), interface: FILESYSTEM, method: "Unmount", passphrase: None });
        }
        if v.encrypted && !v.locked() {
            steps.push(Step { path: id.to_owned(), interface: ENCRYPTED, method: "Lock", passphrase: None });
        }
        self.start(id, "unmount", steps);
    }

    /// Unlocks an encrypted volume and mounts its filesystem; finishes as
    /// "unlock" with the mount point. A wrong passphrase fails with
    /// passphrase_rejected instead of operation_failed.
    pub fn unlock(&self, id: &str, passphrase: &str) {
        let v = self.volume(id);
        if !v.locked() {
            self.mount(id);
            return;
        }
        self.start(
            id,
            "unlock",
            vec![
                Step { path: id.to_owned(), interface: ENCRYPTED, method: "Unlock", passphrase: Some(passphrase.to_owned()) },
                Step { path: String::new(), interface: FILESYSTEM, method: "Mount", passphrase: None },
            ],
        );
    }

    /// Unmounts every volume of the drive and locks its encrypted ones, then
    /// ejects it, or powers it off when it cannot be ejected.
    pub fn eject(&self, id: &str) {
        let v = self.volume(id);
        let mut steps = Vec::new();
        for other in self.state.borrow().volumes.values() {
            if other.drive != v.drive {
                continue;
            }
            if !other.mount_points.is_empty() {
                steps.push(Step { path: filesystem_path(other), interface: FILESYSTEM, method: "Unmount", passphrase: None });
            }
            if other.encrypted && !other.locked() {
                steps.push(Step { path: other.id.clone(), interface: ENCRYPTED, method: "Lock", passphrase: None });
            }
        }
        if v.ejectable || v.can_power_off {
            steps.push(Step {
                path: v.drive.clone(),
                interface: DRIVE,
                method: if v.ejectable { "Eject" } else { "PowerOff" },
                passphrase: None,
            });
        }
        self.start(id, "eject", steps);
    }

    fn start(&self, id: &str, operation: &str, steps: Vec<Step>) {
        let v = self.volume(id);
        let mut supported = !v.id.is_empty() && !steps.is_empty();
        supported = supported
            && match operation {
                "eject" => v.ejectable || v.can_power_off,
                "mount" => v.filesystem,
                "unmount" => v.filesystem || v.encrypted,
                _ => v.encrypted,
            };
        if !supported {
            self.operation_failed.emit(&(id.to_owned(), operation.to_owned(), tr("The device does not support this operation.")));
            return;
        }
        let busy = {
            let state = self.state.borrow();
            let mut busy = state.pending.contains(id);
            for pending in &state.pending {
                let drive = state.volumes.get(pending).map(|volume| volume.drive.clone()).unwrap_or_default();
                busy = busy || (v.drive != "/" && !v.drive.is_empty() && drive == v.drive);
            }
            busy
        };
        if busy {
            self.operation_failed.emit(&(id.to_owned(), operation.to_owned(), tr("A device operation is already in progress.")));
            return;
        }
        let generation = {
            let mut state = self.state.borrow_mut();
            state.pending.insert(id.to_owned());
            state.generation
        };
        self.perform(id, operation, steps, generation);
    }

    fn perform(&self, id: &str, operation: &str, mut steps: Vec<Step>, generation: u64) {
        let step = steps.remove(0);
        let mut proxy = Proxy::new(self.bus.as_ref(), SERVICE, &step.path, step.interface);
        proxy.set_timeout(Some(Duration::from_secs(120)));
        // An internal device takes an administrator's password to mount.
        proxy.set_interactive_authorization_allowed(true);
        let call_id = self.next_call();

        let weak = self.this.clone();
        let (id, operation, kept) = (id.to_owned(), operation.to_owned(), step.clone());
        let done = move |reply: bus::Reply| {
            let Some(manager) = weak.upgrade() else { return };
            manager.release(call_id);
            let gone = {
                let state = manager.state.borrow();
                generation != state.generation || (operation != "eject" && !state.volumes.contains_key(&id))
            };
            if gone {
                manager.state.borrow_mut().pending.remove(&id);
                manager.operation_failed.emit(&(id, operation, tr("The device is no longer available.")));
                return;
            }
            match &reply {
                Err(error) => {
                    manager.state.borrow_mut().pending.remove(&id);
                    // libblockdev's wording for a passphrase that opens no key
                    // slot, old (cryptsetup's EPERM) and new.
                    let message = &error.message;
                    let rejected = kept.method == "Unlock"
                        && (message.contains("Incorrect passphrase")
                            || message.contains("Operation not permitted")
                            || message.contains("No key available"));
                    if rejected {
                        manager.passphrase_rejected.emit(&id);
                    } else {
                        manager.operation_failed.emit(&(id, operation, message.clone()));
                    }
                }
                Ok(_) if !steps.is_empty() => {
                    let mut steps = steps;
                    if kept.method == "Unlock" && steps[0].path.is_empty() {
                        steps[0].path = bus::value::<OwnedObjectPath>(&reply, 0).map(|path| path.as_str().to_owned()).unwrap_or_default();
                    }
                    manager.perform(&id, &operation, steps, generation);
                    return;
                }
                Ok(_) => {
                    manager.state.borrow_mut().pending.remove(&id);
                    let mount_point =
                        if kept.method == "Mount" { bus::value::<String>(&reply, 0).unwrap_or_default() } else { String::new() };
                    manager.operation_finished.emit(&(id, operation, mount_point));
                }
            }
            manager.refresh();
        };

        let options = VariantMap::new();
        let call = match &step.passphrase {
            Some(passphrase) => proxy.call_async(step.method, &(passphrase.as_str(), options), done),
            None => proxy.call_async(step.method, &(options,), done),
        };
        self.calls.borrow_mut().insert(call_id, call);
    }
}

// The block whose filesystem a volume mounts.
fn filesystem_path(volume: &Volume) -> String {
    if volume.encrypted { volume.cleartext.clone() } else { volume.id.clone() }
}
