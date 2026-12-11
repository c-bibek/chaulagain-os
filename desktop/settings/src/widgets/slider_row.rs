// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A slider whose visible track, not its handle's travel, spans its place in
//! a row, and the labelled slider row for a list card, with optional end
//! icons, captions under the track's ends, or a level meter in place of the
//! slider.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::i18n::trc;
use danphe_base::timer::Timer;
use danphe_ui::colors::{ColorId, ColorRecipe, color};
use danphe_ui::painter::{Painter, RoundedShape, theme_corners};
use danphe_ui::text::Elide;
use danphe_ui::view::LayoutHints;
use danphe_ui::{Color, Icon, Label, RectF, SizeF, Slider, Theme, View, ViewCore, new_view};

use super::list_row::ListRow;
use crate::metrics;

// The slider handle, and how far it overhangs the visible track's ends.
const HANDLE: f64 = 22.0;
const TRACK: f64 = 4.0;
const TRACK_INSET: f64 = (HANDLE - TRACK) / 2.0;
const METER_SEGMENTS: i32 = 15;
const METER_DOT: f64 = 8.0;
const TICK_HEIGHT: f64 = 6.0;
const CAPTION_PIXEL_SIZE: f64 = 11.0;

fn tick_shape() -> RoundedShape {
    RoundedShape::new(0.0, 0.0, theme_corners())
}

/// Captions under a slider, flush with the two ends of its track, each under
/// a tick. A caption longer than "Left" or "Right" keeps its tick where
/// theirs sits.
struct SliderCaptions {
    core: ViewCore,
    left: Rc<Label>,
    right: Rc<Label>,
    left_reference: Rc<Label>,
    right_reference: Rc<Label>,
}

impl SliderCaptions {
    fn new() -> Rc<SliderCaptions> {
        let make = |text: &str| {
            let label = Label::new(text);
            label.set_font_size(CAPTION_PIXEL_SIZE);
            // Sized to their text, which rounding must not cut.
            label.set_elide(Elide::None);
            label
        };
        let left = make("");
        let right = make("");
        let left_reference = make(&trc("balance", "Left"));
        let right_reference = make(&trc("balance", "Right"));
        left_reference.core().set_visible(false);
        right_reference.core().set_visible(false);
        let captions = new_view(|core| SliderCaptions {
            core,
            left: left.clone(),
            right: right.clone(),
            left_reference: left_reference.clone(),
            right_reference: right_reference.clone(),
        });
        for label in [left, right, left_reference, right_reference] {
            captions.core.add_child(label);
        }
        captions
    }

    fn set_texts(&self, left: &str, right: &str) {
        self.left.set_text(left);
        self.right.set_text(right);
        self.core.set_visible(!left.is_empty() || !right.is_empty());
        self.core.request_layout();
    }
}

impl View for SliderCaptions {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, TICK_HEIGHT + metrics::XXS + self.left.size_hint().height)
    }

    fn layout(&self) {
        let disabled = ColorRecipe::from(Theme::with(|theme| theme.disabled_text));
        self.left.set_color(Some(disabled));
        self.right.set_color(Some(disabled));
        let left = self.left.size_hint();
        let right = self.right.size_hint();
        let top = TICK_HEIGHT + metrics::XXS;
        self.left.core().set_geometry(RectF::new(0.0, top, left.width, left.height));
        self.right
            .core()
            .set_geometry(RectF::new((self.core.geometry().width - right.width).round(), top, right.width, right.height));
    }

    fn paint(&self, painter: &mut Painter) {
        let tick = color(ColorId::SLIDER_TICK_MARK);
        let width = self.core.geometry().width;
        if !self.left.text().is_empty() {
            let span = self.left.size_hint().width.min(self.left_reference.size_hint().width);
            painter.draw_rounded_rect(
                RectF::new(((span - 1.0) / 2.0).round(), 0.0, 1.0, TICK_HEIGHT),
                tick_shape(),
                tick,
                0.0,
                Color::TRANSPARENT,
            );
        }
        if !self.right.text().is_empty() {
            let span = self.right.size_hint().width.min(self.right_reference.size_hint().width);
            let x = ((width - span).round() + (span - 1.0) / 2.0).round();
            painter.draw_rounded_rect(RectF::new(x, 0.0, 1.0, TICK_HEIGHT), tick_shape(), tick, 0.0, Color::TRANSPARENT);
        }
    }
}

/// Fifteen dots on the track's span, lit up to the level.
struct LevelMeter {
    core: ViewCore,
    level: Cell<f64>,
}

impl LevelMeter {
    fn new() -> Rc<LevelMeter> {
        new_view(|core| LevelMeter { core, level: Cell::new(-1.0) })
    }

    fn set_level(&self, level: f64) {
        self.level.set(level);
        self.core.request_paint();
    }
}

impl View for LevelMeter {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, METER_DOT)
    }

    fn paint(&self, painter: &mut Painter) {
        let (highlight, disabled) = Theme::with(|theme| (theme.highlight, theme.disabled_text));
        let lit = (self.level.get().max(0.0) * METER_SEGMENTS as f64).round() as i32;
        let geometry = self.core.geometry();
        let spacing = (geometry.width - METER_SEGMENTS as f64 * METER_DOT) / (METER_SEGMENTS - 1) as f64;
        let y = (geometry.height - METER_DOT) / 2.0;
        for i in 0..METER_SEGMENTS {
            let dot = RectF::new(i as f64 * (METER_DOT + spacing), y, METER_DOT, METER_DOT);
            let fill = if i < lit { highlight } else { disabled.with_alpha(0.3) };
            painter.draw_smooth_rectangle(dot, METER_DOT / 2.0, fill, 0.0, Color::TRANSPARENT);
        }
    }
}

/// The controls span half the row, the column other pages give their
/// controls: the icons' outer edges, a bare slider's track, the meter's dots
/// and the captions all meet its ends.
struct SliderControls {
    core: ViewCore,
    left_icon: Rc<Icon>,
    right_icon: Rc<Icon>,
    slider: Rc<Slider>,
    meter: Rc<LevelMeter>,
    captions: Rc<SliderCaptions>,
}

impl SliderControls {
    fn new() -> Rc<SliderControls> {
        let left_icon = Icon::new("", 16.0);
        let right_icon = Icon::new("", 16.0);
        let slider = Slider::new();
        let meter = LevelMeter::new();
        let captions = SliderCaptions::new();
        left_icon.core().set_visible(false);
        right_icon.core().set_visible(false);
        meter.core().set_visible(false);
        captions.core().set_visible(false);
        let controls = new_view(|core| SliderControls {
            core,
            left_icon: left_icon.clone(),
            right_icon: right_icon.clone(),
            slider: slider.clone(),
            meter: meter.clone(),
            captions: captions.clone(),
        });
        controls.core.add_child(left_icon);
        controls.core.add_child(right_icon);
        controls.core.add_child(slider);
        controls.core.add_child(meter);
        controls.core.add_child(captions);
        controls
    }

    fn set_icons(&self, left: &str, right: &str) {
        self.left_icon.core().set_visible(!left.is_empty());
        self.right_icon.core().set_visible(!right.is_empty());
        self.left_icon.set_icon_name(left);
        self.right_icon.set_icon_name(right);
        self.core.request_layout();
    }

    fn set_meter_level(&self, level: f64) {
        self.meter.set_level(level);
        self.meter.core().set_visible(level >= 0.0);
        self.slider.core().set_visible(level < 0.0);
    }

    // The captions make the row too tall for the plain row padding to look even.
    fn vertical_margin(&self) -> f64 {
        if self.captions.core().is_visible() { metrics::M } else { 0.0 }
    }

    fn slider_height(&self) -> f64 {
        self.slider.size_hint().height
    }
}

impl View for SliderControls {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let mut height = self.vertical_margin() * 2.0 + self.slider_height();
        if self.captions.core().is_visible() {
            height += self.captions.size_hint().height;
        }
        SizeF::new(0.0, height)
    }

    fn layout(&self) {
        let width = self.core.geometry().width;
        let top = self.vertical_margin();
        let height = self.slider_height();
        let icon_size = 16.0;
        let icon_y = top + (height - icon_size) / 2.0;
        // The speaker glyphs start 1px inside their box but end at its edge.
        self.left_icon.core().set_geometry(RectF::new(-1.0, icon_y, icon_size, icon_size));
        self.right_icon.core().set_geometry(RectF::new(width - icon_size, icon_y, icon_size, icon_size));
        let left = if self.left_icon.core().is_visible() { -1.0 + icon_size + metrics::S } else { 0.0 };
        let right = if self.right_icon.core().is_visible() { width - icon_size - metrics::S } else { width };
        // The handle overhangs the track's ends.
        self.slider.core().set_geometry(RectF::new(left - TRACK_INSET, top, right - left + 2.0 * TRACK_INSET, height));
        self.meter.core().set_geometry(RectF::new(0.0, top, width, height));
        if self.captions.core().is_visible() {
            self.captions.core().set_geometry(RectF::new(0.0, top + height, width, self.captions.size_hint().height));
        }
    }
}

/// A slider whose visible track spans its place in a row, as on the Sound
/// page: the track ends where switches and combo boxes do, and the handle
/// overhangs those ends.
pub struct RowSlider {
    core: ViewCore,
    slider: Rc<Slider>,
}

impl RowSlider {
    pub fn new() -> Rc<RowSlider> {
        let slider = Slider::new();
        let row_slider = new_view(|core| RowSlider { core, slider: slider.clone() });
        row_slider.core.add_child(slider);
        row_slider.core.set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        row_slider
    }

    pub fn slider(&self) -> &Rc<Slider> {
        &self.slider
    }
}

impl View for RowSlider {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let slider = self.slider.size_hint();
        SizeF::new(slider.width - 2.0 * TRACK_INSET, slider.height)
    }

    fn layout(&self) {
        let geometry = self.core.geometry();
        self.slider.core().set_geometry(RectF::new(-TRACK_INSET, 0.0, geometry.width + 2.0 * TRACK_INSET, geometry.height));
    }
}

/// A labelled slider row for a list card.
pub struct SliderRow {
    row: Rc<ListRow>,
    controls: Rc<SliderControls>,
    settle: Timer,
    settling: Cell<bool>,
    value: Cell<f64>,
    on_moved: RefCell<Option<Rc<dyn Fn(f64)>>>,
    on_pressed_changed: RefCell<Option<Rc<dyn Fn()>>>,
}

impl SliderRow {
    pub fn new(text: &str) -> Rc<SliderRow> {
        let row = ListRow::new(text);
        row.set_interactive(false);
        row.set_minimum_row_height(metrics::CONTROL_ROW_HEIGHT);
        let controls = SliderControls::new();
        row.add_content(controls.clone());
        let settle = Timer::new();
        settle.set_single_shot(true);
        let slider_row = Rc::new_cyclic(|this: &Weak<SliderRow>| {
            let weak = this.clone();
            settle.set_on_timeout(move || {
                let Some(row) = weak.upgrade() else { return };
                row.settling.set(false);
                if !row.is_pressed() {
                    row.controls.slider.set_value(row.value.get());
                }
            });
            SliderRow {
                row: row.clone(),
                controls: controls.clone(),
                settle,
                settling: Cell::new(false),
                value: Cell::new(0.0),
                on_moved: RefCell::new(None),
                on_pressed_changed: RefCell::new(None),
            }
        });
        let weak = Rc::downgrade(&slider_row);
        controls.slider.set_on_moved(move |value| {
            let Some(row) = weak.upgrade() else { return };
            row.settling.set(true);
            row.settle.start_with(Duration::from_millis(300));
            let handler = row.on_moved.borrow().clone();
            if let Some(handler) = handler {
                handler(value);
            }
        });
        let weak = Rc::downgrade(&slider_row);
        controls.slider.set_on_pressed_changed(move || {
            let Some(row) = weak.upgrade() else { return };
            // Released, the handle takes the setting's value unless a change is going out.
            if !row.is_pressed() && !row.settling.get() {
                row.controls.slider.set_value(row.value.get());
            }
            let handler = row.on_pressed_changed.borrow().clone();
            if let Some(handler) = handler {
                handler();
            }
        });
        let weak_controls = Rc::downgrade(&controls);
        let weak_row = Rc::downgrade(&row);
        row.set_layout_hook(move || {
            let (Some(controls), Some(row)) = (weak_controls.upgrade(), weak_row.upgrade()) else { return };
            // Half the row's content width.
            let width = ((row.core().geometry().width - 2.0 * metrics::CARD_HORIZONTAL_PADDING) / 2.0).round();
            if controls.core().layout_hints().preferred_width != width {
                controls.core().set_layout_hints(LayoutHints { preferred_width: width, ..LayoutHints::default() });
            }
        });
        slider_row
    }

    /// The row to add to a card.
    pub fn row(&self) -> &Rc<ListRow> {
        &self.row
    }

    pub fn is_pressed(&self) -> bool {
        self.controls.slider.is_pressed()
    }

    pub fn set_range(&self, from: f64, to: f64) {
        self.controls.slider.set_range(from, to);
        self.controls.slider.set_value(self.value.get());
    }

    /// Snaps to the step on release.
    pub fn set_step_size(&self, step: f64) {
        self.controls.slider.set_step_size(step);
        self.row.core().request_layout();
    }

    /// Ticks under the track, a taller slider, and snapping while dragged.
    pub fn set_stepped(&self, stepped: bool) {
        self.controls.slider.set_stepped(stepped);
        self.row.core().request_layout();
    }

    /// The value the setting has. A drag in progress, and the 300 ms after
    /// the last move while the change goes out, keep the handle where the
    /// user put it.
    pub fn set_value(&self, value: f64) {
        self.value.set(value);
        if !self.settling.get() && !self.is_pressed() {
            self.controls.slider.set_value(value);
        }
    }

    pub fn value(&self) -> f64 {
        self.controls.slider.value()
    }

    pub fn set_slider_enabled(&self, enabled: bool) {
        self.controls.slider.core().set_enabled(enabled);
    }

    /// Captions flush with the two ends of the track, each under a tick.
    pub fn set_captions(&self, left: &str, right: &str) {
        self.controls.captions.set_texts(left, right);
        // Centres the label on the slider rather than on the slider and its captions.
        let visible = self.controls.captions.core().is_visible();
        self.row.set_label_bottom_margin(if visible { self.controls.captions.size_hint().height } else { 0.0 });
    }

    /// Toolkit glyphs at the two ends, inside the same span as a bare slider.
    pub fn set_icons(&self, left: &str, right: &str) {
        self.controls.set_icons(left, right);
    }

    /// 0 to 1 shows a level meter in place of the slider, on the same track;
    /// negative shows the slider.
    pub fn set_meter_level(&self, level: f64) {
        self.controls.set_meter_level(level);
    }

    pub fn slider(&self) -> &Rc<Slider> {
        &self.controls.slider
    }

    pub fn set_on_moved(&self, handler: impl Fn(f64) + 'static) {
        *self.on_moved.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_pressed_changed(&self, handler: impl Fn() + 'static) {
        *self.on_pressed_changed.borrow_mut() = Some(Rc::new(handler));
    }
}
