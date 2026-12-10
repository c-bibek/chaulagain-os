// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A scrolling list of rows of one height. Only the rows in sight have
//! views: they are made by the create handler, filled by the bind handler,
//! and reused for other rows as the list scrolls. The list is a
//! [`ScrollView`] (see [`ListView::view`]); it derefs to it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Deref;
use std::rc::{Rc, Weak};

use danphe_base::Subscription;

use crate::geometry::{Margins, PointF, RectF, SizeF};
use crate::scroll_view::ScrollView;
use crate::view::{View, ViewCore, ViewRc, new_view};

// The scrolled content: as tall as all rows, holding only those in sight.
struct Rows {
    core: ViewCore,
    list: Weak<ListView>,
}

impl View for Rows {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, self.height_for_width(0.0))
    }

    fn height_for_width(&self, _width: f64) -> f64 {
        let Some(list) = self.list.upgrade() else { return 0.0 };
        let rows = list.row_count.get() as f64;
        let spacing = if list.row_count.get() > 1 { list.spacing.get() * (rows - 1.0) } else { 0.0 };
        list.margins.get().vertical() + rows * list.row_height.get() + spacing
    }

    fn layout(&self) {
        let Some(list) = self.list.upgrade() else { return };
        let items: Vec<(usize, Rc<dyn View>)> = list.items.borrow().iter().map(|(row, item)| (*row, item.clone())).collect();
        for (row, item) in items {
            item.core().set_geometry(list.row_rect(row));
        }
    }
}

type CreateItem = Rc<dyn Fn() -> Rc<dyn View>>;
type BindItem = Rc<dyn Fn(&Rc<dyn View>, usize)>;

pub struct ListView {
    scroll: Rc<ScrollView>,
    rows: Rc<Rows>,
    create_item: RefCell<Option<CreateItem>>,
    bind_item: RefCell<Option<BindItem>>,
    row_count: Cell<usize>,
    row_height: Cell<f64>,
    spacing: Cell<f64>,
    margins: Cell<Margins>,
    items: RefCell<HashMap<usize, Rc<dyn View>>>,
    spare: RefCell<Vec<Rc<dyn View>>>,
    _scrolled: RefCell<Option<Subscription>>,
}

impl ListView {
    pub fn new() -> Rc<ListView> {
        let scroll = ScrollView::new();
        let list = Rc::new_cyclic(|this: &Weak<ListView>| {
            let rows = new_view(|core| Rows { core, list: this.clone() });
            ListView {
                scroll: scroll.clone(),
                rows,
                create_item: RefCell::new(None),
                bind_item: RefCell::new(None),
                row_count: Cell::new(0),
                row_height: Cell::new(32.0),
                spacing: Cell::new(0.0),
                margins: Cell::new(Margins::default()),
                items: RefCell::new(HashMap::new()),
                spare: RefCell::new(Vec::new()),
                _scrolled: RefCell::new(None),
            }
        });
        scroll.set_content_view(list.rows.as_view());
        let weak = Rc::downgrade(&list);
        let subscription = scroll.scrolled().connect(move |_| {
            if let Some(list) = weak.upgrade() {
                list.update_items(false);
            }
        });
        *list._scrolled.borrow_mut() = Some(subscription);
        list
    }

    /// The scroll view to place in a window.
    pub fn view(&self) -> Rc<dyn View> {
        self.scroll.as_view()
    }

    pub fn scroll_view(&self) -> &Rc<ScrollView> {
        &self.scroll
    }

    /// Makes a row's view.
    pub fn set_create_item(&self, create: impl Fn() -> Rc<dyn View> + 'static) {
        *self.create_item.borrow_mut() = Some(Rc::new(create));
    }

    /// Fills a row's view with the row's data.
    pub fn set_bind_item(&self, bind: impl Fn(&Rc<dyn View>, usize) + 'static) {
        *self.bind_item.borrow_mut() = Some(Rc::new(bind));
    }

    pub fn set_row_count(&self, count: usize) {
        self.row_count.set(count);
        self.rows.core.request_layout();
        self.update_items(true);
    }

    pub fn row_count(&self) -> usize {
        self.row_count.get()
    }

    /// Keeps the row at the top where it is.
    pub fn set_row_height(&self, height: f64) {
        if height == self.row_height.get() {
            return;
        }
        // The row at the top stays there, as far into it as before.
        let pitch = self.row_height.get() + self.spacing.get();
        let margins = self.margins.get();
        let position = self.scroll.scroll_position();
        let top = if pitch > 0.0 { (position.y - margins.top).max(0.0) / pitch } else { 0.0 };
        self.row_height.set(height);
        self.rows.core.request_layout();
        // The content's new height, before the position is set within it.
        View::layout(&*self.scroll);
        if top > 0.0 {
            let position = self.scroll.scroll_position();
            self.scroll.set_scroll_position(PointF::new(position.x, margins.top + top * (height + self.spacing.get())));
        }
    }

    pub fn row_height(&self) -> f64 {
        self.row_height.get()
    }

    pub fn set_spacing(&self, spacing: f64) {
        if self.spacing.replace(spacing) != spacing {
            self.rows.core.request_layout();
        }
    }

    /// Around the rows, inside the scrolled content.
    pub fn set_margins(&self, margins: Margins) {
        if self.margins.replace(margins) != margins {
            self.rows.core.request_layout();
        }
    }

    /// Binds the rows in sight again, after their data changed.
    pub fn reload(&self) {
        self.update_items(true);
    }

    /// The view showing the row, while it is in sight.
    pub fn item_for_row(&self, row: usize) -> Option<Rc<dyn View>> {
        self.items.borrow().get(&row).cloned()
    }

    pub fn row_rect(&self, row: usize) -> RectF {
        let margins = self.margins.get();
        let width = (self.scroll.content_size().width - margins.horizontal()).max(0.0);
        RectF::new(
            margins.left,
            margins.top + row as f64 * (self.row_height.get() + self.spacing.get()),
            width,
            self.row_height.get(),
        )
    }

    pub fn scroll_to_row(&self, row: usize) {
        if row < self.row_count.get() {
            let margins = self.margins.get();
            self.scroll.ensure_visible(self.row_rect(row).adjusted(0.0, -margins.top, 0.0, margins.bottom));
        }
    }

    fn update_items(&self, rebind: bool) {
        let Some(create) = self.create_item.borrow().clone() else { return };
        let bind = self.bind_item.borrow().clone();

        // The rows in sight, with the overscroll of a rubber band taken as
        // the edge.
        let pitch = self.row_height.get() + self.spacing.get();
        let margins = self.margins.get();
        let position = self.scroll.scroll_position();
        let height = self.scroll.core().geometry().height;
        let top = (position.y - margins.top).max(0.0);
        let bottom = (position.y + height - margins.top).max(0.0);
        let count = self.row_count.get();
        let (mut first, mut last) = (0, 0);
        if count > 0 && pitch > 0.0 {
            first = count.min((top / pitch).floor() as usize);
            last = count.min((bottom / pitch).ceil() as usize);
        }

        {
            let mut items = self.items.borrow_mut();
            let mut spare = self.spare.borrow_mut();
            let gone: Vec<usize> = items.keys().copied().filter(|&row| row < first || row >= last).collect();
            for row in gone {
                if let Some(item) = items.remove(&row) {
                    item.core().set_visible(false);
                    spare.push(item);
                }
            }
        }

        for row in first..last {
            let existing = self.item_for_row(row);
            let fresh = existing.is_none();
            let item = match existing {
                Some(item) => item,
                None => {
                    let reused = self.spare.borrow_mut().pop();
                    let item = match reused {
                        Some(item) => {
                            item.core().set_visible(true);
                            item
                        }
                        None => {
                            let item = create();
                            self.rows.core.add_child(item.clone());
                            item
                        }
                    };
                    self.items.borrow_mut().insert(row, item.clone());
                    item.core().set_geometry(self.row_rect(row));
                    item
                }
            };
            if fresh || rebind {
                if let Some(bind) = &bind {
                    bind(&item, row);
                }
            }
        }
    }
}

impl Deref for ListView {
    type Target = ScrollView;

    fn deref(&self) -> &ScrollView {
        &self.scroll
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::label::Label;
    use crate::test_input::TestInput;
    use crate::view::downcast;
    use crate::window::Window;

    fn shown(list: &Rc<ListView>) -> Window {
        let window = Window::new();
        window.resize(SizeF::new(200.0, 100.0));
        window.set_content_view(list.view());
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::layout(&window);
        window
    }

    // ScrollTest.ListViewMakesOnlyRowsInSight
    #[test]
    fn makes_only_rows_in_sight() {
        let list = ListView::new();
        let created = Rc::new(Cell::new(0));
        let bound = Rc::new(RefCell::new(BTreeSet::new()));
        let count = created.clone();
        list.set_create_item(move || {
            count.set(count.get() + 1);
            Label::new("").as_view()
        });
        let into = bound.clone();
        list.set_bind_item(move |item, row| {
            downcast::<Label>(item).unwrap().set_text(&format!("Row {row}"));
            into.borrow_mut().insert(row);
        });
        list.set_row_height(20.0);
        list.set_row_count(1000);
        let window = shown(&list);

        assert_eq!(created.get(), 5);
        assert_eq!(list.content_size().height, 20000.0);
        assert!(list.item_for_row(4).is_some());
        assert!(list.item_for_row(5).is_none());

        list.set_scroll_position(PointF::new(0.0, 510.0));
        TestInput::layout(&window);
        // Rows 25 to 30 show, part of the first and last; the views are
        // reused.
        assert_eq!(created.get(), 6);
        assert!(list.item_for_row(25).is_some());
        assert!(list.item_for_row(30).is_some());
        assert!(list.item_for_row(24).is_none());
        let row30 = list.item_for_row(30).unwrap();
        assert_eq!(downcast::<Label>(&row30).unwrap().text(), "Row 30");
        assert_eq!(row30.core().map_to_window(PointF::default()).y, 30.0 * 20.0 - 510.0);

        list.scroll_to_row(999);
        TestInput::layout(&window);
        assert_eq!(list.scroll_position().y, 20000.0 - 100.0);
        assert!(bound.borrow().contains(&999));
    }

    // ScrollTest.ListViewKeepsTheTopRowWhenRowsChangeHeight
    #[test]
    fn keeps_the_top_row_when_rows_change_height() {
        let list = ListView::new();
        list.set_create_item(|| Label::new("").as_view());
        list.set_bind_item(|_, _| {});
        list.set_row_height(20.0);
        list.set_spacing(2.0);
        list.set_margins(Margins::new(0.0, 6.0, 0.0, 0.0));
        list.set_row_count(1000);
        let window = shown(&list);
        // Row 30, 5 into it.
        list.set_scroll_position(PointF::new(0.0, 6.0 + 30.0 * 22.0 + 5.0));
        list.set_row_height(40.0);
        assert_eq!(list.scroll_position().y, 6.0 + (30.0 + 5.0 / 22.0) * 42.0);
        TestInput::layout(&window);
        assert!(list.item_for_row(30).is_some());
        assert!(list.item_for_row(29).is_none());
    }

    /// A row that tracks hover.
    struct HoverRow {
        core: ViewCore,
    }

    impl View for HoverRow {
        fn core(&self) -> &ViewCore {
            &self.core
        }
        fn accepts_pointer(&self) -> bool {
            true
        }
    }

    // ScrollTest.RecycledListRowIsNotHovered: a reused row view loses its
    // hover before it shows another row.
    #[test]
    fn a_recycled_row_is_not_hovered() {
        let list = ListView::new();
        let bound: Rc<RefCell<HashMap<*const (), usize>>> = Rc::new(RefCell::new(HashMap::new()));
        list.set_create_item(|| {
            let row = new_view(|core| HoverRow { core });
            row.core().set_tracks_hover(true);
            row.as_view()
        });
        let into = bound.clone();
        list.set_bind_item(move |item, row| {
            into.borrow_mut().insert(Rc::as_ptr(item) as *const (), row);
        });
        list.set_row_height(20.0);
        list.set_row_count(1000);
        let window = shown(&list);
        TestInput::move_pointer(&window, PointF::new(50.0, 10.0));
        let first = list.item_for_row(0).unwrap();
        assert!(first.core().is_hovered());
        let mut reused = 0;
        for step in 1..12 {
            list.set_scroll_position(PointF::new(0.0, f64::from(step) * 23.0));
            TestInput::layout(&window);
            crate::animation::run_frame(&window, 1_000_000_000 + step as u64 * 16_666_667);
            let row = bound.borrow().get(&(Rc::as_ptr(&first) as *const ())).copied();
            if first.core().is_visible() && row != Some(0) {
                reused += 1;
                assert!(!first.core().is_hovered());
            }
        }
        assert!(list.scroll_position().y > 200.0);
        assert!(reused > 0);
    }
}
