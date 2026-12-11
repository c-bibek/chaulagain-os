// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The backend's objects of one kind: those there when the model was made, by
//! id, then the ones added later, at the end.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use danphe_base::{Signal, Subscription};

use super::audio_object::{AudioObject, Kind};
use super::backend::Backend;

pub struct AudioModel {
    this: Weak<AudioModel>,
    backend: Rc<Backend>,
    kind: Kind,
    objects: RefCell<Vec<Rc<AudioObject>>>,
    object_subscriptions: RefCell<Vec<Subscription>>,
    subscriptions: RefCell<Vec<Subscription>>,

    /// An object came or went.
    pub rows_changed: Signal<()>,
    /// A listed object's values changed.
    pub data_changed: Signal<()>,
    pub default_node_changed: Signal<()>,
}

impl AudioModel {
    pub fn new(kind: Kind, backend: Rc<Backend>) -> Rc<AudioModel> {
        let model = Rc::new_cyclic(|this| AudioModel {
            this: this.clone(),
            backend: backend.clone(),
            kind,
            objects: RefCell::new(Vec::new()),
            object_subscriptions: RefCell::new(Vec::new()),
            subscriptions: RefCell::new(Vec::new()),
            rows_changed: Signal::new(),
            data_changed: Signal::new(),
            default_node_changed: Signal::new(),
        });

        let weak = Rc::downgrade(&model);
        let added = backend.object_added.connect(move |object| {
            if let Some(model) = weak.upgrade() {
                model.add_object(object.clone());
            }
        });
        let weak = Rc::downgrade(&model);
        let removed = backend.object_removed.connect(move |object| {
            if let Some(model) = weak.upgrade() {
                model.remove_object(object);
            }
        });
        let weak = Rc::downgrade(&model);
        let defaults = backend.defaults_changed.connect(move |_| {
            if let Some(model) = weak.upgrade() {
                model.default_node_changed.emit(&());
            }
        });
        *model.subscriptions.borrow_mut() = vec![added, removed, defaults];

        for object in backend.objects() {
            model.add_object(object);
        }
        model
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn backend(&self) -> &Rc<Backend> {
        &self.backend
    }

    pub fn count(&self) -> i32 {
        self.objects.borrow().len() as i32
    }

    pub fn objects(&self) -> Vec<Rc<AudioObject>> {
        self.objects.borrow().clone()
    }

    /// The default sink or source.
    pub fn default_node(&self) -> Option<Rc<AudioObject>> {
        self.backend.default_node(self.kind)
    }

    fn add_object(&self, object: Rc<AudioObject>) {
        if object.kind() != self.kind {
            return;
        }
        let weak = self.this.clone();
        let sub = object.changed.connect(move |_| {
            if let Some(model) = weak.upgrade() {
                model.data_changed.emit(&());
            }
        });
        self.objects.borrow_mut().push(object);
        self.object_subscriptions.borrow_mut().push(sub);
        self.rows_changed.emit(&());
    }

    fn remove_object(&self, object: &Rc<AudioObject>) {
        let pos = self.objects.borrow().iter().position(|o| Rc::ptr_eq(o, object));
        let Some(pos) = pos else { return };
        self.objects.borrow_mut().remove(pos);
        let _ = self.object_subscriptions.borrow_mut().remove(pos);
        self.rows_changed.emit(&());
    }
}
