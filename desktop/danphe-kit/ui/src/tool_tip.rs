// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The tool tip a window shows over a view that has one, drawn in the
//! window above its content: six pixels of padding around the text, on the
//! second background with a soft shadow.

use std::rc::Rc;
use std::time::Duration;

use crate::colors::{ColorId, ColorProvider};
use crate::geometry::{PointF, RectF, SizeF};
use crate::label::Label;
use crate::painter::{Painter, theme_corners};
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc, new_view};

/// How long the pointer rests on a view before its tip shows.
pub const DELAY: Duration = Duration::from_millis(700);
const PADDING: f64 = 6.0;
/// A small spacing and a half above what it explains.
pub const GAP: f64 = 9.0;
/// The least distance from the window's edges.
pub const MARGIN: f64 = 6.0;
const SHADOW_SIGMA: f64 = 2.75;

pub(crate) struct ToolTipView {
    core: ViewCore,
    label: Rc<Label>,
}

impl ToolTipView {
    pub(crate) fn new(text: &str) -> Rc<ToolTipView> {
        let label = Label::new(text);
        let tip = new_view(|core| ToolTipView { core, label: label.clone() });
        tip.core.add_child(label.as_view());
        tip
    }

    pub(crate) fn text(&self) -> String {
        self.label.text()
    }
}

impl View for ToolTipView {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let text = self.label.size_hint();
        SizeF::new(text.width + 2.0 * PADDING, text.height + 2.0 * PADDING)
    }

    fn visual_rect(&self) -> RectF {
        let reach = Painter::shadow_reach(SHADOW_SIGMA);
        self.core.local_rect().adjusted(-reach, -reach, reach, reach)
    }

    fn layout(&self) {
        // The tip is rounded up to whole pixels: the text keeps its own
        // size, centred, so the slack goes to both sides.
        let text = self.label.size_hint();
        let bounds = self.core.local_rect();
        self.label.core().set_geometry(RectF::new(
            (bounds.width - text.width) / 2.0,
            (bounds.height - text.height) / 2.0,
            text.width,
            text.height,
        ));
    }

    fn paint(&self, painter: &mut Painter) {
        let radius = Theme::with(|theme| theme.small_radius);
        let provider = ColorProvider::current();
        let bounds = self.core.local_rect();
        painter.draw_shadow(bounds, radius, SHADOW_SIGMA, provider.get(ColorId::TOOL_TIP_SHADOW), PointF::default());
        painter.fill_rounded_rect(bounds, radius, provider.get(ColorId::TOOL_TIP_BACKGROUND), theme_corners());
    }
}

/// Where a tip of `size` goes for `rect` at `top_left` in a window `window`
/// wide: centred above it, inside the window's sides, below it when there is
/// no room above; on whole pixels.
pub(crate) fn place(size: SizeF, top_left: PointF, rect: RectF, window: SizeF) -> RectF {
    let mut x = top_left.x + (rect.width - size.width) / 2.0;
    let mut y = top_left.y - size.height - GAP;
    x = x.clamp(MARGIN, MARGIN.max(window.width - size.width - MARGIN));
    if y < MARGIN {
        y = top_left.y + rect.height + GAP;
    }
    RectF::new(x.round(), y.round(), size.width.ceil(), size.height.ceil())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cell_layout::CellLayout;
    use crate::event::MouseButton;
    use crate::header_button::HeaderButton;
    use crate::test_input::TestInput;
    use crate::view::ViewRc;
    use crate::wayland::{SurfaceEvent, SurfaceHandler};
    use crate::window::Window;
    use danphe_base::EventLoop;

    // Runs the loop for a while, as the person waits.
    fn wait(event_loop: &EventLoop, time: Duration) {
        let until = std::time::Instant::now() + time;
        while std::time::Instant::now() < until {
            event_loop.turn(Some(Duration::from_millis(20)));
        }
    }

    #[test]
    fn a_resting_pointer_shows_the_tip_and_a_press_dismisses_it() {
        let event_loop = EventLoop::new().unwrap();
        let window = Window::new();
        let row = CellLayout::row();
        let button = HeaderButton::new("", 24.0);
        button.set_glyph("stop", 16.0);
        button.core().set_tool_tip("Stop");
        row.core().add_child(button.as_view());
        window.set_content_view(row.as_view());
        window.resize(SizeF::new(200.0, 80.0));
        TestInput::layout(&window);
        let on = button.core().map_to_window(PointF::new(12.0, 12.0));
        TestInput::enter_pointer(&window, on);
        assert_eq!(TestInput::tool_tip(&window), None);
        wait(&event_loop, Duration::from_millis(400));
        assert_eq!(TestInput::tool_tip(&window), None);
        wait(&event_loop, Duration::from_millis(450));
        assert_eq!(TestInput::tool_tip(&window).as_deref(), Some("Stop"));
        // A click hides it, and it stays away while the pointer stays: the
        // press and the release where the pointer rests, as a mouse sends.
        let button_event = |pressed| SurfaceEvent::PointerButton { button: MouseButton::Left, pressed, serial: 1 };
        window.inner().surface_event(button_event(true));
        assert_eq!(TestInput::tool_tip(&window), None);
        window.inner().surface_event(button_event(false));
        wait(&event_loop, Duration::from_millis(850));
        assert_eq!(TestInput::tool_tip(&window), None);
        // Away and back, it comes again.
        TestInput::move_pointer(&window, PointF::new(150.0, 75.0));
        TestInput::move_pointer(&window, on);
        wait(&event_loop, Duration::from_millis(850));
        assert_eq!(TestInput::tool_tip(&window).as_deref(), Some("Stop"));
        TestInput::leave_pointer(&window);
        assert_eq!(TestInput::tool_tip(&window), None);
    }

    #[test]
    fn a_tip_goes_above_unless_there_is_no_room() {
        let size = SizeF::new(40.0, 20.0);
        let window = SizeF::new(400.0, 200.0);
        // Above, centred.
        let above = place(size, PointF::new(100.0, 100.0), RectF::new(0.0, 0.0, 24.0, 24.0), window);
        assert_eq!(above, RectF::new(92.0, 71.0, 40.0, 20.0));
        // Below near the top, and kept inside the sides.
        let below = place(size, PointF::new(380.0, 10.0), RectF::new(0.0, 0.0, 24.0, 24.0), window);
        assert_eq!(below, RectF::new(354.0, 43.0, 40.0, 20.0));
    }
}
