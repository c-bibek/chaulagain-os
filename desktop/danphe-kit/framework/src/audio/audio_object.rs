// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A PipeWire node (sink, source, playback stream or capture stream) or a card.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

use danphe_base::Signal;

use super::backend::Backend;
use super::pipewire::{
    SPA_DIRECTION_INPUT, SPA_DIRECTION_OUTPUT, SPA_PARAM_AVAILABILITY_NO, SPA_PARAM_AVAILABILITY_YES,
    SPA_PARAM_PROFILE_AVAILABLE, SPA_PARAM_PROFILE_DESCRIPTION, SPA_PARAM_PROFILE_INDEX, SPA_PARAM_PROFILE_NAME,
    SPA_PARAM_PROFILE_PRIORITY, SPA_PARAM_ROUTE_AVAILABLE, SPA_PARAM_ROUTE_DESCRIPTION, SPA_PARAM_ROUTE_DEVICE,
    SPA_PARAM_ROUTE_DEVICES, SPA_PARAM_ROUTE_DIRECTION, SPA_PARAM_ROUTE_INDEX, SPA_PARAM_ROUTE_NAME,
    SPA_PARAM_ROUTE_PRIORITY, SPA_PARAM_ROUTE_PROFILES, SPA_PARAM_ROUTE_PROPS, SPA_PROP_CHANNEL_MAP,
    SPA_PROP_CHANNEL_VOLUMES, SPA_PROP_MUTE, SPA_PROP_VOLUME, SPA_TYPE_OBJECT_PARAM_PROFILE,
    SPA_TYPE_OBJECT_PARAM_ROUTE, spa_dict, spa_pod,
};
use super::spa::{
    channel_short_name, find_prop, object_props, pod_array_f32, pod_array_i32, pod_array_u32, pod_bool, pod_float,
    pod_id, pod_int, pod_string,
};

pub const INVALID_ID: u32 = 0xffff_ffff;
pub const MINIMAL_VOLUME: f64 = 0.0;
pub const NORMAL_VOLUME: f64 = 1.0;
pub const MAXIMAL_VOLUME: f64 = 1.5;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Sink,
    Source,
    Playback,
    Capture,
    Card,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum State {
    UnknownState,
    RunningState,
    IdleState,
    SuspendedState,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Availability {
    Unknown,
    Available,
    Unavailable,
}

/// A card's profile, or a route (a port) with its direction and where it applies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub index: i32,
    pub name: String,
    pub description: String,
    pub priority: i32,
    pub availability: Availability,
    pub direction: u32,
    pub devices: Vec<i32>,
    pub profiles: Vec<i32>,
}

impl Default for Choice {
    fn default() -> Self {
        Choice {
            index: -1,
            name: String::new(),
            description: String::new(),
            priority: 0,
            availability: Availability::Unknown,
            direction: 0,
            devices: Vec::new(),
            profiles: Vec::new(),
        }
    }
}

pub struct AudioObject {
    this: Weak<AudioObject>,
    backend: RefCell<Weak<Backend>>,
    id: u32,
    kind: Kind,
    properties: RefCell<BTreeMap<String, String>>,
    volumes: RefCell<Vec<f32>>,
    channels: RefCell<Vec<u32>>,
    channel_volume: Cell<bool>,
    muted: Cell<bool>,
    writable: Cell<bool>,
    state: Cell<State>,
    device_id: Cell<u32>,
    profiles: RefCell<Vec<Choice>>,
    routes: RefCell<Vec<Choice>>,
    active_routes: RefCell<BTreeMap<i32, i32>>,
    route_properties: RefCell<BTreeMap<i32, Vec<u8>>>,
    profile: Cell<i32>,

    pub changed: Signal<()>,
}

fn availability_of(value: u32) -> Availability {
    match value {
        SPA_PARAM_AVAILABILITY_YES => Availability::Available,
        SPA_PARAM_AVAILABILITY_NO => Availability::Unavailable,
        _ => Availability::Unknown,
    }
}

fn update_choice(list: &mut Vec<Choice>, choice: Choice) {
    if let Some(existing) = list.iter_mut().find(|item| item.index == choice.index) {
        *existing = choice;
    } else {
        list.push(choice);
    }
}

impl AudioObject {
    pub fn new(backend: Option<Weak<Backend>>, id: u32, kind: Kind) -> Rc<AudioObject> {
        Rc::new_cyclic(|this| AudioObject {
            this: this.clone(),
            backend: RefCell::new(backend.unwrap_or_default()),
            id,
            kind,
            properties: RefCell::new(BTreeMap::new()),
            volumes: RefCell::new(Vec::new()),
            channels: RefCell::new(Vec::new()),
            channel_volume: Cell::new(false),
            muted: Cell::new(false),
            writable: Cell::new(false),
            state: Cell::new(State::UnknownState),
            device_id: Cell::new(INVALID_ID),
            profiles: RefCell::new(Vec::new()),
            routes: RefCell::new(Vec::new()),
            active_routes: RefCell::new(BTreeMap::new()),
            route_properties: RefCell::new(BTreeMap::new()),
            profile: Cell::new(-1),
            changed: Signal::new(),
        })
    }

    pub fn index(&self) -> u32 {
        self.id
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn name(&self) -> String {
        self.property(if self.kind == Kind::Card { "device.name" } else { "node.name" })
    }

    pub fn description(&self) -> String {
        const CARD_KEYS: &[&str] = &["device.description", "device.nick", "device.name"];
        const NODE_KEYS: &[&str] = &["node.description", "node.nick", "media.name", "application.name", "node.name"];
        let keys = if self.kind == Kind::Card { CARD_KEYS } else { NODE_KEYS };
        for key in keys {
            let value = self.property(key);
            if !value.is_empty() {
                return value;
            }
        }
        self.name()
    }

    /// A built-in card's node is named after the controller; its active port
    /// says what it is.
    pub fn display_name(&self) -> String {
        let card_bus = self.bus();
        if matches!(self.kind, Kind::Sink | Kind::Source)
            && !self.is_virtual_device()
            && card_bus != "usb"
            && card_bus != "bluetooth"
        {
            let routes = self.ports();
            let active = self.active_port_index();
            if active >= 0 {
                if let Some(choice) = routes.get(active as usize) {
                    if !choice.description.is_empty() {
                        return choice.description.clone();
                    }
                }
            }
        }
        self.description()
    }

    pub fn icon_name(&self) -> String {
        let props = self.properties.borrow();
        if let Some(icon) = props.get("device.icon-name") {
            return icon.clone();
        }
        if let Some(icon) = props.get("application.icon-name") {
            return icon.clone();
        }
        if matches!(self.kind, Kind::Source | Kind::Capture) {
            "audio-input-microphone".to_owned()
        } else {
            "audio-card".to_owned()
        }
    }

    pub fn properties(&self) -> BTreeMap<String, String> {
        self.properties.borrow().clone()
    }

    pub fn property(&self, key: &str) -> String {
        self.properties.borrow().get(key).cloned().unwrap_or_default()
    }

    pub fn from_linear(volume: f32) -> f64 {
        if volume.is_finite() { volume.max(0.0).cbrt() as f64 } else { 0.0 }
    }

    pub fn to_linear(volume: f64) -> f32 {
        if !volume.is_finite() {
            return 0.0;
        }
        let bounded = volume.clamp(0.0, MAXIMAL_VOLUME);
        (bounded * bounded * bounded) as f32
    }

    /// The loudest channel, on the cubic scale people hear.
    pub fn volume(&self) -> f64 {
        let volumes = self.volumes.borrow();
        volumes
            .iter()
            .copied()
            .fold(None::<f32>, |acc, v| Some(acc.map_or(v, |a| a.max(v))))
            .map(Self::from_linear)
            .unwrap_or(0.0)
    }

    pub fn muted(&self) -> bool {
        self.muted.get()
    }

    pub fn has_volume(&self) -> bool {
        !self.volumes.borrow().is_empty()
    }

    pub fn volume_writable(&self) -> bool {
        self.writable.get() && self.has_volume()
    }

    pub fn channel_volumes(&self) -> Vec<f64> {
        self.volumes.borrow().iter().copied().map(Self::from_linear).collect()
    }

    /// Short channel names, such as `"FL"`.
    pub fn channels(&self) -> Vec<String> {
        self.channels.borrow().iter().copied().map(channel_short_name).collect()
    }

    pub fn is_default(&self) -> bool {
        let Some(backend) = self.backend.borrow().upgrade() else { return false };
        backend.default_node(self.kind).is_some_and(|node| std::ptr::eq(&*node, self))
    }

    pub fn state(&self) -> State {
        self.state.get()
    }

    pub fn is_virtual_device(&self) -> bool {
        let props = self.properties.borrow();
        props.get("node.virtual").is_some_and(|v| v == "true") || !props.contains_key("device.id")
    }

    pub fn card_index(&self) -> u32 {
        self.property("device.id").parse::<u32>().unwrap_or(INVALID_ID)
    }

    fn card_object(&self) -> Option<Rc<AudioObject>> {
        let backend = self.backend.borrow().upgrade()?;
        backend.object(self.card_index())
    }

    /// The card's bus, such as `"pci"`, `"usb"` or `"bluetooth"`; empty for
    /// virtual nodes and for SoC codecs, which have no bus.
    pub fn bus(&self) -> String {
        self.card_object().map(|c| c.property("device.bus")).unwrap_or_default()
    }

    pub fn profile_device(&self) -> i32 {
        self.property("card.profile.device").parse::<i32>().unwrap_or(-1)
    }

    /// The card's routes this node can use.
    pub fn ports(&self) -> Vec<Choice> {
        let Some(card) = self.card_object() else { return Vec::new() };
        if !matches!(self.kind, Kind::Sink | Kind::Source) {
            return Vec::new();
        }
        let want_dir = if self.kind == Kind::Sink { SPA_DIRECTION_OUTPUT } else { SPA_DIRECTION_INPUT };
        let device = self.profile_device();
        let card_profile = card.profile.get();
        card.routes
            .borrow()
            .iter()
            .filter(|route| {
                route.direction == want_dir
                    && (route.devices.is_empty() || route.devices.contains(&device))
                    && (route.profiles.is_empty() || route.profiles.contains(&card_profile))
            })
            .cloned()
            .collect()
    }

    pub fn active_port_index(&self) -> i32 {
        let Some(card) = self.card_object() else { return -1 };
        let active = card.active_routes.borrow().get(&self.profile_device()).copied().unwrap_or(-1);
        let routes = self.ports();
        routes.iter().position(|r| r.index == active).map(|i| i as i32).unwrap_or(-1)
    }

    pub fn profiles(&self) -> Vec<Choice> {
        self.profiles.borrow().clone()
    }

    pub fn active_profile_index(&self) -> i32 {
        let profile = self.profile.get();
        self.profiles
            .borrow()
            .iter()
            .position(|p| p.index == profile)
            .map(|i| i as i32)
            .unwrap_or(-1)
    }

    /// The node a stream plays to or records from.
    pub fn device_index(&self) -> u32 {
        self.device_id.get()
    }

    pub fn is_corked(&self) -> bool {
        self.state.get() != State::RunningState
    }

    pub fn routes(&self) -> Vec<Choice> {
        self.routes.borrow().clone()
    }

    pub fn active_routes(&self) -> BTreeMap<i32, i32> {
        self.active_routes.borrow().clone()
    }

    pub fn set_volume(&self, volume: f64) {
        if !self.volume_writable() || !volume.is_finite() {
            return;
        }
        let Some(backend) = self.backend.borrow().upgrade() else { return };
        let Some(me) = self.this.upgrade() else { return };
        let value = Self::to_linear(volume);
        let volumes = self.volumes.borrow().clone();
        let maximum = volumes.iter().copied().fold(0.0f32, f32::max);
        let scaled: Vec<f32> = volumes
            .into_iter()
            .map(|channel| if maximum > 0.0 { channel / maximum * value } else { value })
            .collect();
        backend.set_volume(&me, &scaled);
    }

    pub fn set_muted(&self, muted: bool) {
        if !self.writable.get() {
            return;
        }
        let Some(backend) = self.backend.borrow().upgrade() else { return };
        let Some(me) = self.this.upgrade() else { return };
        backend.set_mute(&me, muted);
    }

    pub fn set_channel_volumes(&self, values: &[f64]) {
        if !self.volume_writable() || values.len() != self.volumes.borrow().len() {
            return;
        }
        let mut volumes = Vec::with_capacity(values.len());
        for &volume in values {
            if !volume.is_finite() {
                return;
            }
            volumes.push(Self::to_linear(volume));
        }
        let Some(backend) = self.backend.borrow().upgrade() else { return };
        let Some(me) = self.this.upgrade() else { return };
        backend.set_volume(&me, &volumes);
    }

    pub fn set_channel_volume(&self, channel: i32, volume: f64) {
        if channel < 0 || !volume.is_finite() {
            return;
        }
        let mut values = self.channel_volumes();
        let Some(slot) = values.get_mut(channel as usize) else { return };
        *slot = volume;
        self.set_channel_volumes(&values);
    }

    pub fn set_default(&self, enable: bool) {
        if !matches!(self.kind, Kind::Sink | Kind::Source) {
            return;
        }
        let Some(backend) = self.backend.borrow().upgrade() else { return };
        let Some(me) = self.this.upgrade() else { return };
        backend.set_default(&me, enable);
    }

    pub fn set_active_port_index(&self, index: i32) {
        if index < 0 {
            return;
        }
        let routes = self.ports();
        let Some(route) = routes.get(index as usize) else { return };
        if route.availability == Availability::Unavailable {
            return;
        }
        let Some(backend) = self.backend.borrow().upgrade() else { return };
        let Some(me) = self.this.upgrade() else { return };
        backend.set_route(&me, route.index);
    }

    pub fn set_active_profile_index(&self, index: i32) {
        if self.kind != Kind::Card || index < 0 {
            return;
        }
        let profiles = self.profiles.borrow();
        let Some(profile) = profiles.get(index as usize) else { return };
        if profile.availability == Availability::Unavailable {
            return;
        }
        let profile_index = profile.index;
        drop(profiles);
        let Some(backend) = self.backend.borrow().upgrade() else { return };
        let Some(me) = self.this.upgrade() else { return };
        backend.set_profile(&me, profile_index);
    }

    pub fn set_device_index(&self, id: u32) {
        if !matches!(self.kind, Kind::Playback | Kind::Capture) {
            return;
        }
        let Some(backend) = self.backend.borrow().upgrade() else { return };
        let Some(me) = self.this.upgrade() else { return };
        backend.move_stream(&me, id);
    }

    pub fn switch_streams(&self) {
        if !matches!(self.kind, Kind::Sink | Kind::Source) {
            return;
        }
        let Some(backend) = self.backend.borrow().upgrade() else { return };
        let want = if self.kind == Kind::Sink { Kind::Playback } else { Kind::Capture };
        for object in backend.objects() {
            if object.kind() == want {
                object.set_device_index(self.id);
            }
        }
    }

    /// # Safety
    /// `properties` must be null or a valid `spa_dict`.
    pub unsafe fn update_properties_dict(&self, properties: *const spa_dict) {
        if properties.is_null() {
            return;
        }
        let entries = unsafe { super::spa::read_dict(properties) };
        self.update_properties(&entries);
    }

    pub fn update_properties(&self, entries: &[(String, Option<String>)]) {
        {
            let mut props = self.properties.borrow_mut();
            for (key, value) in entries {
                if let Some(value) = value {
                    props.insert(key.clone(), value.clone());
                } else {
                    props.remove(key);
                }
            }
        }
        self.changed.emit(&());
    }

    /// # Safety
    /// `param` must be null or a valid `spa_pod`.
    pub unsafe fn update_volume(&self, param: *const spa_pod) {
        let Some(bytes) = (unsafe { super::spa::pod_bytes(param) }) else { return };
        self.update_volume_bytes(bytes);
    }

    pub fn update_volume_bytes(&self, pod: &[u8]) {
        let Some((_, _, props)) = object_props(pod) else { return };
        if let Some(val) = find_prop(&props, SPA_PROP_CHANNEL_VOLUMES) {
            let mut volumes = pod_array_f32(val);
            if !volumes.is_empty() {
                for v in &mut volumes {
                    *v = if v.is_finite() { v.max(0.0) } else { 0.0 };
                }
                *self.volumes.borrow_mut() = volumes;
                self.channel_volume.set(true);
            }
        }
        if !self.channel_volume.get() {
            if let Some(val) = find_prop(&props, SPA_PROP_VOLUME) {
                if let Some(volume) = pod_float(val) {
                    if volume.is_finite() {
                        *self.volumes.borrow_mut() = vec![volume.max(0.0)];
                    }
                }
            }
        }
        if let Some(val) = find_prop(&props, SPA_PROP_MUTE) {
            if let Some(muted) = pod_bool(val) {
                self.muted.set(muted);
            }
        }
        if let Some(val) = find_prop(&props, SPA_PROP_CHANNEL_MAP) {
            *self.channels.borrow_mut() = pod_array_u32(val);
        }
        self.changed.emit(&());
    }

    /// # Safety
    /// `param` must be null or a valid `spa_pod`.
    pub unsafe fn update_profile(&self, param: *const spa_pod, current: bool) {
        let Some(bytes) = (unsafe { super::spa::pod_bytes(param) }) else { return };
        self.update_profile_bytes(bytes, current);
    }

    pub fn update_profile_bytes(&self, pod: &[u8], current: bool) {
        let Some((obj_type, _, props)) = object_props(pod) else { return };
        if obj_type != SPA_TYPE_OBJECT_PARAM_PROFILE {
            return;
        }
        let Some(index) = find_prop(&props, SPA_PARAM_PROFILE_INDEX).and_then(pod_int) else {
            return;
        };
        let name = find_prop(&props, SPA_PARAM_PROFILE_NAME).and_then(pod_string).unwrap_or_default();
        let description = find_prop(&props, SPA_PARAM_PROFILE_DESCRIPTION).and_then(pod_string).unwrap_or_default();
        let priority = find_prop(&props, SPA_PARAM_PROFILE_PRIORITY).and_then(pod_int).unwrap_or(0);
        let available = find_prop(&props, SPA_PARAM_PROFILE_AVAILABLE).and_then(pod_id).unwrap_or(0);
        if current {
            if self.profile.get() != index {
                self.active_routes.borrow_mut().clear();
                self.route_properties.borrow_mut().clear();
            }
            self.profile.set(index);
        } else {
            let choice = Choice {
                index,
                name,
                description,
                priority,
                availability: availability_of(available),
                ..Choice::default()
            };
            update_choice(&mut self.profiles.borrow_mut(), choice);
        }
        self.changed.emit(&());
    }

    /// # Safety
    /// `param` must be null or a valid `spa_pod`.
    pub unsafe fn update_route(&self, param: *const spa_pod, current: bool) -> i32 {
        let Some(bytes) = (unsafe { super::spa::pod_bytes(param) }) else { return -1 };
        self.update_route_bytes(bytes, current)
    }

    pub fn update_route_bytes(&self, pod: &[u8], current: bool) -> i32 {
        let Some((obj_type, _, props)) = object_props(pod) else { return -1 };
        if obj_type != SPA_TYPE_OBJECT_PARAM_ROUTE {
            return -1;
        }
        let Some(index) = find_prop(&props, SPA_PARAM_ROUTE_INDEX).and_then(pod_int) else {
            return -1;
        };
        let device = find_prop(&props, SPA_PARAM_ROUTE_DEVICE).and_then(pod_int).unwrap_or(-1);
        let direction = find_prop(&props, SPA_PARAM_ROUTE_DIRECTION)
            .and_then(pod_id)
            .unwrap_or(SPA_DIRECTION_OUTPUT);
        let name = find_prop(&props, SPA_PARAM_ROUTE_NAME).and_then(pod_string).unwrap_or_default();
        let description = find_prop(&props, SPA_PARAM_ROUTE_DESCRIPTION).and_then(pod_string).unwrap_or_default();
        let priority = find_prop(&props, SPA_PARAM_ROUTE_PRIORITY).and_then(pod_int).unwrap_or(0);
        let available = find_prop(&props, SPA_PARAM_ROUTE_AVAILABLE).and_then(pod_id).unwrap_or(0);

        if current {
            self.active_routes.borrow_mut().insert(device, index);
            if let Some(route_props) = find_prop(&props, SPA_PARAM_ROUTE_PROPS) {
                if object_props(route_props).is_some() {
                    self.route_properties.borrow_mut().insert(device, route_props.to_vec());
                }
            }
        } else {
            let devices = find_prop(&props, SPA_PARAM_ROUTE_DEVICES).map(pod_array_i32).unwrap_or_default();
            let profiles = find_prop(&props, SPA_PARAM_ROUTE_PROFILES).map(pod_array_i32).unwrap_or_default();
            let choice = Choice {
                index,
                name,
                description,
                priority,
                availability: availability_of(available),
                direction,
                devices,
                profiles,
            };
            update_choice(&mut self.routes.borrow_mut(), choice);
        }
        self.changed.emit(&());
        if current { device } else { -1 }
    }

    pub(crate) fn set_state(&self, state: State) {
        self.state.set(state);
    }

    pub(crate) fn writable(&self) -> bool {
        self.writable.get()
    }

    pub(crate) fn set_writable(&self, writable: bool) {
        self.writable.set(writable);
    }

    pub(crate) fn channel_volume(&self) -> bool {
        self.channel_volume.get()
    }

    pub(crate) fn set_device_id(&self, id: u32) {
        self.device_id.set(id);
    }

    pub(crate) fn clear_profiles(&self) {
        self.profiles.borrow_mut().clear();
    }

    pub(crate) fn clear_routes(&self) {
        self.routes.borrow_mut().clear();
    }

    pub(crate) fn route_property_pod(&self, device: i32) -> Option<Vec<u8>> {
        self.route_properties.borrow().get(&device).cloned()
    }

    pub(crate) fn active_route(&self, device: i32) -> Option<i32> {
        self.active_routes.borrow().get(&device).copied()
    }

    pub(crate) fn detach(&self) {
        *self.backend.borrow_mut() = Weak::new();
    }
}
