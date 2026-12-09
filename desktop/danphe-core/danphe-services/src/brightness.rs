// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Display brightness: the backlights the kernel offers, set through
//! logind, and external monitors over DDC/CI, at
//! /org/danphe/Services/Brightness.
//!
//! A backlight fades to a new value, evenly in perceived brightness. DDC/CI
//! transactions take tens of milliseconds each and run on a thread of
//! their own.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use danphe_base::EventLoop;
use danphe_base::event_loop::{READABLE, WatchId};
use zbus::object_server::SignalEmitter;
use zbus::{fdo, interface};

use crate::bus::{Bus, CallOptions, Match, Target};
use crate::served::Part;
use crate::timer::Timer;

pub const PATH: &str = "/org/danphe/Services/Brightness";
pub const INTERFACE: &str = "org.danphe.Services.Brightness";

/// How long a backlight takes to reach a new value.
pub const DEFAULT_FADE: Duration = Duration::from_millis(250);

const FADE_FRAME_INTERVAL: Duration = Duration::from_millis(16);
// A value asked for while the last one is still fading in, as a dragged
// slider's or a held key's, follows this quickly so the panel keeps up.
const FOLLOW_FADE: Duration = Duration::from_millis(64);
// Fades move evenly in perceived brightness rather than in backlight power.
const PERCEPTUAL_GAMMA: f64 = 2.2;
// Writers that replace the file drop the watch; IN_IGNORED says so.
const WATCH_MASK: u32 =
    libc::IN_MODIFY | libc::IN_CLOSE_WRITE | libc::IN_ATTRIB | libc::IN_MOVE_SELF | libc::IN_DELETE_SELF;

// DDC/CI over I2C.
const DDC_ADDRESS: libc::c_ulong = 0x37;
const HOST_ADDRESS: u8 = 0x51;
const BRIGHTNESS_CODE: u8 = 0x10;
const ATTEMPTS: usize = 3;
/// linux/i2c-dev.h's I2C_SLAVE, checked against the header in the tests.
pub const I2C_SLAVE: libc::c_ulong = 0x0703;

/// Where the kernel's files are; tests have trees of their own.
#[derive(Clone, Debug)]
pub struct Roots {
    pub sys: String,
    pub dev: String,
}

impl Default for Roots {
    fn default() -> Self {
        Roots { sys: "/sys".into(), dev: "/dev".into() }
    }
}

impl Roots {
    fn backlight_dir(&self) -> String {
        format!("{}/class/backlight/", self.sys)
    }

    fn drm_dir(&self) -> String {
        format!("{}/class/drm/", self.sys)
    }

    fn brightness_file(&self, backlight: &str) -> String {
        format!("{}{backlight}/brightness", self.backlight_dir())
    }
}

fn read_sysfs(path: &str) -> String {
    std::fs::read(path).map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned()).unwrap_or_default()
}

// A whole number, as the kernel writes one; 0 otherwise.
fn to_int(text: &str) -> i32 {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return 0;
    }
    text.parse().unwrap_or(0)
}

// The entries of a directory that are directories or links to them, sorted.
fn subdirectories(directory: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(directory) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|entry| std::fs::metadata(entry.path()).is_ok_and(|metadata| metadata.is_dir()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

// The name of what the link at the path resolves to; empty when it does not.
fn canonical_name(path: &str) -> String {
    std::fs::canonicalize(path)
        .ok()
        .and_then(|target| target.file_name().map(|name| name.to_string_lossy().into_owned()))
        .unwrap_or_default()
}

fn exists(path: &str) -> bool {
    std::path::Path::new(path).exists()
}

// The connector's type, "eDP" of "card0-eDP-1".
fn connector_type(connector: &str) -> &str {
    connector.split('-').nth(1).unwrap_or("")
}

fn is_internal_connector(connector: &str) -> bool {
    matches!(connector_type(connector), "eDP" | "LVDS" | "DSI")
}

fn type_rank(kind: &str) -> i32 {
    match kind {
        "firmware" => 0,
        "platform" => 1,
        _ => 2,
    }
}

fn ease_out(progress: f64) -> f64 {
    let remaining = 1.0 - progress;
    1.0 - remaining * remaining * remaining
}

fn fade_value(from: i32, to: i32, maximum: i32, progress: f64) -> i32 {
    let start = (f64::from(from) / f64::from(maximum)).powf(1.0 / PERCEPTUAL_GAMMA);
    let end = (f64::from(to) / f64::from(maximum)).powf(1.0 / PERCEPTUAL_GAMMA);
    let level = start + (end - start) * ease_out(progress);
    (level.powf(PERCEPTUAL_GAMMA) * f64::from(maximum)).round() as i32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Backlight,
    Ddc,
}

#[derive(Clone, Debug)]
struct Display {
    connector: String,
    kind: Kind,
    // The backlight's name or /dev/i2c-N.
    device: String,
    maximum: i32,
    // The value asked for; a backlight may still be fading towards it.
    raw: i32,
    // What the backlight was last set to.
    written: i32,
    pending_writes: i32,
    fading: bool,
    fade_from: i32,
    fade_start: Instant,
    fade_duration: Duration,
}

impl Display {
    fn new(kind: Kind) -> Display {
        Display {
            connector: String::new(),
            kind,
            device: String::new(),
            maximum: 0,
            raw: 0,
            written: 0,
            pending_writes: 0,
            fading: false,
            fade_from: 0,
            fade_start: Instant::now(),
            fade_duration: Duration::ZERO,
        }
    }

    fn percent(&self) -> i32 {
        if self.maximum > 0 { (f64::from(self.raw) * 100.0 / f64::from(self.maximum)).round() as i32 } else { -1 }
    }
}

/// A monitor that may answer DDC/CI.
#[derive(Clone, Debug, Default)]
pub struct DdcDisplay {
    pub connector: String,
    pub device: String,
    pub value: i32,
    pub maximum: i32,
}

pub struct BrightnessManager {
    this: Weak<BrightnessManager>,
    roots: Roots,
    session: Option<Bus>,
    system: Option<Bus>,
    published: Cell<bool>,
    _display_state_changed: RefCell<Match>,
    inotify: Option<std::os::fd::OwnedFd>,
    inotify_watch: Cell<Option<WatchId>>,
    // Watch descriptors by file.
    watches: RefCell<BTreeMap<String, i32>>,
    rescan_timer: Timer,
    fade_timer: Timer,
    ddc_worker: RefCell<Option<DdcWorker>>,
    generation: Cell<u64>,
    displays: RefCell<Vec<Display>>,
}

impl BrightnessManager {
    pub fn new(session: Option<Bus>, system: Option<Bus>, roots: Roots) -> Rc<BrightnessManager> {
        // SAFETY: a plain system call; the descriptor is owned below.
        let inotify = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        let inotify = (inotify >= 0).then(|| unsafe { <std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(inotify) });
        let manager = Rc::new_cyclic(|this| BrightnessManager {
            this: this.clone(),
            roots,
            session: session.clone(),
            system,
            published: Cell::new(false),
            _display_state_changed: RefCell::new(Match::default()),
            inotify,
            inotify_watch: Cell::new(None),
            watches: RefCell::new(BTreeMap::new()),
            rescan_timer: Timer::new(),
            fade_timer: Timer::new(),
            ddc_worker: RefCell::new(None),
            generation: Cell::new(0),
            displays: RefCell::new(Vec::new()),
        });
        if let (Some(fd), Some(event_loop)) = (&manager.inotify, EventLoop::current()) {
            let weak = manager.this.clone();
            let watch = event_loop.watch(std::os::fd::AsRawFd::as_raw_fd(fd), READABLE, move |_| {
                if let Some(manager) = weak.upgrade() {
                    manager.read_inotify();
                }
            });
            manager.inotify_watch.set(watch.ok());
        }
        if let Some(event_loop) = EventLoop::current() {
            let part = Part::new(event_loop.handle());
            part.attach(&manager);
            *manager.ddc_worker.borrow_mut() = Some(DdcWorker::new(part));
        }

        // Monitors need a moment after hotplug before they answer DDC/CI.
        manager.rescan_timer.set_single_shot(true);
        manager.rescan_timer.set_interval(Duration::from_millis(1500));
        let weak = manager.this.clone();
        manager.rescan_timer.set_callback(move || {
            if let Some(manager) = weak.upgrade() {
                manager.rescan();
            }
        });
        manager.fade_timer.set_interval(FADE_FRAME_INTERVAL);
        let weak = manager.this.clone();
        manager.fade_timer.set_callback(move || {
            if let Some(manager) = weak.upgrade() {
                manager.step_fades();
            }
        });
        if let Some(session) = &session {
            let rule = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .path("/org/danphe/DisplayConfig1")
                .and_then(|rule| rule.interface("org.danphe.DisplayConfig1"))
                .and_then(|rule| rule.member("StateChanged"))
                .map(|rule| rule.build());
            if let Ok(rule) = rule {
                let weak = manager.this.clone();
                *manager._display_state_changed.borrow_mut() = session.subscribe(rule, move |_| {
                    if let Some(manager) = weak.upgrade() {
                        manager.rescan_timer.start();
                    }
                });
            }
        }
        manager.rescan();
        manager
    }

    /// From now on it says what changes, on the session bus; its object is
    /// served from the start.
    pub fn set_published(&self, published: bool) {
        self.published.set(published && self.session.is_some());
    }

    /// The internal panel's maximum, else the first adjustable display's;
    /// -1 without one.
    pub fn max_brightness(&self) -> i32 {
        self.displays.borrow().first().map_or(-1, |display| display.maximum)
    }

    pub fn brightness(&self) -> i32 {
        self.displays.borrow().first().map_or(-1, Display::percent)
    }

    pub fn brightness_enabled(&self) -> bool {
        !self.displays.borrow().is_empty()
    }

    pub fn set_value(&self, value: i32, fade: Duration) {
        let first = self.displays.borrow().first().map(|display| display.connector.clone());
        if let Some(connector) = first {
            self.set_display_brightness(&connector, value, fade);
        }
    }

    /// The displays, as sysfs DRM connector names such as "card0-eDP-1".
    pub fn displays(&self) -> Vec<String> {
        self.displays.borrow().iter().map(|display| display.connector.clone()).collect()
    }

    /// A display's brightness in percent; -1 for one not known.
    pub fn display_brightness(&self, connector: &str) -> i32 {
        self.displays.borrow().iter().find(|display| display.connector == connector).map_or(-1, Display::percent)
    }

    pub fn set_display_brightness(&self, connector: &str, value: i32, fade: Duration) {
        let (old_percent, index, kind, device, raw) = {
            let mut displays = self.displays.borrow_mut();
            let Some(index) = displays.iter().position(|display| display.connector == connector) else { return };
            let display = &mut displays[index];
            let mut raw = (f64::from(value.clamp(0, 100)) * f64::from(display.maximum) / 100.0).round() as i32;
            // Raw 0 switches some backlights off entirely.
            if display.kind == Kind::Backlight {
                raw = raw.max(1);
            }
            if raw == display.raw {
                return;
            }
            let old_percent = display.percent();
            display.raw = raw;
            (old_percent, index, display.kind, display.device.clone(), raw)
        };
        // DDC/CI writes are too slow to drive frame by frame.
        if kind == Kind::Backlight {
            self.start_fade(index, fade);
        } else if let Some(worker) = &*self.ddc_worker.borrow() {
            worker.request_value(&device, raw);
        }
        self.notify_if_changed(index, old_percent);
    }

    fn start_fade(&self, index: usize, duration: Duration) {
        let write = {
            let mut displays = self.displays.borrow_mut();
            let display = &mut displays[index];
            if duration.is_zero() || display.written <= 0 || display.maximum <= 0 {
                display.fading = false;
                Some(display.raw)
            } else {
                let duration = if display.fading { duration.min(FOLLOW_FADE) } else { duration };
                display.fading = true;
                display.fade_from = display.written;
                display.fade_start = Instant::now();
                display.fade_duration = duration;
                None
            }
        };
        match write {
            Some(raw) => self.write_backlight(index, raw),
            None => {
                if !self.fade_timer.is_active() {
                    self.fade_timer.start();
                }
            }
        }
    }

    fn step_fades(&self) {
        let now = Instant::now();
        let mut fading = false;
        let count = self.displays.borrow().len();
        for index in 0..count {
            let write = {
                let mut displays = self.displays.borrow_mut();
                let Some(display) = displays.get_mut(index) else { break };
                if !display.fading {
                    continue;
                }
                let progress = (now - display.fade_start).as_secs_f64() / display.fade_duration.as_secs_f64();
                if progress >= 1.0 {
                    display.fading = false;
                    display.raw
                } else {
                    fading = true;
                    fade_value(display.fade_from, display.raw, display.maximum, progress).max(1)
                }
            };
            self.write_backlight(index, write);
        }
        if !fading {
            self.fade_timer.stop();
        }
    }

    fn write_backlight(&self, index: usize, raw: i32) {
        let Some(system) = &self.system else { return };
        let device = {
            let mut displays = self.displays.borrow_mut();
            let Some(display) = displays.get_mut(index) else { return };
            if raw == display.written {
                return;
            }
            display.written = raw;
            display.pending_writes += 1;
            display.device.clone()
        };
        let session = Target::new("org.freedesktop.login1", "/org/freedesktop/login1/session/auto", "org.freedesktop.login1.Session");
        let weak = self.this.clone();
        let written = device.clone();
        system
            .call_async(&session, "SetBrightness", &("backlight", device.as_str(), raw as u32), CallOptions::default(), move |reply| {
                if let Err(error) = &reply {
                    warning!("Setting backlight brightness failed: {}", error.message);
                }
                if let Some(manager) = weak.upgrade() {
                    manager.handle_backlight_written(&written);
                }
            })
            .detach();
    }

    fn handle_backlight_written(&self, device: &str) {
        let path = {
            let mut displays = self.displays.borrow_mut();
            let Some(display) =
                displays.iter_mut().find(|display| display.kind == Kind::Backlight && display.device == device)
            else {
                return;
            };
            display.pending_writes = (display.pending_writes - 1).max(0);
            // Our own writes were not read back; catch anything else that
            // wrote meanwhile.
            if display.pending_writes != 0 || display.fading {
                return;
            }
            self.roots.brightness_file(device)
        };
        self.handle_file_changed(&path);
    }

    // Connected DRM connectors, such as "card0-eDP-1".
    fn connected_connectors(&self) -> Vec<String> {
        let drm = self.roots.drm_dir();
        subdirectories(&drm)
            .into_iter()
            .filter(|entry| entry.starts_with("card") && entry.get(4..).is_some_and(|rest| rest.contains('-')))
            .filter(|entry| read_sysfs(&format!("{drm}{entry}/status")) == "connected")
            .collect()
    }

    pub fn rescan(&self) {
        self.generation.set(self.generation.get() + 1);
        let connected = self.connected_connectors();
        let backlights = self.scan_backlights(&connected);
        let candidates = self.ddc_candidates(&connected, &backlights);

        // Known DDC displays stay until the probe answers, so sliders don't
        // flicker.
        let mut displays = backlights;
        for display in self.displays.borrow().iter().filter(|display| display.kind == Kind::Ddc) {
            for candidate in &candidates {
                if candidate.connector == display.connector && candidate.device == display.device {
                    displays.push(display.clone());
                }
            }
        }
        self.publish_displays(displays);

        if !candidates.is_empty() {
            if let Some(worker) = &*self.ddc_worker.borrow() {
                worker.probe(self.generation.get(), candidates);
            }
        }
    }

    fn scan_backlights(&self, connected: &[String]) -> Vec<Display> {
        let internal: Vec<&String> = connected.iter().filter(|connector| is_internal_connector(connector)).collect();
        let backlight_dir = self.roots.backlight_dir();
        let drm_dir = self.roots.drm_dir();

        // Firmware and platform interfaces carry no connector link; they
        // drive the internal panel.
        let mut best: BTreeMap<String, (i32, Display)> = BTreeMap::new();
        for name in subdirectories(&backlight_dir) {
            let path = format!("{backlight_dir}{name}");
            let mut display = Display::new(Kind::Backlight);
            display.device = name.clone();
            display.maximum = to_int(&read_sysfs(&format!("{path}/max_brightness")));
            if display.maximum <= 0 {
                continue;
            }
            let parent = canonical_name(&format!("{path}/device"));
            let attached = !parent.is_empty() && exists(&format!("{drm_dir}{parent}")) && parent.starts_with("card");
            if attached {
                display.connector = parent;
            } else if let Some(first) = internal.first() {
                display.connector = (*first).clone();
            }
            if display.connector.is_empty() || !connected.contains(&display.connector) {
                continue;
            }
            let rank = type_rank(&read_sysfs(&format!("{path}/type"))) * 2 + if attached { 0 } else { 1 };
            let better = best.get(&display.connector).is_none_or(|(known, _)| rank < *known);
            if better {
                self.read_backlight(&mut display);
                best.insert(display.connector.clone(), (rank, display));
            }
        }
        connected.iter().filter_map(|connector| best.get(connector).map(|(_, display)| display.clone())).collect()
    }

    fn ddc_candidates(&self, connected: &[String], backlights: &[Display]) -> Vec<DdcDisplay> {
        let drm_dir = self.roots.drm_dir();
        let mut result = Vec::new();
        for connector in connected {
            if is_internal_connector(connector) {
                continue;
            }
            if backlights.iter().any(|display| display.connector == *connector) {
                continue;
            }
            // HDMI, DVI and VGA link their DDC adapter; DP exposes an
            // AUX-backed i2c child.
            let path = format!("{drm_dir}{connector}");
            let mut bus = canonical_name(&format!("{path}/ddc"));
            if !bus.starts_with("i2c-") {
                bus = subdirectories(&path).into_iter().find(|child| child.starts_with("i2c-")).unwrap_or_default();
            }
            let device = format!("{}/{bus}", self.roots.dev);
            if bus.is_empty() || !exists(&device) {
                continue;
            }
            result.push(DdcDisplay { connector: connector.clone(), device, ..DdcDisplay::default() });
        }
        result
    }

    fn handle_ddc_probed(&self, generation: u64, probed: Vec<DdcDisplay>) {
        if generation != self.generation.get() {
            return;
        }
        // Backlight values may have changed since the scan; the displays
        // hold the latest.
        let mut displays: Vec<Display> =
            self.displays.borrow().iter().filter(|display| display.kind == Kind::Backlight).cloned().collect();
        for entry in probed {
            let mut display = Display::new(Kind::Ddc);
            display.connector = entry.connector.clone();
            display.device = entry.device.clone();
            display.maximum = entry.maximum;
            display.raw = entry.value;
            // A slider write may still be queued; its value is newer than
            // the probe.
            if let Some(known) = self.displays.borrow().iter().find(|known| known.connector == entry.connector) {
                if known.device == entry.device {
                    display.raw = known.raw;
                }
            }
            displays.push(display);
        }
        self.publish_displays(displays);
    }

    fn publish_displays(&self, mut displays: Vec<Display>) {
        let old_connectors = self.displays();
        let old_default = self.brightness();
        let old = self.displays.borrow().clone();

        // A rescan reads a backlight mid-fade; it keeps fading to the value
        // asked for.
        for display in displays.iter_mut().filter(|display| display.kind == Kind::Backlight) {
            let known = old.iter().find(|entry| entry.kind == Kind::Backlight && entry.device == display.device);
            if let Some(known) = known.filter(|known| known.fading || known.pending_writes > 0) {
                display.raw = known.raw;
                display.written = known.written;
                display.pending_writes = known.pending_writes;
                display.fading = known.fading;
                display.fade_from = known.fade_from;
                display.fade_start = known.fade_start;
                display.fade_duration = known.fade_duration;
            }
        }
        *self.displays.borrow_mut() = displays;

        self.watch_files();

        if self.displays() != old_connectors {
            self.emit("displaysChanged", &());
        }
        let current = self.displays.borrow().clone();
        for display in &current {
            let known = old.iter().find(|entry| entry.connector == display.connector);
            if known.is_none_or(|known| known.percent() != display.percent()) {
                self.emit_display_brightness_changed(&display.connector, display.percent());
            }
        }
        if self.brightness() != old_default {
            self.emit("brightnessChanged", &());
        }
    }

    fn watch_files(&self) {
        let Some(inotify) = &self.inotify else { return };
        let fd = std::os::fd::AsRawFd::as_raw_fd(inotify);
        let mut old = std::mem::take(&mut *self.watches.borrow_mut());
        let mut watches = BTreeMap::new();
        for display in self.displays.borrow().iter().filter(|display| display.kind == Kind::Backlight) {
            let path = self.roots.brightness_file(&display.device);
            if let Some(watch) = old.remove(&path) {
                watches.insert(path, watch);
                continue;
            }
            if let Some(watch) = add_watch(fd, &path) {
                watches.insert(path, watch);
            }
        }
        for watch in old.values() {
            // SAFETY: our own inotify descriptor and a watch it gave.
            unsafe { libc::inotify_rm_watch(fd, *watch) };
        }
        *self.watches.borrow_mut() = watches;
    }

    fn read_inotify(&self) {
        let Some(inotify) = &self.inotify else { return };
        let fd = std::os::fd::AsRawFd::as_raw_fd(inotify);
        let mut changed: Vec<String> = Vec::new();
        let header = std::mem::size_of::<libc::inotify_event>();
        let mut buffer = vec![0u8; 4096];
        loop {
            // SAFETY: reads into our own buffer, its length passed along.
            let length = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
            if length <= 0 {
                break;
            }
            let length = length as usize;
            let mut offset = 0;
            while offset + header <= length {
                // SAFETY: the kernel wrote whole events; read unaligned.
                let event: libc::inotify_event =
                    unsafe { std::ptr::read_unaligned(buffer[offset..].as_ptr().cast::<libc::inotify_event>()) };
                offset += header + event.len as usize;
                let mut watches = self.watches.borrow_mut();
                let found = watches.iter_mut().find(|(_, watch)| **watch == event.wd);
                if let Some((path, watch)) = found {
                    // Some writers replace the file, which drops it from the watch.
                    if event.mask & libc::IN_IGNORED != 0 {
                        if let Some(new_watch) = add_watch(fd, path) {
                            *watch = new_watch;
                        }
                    }
                    if !changed.contains(path) {
                        changed.push(path.clone());
                    }
                }
            }
        }
        for path in changed {
            self.handle_file_changed(&path);
        }
    }

    fn read_backlight(&self, display: &mut Display) {
        display.raw = to_int(&read_sysfs(&self.roots.brightness_file(&display.device)));
        display.written = display.raw;
    }

    fn notify_if_changed(&self, index: usize, old_percent: i32) {
        let Some((connector, percent)) =
            self.displays.borrow().get(index).map(|display| (display.connector.clone(), display.percent()))
        else {
            return;
        };
        if percent == old_percent {
            return;
        }
        self.emit_display_brightness_changed(&connector, percent);
        if index == 0 {
            self.emit("brightnessChanged", &());
        }
    }

    fn emit(&self, member: &str, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) {
        if !self.published.get() {
            return;
        }
        if let Some(session) = &self.session {
            session.emit_signal(PATH, INTERFACE, member, body);
        }
    }

    fn emit_display_brightness_changed(&self, display: &str, value: i32) {
        self.emit("displayBrightnessChanged", &(display, value));
    }

    fn handle_file_changed(&self, path: &str) {
        let index = {
            let mut displays = self.displays.borrow_mut();
            let Some(index) = displays
                .iter()
                .position(|display| display.kind == Kind::Backlight && self.roots.brightness_file(&display.device) == path)
            else {
                return;
            };
            let display = &mut displays[index];
            // The file is only partway through our own fade.
            if display.fading || display.pending_writes > 0 {
                return;
            }
            let old_percent = display.percent();
            let mut updated = display.clone();
            drop(displays);
            self.read_backlight(&mut updated);
            let mut displays = self.displays.borrow_mut();
            if let Some(display) = displays.get_mut(index) {
                display.raw = updated.raw;
                display.written = updated.written;
            }
            (index, old_percent)
        };
        self.notify_if_changed(index.0, index.1);
    }

    fn ddc_probed(&self, generation: u64, displays: Vec<DdcDisplay>) {
        self.handle_ddc_probed(generation, displays);
    }
}

impl Drop for BrightnessManager {
    fn drop(&mut self) {
        if let (Some(watch), Some(event_loop)) = (self.inotify_watch.take(), EventLoop::current()) {
            event_loop.unwatch(watch);
        }
    }
}

fn add_watch(fd: i32, path: &str) -> Option<i32> {
    let path = std::ffi::CString::new(path).ok()?;
    // SAFETY: our own inotify descriptor and a valid C string.
    let watch = unsafe { libc::inotify_add_watch(fd, path.as_ptr(), WATCH_MASK) };
    (watch >= 0).then_some(watch)
}

/// org.danphe.Services.Brightness.
pub struct BrightnessInterface {
    pub part: Part<BrightnessManager>,
}

#[interface(name = "org.danphe.Services.Brightness")]
impl BrightnessInterface {
    #[zbus(name = "setValue")]
    async fn set_value(&self, value: i32) -> fdo::Result<()> {
        self.part.run(move |manager| manager.set_value(value, DEFAULT_FADE)).await
    }

    #[zbus(name = "displays")]
    async fn displays(&self) -> fdo::Result<Vec<String>> {
        self.part.run(|manager| manager.displays()).await
    }

    #[zbus(name = "displayBrightness", out_args("value"))]
    async fn display_brightness(&self, display: String) -> fdo::Result<i32> {
        self.part.run(move |manager| manager.display_brightness(&display)).await
    }

    #[zbus(name = "setDisplayBrightness")]
    async fn set_display_brightness(&self, display: String, value: i32) -> fdo::Result<()> {
        self.part.run(move |manager| manager.set_display_brightness(&display, value, DEFAULT_FADE)).await
    }

    #[zbus(property, name = "maxBrightness")]
    async fn max_brightness(&self) -> fdo::Result<i32> {
        self.part.run(|manager| manager.max_brightness()).await
    }

    #[zbus(property, name = "brightness")]
    async fn brightness(&self) -> fdo::Result<i32> {
        self.part.run(|manager| manager.brightness()).await
    }

    #[zbus(property, name = "brightnessEnabled")]
    async fn brightness_enabled(&self) -> fdo::Result<bool> {
        self.part.run(|manager| manager.brightness_enabled()).await
    }

    #[zbus(signal, name = "brightnessChanged")]
    async fn signal_brightness_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal, name = "displaysChanged")]
    async fn signal_displays_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal, name = "displayBrightnessChanged")]
    async fn signal_display_brightness_changed(emitter: &SignalEmitter<'_>, display: &str, value: i32) -> zbus::Result<()>;
}

// The worker's queue: tasks, and the latest value asked for each device.
#[derive(Default)]
struct Queue {
    tasks: VecDeque<Task>,
    pending: BTreeMap<String, i32>,
    flush_queued: bool,
    stopping: bool,
}

enum Task {
    Flush,
    Probe(u64, Vec<DdcDisplay>),
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
}

/// Blocking DDC/CI I/O on a thread of its own: each transaction takes tens
/// of milliseconds.
struct DdcWorker {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DdcWorker {
    fn new(manager: Part<BrightnessManager>) -> DdcWorker {
        let shared = Arc::new(Shared { queue: Mutex::new(Queue::default()), wake: Condvar::new() });
        let worker = shared.clone();
        let thread = std::thread::Builder::new().name("ddc".into()).spawn(move || run(&worker, &manager)).ok();
        DdcWorker { shared, thread }
    }

    fn post(&self, task: Task) {
        self.shared.queue.lock().unwrap_or_else(|e| e.into_inner()).tasks.push_back(task);
        self.shared.wake.notify_one();
    }

    /// Only the latest value per device is written.
    fn request_value(&self, device: &str, value: i32) {
        let queue_flush = {
            let mut queue = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            queue.pending.insert(device.to_owned(), value);
            !std::mem::replace(&mut queue.flush_queued, true)
        };
        if queue_flush {
            self.post(Task::Flush);
        }
    }

    fn probe(&self, generation: u64, candidates: Vec<DdcDisplay>) {
        self.post(Task::Probe(generation, candidates));
    }
}

impl Drop for DdcWorker {
    /// Waits for the transaction under way; queued work is dropped.
    fn drop(&mut self) {
        {
            let mut queue = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            queue.stopping = true;
            queue.tasks.clear();
        }
        self.shared.wake.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(shared: &Shared, manager: &Part<BrightnessManager>) {
    loop {
        let task = {
            let mut queue = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            while !queue.stopping && queue.tasks.is_empty() {
                queue = shared.wake.wait(queue).unwrap_or_else(|e| e.into_inner());
            }
            if queue.stopping {
                return;
            }
            queue.tasks.pop_front()
        };
        match task {
            Some(Task::Flush) => flush(shared),
            Some(Task::Probe(generation, candidates)) => {
                let displays = probe(candidates);
                // Dropped when the manager is gone by the time the loop runs it.
                manager.post(move |manager| manager.ddc_probed(generation, displays));
            }
            None => {}
        }
    }
}

fn flush(shared: &Shared) {
    loop {
        let (device, value) = {
            let mut queue = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            if queue.pending.is_empty() || queue.stopping {
                queue.flush_queued = false;
                return;
            }
            let Some((device, value)) = queue.pending.pop_first() else { return };
            (device, value)
        };
        let written = I2cDevice::open(&device).is_some_and(|i2c| i2c.set_vcp(BRIGHTNESS_CODE, value));
        if !written {
            warning!("DDC/CI brightness write failed on {device}");
        }
    }
}

fn probe(candidates: Vec<DdcDisplay>) -> Vec<DdcDisplay> {
    let mut displays = Vec::new();
    for mut display in candidates {
        let Some(i2c) = I2cDevice::open(&display.device) else { continue };
        for _ in 0..ATTEMPTS {
            if let Some((value, maximum)) = i2c.get_vcp(BRIGHTNESS_CODE) {
                display.value = value;
                display.maximum = maximum;
                displays.push(display);
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    displays
}

struct I2cDevice {
    fd: std::os::fd::OwnedFd,
}

impl I2cDevice {
    fn open(path: &str) -> Option<I2cDevice> {
        let path = std::ffi::CString::new(path).ok()?;
        // SAFETY: a plain open of a valid C string; the descriptor is owned below.
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        let fd = unsafe { <std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(fd) };
        // EBUSY means a kernel ddcci driver owns the bus and exposes its own
        // backlight.
        // SAFETY: an ioctl on our own descriptor with an integer argument.
        if unsafe { libc::ioctl(std::os::fd::AsRawFd::as_raw_fd(&fd), I2C_SLAVE as _, DDC_ADDRESS) } < 0 {
            return None;
        }
        Some(I2cDevice { fd })
    }

    fn write(&self, payload: &[u8]) -> bool {
        let mut message = vec![HOST_ADDRESS, 0x80 | payload.len() as u8];
        message.extend_from_slice(payload);
        // The checksum covers the destination address 0x6e, which the kernel sends.
        let checksum = message.iter().fold(0x6eu8, |checksum, byte| checksum ^ byte);
        message.push(checksum);
        // SAFETY: writes our own buffer to our own descriptor.
        let written =
            unsafe { libc::write(std::os::fd::AsRawFd::as_raw_fd(&self.fd), message.as_ptr().cast(), message.len()) };
        written == message.len() as isize
    }

    fn get_vcp(&self, code: u8) -> Option<(i32, i32)> {
        if !self.write(&[0x01, code]) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(40));
        let mut reply = [0u8; 11];
        // SAFETY: reads into our own buffer, its length passed along.
        let read = unsafe { libc::read(std::os::fd::AsRawFd::as_raw_fd(&self.fd), reply.as_mut_ptr().cast(), reply.len()) };
        if read != reply.len() as isize {
            return None;
        }
        let checksum = reply[..10].iter().fold(0x50u8, |checksum, byte| checksum ^ byte);
        if reply[0] != 0x6e || reply[1] != 0x88 || reply[2] != 0x02 || reply[3] != 0x00 || reply[4] != code || checksum != reply[10]
        {
            return None;
        }
        let maximum = (i32::from(reply[6]) << 8) | i32::from(reply[7]);
        let value = (i32::from(reply[8]) << 8) | i32::from(reply[9]);
        (maximum > 0).then_some((value, maximum))
    }

    fn set_vcp(&self, code: u8, value: i32) -> bool {
        let ok = self.write(&[0x03, code, ((value >> 8) & 0xff) as u8, (value & 0xff) as u8]);
        // DDC/CI requires a 50 ms gap before the next message.
        std::thread::sleep(Duration::from_millis(50));
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fades_move_evenly_in_perceived_brightness() {
        assert_eq!(fade_value(100, 1000, 1000, 0.0), 100);
        assert_eq!(fade_value(100, 1000, 1000, 1.0), 1000);
        let middle = fade_value(100, 1000, 1000, 0.5);
        assert!(middle > 550 && middle < 1000, "{middle}");
        assert!(is_internal_connector("card0-eDP-1"));
        assert!(!is_internal_connector("card1-HDMI-A-1"));
        assert_eq!(connector_type("card1-HDMI-A-1"), "HDMI");
    }
}
