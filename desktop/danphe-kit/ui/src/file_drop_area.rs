// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Takes files dropped from other programs (text/uri-list). Its children
//! fill it; a child that takes the drag itself keeps it. The URLs are read
//! when the drag enters, so the drop is refused when none of them is wanted.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::drag::{ASK_ACTION, COPY_ACTION, DragEvent, DropOffer, MOVE_ACTION, NO_ACTION};
use crate::view::{View, ViewCore, new_view};

const URI_LIST: &str = "text/uri-list";

pub struct FileDropArea {
    core: ViewCore,
    this: RefCell<Weak<FileDropArea>>,
    filter: RefCell<Option<Rc<dyn Fn(&str) -> bool>>>,
    on_dropped: RefCell<Option<Rc<dyn Fn(&[String])>>>,
    on_contains_drag_changed: RefCell<Option<Rc<dyn Fn()>>>,
    action: Cell<u32>,
    contains_drag: Cell<bool>,
    // The offer's URLs once read; none while the read is pending.
    urls: RefCell<Option<Vec<String>>>,
    // Each drag's reads report only to that drag; set once it dropped
    // before its list came.
    drag: RefCell<Rc<Cell<bool>>>,
}

impl FileDropArea {
    pub fn new() -> Rc<FileDropArea> {
        let area = new_view(|core| FileDropArea {
            core,
            this: RefCell::new(Weak::new()),
            filter: RefCell::new(None),
            on_dropped: RefCell::new(None),
            on_contains_drag_changed: RefCell::new(None),
            action: Cell::new(COPY_ACTION),
            contains_drag: Cell::new(false),
            urls: RefCell::new(None),
            drag: RefCell::new(Rc::new(Cell::new(false))),
        });
        *area.this.borrow_mut() = Rc::downgrade(&area);
        area
    }

    /// Which dropped URLs are taken; unset, all of them.
    pub fn set_filter(&self, filter: impl Fn(&str) -> bool + 'static) {
        *self.filter.borrow_mut() = Some(Rc::new(filter));
    }

    /// The wanted URLs of a drop, as they were listed.
    pub fn set_on_dropped(&self, dropped: impl Fn(&[String]) + 'static) {
        *self.on_dropped.borrow_mut() = Some(Rc::new(dropped));
    }

    /// A drag over the area began or ended.
    pub fn set_on_contains_drag_changed(&self, changed: impl Fn() + 'static) {
        *self.on_contains_drag_changed.borrow_mut() = Some(Rc::new(changed));
    }

    /// The action a drop takes when the source allows it, else the first
    /// one it allows; copy unless set.
    pub fn set_action(&self, action: u32) {
        self.action.set(action);
    }

    pub fn contains_drag(&self) -> bool {
        self.contains_drag.get()
    }

    fn wanted(&self, uri_list: &str) -> Vec<String> {
        let filter = self.filter.borrow().clone();
        danphe_base::url::parse_uri_list(uri_list)
            .into_iter()
            .filter(|url| filter.as_ref().is_none_or(|filter| filter(url)))
            .collect()
    }

    fn action_for(&self, offer: &dyn DropOffer) -> u32 {
        let allowed = offer.source_actions();
        if allowed & self.action.get() != 0 {
            return self.action.get();
        }
        [COPY_ACTION, MOVE_ACTION, ASK_ACTION].into_iter().find(|action| allowed & action != 0).unwrap_or(NO_ACTION)
    }

    fn set_contains_drag(&self, contains: bool) {
        if self.contains_drag.replace(contains) == contains {
            return;
        }
        let changed = self.on_contains_drag_changed.borrow().clone();
        if let Some(changed) = changed {
            changed();
        }
    }

    fn deliver(&self, urls: &[String]) {
        let dropped = self.on_dropped.borrow().clone();
        if let Some(dropped) = dropped {
            dropped(urls);
        }
    }
}

impl View for FileDropArea {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        let rect = self.core.local_rect();
        for child in self.core.children() {
            child.core().set_geometry(rect);
        }
    }

    fn can_drop(&self, offer: &dyn DropOffer) -> bool {
        offer.has_mime_type(URI_LIST)
    }

    fn drag_enter(&self, event: &DragEvent) {
        // A new drag: reads of an earlier one no longer count.
        let drag = Rc::new(Cell::new(false));
        *self.drag.borrow_mut() = drag.clone();
        self.urls.borrow_mut().take();
        self.set_contains_drag(true);
        let Some(offer) = &event.offer else { return };
        let weak = self.this.borrow().clone();
        let current = Rc::downgrade(&drag);
        offer.read(
            URI_LIST,
            Box::new(move |data| {
                let (Some(area), Some(current)) = (weak.upgrade(), current.upgrade()) else { return };
                let urls = area.wanted(&String::from_utf8_lossy(&data));
                *area.urls.borrow_mut() = Some(urls.clone());
                // Dropped before the list arrived: delivered now.
                if current.get() && !urls.is_empty() {
                    area.deliver(&urls);
                }
            }),
        );
    }

    fn drag_update(&self, event: &DragEvent) -> u32 {
        // Refused once the list shows nothing wanted; taken until then.
        if self.urls.borrow().as_ref().is_some_and(Vec::is_empty) {
            return NO_ACTION;
        }
        event.offer.as_ref().map_or(NO_ACTION, |offer| self.action_for(&**offer))
    }

    fn drag_leave(&self) {
        *self.drag.borrow_mut() = Rc::new(Cell::new(false));
        self.urls.borrow_mut().take();
        self.set_contains_drag(false);
    }

    fn drop(&self, event: &DragEvent) -> u32 {
        let taken = event.offer.as_ref().map_or(NO_ACTION, |offer| self.action_for(&**offer));
        self.set_contains_drag(false);
        let urls = self.urls.borrow_mut().take();
        let Some(urls) = urls else {
            // The list is on its way; the read reports it.
            self.drag.borrow().set(true);
            return taken;
        };
        *self.drag.borrow_mut() = Rc::new(Cell::new(false));
        if urls.is_empty() {
            return NO_ACTION;
        }
        self.deliver(&urls);
        taken
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drag::{COPY_ACTION, MOVE_ACTION, NO_ACTION};
    use crate::geometry::{PointF, SizeF};
    use crate::test_input::TestInput;
    use crate::window::Window;

    // A drag from another program; reads answer when told to, as a pipe does.
    struct Offer {
        types: Vec<String>,
        data: String,
        actions: u32,
        reads: RefCell<Vec<String>>,
        pending: RefCell<Vec<Box<dyn FnOnce(Vec<u8>)>>>,
    }

    impl Offer {
        fn new(types: &[&str], data: &str, actions: u32) -> Rc<Offer> {
            Rc::new(Offer {
                types: types.iter().map(|t| (*t).to_owned()).collect(),
                data: data.to_owned(),
                actions,
                reads: RefCell::new(Vec::new()),
                pending: RefCell::new(Vec::new()),
            })
        }

        fn answer(&self) {
            let pending = std::mem::take(&mut *self.pending.borrow_mut());
            for done in pending {
                done(self.data.as_bytes().to_vec());
            }
        }
    }

    impl DropOffer for Offer {
        fn mime_types(&self) -> &[String] {
            &self.types
        }
        fn source_actions(&self) -> u32 {
            self.actions
        }
        fn read(&self, mime_type: &str, done: Box<dyn FnOnce(Vec<u8>)>) {
            self.reads.borrow_mut().push(mime_type.to_owned());
            self.pending.borrow_mut().push(done);
        }
    }

    // A child that takes its own kind of drag.
    struct EventTarget {
        core: ViewCore,
        drops: Cell<u32>,
    }

    impl View for EventTarget {
        fn core(&self) -> &ViewCore {
            &self.core
        }
        fn can_drop(&self, offer: &dyn DropOffer) -> bool {
            offer.has_mime_type("application/x-event")
        }
        fn drag_update(&self, _: &DragEvent) -> u32 {
            MOVE_ACTION
        }
        fn drop(&self, _: &DragEvent) -> u32 {
            self.drops.set(self.drops.get() + 1);
            MOVE_ACTION
        }
    }

    struct Fixture {
        window: Window,
        area: Rc<FileDropArea>,
        child: Rc<EventTarget>,
        dropped: Rc<RefCell<Vec<Vec<String>>>>,
        changes: Rc<RefCell<Vec<bool>>>,
    }

    fn fixture() -> Fixture {
        let area = FileDropArea::new();
        let child = new_view(|core| EventTarget { core, drops: Cell::new(0) });
        area.core().add_child(child.clone());
        area.set_filter(|url| url.ends_with(".ics"));
        let dropped = Rc::new(RefCell::new(Vec::new()));
        let into = dropped.clone();
        area.set_on_dropped(move |urls| into.borrow_mut().push(urls.to_vec()));
        let changes = Rc::new(RefCell::new(Vec::new()));
        let (into, watched) = (changes.clone(), Rc::downgrade(&area));
        area.set_on_contains_drag_changed(move || {
            if let Some(area) = watched.upgrade() {
                into.borrow_mut().push(area.contains_drag());
            }
        });
        let window = Window::new();
        window.resize(SizeF::new(300.0, 200.0));
        window.set_content_view(area.clone());
        TestInput::layout(&window);
        Fixture { window, area, child, dropped, changes }
    }

    const LIST: &str = "file:///home/a.ics\r\nfile:///home/b.txt\r\nfile:///home/c%20d.ics\r\n";
    const URIS: &[&str] = &["text/plain", "text/uri-list"];

    #[test]
    fn takes_wanted_files() {
        let f = fixture();
        let offer = Offer::new(URIS, LIST, COPY_ACTION | MOVE_ACTION);
        assert_eq!(TestInput::drag_enter(&f.window, PointF::new(50.0, 50.0), offer.clone()), COPY_ACTION);
        assert_eq!(*offer.reads.borrow(), ["text/uri-list"]);
        assert!(f.area.contains_drag());
        offer.answer();
        assert_eq!(TestInput::drag_move(&f.window, PointF::new(60.0, 60.0)), COPY_ACTION);
        assert_eq!(TestInput::drop(&f.window), COPY_ACTION);
        assert_eq!(*f.dropped.borrow(), [vec!["file:///home/a.ics".to_owned(), "file:///home/c%20d.ics".to_owned()]]);
        assert_eq!(*f.changes.borrow(), [true, false]);
    }

    // Nothing wanted: refused once the list is known, and no drop follows.
    #[test]
    fn refuses_when_nothing_is_wanted() {
        let f = fixture();
        let offer = Offer::new(&["text/uri-list"], "file:///home/b.txt\n", COPY_ACTION | MOVE_ACTION);
        TestInput::drag_enter(&f.window, PointF::new(50.0, 50.0), offer.clone());
        offer.answer();
        assert_eq!(TestInput::drag_move(&f.window, PointF::new(60.0, 60.0)), NO_ACTION);
        assert_eq!(TestInput::drop(&f.window), NO_ACTION);
        assert!(f.dropped.borrow().is_empty());
        assert!(!f.area.contains_drag());
    }

    // Dropped before the list arrived: taken, and delivered when it does.
    #[test]
    fn delivers_a_late_list() {
        let f = fixture();
        let offer = Offer::new(&["text/uri-list"], LIST, COPY_ACTION | MOVE_ACTION);
        TestInput::drag_enter(&f.window, PointF::new(50.0, 50.0), offer.clone());
        assert_eq!(TestInput::drop(&f.window), COPY_ACTION);
        assert!(f.dropped.borrow().is_empty());
        offer.answer();
        assert_eq!(f.dropped.borrow().len(), 1);
        assert_eq!(f.dropped.borrow()[0].len(), 2);
    }

    // A drag that left before its list arrived reports nothing.
    #[test]
    fn ignores_the_list_of_a_left_drag() {
        let f = fixture();
        let offer = Offer::new(&["text/uri-list"], LIST, COPY_ACTION | MOVE_ACTION);
        TestInput::drag_enter(&f.window, PointF::new(50.0, 50.0), offer.clone());
        TestInput::drag_leave(&f.window);
        offer.answer();
        assert!(f.dropped.borrow().is_empty());
        assert_eq!(*f.changes.borrow(), [true, false]);
    }

    // Only the source's actions; a child keeps the drags it takes.
    #[test]
    fn follows_the_source_and_leaves_children_their_drags() {
        let f = fixture();
        let move_only = Offer::new(&["text/uri-list"], LIST, MOVE_ACTION);
        assert_eq!(TestInput::drag_enter(&f.window, PointF::new(50.0, 50.0), move_only), MOVE_ACTION);
        TestInput::drag_leave(&f.window);
        let event = Offer::new(&["application/x-event"], "", COPY_ACTION | MOVE_ACTION);
        assert_eq!(TestInput::drag_enter(&f.window, PointF::new(50.0, 50.0), event.clone()), MOVE_ACTION);
        assert_eq!(TestInput::drop(&f.window), MOVE_ACTION);
        assert_eq!(f.child.drops.get(), 1);
        assert!(event.reads.borrow().is_empty());
        let text = Offer::new(&["text/plain"], "x", COPY_ACTION | MOVE_ACTION);
        assert_eq!(TestInput::drag_enter(&f.window, PointF::new(50.0, 50.0), text), NO_ACTION);
    }
}
