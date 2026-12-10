// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Drag and drop as views see it: what a view hands out when it starts a
//! drag ([`DragSource`]), the drag a window is offered ([`DropOffer`]), and
//! the actions both sides agree on.

use std::any::Any;
use std::rc::Rc;

use crate::bitmap::Bitmap;
use crate::event::Modifiers;
use crate::geometry::PointF;
use crate::window::Window;

/// wl_data_device_manager's dnd_action values, so they pass through as
/// they are; a mask of them is a set of actions.
pub type DropAction = u32;
pub const NO_ACTION: DropAction = 0;
pub const COPY_ACTION: DropAction = 1;
pub const MOVE_ACTION: DropAction = 2;
pub const ASK_ACTION: DropAction = 4;

/// What a view's drag update answers when the target takes any of
/// `accepted`: the compositor picks one by the keys held, `preferred` when
/// none is, and the target hears its pick through [`DropOffer::action`].
pub const fn drop_actions(accepted: u32, preferred: DropAction) -> u32 {
    accepted << 8 | preferred
}

/// The actions of such an answer; a single action is both.
pub const fn accepted_drop_actions(answer: u32) -> u32 {
    answer >> 8 | (answer & 0xff)
}

pub const fn preferred_drop_action(answer: u32) -> DropAction {
    answer & 0xff
}

/// The action a drop with that answer takes: the compositor's pick when the
/// target accepts it, else the preferred one.
pub const fn taken_drop_action(answer: u32, picked: u32) -> DropAction {
    if picked & accepted_drop_actions(answer) != 0 { picked } else { preferred_drop_action(answer) }
}

/// What a view hands out when it starts a drag: the data in each MIME
/// type, made when a target asks for it, and the icon under the pointer.
pub struct DragSource {
    pub mime_types: Vec<String>,
    /// The bytes in one of `mime_types`; called on the UI thread, possibly
    /// several times, until the drag ends.
    pub data: Option<Box<dyn Fn(&str) -> Vec<u8>>>,
    /// The actions the source allows, a mask of [`DropAction`]s.
    pub actions: u32,
    /// Drawn at the pointer, its hot spot under it; null for none. Device
    /// pixels at `icon_scale`; the hot spot is in logical pixels of the icon.
    pub icon: Bitmap,
    pub icon_scale: f64,
    pub hot_spot: PointF,
    /// Once, with the action the target took, or [`NO_ACTION`] when the drag
    /// was cancelled or nothing took it.
    pub on_finished: Option<Box<dyn FnOnce(DropAction)>>,
    /// In place of `on_finished` when set: also whether the pointer was let
    /// go (`dropped`) rather than the drag cancelled, as Escape does; a
    /// window drag dropped where nothing takes it is dropped with
    /// [`NO_ACTION`].
    pub on_ended: Option<Box<dyn FnOnce(DropAction, bool)>>,
    /// A window of the application the compositor moves with the pointer
    /// during the drag (xdg_toplevel_drag_v1), as for a tab pulled out into
    /// a new window; `attached_offset` is where the pointer sits in it, in
    /// its logical coordinates. None for none.
    pub attached_window: Option<Window>,
    pub attached_offset: PointF,
    /// Whatever the application wants a target in its own process to see
    /// through [`DropOffer::local_source`]; compared by identity.
    pub context: Option<Rc<dyn Any>>,
}

impl Default for DragSource {
    fn default() -> Self {
        DragSource {
            mime_types: Vec::new(),
            data: None,
            actions: COPY_ACTION,
            icon: Bitmap::default(),
            icon_scale: 1.0,
            hot_spot: PointF::default(),
            on_finished: None,
            on_ended: None,
            attached_window: None,
            attached_offset: PointF::default(),
            context: None,
        }
    }
}

/// A drag over a window, as the compositor offers it: wl_data_offer's view.
pub trait DropOffer {
    fn mime_types(&self) -> &[String];
    /// The actions the source allows, a mask of [`DropAction`]s.
    fn source_actions(&self) -> u32;
    /// Reads the data in one of [`mime_types`](Self::mime_types); `done`
    /// runs later on the UI thread, with nothing when the source failed or
    /// went. Readable from the first enter until the drop has been handled.
    fn read(&self, mime_type: &str, done: Box<dyn FnOnce(Vec<u8>)>);

    /// The drag's source when this process started it, for a target in
    /// another of its windows (or the same one); none for other clients'.
    fn local_source(&self) -> Option<&DragSource> {
        None
    }

    /// The action the compositor picked out of those the target accepts
    /// and the source allows; [`NO_ACTION`] before it has.
    fn action(&self) -> u32 {
        NO_ACTION
    }

    fn has_mime_type(&self, mime_type: &str) -> bool {
        self.mime_types().iter().any(|offered| offered == mime_type)
    }
}

/// A drag event as a view gets it.
#[derive(Clone, Default)]
pub struct DragEvent {
    /// In the receiving view's coordinates.
    pub position: PointF,
    pub offer: Option<Rc<dyn DropOffer>>,
    pub modifiers: Modifiers,
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn answers_carry_the_accepted_actions_and_the_preferred_one() {
        let answer = drop_actions(COPY_ACTION | MOVE_ACTION, MOVE_ACTION);
        assert_eq!(answer, 0x302);
        assert_eq!(accepted_drop_actions(answer), COPY_ACTION | MOVE_ACTION);
        assert_eq!(preferred_drop_action(answer), MOVE_ACTION);
        // A single action is both.
        assert_eq!(accepted_drop_actions(COPY_ACTION), COPY_ACTION);
        assert_eq!(preferred_drop_action(COPY_ACTION), COPY_ACTION);
        // The compositor's pick when accepted, else the preferred one.
        assert_eq!(taken_drop_action(answer, COPY_ACTION), COPY_ACTION);
        assert_eq!(taken_drop_action(answer, ASK_ACTION), MOVE_ACTION);
        assert_eq!(taken_drop_action(answer, NO_ACTION), MOVE_ACTION);
        assert_eq!(taken_drop_action(NO_ACTION, COPY_ACTION), NO_ACTION);
    }

    struct Offer {
        types: Vec<String>,
        read: RefCell<Vec<String>>,
    }

    impl DropOffer for Offer {
        fn mime_types(&self) -> &[String] {
            &self.types
        }
        fn source_actions(&self) -> u32 {
            COPY_ACTION
        }
        fn read(&self, mime_type: &str, done: Box<dyn FnOnce(Vec<u8>)>) {
            self.read.borrow_mut().push(mime_type.to_owned());
            done(b"file:///tmp/a".to_vec());
        }
    }

    #[test]
    fn offers_answer_by_mime_type_and_default_to_no_action() {
        let offer = Rc::new(Offer { types: vec!["text/uri-list".into()], read: RefCell::new(Vec::new()) });
        let event = DragEvent { position: PointF::new(1.0, 2.0), offer: Some(offer.clone()), modifiers: 0 };
        let offered = event.offer.as_ref().unwrap();
        assert!(offered.has_mime_type("text/uri-list"));
        assert!(!offered.has_mime_type("text/plain"));
        assert_eq!(offered.action(), NO_ACTION);
        assert!(offered.local_source().is_none());
        let got = Rc::new(RefCell::new(Vec::new()));
        let into = got.clone();
        offered.read("text/uri-list", Box::new(move |data| *into.borrow_mut() = data));
        assert_eq!(&*got.borrow(), b"file:///tmp/a");
        assert_eq!(*offer.read.borrow(), ["text/uri-list"]);

        let source = DragSource::default();
        assert_eq!(source.actions, COPY_ACTION);
        assert_eq!(source.icon_scale, 1.0);
        assert!(source.icon.is_null());
    }
}
