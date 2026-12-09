// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A window's surface: an xdg_toplevel, or an xdg_popup of another
//! window's, with a viewport and a fractional scale. Its size is in logical
//! pixels; the GPU attaches buffers of the scaled size, and the viewport
//! shows them at the logical one.

use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::xdg::dialog::v1::client::xdg_dialog_v1::XdgDialogV1;
use wayland_protocols::xdg::foreign::zv2::client::zxdg_imported_v2::ZxdgImportedV2;
use wayland_protocols::xdg::shell::client::{
    xdg_popup::XdgPopup,
    xdg_positioner::{self, XdgPositioner},
    xdg_surface::XdgSurface,
    xdg_toplevel::XdgToplevel,
};

use super::connection::{Connection, SurfaceKey};
use crate::geometry::RectF;
use crate::path::{ElementKind, Path};
use crate::window::{GlassMaterial, PopupAnchor, PopupPlacement};

enum Role {
    Toplevel(XdgToplevel),
    Popup(XdgPopup),
}

pub struct Toplevel {
    key: SurfaceKey,
    surface: WlSurface,
    xdg_surface: XdgSurface,
    role: Role,
    viewport: Option<WpViewport>,
    fractional_scale: Option<WpFractionalScaleV1>,
    blur: Option<(RectF, f64)>,
    dialog: Option<XdgDialogV1>,
    // Another program's window this is a dialog of.
    imported: Option<ZxdgImportedV2>,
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

// wl_fixed: 24.8 fixed point.
/// A wl_fixed as the protocol library makes one: truncated toward zero, not
/// rounded, so outlines land on the same 1/256 steps as before.
fn fixed(value: f64) -> i32 {
    (value * 256.0) as i32
}

impl Toplevel {
    fn surface_with_role(connection: &Connection, key: SurfaceKey) -> (WlSurface, XdgSurface) {
        let (globals, qh) = (connection.globals(), connection.qh());
        let surface = globals.compositor.create_surface(qh, key);
        let xdg_surface = globals.wm_base.get_xdg_surface(&surface, qh, key);
        (surface, xdg_surface)
    }

    fn scaling(connection: &Connection, surface: &WlSurface, key: SurfaceKey) -> (Option<WpViewport>, Option<WpFractionalScaleV1>) {
        let (globals, qh) = (connection.globals(), connection.qh());
        let viewport = globals.viewporter.as_ref().map(|viewporter| viewporter.get_viewport(surface, qh, ()));
        let fractional_scale =
            globals.fractional_scale.as_ref().map(|manager| manager.get_fractional_scale(surface, qh, key));
        (viewport, fractional_scale)
    }

    pub fn new(connection: &Connection, key: SurfaceKey) -> Toplevel {
        let (surface, xdg_surface) = Self::surface_with_role(connection, key);
        let toplevel = xdg_surface.get_toplevel(connection.qh(), key);
        let (viewport, fractional_scale) = Self::scaling(connection, &surface, key);
        // The window draws its own frame; the compositor keeps the resize edges.
        if let Some(hints) = &connection.globals().window_hints {
            hints.set_server_resize(&surface, 1);
        }
        Toplevel {
            key,
            surface,
            xdg_surface,
            role: Role::Toplevel(toplevel),
            viewport,
            fractional_scale,
            blur: None,
            dialog: None,
            imported: None,
        }
    }

    /// A popup of `parent`, placed as `placement` says at `width` by
    /// `height`; with `grab` it takes the keyboard and a press elsewhere
    /// dismisses it, from the input of `serial`.
    pub fn new_popup(
        connection: &Connection,
        key: SurfaceKey,
        parent: &Toplevel,
        placement: &PopupPlacement,
        width: i32,
        height: i32,
        grab: Option<u32>,
    ) -> Toplevel {
        let (surface, xdg_surface) = Self::surface_with_role(connection, key);
        let (viewport, fractional_scale) = Self::scaling(connection, &surface, key);
        let positioner = positioner(connection, placement, width, height);
        let popup = xdg_surface.get_popup(Some(&parent.xdg_surface), &positioner, connection.qh(), key);
        positioner.destroy();
        if let (Some(serial), Some(seat)) = (grab, connection.seat()) {
            popup.grab(seat, serial);
        }
        Toplevel {
            key,
            surface,
            xdg_surface,
            role: Role::Popup(popup),
            viewport,
            fractional_scale,
            blur: None,
            dialog: None,
            imported: None,
        }
    }

    /// A popup placed again, as xdg_popup.reposition, where the compositor
    /// has it.
    pub fn reposition(&self, connection: &Connection, placement: &PopupPlacement, width: i32, height: i32) {
        use wayland_client::Proxy;
        let Role::Popup(popup) = &self.role else { return };
        if popup.version() < 3 {
            return;
        }
        let positioner = positioner(connection, placement, width, height);
        popup.reposition(&positioner, 0);
        positioner.destroy();
    }

    pub fn is_popup(&self) -> bool {
        matches!(self.role, Role::Popup(_))
    }

    fn toplevel(&self) -> Option<&XdgToplevel> {
        match &self.role {
            Role::Toplevel(toplevel) => Some(toplevel),
            Role::Popup(_) => None,
        }
    }

    /// Kept out of the dock and the window switcher.
    pub fn set_skip_taskbar(&self, connection: &Connection, skip: bool) {
        if let Some(hints) = &connection.globals().window_hints {
            hints.set_skip_taskbar(&self.surface, skip as u32);
        }
    }

    /// Above ordinary windows.
    pub fn set_always_on_top(&self, connection: &Connection, on_top: bool) {
        if let Some(hints) = &connection.globals().window_hints {
            hints.set_always_on_top(&self.surface, on_top as u32);
        }
    }

    /// Whether the person can resize the window by its edges.
    pub fn set_server_resize(&self, connection: &Connection, resizable: bool) {
        if let Some(hints) = &connection.globals().window_hints {
            hints.set_server_resize(&self.surface, resizable as u32);
        }
    }

    /// A dialog of `parent`: kept above it, and modal when asked.
    pub fn set_parent(&mut self, connection: &Connection, parent: Option<&Toplevel>, modal: bool) {
        let Some(toplevel) = self.toplevel().cloned() else { return };
        toplevel.set_parent(parent.and_then(|parent| parent.toplevel()));
        if parent.is_none() {
            return;
        }
        let Some(manager) = &connection.globals().dialog else { return };
        let dialog = self.dialog.get_or_insert_with(|| manager.get_xdg_dialog(&toplevel, connection.qh(), ()));
        if modal {
            dialog.set_modal();
        } else {
            dialog.unset_modal();
        }
    }

    /// A dialog of another program's window, from the handle it exported
    /// ("wayland:<handle>" or the bare handle); none for an empty handle or
    /// without xdg-foreign. Modal when asked.
    pub fn set_foreign_parent(&mut self, connection: &Connection, handle: &str, modal: bool) {
        let Some(toplevel) = self.toplevel().cloned() else { return };
        if let Some(imported) = self.imported.take() {
            imported.destroy();
        }
        let name = handle.strip_prefix("wayland:").unwrap_or(handle);
        let Some(importer) = connection.globals().importer.as_ref().filter(|_| !name.is_empty()) else {
            toplevel.set_parent(None);
            return;
        };
        let imported = importer.import_toplevel(name.to_owned(), connection.qh(), ());
        imported.set_parent_of(&self.surface);
        self.imported = Some(imported);
        let Some(manager) = &connection.globals().dialog else { return };
        let dialog = self.dialog.get_or_insert_with(|| manager.get_xdg_dialog(&toplevel, connection.qh(), ()));
        if modal {
            dialog.set_modal();
        } else {
            dialog.unset_modal();
        }
    }

    pub fn key(&self) -> SurfaceKey {
        self.key
    }

    pub fn surface(&self) -> &WlSurface {
        &self.surface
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

    /// Zero for no limit.
    pub fn set_minimum_size(&self, width: i32, height: i32) {
        if let Some(toplevel) = self.toplevel() {
            toplevel.set_min_size(width.max(0), height.max(0));
        }
    }

    /// Zero for no limit.
    pub fn set_maximum_size(&self, width: i32, height: i32) {
        if let Some(toplevel) = self.toplevel() {
            toplevel.set_max_size(width.max(0), height.max(0));
        }
    }

    /// The initial commit, without a buffer; the compositor answers with a
    /// configure.
    pub fn map(&self) {
        self.surface.commit();
    }

    /// Where the buffer goes, in logical pixels; applies with the next commit.
    pub fn set_logical_size(&self, width: i32, height: i32) {
        if let Some(viewport) = &self.viewport {
            viewport.set_destination(width.max(1), height.max(1));
        }
    }

    /// Asks for a frame callback with the next commit.
    pub fn request_frame(&self, connection: &Connection) {
        self.surface.frame(connection.qh(), self.key);
    }

    /// The rounded body the compositor blurs behind, outlines and shadows;
    /// `None` turns it off. Applies with the next commit.
    pub fn set_blur(&mut self, connection: &Connection, blur: Option<(RectF, f64)>) {
        if self.blur == blur {
            return;
        }
        self.blur = blur;
        let Some(manager) = &connection.globals().blur else { return };
        match blur {
            Some((rect, radius)) if !rect.is_empty() => manager.set(
                &self.surface,
                rect.x.round() as i32,
                rect.y.round() as i32,
                rect.width.round() as i32,
                rect.height.round() as i32,
                radius.round() as i32,
            ),
            _ => manager.unset(&self.surface),
        }
    }

    /// The outline that masks the blur instead of its rounded rect; an
    /// empty path for none. Applies with the next commit.
    pub fn set_blur_shape(&self, connection: &Connection, path: &Path) {
        let Some(manager) = &connection.globals().blur else { return };
        // Path commands and wl_fixed points; a close is implied by the fill.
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
        let bytes: Vec<u8> = values.iter().flat_map(|value| value.to_ne_bytes()).collect();
        manager.set_shape(&self.surface, bytes);
    }

    /// The glass material over the blur rect, or the plain blur again
    /// without one.
    pub fn set_glass(&self, connection: &Connection, material: Option<&GlassMaterial>) {
        let Some(manager) = &connection.globals().blur else { return };
        let Some(glass) = material else {
            manager.unset_glass(&self.surface);
            return;
        };
        // Negative values are protocol errors.
        let positive = |value: f64| value.max(0.0);
        manager.set_glass_material(
            &self.surface,
            positive(glass.blur_sigma),
            positive(glass.bevel),
            positive(glass.depth),
            glass.ior.max(1.0),
            positive(glass.profile),
            glass.displacement,
            positive(glass.chroma),
        );
        manager.set_glass_lighting(
            &self.surface,
            glass.light_angle,
            positive(glass.specular_intensity),
            positive(glass.shininess),
            positive(glass.sheen),
            positive(glass.ambient_occlusion),
            positive(glass.ambient_occlusion_radius),
        );
        manager.set_glass_tint(
            &self.surface,
            positive(glass.tint_red),
            positive(glass.tint_green),
            positive(glass.tint_blue),
            positive(glass.tint_alpha),
        );
        manager.set_glass_saturation(&self.surface, positive(glass.saturation));
        manager.set_glass_rim(&self.surface, positive(glass.rim));
        manager.set_glass(&self.surface);
    }

    /// Lets the compositor move the window with the pointer, from the
    /// press with `serial`.
    pub fn start_move(&self, connection: &Connection, serial: u32) {
        if let (Some(seat), Some(toplevel)) = (connection.seat(), self.toplevel()) {
            toplevel._move(seat, serial);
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

    pub fn minimize(&self) {
        if let Some(toplevel) = self.toplevel() {
            toplevel.set_minimized();
        }
    }
}

impl Drop for Toplevel {
    fn drop(&mut self) {
        if let Some(dialog) = &self.dialog {
            dialog.destroy();
        }
        if let Some(imported) = &self.imported {
            imported.destroy();
        }
        if let Some(scale) = &self.fractional_scale {
            scale.destroy();
        }
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        match &self.role {
            Role::Toplevel(toplevel) => toplevel.destroy(),
            Role::Popup(popup) => popup.destroy(),
        }
        self.xdg_surface.destroy();
        self.surface.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::fixed;

    #[test]
    fn fixed_points_truncate_as_the_protocol_library_does() {
        assert_eq!(fixed(1.0), 256);
        // 1.999 is 511.744 steps: 511, not 512.
        assert_eq!(fixed(1.999), 511);
        assert_eq!(fixed(0.5 / 256.0 * 1.5), 0);
        // Toward zero below it too.
        assert_eq!(fixed(-1.999), -511);
    }
}
