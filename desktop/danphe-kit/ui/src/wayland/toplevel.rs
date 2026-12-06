// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A toplevel window's surface: an xdg_toplevel with a viewport and a
//! fractional scale. Its size is in logical pixels; the GPU attaches
//! buffers of the scaled size, and the viewport shows them at the logical one.

use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::xdg::dialog::v1::client::xdg_dialog_v1::XdgDialogV1;
use wayland_protocols::xdg::shell::client::{xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel};

use super::connection::{Connection, SurfaceKey};
use crate::geometry::RectF;

pub struct Toplevel {
    key: SurfaceKey,
    surface: WlSurface,
    xdg_surface: XdgSurface,
    toplevel: XdgToplevel,
    viewport: Option<WpViewport>,
    fractional_scale: Option<WpFractionalScaleV1>,
    blur: Option<(RectF, f64)>,
    dialog: Option<XdgDialogV1>,
}

impl Toplevel {
    pub fn new(connection: &Connection, key: SurfaceKey) -> Toplevel {
        let (globals, qh) = (connection.globals(), connection.qh());
        let surface = globals.compositor.create_surface(qh, key);
        let xdg_surface = globals.wm_base.get_xdg_surface(&surface, qh, key);
        let toplevel = xdg_surface.get_toplevel(qh, key);
        let viewport = globals.viewporter.as_ref().map(|viewporter| viewporter.get_viewport(&surface, qh, ()));
        let fractional_scale =
            globals.fractional_scale.as_ref().map(|manager| manager.get_fractional_scale(&surface, qh, key));
        // The window draws its own frame; the compositor keeps the resize edges.
        if let Some(hints) = &globals.window_hints {
            hints.set_server_resize(&surface, 1);
        }
        Toplevel { key, surface, xdg_surface, toplevel, viewport, fractional_scale, blur: None, dialog: None }
    }

    /// Whether the person can resize the window by its edges.
    pub fn set_server_resize(&self, connection: &Connection, resizable: bool) {
        if let Some(hints) = &connection.globals().window_hints {
            hints.set_server_resize(&self.surface, resizable as u32);
        }
    }

    /// A dialog of `parent`: kept above it, and modal when asked.
    pub fn set_parent(&mut self, connection: &Connection, parent: Option<&Toplevel>, modal: bool) {
        self.toplevel.set_parent(parent.map(|parent| &parent.toplevel));
        if parent.is_none() {
            return;
        }
        let Some(manager) = &connection.globals().dialog else { return };
        let dialog = self.dialog.get_or_insert_with(|| manager.get_xdg_dialog(&self.toplevel, connection.qh(), ()));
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
        self.toplevel.set_title(title.to_owned());
    }

    pub fn set_app_id(&self, app_id: &str) {
        self.toplevel.set_app_id(app_id.to_owned());
    }

    /// Zero for no limit.
    pub fn set_minimum_size(&self, width: i32, height: i32) {
        self.toplevel.set_min_size(width.max(0), height.max(0));
    }

    /// Zero for no limit.
    pub fn set_maximum_size(&self, width: i32, height: i32) {
        self.toplevel.set_max_size(width.max(0), height.max(0));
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

    /// Lets the compositor move the window with the pointer, from the
    /// press with `serial`.
    pub fn start_move(&self, connection: &Connection, serial: u32) {
        if let Some(seat) = connection.seat() {
            self.toplevel._move(seat, serial);
        }
    }

    pub fn set_maximized(&self, maximized: bool) {
        if maximized {
            self.toplevel.set_maximized();
        } else {
            self.toplevel.unset_maximized();
        }
    }

    pub fn minimize(&self) {
        self.toplevel.set_minimized();
    }
}

impl Drop for Toplevel {
    fn drop(&mut self) {
        if let Some(dialog) = &self.dialog {
            dialog.destroy();
        }
        if let Some(scale) = &self.fractional_scale {
            scale.destroy();
        }
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        self.toplevel.destroy();
        self.xdg_surface.destroy();
        self.surface.destroy();
    }
}
