// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The applications' pill search field: a search glyph before the text, a
//! clear button after it while there is text, and the focus border and
//! ring. It is a [`TextField`] on a pill: the field fills it, frameless,
//! and everything a field does is reached through it (it derefs to it).

use std::cell::Cell;
use std::ops::Deref;
use std::rc::{Rc, Weak};

use crate::colors::{ColorId, ColorProvider, ColorRecipe};
use crate::event::PointerEvent;
use crate::geometry::{Color, RectF, SizeF};
use crate::icon::Icon;
use crate::painter::{Corners, Painter, RoundedShape};
use crate::text_field::TextField;
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc, new_view};

const GLYPH_SIZE: f64 = 14.0;
const FOCUS_RING: f64 = 2.0;

// A press area over the clear glyph: it takes the press, and the click
// clears.
struct ClearButton {
    core: ViewCore,
    glyph: Rc<Icon>,
    field: Weak<TextField>,
    pressed: Cell<bool>,
}

impl View for ClearButton {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        self.glyph.core().set_geometry(self.core.local_rect());
    }

    fn pointer_press(&self, _event: &PointerEvent) {
        self.pressed.set(true);
    }

    fn pointer_release(&self, event: &PointerEvent) {
        let clicked = self.pressed.replace(false) && self.core.local_rect().contains(event.position);
        if clicked {
            if let Some(field) = self.field.upgrade() {
                field.set_text("");
            }
        }
    }
}

pub struct SearchField {
    core: ViewCore,
    field: Rc<TextField>,
    fill: Cell<Option<ColorRecipe>>,
    inset: Cell<f64>,
    gap: Cell<f64>,
    hit_margin: Cell<f64>,
    search: Rc<Icon>,
    clear_button: Rc<ClearButton>,
    clear_glyph: Rc<Icon>,
}

impl SearchField {
    pub fn new(placeholder: &str) -> Rc<SearchField> {
        let field = TextField::new("");
        field.set_placeholder(placeholder);
        field.set_frame_visible(false);
        let search = Icon::new("search", GLYPH_SIZE);
        let clear_glyph = Icon::new("clear", GLYPH_SIZE);
        let clear = new_view(|core| ClearButton {
            core,
            glyph: clear_glyph.clone(),
            field: Rc::downgrade(&field),
            pressed: Cell::new(false),
        });
        clear.core.add_child(clear_glyph.as_view());
        clear.core.set_visible(false);
        let search_field = new_view(|core| SearchField {
            core,
            field: field.clone(),
            fill: Cell::new(None),
            inset: Cell::new(12.0),
            gap: Cell::new(8.0),
            hit_margin: Cell::new(7.0),
            search: search.clone(),
            clear_button: clear.clone(),
            clear_glyph,
        });
        search_field.core.add_child(field.as_view());
        search_field.core.add_child(search.as_view());
        search_field.core.add_child(clear.as_view());
        let weak = Rc::downgrade(&search_field);
        field.set_own_text_changed(move || {
            if let Some(search_field) = weak.upgrade() {
                search_field.clear_button.core.set_visible(!search_field.field.is_empty());
                search_field.update_margins();
            }
        });
        search_field.update_margins();
        search_field
    }

    /// The field inside, which takes the focus and the text.
    pub fn field(&self) -> &Rc<TextField> {
        &self.field
    }

    /// The pill's colour; the theme's second background unless set.
    pub fn set_fill(&self, fill: Option<ColorRecipe>) {
        self.fill.set(fill);
        self.core.request_paint();
    }

    /// The glyphs' distance from the ends, the gap between a glyph and the
    /// text, and how far the clear button's hit area reaches past its
    /// glyph: 12, 8 and 7 unless set.
    pub fn set_icon_metrics(&self, inset: f64, gap: f64, hit_margin: f64) {
        if inset == self.inset.get() && gap == self.gap.get() && hit_margin == self.hit_margin.get() {
            return;
        }
        self.inset.set(inset);
        self.gap.set(gap);
        self.hit_margin.set(hit_margin);
        self.update_margins();
        self.core.request_layout();
    }

    /// The search and clear glyphs in this colour; the theme's text unless
    /// set.
    pub fn set_glyph_color(&self, color: Option<ColorRecipe>) {
        self.search.set_color(color);
        self.clear_glyph.set_color(color);
    }

    pub fn has_focus(&self) -> bool {
        self.field.core().has_focus()
    }

    fn update_margins(&self) {
        let inset = self.inset.get();
        let glyph_end = inset + GLYPH_SIZE + self.gap.get();
        self.field.set_text_margins(glyph_end, if self.field.is_empty() { inset } else { glyph_end });
    }
}

impl Deref for SearchField {
    type Target = TextField;

    fn deref(&self) -> &TextField {
        &self.field
    }
}

impl View for SearchField {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        self.field.size_hint()
    }

    fn visual_rect(&self) -> RectF {
        self.core.local_rect().adjusted(-FOCUS_RING, -FOCUS_RING, FOCUS_RING, FOCUS_RING)
    }

    fn layout(&self) {
        let bounds = self.core.local_rect();
        self.field.core().set_geometry(bounds);
        let top = (bounds.height - GLYPH_SIZE) / 2.0;
        let (inset, hit) = (self.inset.get(), self.hit_margin.get());
        self.search.core().set_geometry(RectF::new(inset, top, GLYPH_SIZE, GLYPH_SIZE));
        self.clear_button.core.set_geometry(RectF::new(
            bounds.width - inset - GLYPH_SIZE - hit,
            top - hit,
            GLYPH_SIZE + 2.0 * hit,
            GLYPH_SIZE + 2.0 * hit,
        ));
    }

    fn paint(&self, painter: &mut Painter) {
        let theme = Theme::current();
        let bounds = self.core.local_rect();
        let fill = self.fill.get().map_or(theme.second_background, ColorRecipe::resolve);
        let radius = bounds.height / 2.0;
        let focused = self.has_focus();
        painter.draw_rounded_rect(
            bounds,
            RoundedShape::new(radius, 0.0, Corners::Circular),
            fill,
            1.0,
            if focused { theme.highlight } else { fill },
        );
        if focused {
            painter.draw_rounded_rect(
                bounds.adjusted(-FOCUS_RING, -FOCUS_RING, FOCUS_RING, FOCUS_RING),
                RoundedShape::new(radius, -FOCUS_RING, Corners::Circular),
                Color::TRANSPARENT,
                2.0,
                ColorProvider::current().get(ColorId::TEXT_FIELD_FOCUS_RING),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use crate::event::MouseButton;
    use crate::geometry::PointF;
    use crate::layout::BoxLayout;
    use crate::test_input::TestInput;
    use crate::view::LayoutHints;
    use crate::window::Window;

    fn hosted(field: &Rc<SearchField>) -> Window {
        field.core().set_layout_hints(LayoutHints {
            preferred_width: 220.0,
            preferred_height: 30.0,
            ..LayoutHints::default()
        });
        let column = BoxLayout::column();
        column.core().add_child(field.as_view());
        let window = Window::new();
        window.resize(SizeF::new(300.0, 60.0));
        window.set_content_view(column.as_view());
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::layout(&window);
        window
    }

    // TextFieldTest.SearchFieldClears
    #[test]
    fn clears() {
        let field = SearchField::new("Search");
        let window = hosted(&field);
        TestInput::set_keyboard_focus(&window, true);
        let bounds = field.core().geometry();
        TestInput::click(&window, PointF::new(bounds.x + 100.0, bounds.y + 15.0), MouseButton::Left);
        assert!(field.has_focus());
        TestInput::type_text(&window, "abc");
        TestInput::layout(&window);
        let changed = Rc::new(RefCell::new(String::new()));
        let (into, reader) = (changed.clone(), Rc::downgrade(&field));
        field.set_on_text_changed(move || *into.borrow_mut() = reader.upgrade().unwrap().text() + "!");
        // The clear glyph is 14 wide, 12 from the end; its hit area reaches 7
        // past it.
        TestInput::click(&window, PointF::new(bounds.right() - 12.0 - 14.0 - 5.0, bounds.y + 15.0), MouseButton::Left);
        assert_eq!(field.text(), "");
        assert_eq!(*changed.borrow(), "!");
        // Gone without text: a click there lands in the field.
        TestInput::type_text(&window, "x");
        assert_eq!(field.text(), "x");
    }

    // TextFieldTest.SearchFieldGlyphColour
    #[test]
    fn glyph_colour() {
        let field = SearchField::new("");
        let window = hosted(&field);
        let bounds = field.core().geometry();
        let darkest_glyph = || {
            let image = TestInput::grab(&window, 1.0);
            let pixmap = image.peek_pixels().unwrap();
            let mut value = 255;
            for y in bounds.y as i32..bounds.bottom() as i32 {
                for x in (bounds.x + 12.0) as i32..(bounds.x + 26.0) as i32 {
                    value = value.min(i32::from(pixmap.get_color((x, y)).g()));
                }
            }
            value
        };
        let theme = Theme::current();
        assert!((darkest_glyph() - i32::from(theme.text.g)).abs() <= 40);
        field.set_glyph_color(Some(theme.disabled_text.into()));
        assert!(darkest_glyph() >= i32::from(theme.disabled_text.g) - 2);
        field.set_glyph_color(None);
        assert!((darkest_glyph() - i32::from(theme.text.g)).abs() <= 40);
    }

    #[test]
    fn the_text_keeps_clear_of_the_glyphs() {
        let field = SearchField::new("Search");
        assert!(!field.clear_button.core.is_visible());
        field.set_text("abc");
        assert!(field.clear_button.core.is_visible());
        field.set_icon_metrics(10.0, 6.0, 4.0);
        field.core().set_geometry(RectF::new(0.0, 0.0, 200.0, 30.0));
        field.layout();
        assert_eq!(field.clear_button.core.geometry(), RectF::new(200.0 - 10.0 - 14.0 - 4.0, 8.0 - 4.0, 22.0, 22.0));
        field.clear();
        assert!(!field.clear_button.core.is_visible());
    }
}
