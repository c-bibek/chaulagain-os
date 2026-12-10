// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-clock-alarms [data folder]: the folder is for tests and trial
//! runs.

use danphe_base::EventLoop;
use danphe_base::i18n;
use danphe_base::locale::Locale;
use danphe_base::session_language::SessionLanguage;
use danphe_clock_alarms::{AlarmService, SERVICE};
use danphe_clock_engine::store::{self, ClockStore};
use danphe_clock_engine::tone_player::TonePlayer;
use danphe_framework::bus::{Bus, Proxy};

fn main() {
    Locale::set_process_locale();
    i18n::set_domain("danphe-clock");
    let Ok(event_loop) = EventLoop::new() else { std::process::exit(1) };
    let Some(bus) = Bus::session() else { std::process::exit(0) };
    if !bus.request_name(SERVICE) {
        std::process::exit(0);
    }

    let _language = SessionLanguage::new(&event_loop);
    let folder = std::env::args().nth(1);
    let store = ClockStore::new(&folder.map_or_else(store::default_path, |folder| store::path_in(&folder)));
    store.watch();
    let player = TonePlayer::new();
    let service = AlarmService::new(store, Some(bus), player, None);

    // A wake from suspend checks at once rather than when the timer, which
    // stood still meanwhile, runs out.
    let _sleep = Bus::system().map(|system| {
        let weak = std::rc::Rc::downgrade(&service);
        Proxy::new(Some(&system), "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager")
            .on_signal("PrepareForSleep", move |message| {
                if let (Ok(false), Some(service)) = (message.body().deserialize::<bool>(), weak.upgrade()) {
                    service.check();
                }
            })
    });
    service.check();
    std::process::exit(event_loop.run());
}
