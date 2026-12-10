// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A window's surface: an xdg_toplevel, or an xdg_popup of another
//! window's, with a viewport and a fractional scale. Its size is in logical
//! pixels; the GPU attaches buffers of the scaled size, and the viewport
//! shows them at the logical one. What has to land with a buffer (the
//! configure's ack, the viewport, the opaque region, the next frame callback
//! and presentation feedback) is sent right before the buffer is swapped.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use wayland_client::Proxy;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::xdg::dialog::v1::client::xdg_dialog_v1::XdgDialogV1;
use wayland_protocols::xdg::foreign::zv2::client::zxdg_imported_v2::ZxdgImportedV2;
use wayland_protocols::xdg::shell::client::{
    xdg_popup::{self, XdgPopup},
    xdg_positioner::{self, XdgPositioner},
    xdg_surface::XdgSurface,
    xdg_toplevel::XdgToplevel,
};

use super::connection::{Connection, SurfaceKey};
use super::protocols::shell::danphe_shell_surface_v1::{self, DanpheShellSurfaceV1};
use super::protocols::window_hints::danphe_window_hints_v1;
use crate::geometry::{PointF, RectF};
use crate::path::{ElementKind, Path};
use crate::window::{BackdropFill, GlassMaterial, PlacementAnchor, PopupAnchor, PopupPlacement, WindowLevel};

enum Role {
    Toplevel(XdgToplevel),
    Popup(XdgPopup),
}

pub struct Toplevel {
    connection: Rc<Connection>,
    key: SurfaceKey,
    surface: WlSurface,
    xdg_surface: XdgSurface,
    role: Role,
    viewport: Option<WpViewport>,
    fractional_scale: Option<WpFractionalScaleV1>,
    dialog: RefCell<Option<XdgDialogV1>>,
    // Another program's window this is a dialog of.
    imported: RefCell<Option<ZxdgImportedV2>>,
    shell_surface: RefCell<Option<DanpheShellSurfaceV1>>,
    // The configure to ack with the next buffer.
    configure_serial: Cell<Option<u32>>,
    frame_requested: Cell<bool>,
    committed: Cell<(i32, i32, bool)>,
}

fn wire_anchor(anchor: PopupAnchor) -> xdg_positioner::Anchor {
    use xdg_positioner::Anchor;
    match anchor {
        PopupAnchor::Center => Anchor::None,
        PopupAnchor::Top => Anchor::Top,
        PopupAnchor::Bottom => Anchor::Bottom,
        PopupAnchor::Left => Anchor::Left,
        PopupAnchor::Right => Anchor::Right,
        PopupAnchor::TopLeft => Anchor::TopLeft,
        PopupAnchor::BottomLeft => Anchor::BottomLeft,
        PopupAnchor::TopRight => Anchor::TopRight,
        PopupAnchor::BottomRight => Anchor::BottomRight,
    }
}

fn wire_gravity(gravity: PopupAnchor) -> xdg_positioner::Gravity {
    use xdg_positioner::Gravity;
    match gravity {
        PopupAnchor::Center => Gravity::None,
        PopupAnchor::Top => Gravity::Top,
        PopupAnchor::Bottom => Gravity::Bottom,
        PopupAnchor::Left => Gravity::Left,
        PopupAnchor::Right => Gravity::Right,
        PopupAnchor::TopLeft => Gravity::TopLeft,
        PopupAnchor::BottomLeft => Gravity::BottomLeft,
        PopupAnchor::TopRight => Gravity::TopRight,
        PopupAnchor::BottomRight => Gravity::BottomRight,
    }
}

// The window hints' placement edges take the same numbers.
fn placement_edge(anchor: PopupAnchor) -> danphe_window_hints_v1::PlacementEdge {
    use danphe_window_hints_v1::PlacementEdge;
    match anchor {
        PopupAnchor::Center => PlacementEdge::None,
        PopupAnchor::Top => PlacementEdge::Top,
        PopupAnchor::Bottom => PlacementEdge::Bottom,
        PopupAnchor::Left => PlacementEdge::Left,
        PopupAnchor::Right => PlacementEdge::Right,
        PopupAnchor::TopLeft => PlacementEdge::TopLeft,
        PopupAnchor::BottomLeft => PlacementEdge::BottomLeft,
        PopupAnchor::TopRight => PlacementEdge::TopRight,
        PopupAnchor::BottomRight => PlacementEdge::BottomRight,
    }
}

// The placement as xdg_positioner takes it: the anchor rect on whole
// pixels around the rect given.
fn positioner(connection: &Connection, placement: &PopupPlacement, width: i32, height: i32) -> XdgPositioner {
    let positioner = connection.globals().wm_base.create_positioner(connection.qh(), ());
    positioner.set_size(width.max(1), height.max(1));
    let rect = placement.anchor_rect;
    let left = rect.x.floor() as i32;
    let top = rect.y.floor() as i32;
    positioner.set_anchor_rect(
        left,
        top,
        ((rect.right().ceil() as i32) - left).max(1),
        ((rect.bottom().ceil() as i32) - top).max(1),
    );
    positioner.set_anchor(wire_anchor(placement.anchor));
    positioner.set_gravity(wire_gravity(placement.gravity));
    positioner.set_offset(placement.offset.x.round() as i32, placement.offset.y.round() as i32);
    use xdg_positioner::ConstraintAdjustment as Adjust;
    let mut adjustment = Adjust::None;
    if placement.flip_x {
        adjustment |= Adjust::FlipX;
    }
    if placement.flip_y {
        adjustment |= Adjust::FlipY;
    }
    if placement.slide {
        adjustment |= Adjust::SlideX | Adjust::SlideY;
    }
    if placement.resize {
        adjustment |= Adjust::ResizeX | Adjust::ResizeY;
    }
    positioner.set_constraint_adjustment(adjustment);
    positioner
}

/// A wl_fixed as the protocol library makes one: truncated toward zero, not
/// rounded, so outlines land on the same 1/256 steps as before.
fn fixed(value: f64) -> i32 {
    (value * 256.0) as i32
}

/// Path commands and wl_fixed points, as danphe_surface_blur_v1 and
/// danphe_window_hints_v1 take them; a close is implied by the fill.
pub(crate) fn path_values(path: &Path) -> Vec<i32> {
    let mut values: Vec<i32> = Vec::new();
    for element in path.elements() {
        match element.kind {
            ElementKind::MoveTo => values.push(0),
            ElementKind::LineTo => values.push(1),
            ElementKind::CurveTo => values.push(2),
            ElementKind::CurveToData => {}
        }
        values.push(fixed(element.x));
        values.push(fixed(element.y));
    }
    values
}

fn path_bytes(values: &[i32]) -> Vec<u8> {
    values.iter().flat_map(|value| value.to_ne_bytes()).collect()
}

// The protocols' limit on an outline's values: a longer one would be a
// protocol error.
const MAXIMUM_PATH_VALUES: usize = 4096;

// A rect as the blur takes it: whole pixels, its right and bottom edges
// rounded as well as its left and top.
fn blur_rect(rect: RectF) -> (i32, i32, i32, i32) {
    let left = rect.x.round() as i32;
    let top = rect.y.round() as i32;
    (left, top, rect.right().round() as i32 - left, rect.bottom().round() as i32 - top)
}

impl Toplevel {
    fn surface_with_scaling(connection: &Connection, key: SurfaceKey) -> (WlSurface, Option<WpViewport>, Option<WpFractionalScaleV1>) {
        let (globals, qh) = (connection.globals(), connection.qh());
        let surface = globals.compositor.create_surface(qh, key);
        let viewport = globals.viewporter.as_ref().map(|viewporter| viewporter.get_viewport(&surface, qh, ()));
        let fractional_scale =
            globals.fractional_scale.as_ref().map(|manager| manager.get_fractional_scale(&surface, qh, key));
        (surface, viewport, fractional_scale)
    }

    fn assemble(
        connection: &Rc<Connection>,
        key: SurfaceKey,
        surface: WlSurface,
        xdg_surface: XdgSurface,
        role: Role,
        viewport: Option<WpViewport>,
        fractional_scale: Option<WpFractionalScaleV1>,
    ) -> Toplevel {
        Toplevel {
            connection: connection.clone(),
            key,
            surface,
            xdg_surface,
            role,
            viewport,
            fractional_scale,
            dialog: RefCell::new(None),
            imported: RefCell::new(None),
            shell_surface: RefCell::new(None),
            configure_serial: Cell::new(None),
            frame_requested: Cell::new(false),
            committed: Cell::new((0, 0, false)),
        }
    }

    pub fn new(connection: &Rc<Connection>, key: SurfaceKey) -> Toplevel {
        let (surface, viewport, fractional_scale) = Self::surface_with_scaling(connection, key);
        let xdg_surface = connection.globals().wm_base.get_xdg_surface(&surface, connection.qh(), key);
        let toplevel = xdg_surface.get_toplevel(connection.qh(), key);
        // The window draws its own frame; the compositor keeps the resize edges.
        if let Some(hints) = &connection.globals().window_hints {
            hints.set_server_resize(&surface, 1);
        }
        Self::assemble(connection, key, surface, xdg_surface, Role::Toplevel(toplevel), viewport, fractional_scale)
    }

    /// A popup of `parent`, placed as `placement` says at `width` by
    /// `height`; with `grab` it takes the keyboard and a press elsewhere
    /// dismisses it, from the input of `serial`.
    pub fn new_popup(
        connection: &Rc<Connection>,
        key: SurfaceKey,
        parent: &Toplevel,
        placement: &PopupPlacement,
        width: i32,
        height: i32,
        grab: Option<u32>,
    ) -> Toplevel {
        let (surface, viewport, fractional_scale) = Self::surface_with_scaling(connection, key);
        let xdg_surface = connection.globals().wm_base.get_xdg_surface(&surface, connection.qh(), key);
        let positioner = positioner(connection, placement, width, height);
        let popup = xdg_surface.get_popup(Some(&parent.xdg_surface), &positioner, connection.qh(), key);
        positioner.destroy();
        if let (Some(serial), Some(seat)) = (grab, connection.seat()) {
            popup.grab(seat, serial);
        }
        Self::assemble(connection, key, surface, xdg_surface, Role::Popup(popup), viewport, fractional_scale)
    }

    /// A popup placed again, as xdg_popup.reposition, where the compositor
    /// has it; the compositor answers with a configure.
    pub fn reposition(&self, placement: &PopupPlacement, width: i32, height: i32) {
        let Role::Popup(popup) = &self.role else { return };
        if popup.version() < xdg_popup::REQ_REPOSITION_SINCE {
            return;
        }
        let positioner = positioner(&self.connection, placement, width, height);
        popup.reposition(&positioner, 0);
        positioner.destroy();
    }

    pub fn is_popup(&self) -> bool {
        matches!(self.role, Role::Popup(_))
    }

    pub(crate) fn xdg_toplevel(&self) -> Option<&XdgToplevel> {
        self.toplevel()
    }

    fn toplevel(&self) -> Option<&XdgToplevel> {
        match &self.role {
            Role::Toplevel(toplevel) => Some(toplevel),
            Role::Popup(_) => None,
        }
    }

    pub fn key(&self) -> SurfaceKey {
        self.key
    }

    pub fn surface(&self) -> &WlSurface {
        &self.surface
    }

    pub fn connection(&self) -> &Rc<Connection> {
        &self.connection
    }

    fn hints(&self) -> Option<&super::protocols::window_hints::danphe_window_hints_v1::DanpheWindowHintsV1> {
        self.connection.globals().window_hints.as_ref()
    }

    fn blur(&self) -> Option<&super::protocols::surface_blur::danphe_surface_blur_v1::DanpheSurfaceBlurV1> {
        self.connection.globals().blur.as_ref()
    }

    pub fn set_title(&self, title: &str) {
        if let Some(toplevel) = self.toplevel() {
            toplevel.set_title(title.to_owned());
        }
    }

    pub fn set_app_id(&self, app_id: &str) {
        if let Some(toplevel) = self.toplevel() {
            toplevel.set_app_id(app_id.to_owned());
        }
    }

    pub fn set_minimum_size(&self, width: i32, height: i32) {
        if let Some(toplevel) = self.toplevel() {
            toplevel.set_min_size(width, height);
        }
    }

    pub fn set_maximum_size(&self, width: i32, height: i32) {
        if let Some(toplevel) = self.toplevel() {
            toplevel.set_max_size(width, height);
        }
    }

    pub fn set_maximized(&self, maximized: bool) {
        let Some(toplevel) = self.toplevel() else { return };
        if maximized {
            toplevel.set_maximized();
        } else {
            toplevel.unset_maximized();
        }
    }

    pub fn set_full_screen(&self, full_screen: bool) {
        let Some(toplevel) = self.toplevel() else { return };
        if full_screen {
            toplevel.set_fullscreen(None);
        } else {
            toplevel.unset_fullscreen();
        }
    }

    pub fn minimize(&self) {
        if let Some(toplevel) = self.toplevel() {
            toplevel.set_minimized();
        }
    }

    fn set_dialog_modal(&self, toplevel: &XdgToplevel, modal: bool) {
        let mut dialog = self.dialog.borrow_mut();
        if dialog.is_none() {
            if let Some(manager) = &self.connection.globals().dialog {
                *dialog = Some(manager.get_xdg_dialog(toplevel, self.connection.qh(), ()));
            }
        }
        if let Some(dialog) = dialog.as_ref() {
            if modal {
                dialog.set_modal();
            } else {
                dialog.unset_modal();
            }
        }
    }

    /// A dialog of `parent`: kept above it, and modal when asked.
    pub fn set_parent(&self, parent: Option<&Toplevel>, modal: bool) {
        let Some(toplevel) = self.toplevel() else { return };
        toplevel.set_parent(parent.and_then(|parent| parent.toplevel()));
        self.set_dialog_modal(toplevel, modal);
    }

    /// A dialog of another program's window, from the handle it exported
    /// ("wayland:<handle>" or the bare handle); an empty handle, or no
    /// xdg-foreign, clears it. Modal when asked.
    pub fn set_foreign_parent(&self, handle: &str, modal: bool) {
        let Some(toplevel) = self.toplevel() else { return };
        if let Some(imported) = self.imported.borrow_mut().take() {
            imported.destroy();
        }
        let name = handle.strip_prefix("wayland:").unwrap_or(handle);
        let Some(importer) = self.connection.globals().importer.as_ref().filter(|_| !name.is_empty()) else {
            toplevel.set_parent(None);
            return;
        };
        let imported = importer.import_toplevel(name.to_owned(), self.connection.qh(), ());
        imported.set_parent_of(&self.surface);
        *self.imported.borrow_mut() = Some(imported);
        self.set_dialog_modal(toplevel, modal);
    }

    /// danphe_shell_v1 on a trusted connection: the desktop role on the
    /// output, normal focus; before the first commit. False without the
    /// shell interface.
    pub fn set_desktop(&self, output_name: &str) -> bool {
        let Some(shell) = self.connection.globals().shell.as_ref() else { return false };
        let mut slot = self.shell_surface.borrow_mut();
        let shell_surface = slot.get_or_insert_with(|| shell.get_shell_surface(&self.surface, self.connection.qh(), self.key));
        shell_surface.set_role(danphe_shell_surface_v1::Role::Desktop);
        shell_surface.set_focus_policy(danphe_shell_surface_v1::FocusPolicy::Normal);
        if !output_name.is_empty() {
            shell_surface.set_output(output_name.to_owned());
        }
        // The desktop draws no frame, so the compositor owns no resize edges.
        if let Some(hints) = self.hints() {
            hints.set_server_resize(&self.surface, 0);
        }
        true
    }

    pub fn set_shell_output(&self, output_name: &str) {
        if let (Some(shell_surface), false) = (self.shell_surface.borrow().as_ref(), output_name.is_empty()) {
            shell_surface.set_output(output_name.to_owned());
        }
    }

    pub fn activate_shell_surface(&self) {
        if let Some(shell_surface) = self.shell_surface.borrow().as_ref() {
            shell_surface.activate();
        }
    }

    /// The size a window mapped maximized returns to; before the first commit.
    pub fn set_restore_size(&self, width: i32, height: i32) {
        if let (Some(_), Some(hints)) = (self.toplevel(), self.hints()) {
            hints.set_restore_size(&self.surface, width, height);
        }
    }

    /// Lets the compositor move the window with the pointer, from the
    /// press with `serial`.
    pub fn start_move(&self, serial: u32) {
        if let (Some(seat), Some(toplevel)) = (self.connection.seat(), self.toplevel()) {
            toplevel._move(seat, serial);
        }
    }

    /// The rounded body the compositor blurs behind, outlines and shadows;
    /// an empty rect turns it off. Applies with the next commit.
    pub fn set_blur(&self, rect: RectF, radius: f64) {
        let Some(blur) = self.blur() else { return };
        if rect.width <= 0.0 || rect.height <= 0.0 {
            blur.unset(&self.surface);
            return;
        }
        let (x, y, width, height) = blur_rect(rect);
        blur.set(&self.surface, x, y, width, height, radius.round() as i32);
    }

    /// The outline masking the blur; an empty path goes back to the rect.
    pub fn set_blur_shape(&self, path: &Path) {
        let Some(blur) = self.blur() else { return };
        let values = path_values(path);
        if path.is_empty() || values.len() > MAXIMUM_PATH_VALUES {
            blur.unset_shape(&self.surface);
            return;
        }
        blur.set_shape(&self.surface, path_bytes(&values));
    }

    /// The blur over the subsurfaces placed below; an empty rect turns it off.
    pub fn set_subsurface_blur(&self, rect: RectF, radius: f64) {
        let Some(blur) = self.blur() else { return };
        if rect.width <= 0.0 || rect.height <= 0.0 {
            blur.unset_over_subsurfaces(&self.surface);
            return;
        }
        let (x, y, width, height) = blur_rect(rect);
        blur.set_over_subsurfaces(&self.surface, x, y, width, height, radius.round() as i32);
    }

    /// The outline masking it; an empty path goes back to the rect.
    pub fn set_subsurface_blur_shape(&self, path: &Path) {
        let Some(blur) = self.blur() else { return };
        let values = path_values(path);
        if path.is_empty() || values.len() > MAXIMUM_PATH_VALUES {
            blur.unset_over_subsurfaces_shape(&self.surface);
            return;
        }
        blur.set_over_subsurfaces_shape(&self.surface, path_bytes(&values));
    }

    pub fn set_subsurface_blur_fill(&self, fill: &BackdropFill) {
        let Some(blur) = self.blur() else { return };
        let unit = |value: f64| value.clamp(0.0, 1.0);
        blur.set_over_subsurfaces_fill(
            &self.surface,
            unit(fill.tint[0]),
            unit(fill.tint[1]),
            unit(fill.tint[2]),
            unit(fill.tint[3]),
            super::protocols::surface_blur::danphe_surface_blur_v1::BackdropBlend::try_from(fill.blend as u32)
                .unwrap_or(super::protocols::surface_blur::danphe_surface_blur_v1::BackdropBlend::None),
            unit(fill.color[0]),
            unit(fill.color[1]),
            unit(fill.color[2]),
            unit(fill.color[3]),
        );
    }

    /// The glass material over the blur rect, or the plain blur again
    /// without one.
    pub fn set_glass(&self, material: Option<&GlassMaterial>) {
        let Some(blur) = self.blur() else { return };
        let Some(glass) = material else {
            blur.unset_glass(&self.surface);
            return;
        };
        // Negative values are protocol errors.
        let positive = |value: f64| value.max(0.0);
        blur.set_glass_material(
            &self.surface,
            positive(glass.blur_sigma),
            positive(glass.bevel),
            positive(glass.depth),
            glass.ior.max(1.0),
            positive(glass.profile),
            glass.displacement,
            positive(glass.chroma),
        );
        blur.set_glass_lighting(
            &self.surface,
            glass.light_angle,
            positive(glass.specular_intensity),
            positive(glass.shininess),
            positive(glass.sheen),
            positive(glass.ambient_occlusion),
            positive(glass.ambient_occlusion_radius),
        );
        blur.set_glass_tint(
            &self.surface,
            positive(glass.tint_red),
            positive(glass.tint_green),
            positive(glass.tint_blue),
            positive(glass.tint_alpha),
        );
        blur.set_glass_saturation(&self.surface, positive(glass.saturation));
        blur.set_glass_rim(&self.surface, positive(glass.rim));
        blur.set_glass(&self.surface);
    }

    pub fn set_resize_around_center(&self, around_center: bool) {
        if let (Some(_), Some(hints)) = (self.toplevel(), self.hints()) {
            let anchor = if around_center {
                danphe_window_hints_v1::ResizeAnchor::Center
            } else {
                danphe_window_hints_v1::ResizeAnchor::TopLeft
            };
            hints.set_resize_anchor(&self.surface, anchor);
        }
    }

    /// Kept out of the dock and the window switcher.
    pub fn set_skip_taskbar(&self, skip: bool) {
        if let Some(hints) = self.hints() {
            hints.set_skip_taskbar(&self.surface, skip as u32);
        }
    }

    /// Above ordinary windows.
    pub fn set_always_on_top(&self, on_top: bool) {
        if let Some(hints) = self.hints() {
            hints.set_always_on_top(&self.surface, on_top as u32);
        }
    }

    pub fn set_level(&self, level: WindowLevel) {
        let Some(hints) = self.hints() else { return };
        let wire = match level {
            WindowLevel::AboveDock => danphe_window_hints_v1::Level::AboveDock,
            WindowLevel::Floating => danphe_window_hints_v1::Level::Floating,
            WindowLevel::Normal => danphe_window_hints_v1::Level::Normal,
        };
        hints.set_level(&self.surface, wire);
    }

    pub fn hide_application(&self) {
        if let Some(hints) = self.hints() {
            hints.hide_application(&self.surface);
        }
    }

    pub fn set_restore_id(&self, id: &str) {
        if let (Some(_), Some(hints)) = (self.toplevel(), self.hints()) {
            hints.set_restore_id(&self.surface, id.to_owned());
        }
    }

    pub fn set_placement_anchor(&self, anchor: Option<&PlacementAnchor>) {
        let (Some(_), Some(hints)) = (self.toplevel(), self.hints()) else { return };
        let Some(anchor) = anchor else {
            hints.unset_placement_anchor(&self.surface);
            return;
        };
        let rect = anchor.rect;
        let left = rect.x.round() as i32;
        let top = rect.y.round() as i32;
        hints.set_placement_anchor(
            &self.surface,
            left,
            top,
            ((rect.x + rect.width).round() as i32 - left).max(0),
            ((rect.y + rect.height).round() as i32 - top).max(0),
            placement_edge(anchor.anchor),
            placement_edge(anchor.gravity),
        );
    }

    /// Whether the person can resize the window by its edges, which the
    /// compositor owns; on by default.
    pub fn set_server_resize(&self, resizable: bool) {
        if let (Some(_), Some(hints)) = (self.toplevel(), self.hints()) {
            hints.set_server_resize(&self.surface, resizable as u32);
        }
    }

    /// See danphe_window_hints_v1.set_body_shape; empty unsets it.
    pub fn set_body_shape(&self, path: &Path) {
        let Some(hints) = self.hints() else { return };
        let values = path_values(path);
        if path.is_empty() || values.len() > MAXIMUM_PATH_VALUES {
            hints.unset_body_shape(&self.surface);
            return;
        }
        hints.set_body_shape(&self.surface, path_bytes(&values));
    }

    pub fn set_casts_shadow(&self, casts_shadow: bool) {
        if let Some(hints) = self.hints() {
            hints.set_shadow(&self.surface, casts_shadow as u32);
        }
    }

    pub fn set_opacity(&self, opacity: f64) {
        if let Some(hints) = self.hints() {
            hints.set_opacity(&self.surface, opacity.clamp(0.0, 1.0));
        }
    }

    /// An empty input region, or the whole surface; lands with the next commit.
    pub fn set_input_transparent(&self, transparent: bool) {
        if !transparent {
            self.surface.set_input_region(None);
            return;
        }
        let empty = self.connection.globals().compositor.create_region(self.connection.qh(), ());
        self.surface.set_input_region(Some(&empty));
        empty.destroy();
    }

    pub fn set_full_screen_bars(&self, height: i32, push: bool) {
        if let Some(hints) = self.hints() {
            hints.set_fullscreen_bars(&self.surface, height.max(0), push as u32);
        }
    }

    /// A toplevel's top left at a point in the compositor's global logical
    /// coordinates; false when the compositor does not let this program
    /// place its windows.
    pub fn set_screen_position(&self, position: PointF) -> bool {
        let (Some(_), Some(placement)) = (self.toplevel(), self.connection.globals().window_placement.as_ref()) else {
            return false;
        };
        placement.set_position(&self.surface, position.x.round() as i32, position.y.round() as i32);
        true
    }

    /// The initial commit, without a buffer; the compositor answers with a
    /// configure.
    pub fn map(&self) {
        self.surface.commit();
    }

    /// A configure sequence ended: it is acked with the next buffer.
    pub fn configured(&self, serial: u32) {
        self.configure_serial.set(Some(serial));
    }

    /// The frame callback asked for came.
    pub fn frame_done(&self) {
        self.frame_requested.set(false);
    }

    fn request_frame(&self) {
        if !self.frame_requested.replace(true) {
            self.surface.frame(self.connection.qh(), self.key);
        }
    }

    /// Everything that has to land in the same commit as the next buffer:
    /// the configure's ack, the viewport, the opaque region, the next frame
    /// callback and presentation feedback. `width` and `height` are logical.
    pub fn prepare_commit(&self, width: i32, height: i32, opaque: bool) {
        if let Some(serial) = self.configure_serial.take() {
            self.xdg_surface.ack_configure(serial);
        }
        let (old_width, old_height, old_opaque) = self.committed.get();
        let resized = width != old_width || height != old_height;
        if resized {
            if let Some(viewport) = &self.viewport {
                viewport.set_destination(width, height);
            }
        }
        if resized || opaque != old_opaque {
            if opaque {
                let region = self.connection.globals().compositor.create_region(self.connection.qh(), ());
                region.add(0, 0, width, height);
                self.surface.set_opaque_region(Some(&region));
                region.destroy();
            } else {
                self.surface.set_opaque_region(None);
            }
        }
        self.committed.set((width, height, opaque));
        self.request_frame();
        if let Some(presentation) = &self.connection.globals().presentation {
            presentation.feedback(&self.surface, self.connection.qh(), self.key);
        }
    }

    /// Whether a commit without a buffer leaves nothing unanswered: no
    /// configure to ack, the size and opaque region as last committed.
    pub fn can_commit_unchanged(&self, width: i32, height: i32, opaque: bool) -> bool {
        self.configure_serial.get().is_none() && self.committed.get() == (width, height, opaque)
    }

    /// Commits the pending surface state without a buffer, with the next
    /// frame callback.
    pub fn commit_unchanged(&self) {
        self.request_frame();
        self.surface.commit();
    }
}

impl Drop for Toplevel {
    fn drop(&mut self) {
        self.connection.forget_surface(self.key);
        if let Some(blur) = self.blur() {
            blur.unset(&self.surface);
        }
        if let Some(dialog) = self.dialog.get_mut().take() {
            dialog.destroy();
        }
        if let Some(imported) = self.imported.get_mut().take() {
            imported.destroy();
        }
        if let Some(shell_surface) = self.shell_surface.get_mut().take() {
            shell_surface.destroy();
        }
        match &self.role {
            Role::Toplevel(toplevel) => toplevel.destroy(),
            Role::Popup(popup) => popup.destroy(),
        }
        self.xdg_surface.destroy();
        if let Some(scale) = &self.fractional_scale {
            scale.destroy();
        }
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        self.surface.destroy();
        self.connection.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::{blur_rect, fixed};
    use crate::geometry::RectF;

    #[test]
    fn fixed_points_truncate_as_the_protocol_library_does() {
        assert_eq!(fixed(1.0), 256);
        // 1.999 is 511.744 steps: 511, not 512.
        assert_eq!(fixed(1.999), 511);
        assert_eq!(fixed(0.5 / 256.0 * 1.5), 0);
        // Toward zero below it too.
        assert_eq!(fixed(-1.999), -511);
    }

    #[test]
    fn blur_rects_round_their_edges() {
        // 0.5 to 10.4: the edges round to 1 and 10, so 9 wide, not round(9.9).
        assert_eq!(blur_rect(RectF::new(0.5, 0.4, 9.9, 9.9)), (1, 0, 9, 10));
    }
}
