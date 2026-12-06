// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The close, minimize and maximize controls at a window's start. Each is a
//! light plate that always shows its glyph, or, when the theme asks for
//! coloured controls, a small red, yellow or green dot whose glyph shows
//! only under the pointer. A dialog's lone close is always a plate.
//!
//! [`paint`] draws a control anywhere, as frames drawn outside a Danphe
//! window need; [`WindowControl`] is one as a view, as a
//! [`WindowHeader`](crate::window_header::WindowHeader) holds them.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use skia_safe as sk;

use crate::colors::{ColorId, ColorProvider};
use crate::event::{MouseButton, PointerEvent};
use crate::geometry::{Color, PointF, Rect, RectF, SizeF};
use crate::icon::IconLoader;
use crate::painter::{Corners, Painter};
use crate::path::{GradientStop, LinearGradient};
use crate::theme::Theme;
use crate::view::{View, ViewCore, new_view};

/// A control's side, in logical pixels.
pub const BUTTON: f64 = 22.0;
/// Between two plates in a row.
pub const SPACING: f64 = 6.0;
/// Between two coloured dots in a row.
pub const COLORED_SPACING: f64 = 1.0;
/// The room [`render`] leaves around a control for a plate's shadow.
pub const SHADOW_MARGIN: f64 = 5.0;
/// A dialog's lone close sits this far from the top as from the start, in a
/// title bar that leaves the same room under it; the title shares its line.
pub const DIALOG_CLOSE_INSET: f64 = 10.0;
/// The height of a dialog's title bar.
pub const DIALOG_HEADER_HEIGHT: f64 = 2.0 * DIALOG_CLOSE_INSET + BUTTON;

/// A coloured dot's side and a glyph's, for a control of [`BUTTON`]'s side;
/// they keep their proportion to other sides.
const COLORED_PLATE: f64 = 14.0;
const ARTWORK: f64 = 14.0;
/// The outline of a coloured dot, in logical pixels.
const RIM: f64 = 0.5;
/// What a disabled control is drawn at.
const DISABLED_OPACITY: f64 = 0.35;

/// What a control does, and so the glyph it shows.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Artwork {
    #[default]
    Close,
    Minimize,
    Maximize,
    /// Maximize's glyph while the window is maximized.
    Restore,
    /// A dialog's only control: always a plate, its cross drawn across the
    /// whole plate.
    DialogClose,
}

impl Artwork {
    /// The name of its glyph among the toolkit's.
    pub fn glyph_name(self) -> &'static str {
        match self {
            Artwork::Close => "window-control-close",
            Artwork::Minimize => "window-control-minimize",
            Artwork::Maximize => "window-control-maximize",
            Artwork::Restore => "window-control-restore",
            Artwork::DialogClose => "window-control-dialog-close",
        }
    }

    /// A coloured dot's colour while it is lit.
    fn dot_color(self) -> Color {
        match self {
            Artwork::Close => Color::rgb(0xEE5A6A),
            Artwork::Minimize => Color::rgb(0xF4B63F),
            _ => Color::rgb(0x3CC68A),
        }
    }
}

/// How a control looks at a moment.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub artwork: Artwork,
    /// A coloured dot instead of a plate; a dialog's close ignores it.
    pub colored: bool,
    /// The header's mode.
    pub dark: bool,
    /// The window is active: plates show their glyphs at full strength and
    /// dots their colours.
    pub active: bool,
    pub enabled: bool,
    /// The pointer is over the control, or, for a dot, over its row.
    pub hovered: bool,
    pub pressed: bool,
}

impl Default for State {
    fn default() -> Self {
        State::new(Artwork::Close)
    }
}

impl State {
    /// An enabled plate in light mode, in an inactive window, at rest.
    pub const fn new(artwork: Artwork) -> State {
        State { artwork, colored: false, dark: false, active: false, enabled: true, hovered: false, pressed: false }
    }

    pub(crate) fn is_dot(&self) -> bool {
        self.colored && self.artwork != Artwork::DialogClose
    }
}

/// Draws a control in `bounds`, centred in them, as a window paints it: a
/// dark plate's edge light is added to what is already drawn there, which
/// takes an opaque backdrop under it.
pub fn paint(painter: &mut Painter, bounds: RectF, state: &State) {
    paint_control(painter, bounds, state, EdgeLight::Added);
}

/// What [`paint`] may cover for a control in `bounds`: a plate's shadow
/// reaches past them, a dot stays inside.
pub fn visual_rect(bounds: RectF, state: &State) -> RectF {
    if state.is_dot() {
        return bounds;
    }
    // A sigma and a half, past which the shadow is under a level; it stays
    // inside the gap to the next control.
    let side = bounds.width.min(bounds.height);
    let reach = 1.5 * shadow_sigma(side);
    let offset = shadow_offset(side);
    bounds.adjusted(-reach.ceil(), -(reach - offset).ceil(), reach.ceil(), (reach + offset).ceil())
}

/// The plates' glyph colour; `strong` while the window is active or the
/// pointer is on the control.
pub fn ink_color(dark: bool, strong: bool) -> Color {
    let ink = if dark { Color::WHITE } else { Color::rgb(0x0C0C0C) };
    ink.with_alpha(if strong { 1.0 } else { 0.5 })
}

/// One plate across `bounds`, round at its ends, for buttons that share it;
/// its shadow reaches as far past them as a control's does.
pub fn paint_group_plate(painter: &mut Painter, bounds: RectF, dark: bool) {
    let plate = snapped_plate(painter, bounds);
    paint_plate_body(painter, plate, dark, 0.0, EdgeLight::Added);
}

/// A control [`BUTTON`] logical pixels square, `scale` device pixels to
/// one, drawn on its own with [`SHADOW_MARGIN`] all round, into a
/// premultiplied raster image `round((BUTTON + 2 * SHADOW_MARGIN) * scale)`
/// pixels square. With nothing under it, a dark plate's edge light is laid
/// as white, as bright as it would look over a dark title bar.
pub fn render(state: &State, scale: f64) -> Option<sk::Image> {
    let side = ((BUTTON + 2.0 * SHADOW_MARGIN) * scale).round() as i32;
    let mut surface = sk::surfaces::raster_n32_premul((side, side))?;
    surface.canvas().clear(sk::Color::TRANSPARENT);
    {
        let mut painter = Painter::new(surface.canvas(), scale);
        let bounds = RectF::new(SHADOW_MARGIN, SHADOW_MARGIN, BUTTON, BUTTON);
        paint_control(&mut painter, bounds, state, EdgeLight::Laid);
    }
    Some(surface.image_snapshot())
}

/// How a dark plate's light along its top and bottom lands.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum EdgeLight {
    /// Added to what lies under it, so it brightens a black title bar as
    /// much as a grey one.
    Added,
    /// Laid as white, adding to a dark title bar's body what it would add.
    Laid,
}

fn paint_control(painter: &mut Painter, bounds: RectF, state: &State, light: EdgeLight) {
    if state.is_dot() {
        paint_dot(painter, bounds, state);
    } else {
        paint_plate(painter, bounds, state, light);
    }
}

// The shadow, the glyph and the dot keep their proportions to a control's
// side.
fn shadow_sigma(side: f64) -> f64 {
    side * 0.1
}

fn shadow_offset(side: f64) -> f64 {
    side * 0.06
}

fn scaled(length: f64, side: f64) -> f64 {
    (length * side / BUTTON).round()
}

/// A square of `side` centred in `bounds` on whole logical pixels.
fn centred_square(bounds: RectF, side: f64) -> RectF {
    RectF::new(
        bounds.x + ((bounds.width - side) / 2.0).round(),
        bounds.y + ((bounds.height - side) / 2.0).round(),
        side,
        side,
    )
}

/// `bounds` on whole device pixels, in logical coordinates.
fn snapped_plate(painter: &Painter, bounds: RectF) -> RectF {
    let scale = painter.scale();
    let device = painter.snapped_rect(bounds);
    let offset = painter.offset();
    RectF::new(
        device.x as f64 / scale - offset.x,
        device.y as f64 / scale - offset.y,
        device.width as f64 / scale,
        device.height as f64 / scale,
    )
}

fn paint_plate(painter: &mut Painter, bounds: RectF, state: &State, light: EdgeLight) {
    // A square of whole device pixels, so the plate comes out round.
    let side = bounds.width.min(bounds.height);
    let plate = snapped_plate(painter, centred_square(bounds, side));
    let device = painter.device_rect(plate);

    painter.save();
    painter.multiply_opacity(if state.enabled { 1.0 } else { DISABLED_OPACITY });
    let lit = state.enabled && (state.hovered || state.pressed);
    let overlay = match (lit, state.pressed) {
        (false, _) => 0.0,
        (true, true) => 0.08,
        (true, false) => 0.04,
    };
    paint_plate_body(painter, plate, state.dark, overlay, light);

    let ink = ink_color(state.dark, state.active || state.hovered);
    if state.artwork == Artwork::DialogClose {
        draw_glyph(painter, state.artwork, Rect::new(device.x, device.y, device.width, device.width), ink);
    } else {
        let icon = painter.snapped_rect(centred_square(bounds, scaled(ARTWORK, side)));
        draw_glyph(painter, state.artwork, icon, ink);
    }
    painter.restore();
}

fn paint_dot(painter: &mut Painter, bounds: RectF, state: &State) {
    let tint = ColorProvider::for_mode(state.dark).get(ColorId::HEADER_BUTTON_TINT);
    let side = bounds.width.min(bounds.height);
    let plate = painter.snapped_rect(centred_square(bounds, scaled(COLORED_PLATE, side)));
    // Coloured while the window is active or the pointer is on the row,
    // grey otherwise.
    let lit = state.enabled && (state.active || state.hovered || state.pressed);
    let (fill, ink) = if lit {
        let base = state.artwork.dot_color();
        let fill = if state.pressed {
            let darker = |channel: u8| (channel as f64 * 0.8) as u8;
            Color::new(darker(base.r), darker(base.g), darker(base.b), 255)
        } else {
            base
        };
        (fill, Color::BLACK.with_alpha(0.6))
    } else {
        let alpha = (if state.dark { 0.30 } else { 0.20 }) + (if state.pressed { 0.12 } else { 0.0 });
        (tint.with_alpha(alpha), tint)
    };

    painter.save();
    painter.multiply_opacity(if state.enabled { 1.0 } else { DISABLED_OPACITY });
    let radius = plate.width as f64 / 2.0;
    painter.fill_device_rounded_rect(plate, radius, fill);
    painter.stroke_device_rounded_rect(plate, radius, Color::BLACK.with_alpha(0.12), RIM * painter.scale());
    if state.enabled && (state.hovered || state.pressed) {
        let icon = painter.snapped_rect(centred_square(bounds, scaled(ARTWORK, side)));
        draw_glyph(painter, state.artwork, icon, ink);
    }
    painter.restore();
}

/// The plate under a control or a group of them: barely apart from the
/// window, lit a little in its middle. In the light it is lit along the
/// inside of its top and bottom edges, has a hairline rim darkest at the
/// middle of its height and a faint shadow under it; in the dark it takes
/// [`paint_dark_edge`]'s edge and no shadow. `overlay` darkens it, or
/// lightens it in dark mode, by that alpha.
fn paint_plate_body(painter: &mut Painter, plate: RectF, dark: bool, overlay: f64, light: EdgeLight) {
    let radius = plate.height / 2.0;
    let white = Color::WHITE;
    let gradient = |start: PointF, end: PointF, stops: &[(f64, Color)]| LinearGradient {
        start,
        end,
        stops: stops.iter().map(|&(position, color)| GradientStop { position, color }).collect(),
    };
    let top = PointF::new(plate.x, plate.y);
    let vertical = |stops: &[(f64, Color)]| gradient(top, PointF::new(plate.x, plate.bottom()), stops);

    if !dark {
        let offset = PointF::new(0.0, shadow_offset(plate.height));
        let shadow = Color::BLACK.with_alpha(0.04);
        painter.draw_outer_shadow(plate, radius, Corners::Circular, shadow_sigma(plate.height), shadow, offset);
    }

    // Square fills inside the round clip, so the outline's pixels take its
    // coverage once.
    painter.save();
    painter.clip_rounded_rect(plate, radius, Corners::Circular);
    let mut fill = |gradient: LinearGradient| {
        painter.fill_rounded_rect_with_gradient(plate, 0.0, &gradient, Corners::Circular);
    };
    // Lightest in the middle of its lower half.
    let body = if dark { 0.25 } else { 1.0 };
    let middle = white.with_alpha(body * 0.2);
    let sides = white.with_alpha(body * 0.04);
    fill(gradient(top, PointF::new(plate.right(), plate.y), &[(0.0, sides), (0.5, middle), (1.0, sides)]));
    fill(vertical(&[(0.3, white.with_alpha(0.0)), (0.75, white.with_alpha(body * 0.32))]));
    if !dark {
        fill(vertical(&[
            (0.0, white),
            (0.035, white),
            (0.07, white.with_alpha(0.5)),
            (0.12, white.with_alpha(0.25)),
            (0.25, white.with_alpha(0.0)),
            (0.85, white.with_alpha(0.0)),
            (0.93, white.with_alpha(0.3)),
            (0.955, white.with_alpha(0.6)),
            (0.97, white),
            (1.0, white),
        ]));
    }
    if overlay > 0.0 {
        let tint = if dark { white } else { Color::BLACK }.with_alpha(overlay);
        fill(vertical(&[(0.0, tint), (1.0, tint)]));
    }
    painter.restore();

    if dark {
        paint_dark_edge(painter, plate, light);
    } else {
        paint_light_rim(painter, plate);
    }
}

/// What the dark plate's light adds to its body at a depth inside its top
/// and bottom outline, in points; nothing past the last.
const DARK_TOP_LIGHT: [(f64, f64); 13] = [
    (0.25, 58.0),
    (0.75, 38.0),
    (1.25, 14.0),
    (1.75, 11.0),
    (2.25, 8.0),
    (2.75, 7.0),
    (3.25, 5.5),
    (3.75, 4.5),
    (4.25, 3.0),
    (5.25, 3.0),
    (6.25, 2.0),
    (7.25, 1.0),
    (8.0, 0.0),
];
const DARK_BOTTOM_LIGHT: [(f64, f64); 11] = [
    (0.25, 82.0),
    (0.75, 41.0),
    (1.25, 11.0),
    (1.75, 9.0),
    (2.25, 7.0),
    (2.75, 5.0),
    (3.25, 4.0),
    (4.25, 3.0),
    (5.25, 2.0),
    (6.25, 1.0),
    (8.0, 0.0),
];

/// The light `table` gives at `depth`, between its steps in a straight line.
fn edge_light_at(table: &[(f64, f64)], depth: f64) -> f64 {
    let (first_depth, first) = table[0];
    if depth <= first_depth {
        return first;
    }
    for step in table.windows(2) {
        let ((from_depth, from), (to_depth, to)) = (step[0], step[1]);
        if depth <= to_depth {
            let t = (depth - from_depth) / (to_depth - from_depth);
            return from + t * (to - from);
        }
    }
    0.0
}

/// What an edge lays on one device pixel: a grey, premultiplied, and its
/// alpha, both 0 to 1.
struct EdgePixel {
    grey: f64,
    alpha: f64,
}

/// An edge of `plate` worked out per device pixel from the pixel's distance
/// to the outline (negative inside), so it follows the curve smoothly at
/// any scale. `shade` takes that distance, how upright the outline is there
/// (one at the top and bottom, none at the sides) and how far down the
/// plate the pixel lies (0 to 1); pixels more than `reach` device pixels
/// inside are left alone.
fn paint_edge(
    painter: &mut Painter,
    plate: RectF,
    reach: f64,
    mode: sk::BlendMode,
    shade: impl Fn(f64, f64, f64) -> EdgePixel,
) {
    let device = painter.device_rect(plate);
    let (width, height) = (device.width + 2, device.height + 2);
    if width <= 0 || height <= 0 {
        return;
    }
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    let half_width = device.width as f64 / 2.0;
    let half_height = device.height as f64 / 2.0;
    let radius = half_height;
    let byte = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    for y in 0..height {
        for x in 0..width {
            // From the middle, in device pixels, at the pixel's centre.
            let px = (x - 1) as f64 + 0.5 - half_width;
            let py = (y - 1) as f64 + 0.5 - half_height;
            let qx = px.abs() - (half_width - radius);
            let qy = py.abs() - (half_height - radius);
            let (distance, upright) = if qx > 0.0 && qy > 0.0 {
                let length = qx.hypot(qy);
                (length - radius, qy * qy / (length * length))
            } else if qx > qy {
                (qx - radius, 0.0)
            } else {
                (qy - radius, 1.0)
            };
            if distance > 1.5 || -distance > reach {
                continue;
            }
            let shown = shade(distance, upright, (py + half_height) / device.height as f64);
            let at = (y as usize * width as usize + x as usize) * 4;
            let grey = byte(shown.grey);
            pixels[at..at + 4].copy_from_slice(&[grey, grey, grey, byte(shown.alpha)]);
        }
    }
    let info = sk::ImageInfo::new((width, height), sk::ColorType::RGBA8888, sk::AlphaType::Premul, None);
    let Some(edge) = sk::images::raster_from_data(&info, sk::Data::new_copy(&pixels), width as usize * 4) else {
        return;
    };
    let mut paint = sk::Paint::default();
    paint.set_alpha_f(painter.opacity() as f32);
    paint.set_blend_mode(mode);
    let at = ((device.x - 1) as f32, (device.y - 1) as f32);
    painter.canvas().draw_image_with_sampling_options(&edge, at, sk::SamplingOptions::default(), Some(&paint));
}

/// The dark plate's edge: a half point dark line just outside the sides,
/// fading to none at the top and bottom as the outline turns, and light
/// just inside the top and, brighter, the bottom, fading to none at the
/// sides and gone a few points in.
fn paint_dark_edge(painter: &mut Painter, plate: RectF, light: EdgeLight) {
    let scale = painter.scale();
    let reach = DARK_BOTTOM_LIGHT[DARK_BOTTOM_LIGHT.len() - 1].0 * scale;
    let line_width = 0.5 * scale;
    // The line covers the band from the outline to half a point out.
    let line_at = |distance: f64, upright: f64| {
        let band = ((distance + 0.5).min(line_width) - (distance - 0.5).max(0.0)).clamp(0.0, 1.0);
        band * 0.65 * (1.0 - upright)
    };
    // Laid white adds as much to a body of `top` near the top and `bottom`
    // near the bottom.
    let light_at = |distance: f64, upright: f64, down: f64, top: f64, bottom: f64| {
        let inside = (0.5 - distance).clamp(0.0, 1.0);
        let depth = (-distance).max(0.0) / scale;
        let added = if down < 0.5 {
            edge_light_at(&DARK_TOP_LIGHT, depth) / (255.0 - top)
        } else {
            edge_light_at(&DARK_BOTTOM_LIGHT, depth) / (255.0 - bottom)
        };
        inside * upright * added
    };
    match light {
        EdgeLight::Added => {
            paint_edge(painter, plate, reach, sk::BlendMode::Plus, |distance, upright, down| {
                let light = light_at(distance, upright, down, 0.0, 0.0);
                EdgePixel { grey: light, alpha: light }
            });
            paint_edge(painter, plate, reach, sk::BlendMode::SrcOver, |distance, upright, _| EdgePixel {
                grey: 0.0,
                alpha: line_at(distance, upright),
            });
        }
        EdgeLight::Laid => {
            paint_edge(painter, plate, reach, sk::BlendMode::SrcOver, |distance, upright, down| {
                // A dark title bar's body: about 50 near the top, 67 near
                // the bottom.
                let light = light_at(distance, upright, down, 50.0, 67.0);
                let dark = line_at(distance, upright);
                // The line laid over the light.
                EdgePixel { grey: light * (1.0 - dark), alpha: dark + light * (1.0 - dark) }
            });
        }
    }
}

/// The light plate's rim: a half point line just inside its outline,
/// darkest at the middle of its height.
fn paint_light_rim(painter: &mut Painter, plate: RectF) {
    let line_width = 0.5 * painter.scale();
    paint_edge(painter, plate, line_width + 1.0, sk::BlendMode::SrcOver, |distance, _, down| {
        let band = ((distance + 0.5).min(0.0) - (distance - 0.5).max(-line_width)).clamp(0.0, 1.0);
        let alpha = if down < 0.5 {
            0.1 + (0.32 - 0.1) * down / 0.5
        } else {
            0.32 + (0.14 - 0.32) * (down - 0.5) / 0.5
        };
        EdgePixel { grey: 0.0, alpha: band * alpha }
    });
}

/// The artwork's glyph in `ink`, filling `icon` (device pixels).
fn draw_glyph(painter: &mut Painter, artwork: Artwork, icon: Rect, ink: Color) {
    let image = IconLoader::with(|loader| loader.glyph(artwork.glyph_name(), icon.width, ink, 1.0));
    if let Some(image) = image {
        painter.draw_image_at(&image, icon.x, icon.y);
    }
}

/// A window control as a view: [`BUTTON`] square, lit under the pointer
/// and pressed while held, and clicked when a press is released over it.
/// A press that moves on drags the window when the control lies in a
/// [`WindowHeader`](crate::window_header::WindowHeader).
pub struct WindowControl {
    core: ViewCore,
    artwork: Cell<Artwork>,
    hovered: Cell<bool>,
    pressed: Cell<bool>,
    group_hovered: Cell<bool>,
    dark_mode: Cell<Option<bool>>,
    on_clicked: RefCell<Option<Rc<dyn Fn()>>>,
}

impl WindowControl {
    pub fn new(artwork: Artwork) -> Rc<WindowControl> {
        new_view(|core| {
            core.set_moves_window(true);
            WindowControl {
                core,
                artwork: Cell::new(artwork),
                hovered: Cell::new(false),
                pressed: Cell::new(false),
                group_hovered: Cell::new(false),
                dark_mode: Cell::new(None),
                on_clicked: RefCell::new(None),
            }
        })
    }

    pub fn artwork(&self) -> Artwork {
        self.artwork.get()
    }

    pub fn set_artwork(&self, artwork: Artwork) {
        if self.artwork.replace(artwork) != artwork {
            self.core.request_paint();
        }
    }

    /// The artwork shown now: maximize shows restore while the window is
    /// maximized.
    pub fn current_artwork(&self) -> Artwork {
        let artwork = self.artwork.get();
        let maximized = self.core.window().is_some_and(|window| window.states().maximized);
        if artwork == Artwork::Maximize && maximized { Artwork::Restore } else { artwork }
    }

    /// Runs `action` when the control is clicked.
    pub fn set_on_clicked(&self, action: impl Fn() + 'static) {
        *self.on_clicked.borrow_mut() = Some(Rc::new(action));
    }

    /// The pointer is over the row the control sits in, as its owner
    /// tracks; only coloured dots light up with their row.
    pub fn set_group_hovered(&self, hovered: bool) {
        if self.group_hovered.replace(hovered) != hovered {
            self.core.request_paint();
        }
    }

    /// The control in dark or light mode whatever the theme's; `None`
    /// follows the theme.
    pub fn set_dark_mode(&self, dark: Option<bool>) {
        if self.dark_mode.replace(dark) != dark {
            self.core.request_paint();
        }
    }

    /// How the control looks now.
    pub fn state(&self) -> State {
        let (dark_mode, colored) = Theme::with(|theme| (theme.dark_mode, theme.colored_window_controls));
        State {
            artwork: self.current_artwork(),
            colored,
            dark: self.dark_mode.get().unwrap_or(dark_mode),
            active: self.core.window().is_some_and(|window| window.is_active()),
            enabled: self.core.is_enabled(),
            hovered: self.hovered.get() || (colored && self.group_hovered.get()),
            pressed: self.pressed.get(),
        }
    }
}

impl View for WindowControl {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(BUTTON, BUTTON)
    }

    fn visual_rect(&self) -> RectF {
        let mut state = State::new(self.current_artwork());
        state.colored = Theme::with(|theme| theme.colored_window_controls);
        visual_rect(self.core.local_rect(), &state)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn paint(&self, painter: &mut Painter) {
        paint(painter, self.core.local_rect(), &self.state());
    }

    fn pointer_enter(&self) {
        self.hovered.set(true);
        self.core.request_paint();
    }

    fn pointer_leave(&self) {
        self.hovered.set(false);
        self.core.request_paint();
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        self.pressed.set(true);
        self.core.request_paint();
    }

    fn pointer_release(&self, event: &PointerEvent) {
        if !self.pressed.replace(false) {
            return;
        }
        self.core.request_paint();
        if !self.core.local_rect().contains(event.position) {
            return;
        }
        let action = self.on_clicked.borrow().clone();
        if let Some(action) = action {
            action();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The image's pixels, premultiplied, as blue, green, red and alpha.
    pub(crate) fn bgra(image: &sk::Image) -> Vec<u8> {
        let info = sk::ImageInfo::new(image.dimensions(), sk::ColorType::BGRA8888, sk::AlphaType::Premul, None);
        let row_bytes = image.width() as usize * 4;
        let mut pixels = vec![0u8; row_bytes * image.height() as usize];
        assert!(image.read_pixels(&info, &mut pixels, row_bytes, (0, 0), sk::image::CachingHint::Allow));
        pixels
    }

    /// Draws on an opaque `background` `size` logical pixels square.
    fn draw_on(background: Color, size: f64, scale: f64, draw: impl FnOnce(&mut Painter)) -> (i32, Vec<u8>) {
        let side = (size * scale).round() as i32;
        let mut surface = sk::surfaces::raster_n32_premul((side, side)).expect("a raster surface");
        surface.canvas().clear(sk::Color::new(background.argb()));
        draw(&mut Painter::new(surface.canvas(), scale));
        (side, bgra(&surface.image_snapshot()))
    }

    fn pixel(pixels: &[u8], width: i32, x: i32, y: i32) -> Color {
        let at = ((y * width + x) * 4) as usize;
        Color::new(pixels[at + 2], pixels[at + 1], pixels[at], pixels[at + 3])
    }

    #[test]
    fn renders_a_control_with_room_for_its_shadow() {
        for (scale, side) in [(1.0, 32), (1.25, 40), (2.0, 64)] {
            let image = render(&State::default(), scale).expect("a render");
            assert_eq!((image.width(), image.height()), (side, side));
        }
    }

    /// The dark plate with nothing under it, as over a dark title bar: a
    /// dark line just outside its sides, nothing outside its top and bottom,
    /// light just inside the top and more inside the bottom, and no shadow.
    #[test]
    fn dark_plates_have_a_lit_edge() {
        let state = State { dark: true, ..State::default() };
        let image = render(&state, 2.0).expect("a render");
        assert_eq!(image.width(), 64);
        let pixels = bgra(&image);
        // Green over a bar of 38.
        let over = |x: i32, y: i32| {
            let at = ((y * 64 + x) * 4) as usize;
            (pixels[at + 1] as f64 + 38.0 * (255 - pixels[at + 3]) as f64 / 255.0).round() as i32
        };
        // The plate covers device pixels 10 to 53 both ways.
        assert!((over(32, 9) - 38).abs() <= 2);
        assert!((over(32, 54) - 38).abs() <= 2);
        assert!((over(32, 60) - 38).abs() <= 1);
        assert!(over(32, 10) - over(32, 18) >= 40);
        assert!(over(32, 53) - over(32, 10) >= 15);
        assert!(over(9, 32) <= 38 - 15);
        assert!(over(54, 32) <= 38 - 15);
        assert!((over(10, 32) - over(14, 32)).abs() <= 4);
    }

    /// Painted over a title bar the dark plate's light is added to it, so it
    /// brightens the top as much over a black bar as over a grey one.
    #[test]
    fn dark_plate_light_is_added_to_the_bar() {
        let gain = |bar: u8| {
            let state = State { dark: true, ..State::default() };
            let (width, pixels) = draw_on(Color::new(bar, bar, bar, 255), 32.0, 2.0, |painter| {
                paint(painter, RectF::new(5.0, 5.0, BUTTON, BUTTON), &state);
            });
            pixel(&pixels, width, 32, 10).g as i32 - pixel(&pixels, width, 32, 18).g as i32
        };
        let (black, grey) = (gain(4), gain(90));
        assert!(black >= 45, "{black}");
        assert!((black - grey).abs() <= 3, "{black} {grey}");
    }

    #[test]
    fn light_plates_darken_under_the_pointer_and_more_when_pressed() {
        let middle_left = |state: State| {
            let (width, pixels) = draw_on(Color::WHITE, 32.0, 1.0, |painter| {
                paint(painter, RectF::new(5.0, 5.0, BUTTON, BUTTON), &state);
            });
            // Inside the plate, clear of its glyph and its rim.
            pixel(&pixels, width, 9, 16).g as i32
        };
        let rest = middle_left(State::default());
        let hovered = middle_left(State { hovered: true, ..State::default() });
        let pressed = middle_left(State { pressed: true, ..State::default() });
        let disabled = middle_left(State { pressed: true, enabled: false, ..State::default() });
        assert!(hovered < rest && pressed < hovered, "{rest} {hovered} {pressed}");
        // Disabled controls neither light up nor take their full strength.
        assert!(disabled > rest - 3, "{rest} {disabled}");
    }

    #[test]
    fn dots_take_their_colour_while_lit() {
        let centre = |state: State| {
            let image = render(&state, 1.0).expect("a render");
            pixel(&bgra(&image), 32, 16, 13)
        };
        let dot = |artwork| State { artwork, colored: true, active: true, ..State::new(artwork) };
        assert_eq!(centre(dot(Artwork::Close)), Color::rgb(0xEE5A6A));
        assert_eq!(centre(dot(Artwork::Minimize)), Color::rgb(0xF4B63F));
        assert_eq!(centre(dot(Artwork::Maximize)), Color::rgb(0x3CC68A));
        let pressed = State { pressed: true, ..dot(Artwork::Close) };
        assert_eq!(centre(pressed), Color::new(0xBE, 0x48, 0x54, 255));
        // Grey while the window is inactive: the tint at 0.2, premultiplied.
        let resting = centre(State { colored: true, ..State::default() });
        assert_eq!((resting.r, resting.a), (10, 51));
    }

    #[test]
    fn a_plates_shadow_reaches_past_it_and_a_dot_stays_inside() {
        let bounds = RectF::new(0.0, 0.0, BUTTON, BUTTON);
        // A sigma of 2.2, the shadow 1.32 down.
        let plate = RectF::new(-4.0, -2.0, 30.0, 29.0);
        assert_eq!(visual_rect(bounds, &State::default()), plate);
        let dot = State { colored: true, ..State::default() };
        assert_eq!(visual_rect(bounds, &dot), bounds);
        let dialog = State { colored: true, ..State::new(Artwork::DialogClose) };
        assert_eq!(visual_rect(bounds, &dialog), plate);
    }

    #[test]
    fn ink_is_strong_while_active() {
        assert_eq!(ink_color(false, true), Color::rgb(0x0C0C0C));
        assert_eq!(ink_color(true, false), Color::new(255, 255, 255, 128));
    }

    #[test]
    fn edge_light_runs_straight_between_its_steps() {
        assert_eq!(edge_light_at(&DARK_TOP_LIGHT, 0.0), 58.0);
        assert_eq!(edge_light_at(&DARK_TOP_LIGHT, 0.5), 48.0);
        assert_eq!(edge_light_at(&DARK_BOTTOM_LIGHT, 7.125), 0.5);
        assert_eq!(edge_light_at(&DARK_BOTTOM_LIGHT, 9.0), 0.0);
    }

    #[test]
    fn a_control_clicks_when_released_over_it() {
        let control = WindowControl::new(Artwork::Minimize);
        control.core().set_geometry(RectF::new(0.0, 0.0, BUTTON, BUTTON));
        let clicks = Rc::new(Cell::new(0));
        let counted = clicks.clone();
        control.set_on_clicked(move || counted.set(counted.get() + 1));
        let at = |x, y| PointerEvent { position: PointF::new(x, y), ..PointerEvent::default() };

        control.pointer_enter();
        control.pointer_press(&at(5.0, 5.0));
        assert!(control.state().pressed && control.state().hovered);
        control.pointer_release(&at(6.0, 6.0));
        assert_eq!(clicks.get(), 1);
        // Released elsewhere, it is not clicked; a right press does nothing.
        control.pointer_press(&at(5.0, 5.0));
        control.pointer_release(&at(-100.0, 5.0));
        let right = PointerEvent { button: MouseButton::Right, ..at(5.0, 5.0) };
        control.pointer_press(&right);
        control.pointer_release(&right);
        assert_eq!(clicks.get(), 1);
        control.pointer_leave();
        assert!(!control.state().hovered);
        assert!(control.core().moves_window());
    }

    #[test]
    fn only_dots_light_up_with_their_row() {
        let control = WindowControl::new(Artwork::Close);
        control.set_group_hovered(true);
        for colored in [false, true] {
            Theme::set_current(Theme { colored_window_controls: colored, ..Theme::light() });
            assert_eq!(control.state().hovered, colored);
        }
        Theme::set_current(Theme::light());
        control.set_dark_mode(Some(true));
        assert!(control.state().dark);
    }

    /// Writes every control, in every look and at three scales, as raw
    /// premultiplied BGRA files (a little-endian width and height, then the
    /// rows) in `$DANPHE_RENDER_DIR`, for comparing with reference renders.
    #[test]
    #[ignore]
    fn write_renders() {
        let Some(directory) = std::env::var_os("DANPHE_RENDER_DIR") else { return };
        let directory = std::path::PathBuf::from(directory);
        let artworks = [
            (Artwork::Close, "close"),
            (Artwork::Minimize, "minimize"),
            (Artwork::Maximize, "maximize"),
            (Artwork::Restore, "restore"),
            (Artwork::DialogClose, "dialog-close"),
        ];
        for (artwork, name) in artworks {
            for colored in [false, true] {
                for dark in [false, true] {
                    for active in [false, true] {
                        for look in ["normal", "hovered", "pressed", "disabled"] {
                            for (scale, scale_name) in [(1.0, "1"), (1.25, "1.25"), (2.0, "2")] {
                                let state = State {
                                    artwork,
                                    colored,
                                    dark,
                                    active,
                                    enabled: look != "disabled",
                                    hovered: look == "hovered",
                                    pressed: look == "pressed",
                                };
                                let image = render(&state, scale).expect("a render");
                                let file = format!(
                                    "{name}-{}-{}-{}-{look}-{scale_name}.raw",
                                    if colored { "colored" } else { "plate" },
                                    if dark { "dark" } else { "light" },
                                    if active { "active" } else { "inactive" },
                                );
                                write_raw(&directory.join(file), &image);
                            }
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn write_raw(path: &std::path::Path, image: &sk::Image) {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(image.width() as u32).to_le_bytes());
        bytes.extend_from_slice(&(image.height() as u32).to_le_bytes());
        bytes.extend_from_slice(&bgra(image));
        std::fs::write(path, bytes).expect("a written render");
    }
}
