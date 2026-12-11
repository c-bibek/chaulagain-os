// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The displays as the user edits them: one row per physical display, kept
//! across state refreshes by its session id, and the requests that apply
//! the edits.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

use danphe_base::Signal;
use danphe_base::i18n::format;

use super::display_client::State;
use super::types::{DisplayRequest, MirrorGroups, Mode, PhysicalDisplay, Placement, RequestedMode};
use crate::i18n::tr;

/// As the rotation combo box lists them.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Rotation {
    None = 1,
    Left = 2,
    Inverted = 4,
    Right = 8,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
struct Size {
    width: i32,
    height: i32,
}

#[derive(Copy, Clone, Debug, Default)]
struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Rect {
    fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    // At least one pixel in common; an empty rectangle intersects nothing.
    fn intersects(&self, other: &Rect) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.x < other.x + other.width
            && other.x < self.x + self.width
            && self.y < other.y + other.height
            && other.y < self.y + self.height
    }
}

// The minimum wins when the bounds cross.
fn bound(minimum: i32, value: i32, maximum: i32) -> i32 {
    minimum.max(maximum.min(value))
}

#[derive(Clone, Debug)]
struct Entry {
    physical: PhysicalDisplay,
    enabled: bool,
    primary: bool,
    position: Point,
    scale120: u32,
    rotation: u32,
    mode_index: i32,
    mirror_source: String,
}

impl Default for Entry {
    fn default() -> Self {
        Entry {
            physical: PhysicalDisplay::default(),
            enabled: false,
            primary: false,
            position: Point::default(),
            scale120: 120,
            rotation: 0,
            mode_index: 0,
            mirror_source: String::new(),
        }
    }
}

#[derive(Default)]
pub struct OutputModel {
    applied: RefCell<State>,
    entries: RefCell<Vec<Entry>>,
    dirty: Cell<bool>,
    layout_dirty: Cell<bool>,

    /// A row came or went.
    pub rows_changed: Signal<()>,
    /// Values of the rows changed.
    pub changed: Signal<()>,
    pub dirty_changed: Signal<()>,
}

fn selected_mode(entry: &Entry) -> Option<&Mode> {
    if entry.mode_index >= 0 { entry.physical.modes.get(entry.mode_index as usize) } else { None }
}

fn resolution_modes(entry: &Entry) -> Vec<usize> {
    let mut result = Vec::new();
    let mut seen: Vec<Size> = Vec::new();
    for (i, mode) in entry.physical.modes.iter().enumerate() {
        let size = Size { width: mode.width, height: mode.height };
        if !seen.contains(&size) {
            seen.push(size);
            result.push(i);
        }
    }
    let modes = &entry.physical.modes;
    // Stable, largest area first.
    result.sort_by(|&a, &b| {
        let area = |m: &Mode| i64::from(m.width) * i64::from(m.height);
        area(&modes[b]).cmp(&area(&modes[a]))
    });
    result
}

fn refresh_modes(entry: &Entry) -> Vec<usize> {
    let Some(selected) = selected_mode(entry) else { return Vec::new() };
    let mut result: Vec<usize> = entry
        .physical
        .modes
        .iter()
        .enumerate()
        .filter(|(_, mode)| mode.width == selected.width && mode.height == selected.height)
        .map(|(i, _)| i)
        .collect();
    let modes = &entry.physical.modes;
    result.sort_by(|&a, &b| modes[a].refresh_milli_hz.cmp(&modes[b].refresh_milli_hz));
    result
}

impl OutputModel {
    pub fn new() -> OutputModel {
        OutputModel::default()
    }

    pub fn count(&self) -> i32 {
        self.entries.borrow().len() as i32
    }

    fn is_row(&self, row: i32) -> bool {
        row >= 0 && row < self.count()
    }

    fn entry(&self, row: i32) -> Option<Entry> {
        if self.is_row(row) { Some(self.entries.borrow()[row as usize].clone()) } else { None }
    }

    fn plain_name(candidate: &Entry) -> String {
        if candidate.physical.connection_type == 1 {
            return tr("Built-in Display");
        }
        // The compositor falls back to the connector when the EDID has no name.
        if candidate.physical.model.is_empty() {
            candidate.physical.connector_name.clone()
        } else {
            candidate.physical.model.clone()
        }
    }

    fn entry_name(&self, entry: &Entry) -> String {
        let plain = Self::plain_name(entry);
        for other in self.entries.borrow().iter() {
            // Two of the same monitor are told apart by where they are
            // plugged in.
            if other.physical.session_id != entry.physical.session_id
                && Self::plain_name(other) == plain
                && !entry.physical.connector_name.is_empty()
                && plain != entry.physical.connector_name
            {
                // TRANSLATORS: a monitor and the port it is plugged into, such as "DELL U2720Q (DP-1)".
                return format(&tr("{name} ({connector})"), &[("name", &plain), ("connector", &entry.physical.connector_name)]);
            }
        }
        plain
    }

    /// For people: "Built-in Display", the monitor's model, or its connector.
    pub fn name(&self, row: i32) -> String {
        self.entry(row).map(|entry| self.entry_name(&entry)).unwrap_or_default()
    }

    pub fn id(&self, row: i32) -> String {
        self.entry(row).map(|entry| entry.physical.session_id).unwrap_or_default()
    }

    pub fn is_enabled(&self, row: i32) -> bool {
        self.entry(row).is_some_and(|entry| entry.enabled)
    }

    pub fn is_internal(&self, row: i32) -> bool {
        self.entry(row).is_some_and(|entry| entry.physical.connection_type == 1)
    }

    pub fn is_primary(&self, row: i32) -> bool {
        self.entry(row).is_some_and(|entry| entry.primary)
    }

    pub fn position(&self, row: i32) -> Point {
        self.entry(row).map(|entry| entry.position).unwrap_or_default()
    }

    /// A [`Rotation`]'s value.
    pub fn rotation(&self, row: i32) -> i32 {
        let Some(entry) = self.entry(row) else { return Rotation::None as i32 };
        (match entry.rotation {
            0 => Rotation::None,
            1 => Rotation::Left,
            2 => Rotation::Inverted,
            _ => Rotation::Right,
        }) as i32
    }

    pub fn scale(&self, row: i32) -> f64 {
        self.entry(row).map_or(1.0, |entry| f64::from(entry.scale120) / 120.0)
    }

    /// Resolutions, largest first, as "2160 × 1440".
    pub fn resolutions(&self, row: i32) -> Vec<String> {
        let Some(entry) = self.entry(row) else { return Vec::new() };
        resolution_modes(&entry)
            .into_iter()
            .map(|index| {
                let mode = &entry.physical.modes[index];
                // TRANSLATORS: a screen resolution in pixels, such as "1920 × 1080".
                format(&tr("{width} × {height}"), &[("width", &mode.width.to_string()), ("height", &mode.height.to_string())])
            })
            .collect()
    }

    pub fn resolution_index(&self, row: i32) -> i32 {
        let Some(entry) = self.entry(row) else { return 0 };
        let mode = selected_mode(&entry);
        for (i, index) in resolution_modes(&entry).into_iter().enumerate() {
            let candidate = &entry.physical.modes[index];
            if mode.is_some_and(|mode| candidate.width == mode.width && candidate.height == mode.height) {
                return i as i32;
            }
        }
        0
    }

    /// The display's preferred mode's place among the resolutions; -1
    /// without one.
    pub fn recommended_resolution_index(&self, row: i32) -> i32 {
        let Some(entry) = self.entry(row) else { return -1 };
        for (i, index) in resolution_modes(&entry).into_iter().enumerate() {
            let mode = &entry.physical.modes[index];
            if entry.physical.modes.iter().any(|preferred| preferred.preferred && mode.width == preferred.width && mode.height == preferred.height) {
                return i as i32;
            }
        }
        -1
    }

    pub fn recommended_scale(&self, row: i32) -> f64 {
        self.entry(row).map_or(1.0, |entry| f64::from(entry.physical.recommended_scale120) / 120.0)
    }

    /// The current resolution's refresh rates, slowest first, as "60.00 Hz".
    pub fn refresh_rates(&self, row: i32) -> Vec<String> {
        let Some(entry) = self.entry(row) else { return Vec::new() };
        refresh_modes(&entry)
            .into_iter()
            .map(|index| {
                let rate = format!("{:.2}", f64::from(entry.physical.modes[index].refresh_milli_hz) / 1000.0);
                // TRANSLATORS: a refresh rate, such as "60.00 Hz".
                format(&tr("{rate} Hz"), &[("rate", &rate)])
            })
            .collect()
    }

    /// -1 when the selected mode is not among them.
    pub fn refresh_rate_index(&self, row: i32) -> i32 {
        let Some(entry) = self.entry(row) else { return -1 };
        refresh_modes(&entry).iter().position(|&index| index as i32 == entry.mode_index).map_or(-1, |i| i as i32)
    }

    /// "Extend", then every other display to mirror.
    pub fn replication_sources(&self, row: i32) -> Vec<String> {
        // TRANSLATORS: the choice that shows other content on this display instead of mirroring another one.
        let mut result = vec![tr("Extend")];
        let Some(entry) = self.entry(row) else { return result };
        let entries = self.entries.borrow().clone();
        for other in &entries {
            if other.physical.session_id != entry.physical.session_id {
                result.push(self.entry_name(other));
            }
        }
        result
    }

    pub fn replication_source_index(&self, row: i32) -> i32 {
        let Some(entry) = self.entry(row) else { return 0 };
        if entry.mirror_source.is_empty() {
            return 0;
        }
        let mut index = 1;
        for other in self.entries.borrow().iter() {
            if other.physical.session_id == entry.physical.session_id {
                continue;
            }
            if other.physical.session_id == entry.mirror_source {
                return index;
            }
            index += 1;
        }
        0
    }

    pub fn capabilities(&self, row: i32) -> u32 {
        self.entry(row).map_or(0, |entry| entry.physical.capabilities)
    }

    pub fn supported_scales(&self) -> Vec<f64> {
        vec![1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0]
    }

    /// The sysfs connector name, e.g. "card0-eDP-1"; empty when not known.
    pub fn drm_connector(&self, row: i32) -> String {
        let Some(entry) = self.entry(row) else { return String::new() };
        let Ok(device) = std::fs::canonicalize(&entry.physical.device_path) else { return String::new() };
        let text = device.to_string_lossy();
        if !text.starts_with("/dev/dri/card") || entry.physical.connector_name.is_empty() {
            return String::new();
        }
        let file = device.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        format!("{file}-{}", entry.physical.connector_name)
    }

    fn mark_dirty(&self) {
        self.changed.fire();
        if !self.dirty.get() {
            self.dirty.set(true);
            self.dirty_changed.fire();
        }
    }

    /// Each setter returns false when the value is refused or does not
    /// change anything.
    pub fn set_enabled(&self, row: i32, enabled: bool) -> bool {
        if !self.is_row(row) {
            return false;
        }
        {
            let mut entries = self.entries.borrow_mut();
            if !enabled && entries.iter().filter(|e| e.enabled).count() <= 1 {
                return false;
            }
            let row = row as usize;
            if entries[row].enabled == enabled {
                return false;
            }
            entries[row].enabled = enabled;
            self.layout_dirty.set(true);
            let session = entries[row].physical.session_id.clone();
            if !enabled {
                // A display that showed this one's picture extends the
                // desktop instead.
                for mirror in entries.iter_mut() {
                    if mirror.mirror_source == session {
                        mirror.mirror_source.clear();
                    }
                }
            }
            if !enabled && entries[row].primary {
                entries[row].primary = false;
                if let Some(candidate) = entries.iter_mut().find(|c| c.enabled && c.mirror_source.is_empty()) {
                    candidate.primary = true;
                }
            }
        }
        self.mark_dirty();
        true
    }

    /// A display only becomes primary; another one taking over ends it.
    pub fn set_primary(&self, row: i32) -> bool {
        if !self.is_row(row) {
            return false;
        }
        {
            let mut entries = self.entries.borrow_mut();
            let row = row as usize;
            if !entries[row].enabled || entries[row].primary {
                return false;
            }
            for other in entries.iter_mut() {
                other.primary = false;
            }
            entries[row].primary = true;
        }
        self.mark_dirty();
        true
    }

    pub fn set_position(&self, row: i32, position: Point) -> bool {
        if !self.is_row(row) || self.entries.borrow()[row as usize].position == position {
            return false;
        }
        self.entries.borrow_mut()[row as usize].position = position;
        self.layout_dirty.set(true);
        self.mark_dirty();
        true
    }

    pub fn set_rotation(&self, row: i32, rotation: i32) -> bool {
        if !self.is_row(row) {
            return false;
        }
        let value = match rotation {
            r if r == Rotation::None as i32 => 0,
            r if r == Rotation::Left as i32 => 1,
            r if r == Rotation::Inverted as i32 => 2,
            r if r == Rotation::Right as i32 => 3,
            _ => 99,
        };
        if value > 3 || self.entries.borrow()[row as usize].rotation == value {
            return false;
        }
        self.entries.borrow_mut()[row as usize].rotation = value;
        self.mark_dirty();
        true
    }

    pub fn set_scale(&self, row: i32, scale: f64) -> bool {
        if !self.is_row(row) {
            return false;
        }
        let scale120 = (scale * 120.0).round() as i64;
        if !(120..=480).contains(&scale120) || i64::from(self.entries.borrow()[row as usize].scale120) == scale120 {
            return false;
        }
        self.entries.borrow_mut()[row as usize].scale120 = scale120 as u32;
        self.mark_dirty();
        true
    }

    pub fn set_resolution_index(&self, row: i32, index: i32) -> bool {
        if !self.is_row(row) {
            return false;
        }
        {
            let mut entries = self.entries.borrow_mut();
            let entry = &mut entries[row as usize];
            let choices = resolution_modes(entry);
            if index < 0 || index as usize >= choices.len() {
                return false;
            }
            let target = entry.physical.modes[choices[index as usize]].clone();
            let current_refresh = selected_mode(entry).map_or(0, |mode| mode.refresh_milli_hz);
            let mut best = choices[index as usize] as i32;
            let mut difference = i32::MAX;
            for (i, candidate) in entry.physical.modes.iter().enumerate() {
                if candidate.width == target.width && candidate.height == target.height {
                    let distance = (candidate.refresh_milli_hz - current_refresh).abs();
                    if distance < difference {
                        best = i as i32;
                        difference = distance;
                    }
                }
            }
            if entry.mode_index == best {
                return false;
            }
            entry.mode_index = best;
        }
        self.mark_dirty();
        true
    }

    pub fn set_refresh_rate_index(&self, row: i32, index: i32) -> bool {
        if !self.is_row(row) {
            return false;
        }
        {
            let mut entries = self.entries.borrow_mut();
            let entry = &mut entries[row as usize];
            let choices = refresh_modes(entry);
            if index < 0 || index as usize >= choices.len() || entry.mode_index == choices[index as usize] as i32 {
                return false;
            }
            entry.mode_index = choices[index as usize] as i32;
        }
        self.mark_dirty();
        true
    }

    pub fn set_replication_source_index(&self, row: i32, index: i32) -> bool {
        if !self.is_row(row) {
            return false;
        }
        {
            let mut entries = self.entries.borrow_mut();
            let row = row as usize;
            let session = entries[row].physical.session_id.clone();
            let mut source = String::new();
            let mut n = 1;
            for other in entries.iter() {
                if other.physical.session_id == session {
                    continue;
                }
                let current = n;
                n += 1;
                if current == index {
                    source = other.physical.session_id.clone();
                    break;
                }
            }
            if entries[row].mirror_source == source {
                return false;
            }
            entries[row].mirror_source = source.clone();
            self.layout_dirty.set(true);
            if !source.is_empty() {
                // The displays that mirrored this one follow it to its
                // source; a mirror cannot be the source of another.
                for mirror in entries.iter_mut() {
                    if mirror.mirror_source == session {
                        mirror.mirror_source = if mirror.physical.session_id == source { String::new() } else { source.clone() };
                    }
                }
            }
            let mirror_source = entries[row].mirror_source.clone();
            if entries[row].primary && !mirror_source.is_empty() {
                // The compositor takes the primary only from a mirror source.
                let candidate = entries
                    .iter()
                    .position(|c| c.physical.session_id == mirror_source && c.enabled && c.mirror_source.is_empty());
                if let Some(candidate) = candidate {
                    entries[row].primary = false;
                    entries[candidate].primary = true;
                }
            }
        }
        self.mark_dirty();
        true
    }

    pub fn set_state(&self, state: &State) {
        *self.applied.borrow_mut() = state.clone();
        self.dirty.set(false);
        self.layout_dirty.set(false);
        let connected: BTreeSet<&str> = state.physical.iter().map(|physical| physical.session_id.as_str()).collect();
        let (rows_added, count_changed) = {
            let mut entries = self.entries.borrow_mut();
            let old_count = entries.len();
            entries.retain(|entry| connected.contains(entry.physical.session_id.as_str()));
            let mut rows_added = false;
            for physical in &state.physical {
                let found = entries.iter().position(|entry| entry.physical.session_id == physical.session_id);
                let mut entry = found.map(|index| entries[index].clone()).unwrap_or_default();
                entry.physical = physical.clone();
                entry.enabled = false;
                entry.primary = false;
                entry.mirror_source.clear();
                if let Some(current) = physical.modes.iter().position(|mode| mode.current) {
                    entry.mode_index = current as i32;
                }
                for logical in &state.logical {
                    if !logical.destinations.contains(&physical.session_id) {
                        continue;
                    }
                    let first = logical.destinations.first().cloned().unwrap_or_default();
                    entry.enabled = true;
                    entry.primary = logical.primary && first == physical.session_id;
                    entry.position = Point { x: logical.x, y: logical.y };
                    entry.scale120 = logical.scale120;
                    entry.rotation = logical.rotation;
                    if first != physical.session_id {
                        entry.mirror_source = first;
                    }
                    break;
                }
                match found {
                    None => {
                        entries.push(entry);
                        rows_added = true;
                    }
                    Some(index) => entries[index] = entry,
                }
            }
            (rows_added, entries.len() != old_count)
        };
        if rows_added || count_changed {
            self.rows_changed.fire();
        }
        self.changed.fire();
        self.dirty_changed.fire();
    }

    pub fn discard(&self) {
        let applied = self.applied.borrow().clone();
        self.set_state(&applied);
    }

    pub fn dirty(&self) -> bool {
        self.dirty.get()
    }

    /// A display switched to another mode may show nothing at all, so that
    /// draft is previewed and kept only on confirmation.
    pub fn needs_confirmation(&self) -> bool {
        for entry in self.entries.borrow().iter() {
            let Some(mode) = selected_mode(entry) else { continue };
            if !entry.enabled || mode.current {
                continue;
            }
            // A display being switched on has no current mode to leave behind.
            if entry.physical.modes.iter().any(|applied| applied.current) {
                return true;
            }
        }
        false
    }

    pub fn requests(&self) -> Vec<DisplayRequest> {
        let mut result = Vec::new();
        for entry in self.entries.borrow().iter() {
            let Some(mode) = selected_mode(entry) else { continue };
            result.push(DisplayRequest {
                id: entry.physical.session_id.clone(),
                enabled: entry.enabled,
                mode: RequestedMode {
                    width: mode.width,
                    height: mode.height,
                    refresh_milli_hz: mode.refresh_milli_hz,
                    pixel_clock_khz: mode.pixel_clock_khz,
                    horizontal_total: mode.horizontal_total,
                    vertical_total: mode.vertical_total,
                    flags: mode.flags,
                    preferred: mode.preferred,
                    name: mode.name.clone(),
                },
                scale120: entry.scale120,
                rotation: entry.rotation,
            });
        }
        result
    }

    pub fn primary(&self) -> String {
        self.entries.borrow().iter().find(|entry| entry.primary).map(|entry| entry.physical.session_id.clone()).unwrap_or_default()
    }

    pub fn placements(&self) -> Vec<Placement> {
        if !self.layout_dirty.get() {
            return self.applied.borrow().placements.clone();
        }
        let mut result = Vec::new();
        let root = self.primary();
        let entries = self.entries.borrow();
        // The last entry with the root's id, as the C++ loop found it.
        let Some(parent) = entries.iter().rev().find(|entry| entry.physical.session_id == root) else { return result };
        let logical_size = |entry: &Entry| -> Size {
            let Some(mode) = selected_mode(entry) else { return Size { width: 1, height: 1 } };
            let mut size = Size { width: mode.width, height: mode.height };
            if entry.rotation % 2 != 0 {
                std::mem::swap(&mut size.width, &mut size.height);
            }
            let scale = entry.scale120 as i32;
            Size { width: (size.width * 120 + scale - 1) / scale, height: (size.height * 120 + scale - 1) / scale }
        };
        let mut placed: Vec<&Entry> = vec![parent];
        let mut resolved: BTreeMap<String, Rect> = BTreeMap::new();
        let root_size = logical_size(parent);
        resolved.insert(
            parent.physical.session_id.clone(),
            Rect { x: parent.position.x, y: parent.position.y, width: root_size.width, height: root_size.height },
        );
        for entry in entries.iter() {
            if !entry.enabled || entry.physical.session_id == root || !entry.mirror_source.is_empty() {
                continue;
            }
            let mut best_distance = i32::MAX;
            let mut best = Placement::default();
            let mut best_bounds = Rect::default();
            let child_size = logical_size(entry);
            for candidate in &placed {
                let parent_size = logical_size(candidate);
                let parent_rect = resolved.entry(candidate.physical.session_id.clone()).or_default().to_owned();
                let delta = Point { x: entry.position.x - parent_rect.x, y: entry.position.y - parent_rect.y };
                for edge in 0u32..4 {
                    let horizontal = edge % 2 == 1;
                    let child_extent = if horizontal { child_size.height } else { child_size.width };
                    let parent_extent = if horizontal { parent_size.height } else { parent_size.width };
                    let overlap = 32.min(child_extent.min(parent_extent));
                    let cross = if horizontal { delta.y } else { delta.x };
                    let offset = bound(-child_extent + overlap, cross, parent_extent - overlap);
                    let normal = match edge {
                        0 => -child_size.height,
                        1 => parent_size.width,
                        2 => parent_size.height,
                        _ => -child_size.width,
                    };
                    let distance = ((if horizontal { delta.x } else { delta.y }) - normal).abs() + (cross - offset).abs();
                    let bounds = Rect {
                        x: parent_rect.x + if horizontal { normal } else { offset },
                        y: parent_rect.y + if horizontal { offset } else { normal },
                        width: child_size.width,
                        height: child_size.height,
                    };
                    if resolved.values().any(|occupied| occupied.intersects(&bounds)) {
                        continue;
                    }
                    if distance < best_distance {
                        best_distance = distance;
                        best = Placement {
                            display_id: entry.physical.session_id.clone(),
                            parent_id: candidate.physical.session_id.clone(),
                            edge,
                            offset,
                        };
                        best_bounds = bounds;
                    }
                }
            }
            result.push(best);
            placed.push(entry);
            resolved.insert(entry.physical.session_id.clone(), best_bounds);
        }
        result
    }

    pub fn mirror_groups(&self) -> MirrorGroups {
        let mut result: MirrorGroups = Vec::new();
        for entry in self.entries.borrow().iter() {
            if !entry.enabled || entry.mirror_source.is_empty() {
                continue;
            }
            match result.iter_mut().find(|members| members.first() == Some(&entry.mirror_source)) {
                None => result.push(vec![entry.mirror_source.clone(), entry.physical.session_id.clone()]),
                Some(group) => group.push(entry.physical.session_id.clone()),
            }
        }
        result
    }
}
