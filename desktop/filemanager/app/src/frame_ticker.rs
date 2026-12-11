// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Runs a callback on every frame of a window while started.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use danphe_ui::Window;
use danphe_ui::animation::{FrameClient, Ticker};

struct Client {
    on_tick: RefCell<Option<Rc<dyn Fn(u64)>>>,
}

impl FrameClient for Client {
    fn tick(&self, frame_time_ns: u64) {
        let handler = self.on_tick.borrow().clone();
        if let Some(handler) = handler {
            handler(frame_time_ns);
        }
    }
}

pub struct FrameTicker {
    client: Rc<Client>,
    ticker: Ticker,
}

impl FrameTicker {
    pub fn new(window: &Window) -> FrameTicker {
        let client = Rc::new(Client { on_tick: RefCell::new(None) });
        let weak: Weak<dyn FrameClient> = Rc::downgrade(&client) as Weak<dyn FrameClient>;
        FrameTicker { ticker: Ticker::new(Some(window), weak), client }
    }

    pub fn set_on_tick(&self, handler: impl Fn(u64) + 'static) {
        *self.client.on_tick.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn start(&self) {
        self.ticker.start();
    }

    pub fn stop(&self) {
        self.ticker.stop();
    }
}
