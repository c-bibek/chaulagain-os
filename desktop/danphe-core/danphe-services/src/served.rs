// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The way from an object on the bus to the part it serves.
//!
//! The objects' interfaces are answered on the connection's thread; the
//! parts live on the main loop. An interface holds a [`Part`], which hands
//! each call to the main loop and brings its answer back, so a part is
//! only ever touched on its own thread.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

use danphe_base::LoopHandle;
use zbus::fdo;

thread_local! {
    // Each attached part, weakly, by its id.
    static PARTS: RefCell<HashMap<u64, Box<dyn Any>>> = RefCell::new(HashMap::new());
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// A part of type `T` on the main loop, reached from any thread.
pub struct Part<T> {
    handle: LoopHandle,
    id: u64,
    _type: PhantomData<fn() -> T>,
}

impl<T> Clone for Part<T> {
    fn clone(&self) -> Self {
        Part { handle: self.handle.clone(), id: self.id, _type: PhantomData }
    }
}

impl<T: 'static> Part<T> {
    /// A way to a part attached later, on the loop `handle` posts to.
    pub fn new(handle: LoopHandle) -> Self {
        Part { handle, id: NEXT_ID.fetch_add(1, Ordering::Relaxed), _type: PhantomData }
    }

    /// Calls reach `part` from now on; on the main loop's thread.
    pub fn attach(&self, part: &Rc<T>) {
        let weak: Weak<T> = Rc::downgrade(part);
        PARTS.with(|parts| parts.borrow_mut().insert(self.id, Box::new(weak)));
    }

    pub fn detach(&self) {
        PARTS.with(|parts| parts.borrow_mut().remove(&self.id));
    }

    fn find(id: u64) -> Option<Rc<T>> {
        PARTS.with(|parts| parts.borrow().get(&id).and_then(|weak| weak.downcast_ref::<Weak<T>>()).and_then(Weak::upgrade))
    }

    /// Runs `work` with the part on the main loop, if it is there by then.
    pub fn post(&self, work: impl FnOnce(&Rc<T>) + Send + 'static) -> bool {
        let id = self.id;
        self.handle.post(move || {
            if let Some(part) = Self::find(id) {
                work(&part);
            }
        })
    }

    /// Runs `work` with the part on the main loop and brings back its result.
    pub async fn run<R: Send + 'static>(&self, work: impl FnOnce(&Rc<T>) -> R + Send + 'static) -> fdo::Result<R> {
        let (sender, receiver) = async_channel::bounded(1);
        let id = self.id;
        let posted = self.handle.post(move || {
            let _ = sender.try_send(Self::find(id).map(|part| work(&part)));
        });
        if !posted {
            return Err(fdo::Error::Failed("The service is shutting down".into()));
        }
        match receiver.recv().await {
            Ok(Some(result)) => Ok(result),
            _ => Err(fdo::Error::UnknownObject("No such object".into())),
        }
    }

    /// Like [`Part::run`], for work whose answer comes later, through the
    /// receiver it returns.
    pub async fn run_later<R: Send + 'static>(
        &self,
        work: impl FnOnce(&Rc<T>) -> async_channel::Receiver<R> + Send + 'static,
    ) -> fdo::Result<R> {
        let receiver = self.run(work).await?;
        receiver.recv().await.map_err(|_| fdo::Error::Failed("No answer".into()))
    }
}
