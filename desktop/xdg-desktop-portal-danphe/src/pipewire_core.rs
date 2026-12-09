// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One PipeWire connection for all screen cast streams, iterated from the
//! portal's loop instead of a PipeWire thread, so stream callbacks stay on
//! the thread that owns the Wayland objects.

use std::cell::{Cell, RefCell};
use std::ffi::CStr;
use std::ptr;
use std::rc::{Rc, Weak};

use danphe_base::event_loop::{READABLE, WatchId};
use danphe_base::{EventLoop, Signal};
use libc::{c_char, c_int, c_void};

use crate::ffi::pipewire::*;

struct Inner {
    this: Weak<Inner>,
    event_loop: EventLoop,
    main_loop: Cell<*mut pw_loop>,
    context: Cell<*mut pw_context>,
    core: Cell<*mut pw_core>,
    listener: RefCell<Option<Box<spa_hook>>>,
    watch: Cell<Option<WatchId>>,
    iterating: Cell<bool>,
    disconnected: Signal<()>,
}

/// The connection, shared by the streams. Cheap to clone.
#[derive(Clone)]
pub struct PipeWireCore {
    inner: Rc<Inner>,
}

unsafe extern "C" fn core_error(data: *mut c_void, id: u32, _seq: c_int, result: c_int, message: *const c_char) {
    if id != PW_ID_CORE {
        return;
    }
    // SAFETY: the listener is removed before its Inner goes.
    let inner = unsafe { &*(data as *const Inner) };
    let message = if message.is_null() {
        "(null)".into()
    } else {
        // SAFETY: PipeWire's message, valid through the call.
        unsafe { CStr::from_ptr(message) }.to_string_lossy()
    };
    warning!("PipeWire core error {result} {message}");
    // The connection is unusable; it is torn down outside the callback.
    let weak = inner.this.clone();
    danphe_base::event_loop::post(move || {
        if let Some(inner) = weak.upgrade() {
            PipeWireCore { inner }.fail();
        }
    });
}

static CORE_EVENTS: pw_core_events = pw_core_events {
    version: PW_VERSION_CORE_EVENTS,
    info: None,
    done: None,
    ping: None,
    error: Some(core_error),
    remove_id: None,
    bound_id: None,
    add_mem: None,
    remove_mem: None,
    bound_props: None,
};

impl PipeWireCore {
    pub fn new(event_loop: &EventLoop) -> PipeWireCore {
        // SAFETY: PipeWire's set-up, without arguments.
        unsafe { pw_init(ptr::null_mut(), ptr::null_mut()) };
        PipeWireCore {
            inner: Rc::new_cyclic(|this| Inner {
                this: this.clone(),
                event_loop: event_loop.clone(),
                main_loop: Cell::new(ptr::null_mut()),
                context: Cell::new(ptr::null_mut()),
                core: Cell::new(ptr::null_mut()),
                listener: RefCell::new(None),
                watch: Cell::new(None),
                iterating: Cell::new(false),
                disconnected: Signal::new(),
            }),
        }
    }

    /// Emitted before the connection goes; streams destroy themselves on
    /// it, while the core is still there.
    pub fn disconnected(&self) -> &Signal<()> {
        &self.inner.disconnected
    }

    pub fn core(&self) -> *mut pw_core {
        self.inner.core.get()
    }

    /// Connects on first use; after a daemon error the next call reconnects.
    pub fn connect_to_daemon(&self) -> bool {
        let inner = &self.inner;
        if !inner.core.get().is_null() {
            return true;
        }
        // SAFETY: PipeWire's constructors; each result is checked and what
        // was made is freed by disconnect().
        unsafe {
            inner.main_loop.set(pw_loop_new(ptr::null()));
            if !inner.main_loop.get().is_null() {
                inner.context.set(pw_context_new(inner.main_loop.get(), ptr::null_mut(), 0));
            }
            if !inner.context.get().is_null() {
                inner.core.set(pw_context_connect(inner.context.get(), ptr::null_mut(), 0));
            }
        }
        if inner.core.get().is_null() {
            warning!("Cannot connect to PipeWire for screen casting");
            self.disconnect();
            return false;
        }
        let mut listener = spa_hook::new();
        // SAFETY: the listener stays boxed in place until disconnect()
        // removes it; the data is this Inner, which outlives it.
        unsafe {
            pw_core_add_listener(inner.core.get(), &mut *listener, &CORE_EVENTS, Rc::as_ptr(inner) as *mut c_void);
            pw_loop_enter(inner.main_loop.get());
        }
        *inner.listener.borrow_mut() = Some(listener);
        // SAFETY: the loop's descriptor, open until pw_loop_destroy.
        let fd = unsafe { pw_loop_get_fd(inner.main_loop.get()) };
        let weak = Rc::downgrade(inner);
        let watch = inner.event_loop.watch(fd, READABLE, move |_| {
            if let Some(inner) = weak.upgrade() {
                PipeWireCore { inner }.iterate();
            }
        });
        inner.watch.set(watch.ok());
        true
    }

    fn iterate(&self) {
        let inner = &self.inner;
        if inner.main_loop.get().is_null() || inner.iterating.get() {
            return;
        }
        inner.iterating.set(true);
        // SAFETY: the loop, entered in connect_to_daemon().
        let result = unsafe { pw_loop_iterate(inner.main_loop.get(), 0) };
        inner.iterating.set(false);
        if result < 0 {
            self.fail();
        }
    }

    /// Drops the connection after telling the streams; the next
    /// connect_to_daemon() starts over.
    pub fn fail(&self) {
        if self.inner.main_loop.get().is_null() {
            return;
        }
        // Streams destroy themselves against a live core before it goes away.
        self.inner.disconnected.fire();
        self.disconnect();
    }

    /// Disconnects, as the portal does when it ends, without telling the
    /// streams, which are gone by then.
    pub fn shut_down(&self) {
        self.disconnect();
    }

    fn disconnect(&self) {
        let inner = &self.inner;
        let main_loop = inner.main_loop.get();
        if main_loop.is_null() {
            return;
        }
        if let Some(watch) = inner.watch.take() {
            inner.event_loop.unwatch(watch);
        }
        // SAFETY: what connect_to_daemon() made, freed once, in reverse.
        unsafe {
            if let Some(mut listener) = inner.listener.borrow_mut().take() {
                spa_hook_remove(&mut *listener);
            }
            if !inner.core.get().is_null() {
                pw_core_disconnect(inner.core.replace(ptr::null_mut()));
            }
            if !inner.context.get().is_null() {
                pw_context_destroy(inner.context.replace(ptr::null_mut()));
            }
            pw_loop_leave(main_loop);
            pw_loop_destroy(main_loop);
        }
        inner.main_loop.set(ptr::null_mut());
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let main_loop = self.main_loop.get();
        if !main_loop.is_null() {
            if let Some(watch) = self.watch.take() {
                self.event_loop.unwatch(watch);
            }
            // SAFETY: as disconnect(), for a connection still open at the end.
            unsafe {
                if let Some(mut listener) = self.listener.borrow_mut().take() {
                    spa_hook_remove(&mut *listener);
                }
                if !self.core.get().is_null() {
                    pw_core_disconnect(self.core.get());
                }
                if !self.context.get().is_null() {
                    pw_context_destroy(self.context.get());
                }
                pw_loop_leave(main_loop);
                pw_loop_destroy(main_loop);
            }
        }
        // SAFETY: matches pw_init in new().
        unsafe { pw_deinit() };
    }
}
