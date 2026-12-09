// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Power policy: the display goes dark when the person is away, then the
//! computer sleeps; the lid sleeps it unless an external display is in use
//! ([`DisplayPolicy`]). The person's choices come through
//! org.danphe.Services.Power ([`PowerManager`]).

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::os::fd::OwnedFd;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use danphe_base::Subscription;
use zbus::{fdo, interface};

use crate::battery::PowerSupply;
use crate::brightness::{self, BrightnessManager};
use crate::bus::{self, Bus, CallOptions, Match, PendingCall, Target};
use crate::display::{self, DisplayClient, error_code};
use crate::idle::WaylandIdle;
use crate::served::Part;
use crate::settings::Settings;
use crate::timer::Timer;

pub const PATH: &str = "/org/danphe/Services/Power";

// A locked screen nobody is using goes dark this soon, whatever the person chose.
const LOCKED_DISPLAY_OFF_TIMEOUT: i32 = 30;
// An idle panel dims slowly enough not to draw the eye.
const IDLE_FADE: Duration = Duration::from_millis(1000);
// Bounds the wait for a display change to settle, so a closed lid still sleeps.
const DOCKED_LID_RETRY_INTERVAL: Duration = Duration::from_millis(500);
const DOCKED_LID_RETRIES: i32 = 10;

// Without native display power the panel fades to a half, then to an eighth
// of its brightness, before it goes dark at the full timeout.
fn first_fade_at(timeout: i32) -> i32 {
    timeout / 2
}

fn second_fade_at(timeout: i32) -> i32 {
    timeout * 3 / 4
}

// Whether a colon-separated list of logind inhibitor types names "idle".
fn lists_idle(types: Option<String>) -> bool {
    types.is_some_and(|types| types.split(':').any(|kind| kind == "idle"))
}

fn screen_saver_target() -> Target {
    Target::new("org.freedesktop.ScreenSaver", "/ScreenSaver", "org.freedesktop.ScreenSaver")
}

fn logind_target() -> Target {
    Target::new("org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager")
}

/// Turns the display off when the person is away, then sleeps; handles the lid.
pub struct DisplayPolicy {
    this: Weak<DisplayPolicy>,
    idle: Option<WaylandIdle>,
    brightness: Option<Rc<BrightnessManager>>,
    session: Option<Bus>,
    system: Option<Bus>,
    display: Rc<DisplayClient>,
    _matches: RefCell<Vec<Match>>,
    _idle_subscriptions: RefCell<Vec<Subscription>>,
    _display_state_changed: RefCell<Option<Subscription>>,
    suspend_call: RefCell<PendingCall>,
    inhibit_call: RefCell<PendingCall>,
    idle_ids: RefCell<BTreeSet<i32>>,
    // One of the watched durations has passed since the person last came back.
    away: Cell<bool>,
    timeout: Cell<i32>,
    suspend_delay: Cell<i32>,
    // The brightness to return to; -1 while nothing has lowered it.
    saved_brightness: Cell<i32>,
    dimmed: Cell<bool>,
    display_powered_off: Cell<bool>,
    display_off: Cell<bool>,
    suspend_requested: Cell<bool>,
    suspend_due: Cell<bool>,
    suspend_serial: Cell<u64>,
    lid_closed: Cell<bool>,
    lid_present: Cell<bool>,
    lid_display_off: Cell<bool>,
    // Closed with no display in use: logind handles the lid until it opens.
    lid_sleeping: Cell<bool>,
    locked: Cell<bool>,
    // The person has been away for the locked timeout since their last input.
    locked_idle: Cell<bool>,
    locked_idle_timeout: Cell<i32>,
    policy_idle_timeouts: RefCell<Vec<i32>>,
    docked_lid_pending: Cell<bool>,
    docked_lid_active: Cell<bool>,
    docked_lid_recheck: Cell<bool>,
    docked_lid_retries: Cell<i32>,
    docked_lid_serial: Cell<u64>,
    docked_lid_retry_timer: Timer,
    display_topology: RefCell<(String, u64, u64)>,
    lid_switch_inhibitor: RefCell<Option<OwnedFd>>,
    lid_switch_inhibiting: Cell<bool>,
    suspend_timer: Timer,
    wake_timer: Timer,
    display_off_since: Cell<Option<Instant>>,
}

impl DisplayPolicy {
    /// The screen saver on `session`, logind on `system`; `display_service`
    /// names the compositor's display service, which tests run themselves.
    /// Without `idle`, as in tests, the caller reports idleness itself.
    pub fn new(
        idle: Option<WaylandIdle>,
        brightness: Option<Rc<BrightnessManager>>,
        session: Option<Bus>,
        system: Option<Bus>,
        display_service: &str,
    ) -> Rc<DisplayPolicy> {
        let policy = Rc::new_cyclic(|this| DisplayPolicy {
            this: this.clone(),
            idle: idle.clone(),
            brightness,
            session: session.clone(),
            system: system.clone(),
            display: DisplayClient::new(session.clone(), display_service),
            _matches: RefCell::new(Vec::new()),
            _idle_subscriptions: RefCell::new(Vec::new()),
            _display_state_changed: RefCell::new(None),
            suspend_call: RefCell::new(PendingCall::default()),
            inhibit_call: RefCell::new(PendingCall::default()),
            idle_ids: RefCell::new(BTreeSet::new()),
            away: Cell::new(false),
            timeout: Cell::new(0),
            suspend_delay: Cell::new(900),
            saved_brightness: Cell::new(-1),
            dimmed: Cell::new(false),
            display_powered_off: Cell::new(false),
            display_off: Cell::new(false),
            suspend_requested: Cell::new(false),
            suspend_due: Cell::new(false),
            suspend_serial: Cell::new(0),
            lid_closed: Cell::new(false),
            lid_present: Cell::new(false),
            lid_display_off: Cell::new(false),
            lid_sleeping: Cell::new(false),
            locked: Cell::new(false),
            locked_idle: Cell::new(false),
            locked_idle_timeout: Cell::new(-1),
            policy_idle_timeouts: RefCell::new(Vec::new()),
            docked_lid_pending: Cell::new(false),
            docked_lid_active: Cell::new(false),
            docked_lid_recheck: Cell::new(false),
            docked_lid_retries: Cell::new(0),
            docked_lid_serial: Cell::new(0),
            docked_lid_retry_timer: Timer::new(),
            display_topology: RefCell::new(Default::default()),
            lid_switch_inhibitor: RefCell::new(None),
            lid_switch_inhibiting: Cell::new(false),
            suspend_timer: Timer::new(),
            wake_timer: Timer::new(),
            display_off_since: Cell::new(None),
        });

        if let Some(idle) = &idle {
            let weak = policy.this.clone();
            let reached = idle.timeout_reached().connect(move |(identifier, milliseconds)| {
                let Some(policy) = weak.upgrade() else { return };
                if !policy.idle_ids.borrow().contains(identifier) {
                    return;
                }
                policy.away.set(true);
                policy.idle_for(milliseconds / 1000);
            });
            // Every notification that fired reports the same return.
            let weak = policy.this.clone();
            let resumed = idle.resumed().connect(move |_| {
                let Some(policy) = weak.upgrade() else { return };
                if policy.away.replace(false) {
                    policy.user_returned();
                }
            });
            *policy._idle_subscriptions.borrow_mut() = vec![reached, resumed];
        }
        let mut matches = Vec::new();
        if let Some(session) = &session {
            let weak = policy.this.clone();
            matches.push(session.on_signal(&screen_saver_target(), "ActiveChanged", move |message| {
                let Some(policy) = weak.upgrade() else { return };
                if let Ok((active,)) = message.body().deserialize::<(bool,)>() {
                    policy.on_screen_saver_active_changed(active);
                }
            }));
        }
        if let Some(system) = &system {
            let weak = policy.this.clone();
            matches.push(system.on_properties_changed(&logind_target(), move |changed, invalidated| {
                if let Some(policy) = weak.upgrade() {
                    policy.on_logind_properties_changed(changed, invalidated);
                }
            }));
            let weak = policy.this.clone();
            matches.push(system.on_signal(&logind_target(), "PrepareForSleep", move |message| {
                let Some(policy) = weak.upgrade() else { return };
                if let Ok((sleeping,)) = message.body().deserialize::<(bool,)>() {
                    policy.on_prepare_for_sleep(sleeping);
                }
            }));
        }
        *policy._matches.borrow_mut() = matches;

        policy.suspend_timer.set_single_shot(true);
        let weak = policy.this.clone();
        policy.suspend_timer.set_callback(move || {
            if let Some(policy) = weak.upgrade() {
                policy.on_suspend_timer_timeout();
            }
        });
        policy.docked_lid_retry_timer.set_single_shot(true);
        policy.docked_lid_retry_timer.set_interval(DOCKED_LID_RETRY_INTERVAL);
        let weak = policy.this.clone();
        policy.docked_lid_retry_timer.set_callback(move || {
            if let Some(policy) = weak.upgrade() {
                policy.request_docked_lid(policy.lid_closed.get());
            }
        });
        policy.wake_timer.set_single_shot(true);
        policy.wake_timer.set_interval(Duration::ZERO);
        let weak = policy.this.clone();
        policy.wake_timer.set_callback(move || {
            let Some(policy) = weak.upgrade() else { return };
            if !policy.lid_closed.get() {
                policy.restore_display();
            } else if policy.docked_lid_active.get() && policy.display_powered_off.get() {
                // Input has already woken the external displays; powering
                // every display on would also light the closed panel.
                policy.display_powered_off.set(false);
                policy.display_off.set(false);
                policy.display_off_since.set(None);
            }
        });
        let weak = policy.this.clone();
        *policy._display_state_changed.borrow_mut() = Some(policy.display.state_changed().connect(move |_| {
            if let Some(policy) = weak.upgrade() {
                policy.on_display_state_changed();
            }
        }));
        policy
    }

    fn watch_idle(&self, seconds: i32) -> i32 {
        let Some(idle) = &self.idle else { return -1 };
        if !(0..=i32::MAX / 1000).contains(&seconds) {
            return -1;
        }
        let identifier = idle.add_timeout(seconds * 1000);
        self.idle_ids.borrow_mut().insert(identifier);
        identifier
    }

    fn unwatch_idle(&self, identifier: i32) {
        if self.idle_ids.borrow_mut().remove(&identifier) {
            if let Some(idle) = &self.idle {
                idle.remove_timeout(identifier);
            }
        }
    }

    pub fn set_lid_present(&self, present: bool) {
        if self.lid_present.get() == present {
            return;
        }
        self.lid_present.set(present);
        self.update_lid_switch_inhibitor();
    }

    fn has_native_display_power(&self) -> bool {
        self.display.available()
    }

    fn set_display_power(&self, on: bool) -> bool {
        self.display.set_display_power(on, None)
    }

    fn screen_brightness(&self) -> i32 {
        self.brightness.as_ref().map_or(-1, |brightness| brightness.brightness())
    }

    fn set_screen_brightness(&self, value: i32, fade: Duration) {
        if let Some(brightness) = &self.brightness {
            brightness.set_value(value, fade);
        }
    }

    /// The person came back after at least one idle_for().
    pub fn user_returned(&self) {
        self.locked_idle.set(false);
        if !self.dimmed.get() {
            return;
        }
        self.dimmed.set(false);
        self.suspend_requested.set(false);
        if self.idle_sleep_applies() {
            self.stop_suspend_countdown();
        }
        // The compositor wakes the outputs on the same input; restore after it.
        self.wake_timer.start();
    }

    fn on_prepare_for_sleep(&self, sleeping: bool) {
        if sleeping {
            // Whoever asked for it, this sleep is the one that was due.
            self.suspend_timer.stop();
            self.suspend_due.set(false);
            return;
        }
        self.suspend_requested.set(false);
        // A wake without input (a timer, the power supply, a swallowed key)
        // leaves the display off; sleep again unless someone comes back.
        // logind does this for a closed lid once its holdoff has passed.
        if self.display_off.get() && self.idle_sleep_applies() {
            self.start_suspend_countdown();
        }
    }

    /// The person has been away for `seconds`, one of the watched durations.
    pub fn idle_for(&self, seconds: i32) {
        if seconds == LOCKED_DISPLAY_OFF_TIMEOUT {
            self.locked_idle.set(true);
            if self.locked.get() {
                self.turn_display_off_when_idle();
            }
        }
        // A notification queued before a policy change can still arrive.
        let timeout = self.timeout.get();
        if timeout < 0 {
            return;
        }
        if seconds == timeout {
            self.turn_display_off_when_idle();
        } else if !self.has_native_display_power() {
            if seconds == second_fade_at(timeout) {
                self.fade(8);
            } else if seconds == first_fade_at(timeout) {
                self.fade(2);
            }
        }
    }

    fn fade(&self, divisor: i32) {
        if self.saved_brightness.get() < 0 {
            self.saved_brightness.set(self.screen_brightness());
        }
        let saved = self.saved_brightness.get();
        if saved > 0 {
            self.set_screen_brightness((f64::from(saved) / f64::from(divisor)).round() as i32, IDLE_FADE);
        }
        self.dimmed.set(true);
    }

    fn turn_display_off_when_idle(&self) {
        if self.display_off.get() {
            return;
        }
        self.turn_display_off();
        self.dimmed.set(true);
        self.start_suspend_countdown();
        self.try_suspend();
    }

    pub fn set_policy(&self, timeout: i32, suspend_delay: i32) {
        let old = std::mem::take(&mut *self.policy_idle_timeouts.borrow_mut());
        for identifier in old {
            self.unwatch_idle(identifier);
        }
        self.timeout.set(timeout);
        self.suspend_delay.set(suspend_delay.max(0));
        self.suspend_timer.stop();
        if self.idle_sleep_applies() {
            self.suspend_due.set(false);
        }

        // Watched even for "never": the lock screen still goes dark. Watching
        // anew restarts its countdown, but only a fired notification reports
        // the return.
        if self.locked_idle_timeout.get() >= 0 && !self.locked_idle.get() {
            self.unwatch_idle(self.locked_idle_timeout.get());
            self.locked_idle_timeout.set(-1);
        }
        if self.locked_idle_timeout.get() < 0 {
            self.locked_idle_timeout.set(self.watch_idle(LOCKED_DISPLAY_OFF_TIMEOUT));
        }

        if timeout >= 0 {
            let first_fade = first_fade_at(timeout);
            let second_fade = second_fade_at(timeout);
            let mut watched = Vec::new();
            if first_fade > 0 {
                watched.push(self.watch_idle(first_fade));
            }
            if second_fade > first_fade && second_fade < timeout {
                watched.push(self.watch_idle(second_fade));
            }
            watched.push(self.watch_idle(timeout));
            *self.policy_idle_timeouts.borrow_mut() = watched;
        }

        if let (true, true, Some(since), true) = (
            self.display_off.get(),
            self.idle_sleep_applies(),
            self.display_off_since.get(),
            self.suspend_delay.get() > 0,
        ) {
            let remaining = i64::from(self.suspend_delay.get()) * 1000 - since.elapsed().as_millis() as i64;
            if remaining <= 0 {
                self.suspend_due.set(true);
                self.try_suspend();
            } else {
                self.suspend_timer.start_with(Duration::from_millis(remaining as u64));
            }
        }
    }

    fn on_screen_saver_active_changed(&self, active: bool) {
        self.locked.set(active);
        if active {
            // Locked after the person had already left: nobody is there to see it.
            if self.locked_idle.get() {
                self.turn_display_off_when_idle();
            }
            return;
        }
        self.dimmed.set(false);
        if self.idle_sleep_applies() {
            self.stop_suspend_countdown();
        }
        if !self.lid_closed.get() && self.display_off.get() {
            self.restore_display();
        }
    }

    fn on_logind_properties_changed(&self, changed: &bus::PropertyMap, invalidated: &[String]) {
        let inhibitors_changed = ["BlockInhibited", "BlockWeakInhibited", "DelayInhibited"]
            .iter()
            .any(|name| changed.contains_key(*name) || invalidated.iter().any(|other| other == name));
        if inhibitors_changed {
            self.try_suspend();
        }
    }

    fn on_suspend_timer_timeout(&self) {
        if !self.display_off.get() {
            return;
        }
        self.suspend_due.set(true);
        self.try_suspend();
    }

    fn lock_session(&self) -> bool {
        let Some(session) = &self.session else { return false };
        // Waits for the compositor to establish the lock before going on.
        match session.call(&screen_saver_target(), "Lock", &()) {
            Ok(_) => true,
            Err(error) => {
                warning!("Unable to lock the session: {}", error.message);
                false
            }
        }
    }

    fn logind_string(&self, name: &str) -> Option<String> {
        let system = self.system.as_ref()?;
        let value = system.get_property(&logind_target(), name).ok()?;
        String::try_from(value).ok()
    }

    fn try_suspend(&self) {
        if !self.suspend_due.get() || !self.display_off.get() || self.suspend_requested.get() {
            return;
        }
        // An idle inhibitor holds off sleeping for idleness, as it does
        // logind's own idle action, but not a closed lid; the suspend is
        // tried again when the inhibitors change.
        if !self.lid_sleeping.get()
            && (lists_idle(self.logind_string("BlockInhibited")) || lists_idle(self.logind_string("BlockWeakInhibited")))
        {
            return;
        }
        let Some(system) = &self.system else { return };
        // Not interactive: with a sleep inhibitor held, logind would otherwise
        // wait on a password prompt nobody can see. A refusal is tried again
        // when the inhibitors change.
        self.suspend_requested.set(true);
        let serial = self.suspend_serial.get() + 1;
        self.suspend_serial.set(serial);
        let weak = self.this.clone();
        let call = system.call_async(&logind_target(), "Suspend", &(false,), CallOptions::default(), move |reply| {
            let Some(policy) = weak.upgrade() else { return };
            if serial != policy.suspend_serial.get() {
                return;
            }
            if let Err(error) = reply {
                info!("Suspend refused: {}", error.message);
                policy.suspend_requested.set(false);
                return;
            }
            policy.suspend_due.set(false);
        });
        *self.suspend_call.borrow_mut() = call;
    }

    fn start_suspend_countdown(&self) {
        self.suspend_timer.stop();
        self.suspend_due.set(false);
        if !self.idle_sleep_applies() {
            return;
        }
        self.display_off_since.set(Some(Instant::now()));
        if self.suspend_delay.get() > 0 {
            self.suspend_timer.start_with(Duration::from_secs(self.suspend_delay.get() as u64));
        }
    }

    fn stop_suspend_countdown(&self) {
        self.suspend_timer.stop();
        self.suspend_due.set(false);
        self.display_off_since.set(None);
    }

    fn turn_display_off(&self) {
        if self.display_off.get() {
            return;
        }
        self.display_powered_off.set(self.set_display_power(false));
        if !self.display_powered_off.get() {
            if self.saved_brightness.get() < 0 {
                self.saved_brightness.set(self.screen_brightness());
            }
            if self.saved_brightness.get() > 0 {
                self.set_screen_brightness(0, IDLE_FADE);
            }
        }
        self.display_off.set(true);
    }

    fn restore_display(&self) {
        if self.display_powered_off.replace(false) {
            self.set_display_power(true);
        }
        if self.saved_brightness.get() > 0 {
            self.set_screen_brightness(self.saved_brightness.get(), brightness::DEFAULT_FADE);
        }
        self.saved_brightness.set(-1);
        self.display_off.set(false);
        self.display_off_since.set(None);
    }

    pub fn handle_lid_closed(&self) {
        self.lid_closed.set(true);
        if !self.lid_present.get() {
            return;
        }
        // The compositor decides whether an external display stays in use.
        self.docked_lid_retries.set(0);
        self.request_docked_lid(true);
    }

    fn sleep_with_lid_closed(&self, wait_for_lock: bool) {
        if !self.display_off.get() {
            // Suspends even without the lock: the compositor locks as the
            // displays go off and again before sleep.
            if wait_for_lock && !self.lock_session() {
                warning!("Suspending with the lid closed before the session is locked");
            }
            self.turn_display_off();
            self.dimmed.set(true);
        }
        self.lid_display_off.set(true);
        self.lid_sleeping.set(true);
        self.suspend_timer.stop();
        self.display_off_since.set(None);

        // logind's own lid handling sleeps through block inhibitors, and
        // sleeps again after a wake with the lid still closed.
        self.update_lid_switch_inhibitor();

        if !self.suspend_requested.get() {
            self.suspend_due.set(true);
            self.try_suspend();
        }
    }

    fn idle_sleep_applies(&self) -> bool {
        !self.lid_closed.get() || self.docked_lid_active.get()
    }

    pub fn handle_lid_opened(&self) {
        self.lid_closed.set(false);
        self.lid_sleeping.set(false);
        self.suspend_requested.set(false);
        self.stop_suspend_countdown();
        self.update_lid_switch_inhibitor();
        self.docked_lid_recheck.set(false);
        self.docked_lid_retries.set(0);
        self.docked_lid_retry_timer.stop();

        if self.docked_lid_pending.get() || self.docked_lid_active.get() {
            self.docked_lid_pending.set(false);
            self.docked_lid_active.set(false);
            self.request_docked_lid(false);
            self.lid_display_off.set(false);
            return;
        }
        if !self.lid_display_off.get() {
            return;
        }
        self.lid_display_off.set(false);
        self.restore_display();
    }

    fn request_docked_lid(&self, closed: bool) {
        self.docked_lid_retry_timer.stop();
        let serial = self.docked_lid_serial.get() + 1;
        self.docked_lid_serial.set(serial);
        let weak = self.this.clone();
        let sent = self.display.set_docked_lid_closed(
            closed,
            Some(Box::new(move |succeeded, error| {
                let Some(policy) = weak.upgrade() else { return };
                // A later lid event has superseded this request.
                if serial == policy.docked_lid_serial.get() {
                    policy.finish_docked_lid(closed, succeeded, error);
                }
            })),
        );
        self.docked_lid_pending.set(sent && closed);
        if !sent && closed {
            self.finish_docked_lid(true, false, error_code::UNAVAILABLE);
        }
    }

    fn finish_docked_lid(&self, closed: bool, succeeded: bool, error: u32) {
        let recheck = self.docked_lid_recheck.replace(false);
        self.docked_lid_pending.set(false);

        // A display change in progress answers Busy; ask again once it settles.
        if !succeeded && error == error_code::BUSY && self.docked_lid_retries.get() < DOCKED_LID_RETRIES {
            self.docked_lid_retries.set(self.docked_lid_retries.get() + 1);
            self.docked_lid_retry_timer.start();
            return;
        }
        self.docked_lid_retries.set(0);
        if !closed {
            return;
        }
        if succeeded {
            self.docked_lid_active.set(true);
            self.lid_display_off.set(true);
            if recheck {
                self.request_docked_lid(true);
            }
            return;
        }
        // After an undock the internal panel is already off, so a lock would
        // wait for a frame it never presents; powering every display off
        // locks the session instead.
        let was_docked = self.docked_lid_active.replace(false);
        self.sleep_with_lid_closed(!was_docked);
    }

    fn on_display_state_changed(&self) {
        let state: display::State = self.display.state();
        // Nothing is applied while a display change is still in progress.
        if state.applied_revision == 0 {
            return;
        }
        let topology = (state.instance_id, state.topology_generation, state.applied_revision);
        if *self.display_topology.borrow() == topology {
            return;
        }
        *self.display_topology.borrow_mut() = topology;

        // logind's lid handling is inhibited, so losing the external display
        // while docked would otherwise leave a closed laptop awake.
        if !self.lid_closed.get() {
            return;
        }
        if self.docked_lid_pending.get() {
            self.docked_lid_recheck.set(true);
        } else if self.docked_lid_active.get() {
            self.request_docked_lid(true);
        }
    }

    fn update_lid_switch_inhibitor(&self) {
        if !self.lid_present.get() || self.lid_sleeping.get() {
            self.lid_switch_inhibitor.borrow_mut().take();
            return;
        }
        let Some(system) = &self.system else { return };
        if self.lid_switch_inhibitor.borrow().is_some() || self.lid_switch_inhibiting.get() {
            return;
        }
        self.lid_switch_inhibiting.set(true);
        let weak = self.this.clone();
        let call = system.call_async(
            &logind_target(),
            "Inhibit",
            &("handle-lid-switch", "Danphe", "Danphe manages lid power policy", "block"),
            CallOptions::default(),
            move |reply| {
                let Some(policy) = weak.upgrade() else { return };
                policy.lid_switch_inhibiting.set(false);
                let inhibitor = reply
                    .as_ref()
                    .ok()
                    .and_then(|reply| reply.body().deserialize::<zbus::zvariant::OwnedFd>().ok())
                    .map(OwnedFd::from);
                let Some(inhibitor) = inhibitor else {
                    let message = reply.err().map(|error| error.message).unwrap_or_default();
                    warning!("Unable to inhibit systemd lid handling: {message}");
                    return;
                };
                // A lid that closed meanwhile stays with logind.
                if policy.lid_present.get() && !policy.lid_sleeping.get() {
                    *policy.lid_switch_inhibitor.borrow_mut() = Some(inhibitor);
                }
            },
        );
        *self.inhibit_call.borrow_mut() = call;
    }
}

impl Drop for DisplayPolicy {
    fn drop(&mut self) {
        let ids = std::mem::take(&mut *self.idle_ids.borrow_mut());
        if let Some(idle) = &self.idle {
            for identifier in ids {
                idle.remove_timeout(identifier);
            }
        }
    }
}

const POWER_GROUP: &str = "Power/";

fn normalized_timeout(timeout: i32) -> i32 {
    if timeout < 0 { -1 } else { timeout.max(1) }
}

fn read_timeout(settings: &Settings, key: &str, fallback: i32) -> i32 {
    if settings.contains(key) { normalized_timeout(settings.int_value(key, 0) as i32) } else { fallback }
}

/// The person's power choices, applied to the display policy.
pub struct PowerManager {
    settings: Settings,
    power_supply: Option<Rc<PowerSupply>>,
    display_policy: Rc<DisplayPolicy>,
    _subscriptions: RefCell<Vec<Subscription>>,
    battery_screen_off: Cell<i32>,
    ac_screen_off: Cell<i32>,
    ac_prevent_sleep: Cell<bool>,
    on_battery: Cell<bool>,
}

impl PowerManager {
    pub fn new(
        power_supply: Option<Rc<PowerSupply>>,
        brightness: Option<Rc<BrightnessManager>>,
        idle: Option<WaylandIdle>,
        settings: Settings,
        session: Option<Bus>,
        system: Option<Bus>,
    ) -> Rc<PowerManager> {
        let manager = Rc::new(PowerManager {
            settings,
            power_supply: power_supply.clone(),
            display_policy: DisplayPolicy::new(idle, brightness, session, system, display::SERVICE),
            _subscriptions: RefCell::new(Vec::new()),
            battery_screen_off: Cell::new(300),
            ac_screen_off: Cell::new(1200),
            ac_prevent_sleep: Cell::new(false),
            on_battery: Cell::new(false),
        });
        manager.load_settings();
        manager.on_battery.set(power_supply.as_ref().is_some_and(|supply| supply.on_battery()));

        if let Some(supply) = &power_supply {
            let weak = Rc::downgrade(&manager);
            let source = supply.power_source_changed().connect(move |_| {
                if let Some(manager) = weak.upgrade() {
                    manager.on_power_source_changed();
                }
            });
            let weak = Rc::downgrade(&manager);
            let presence = supply.lid_presence_changed().connect(move |_| {
                let Some(manager) = weak.upgrade() else { return };
                if let Some(supply) = &manager.power_supply {
                    manager.display_policy.set_lid_present(supply.has_lid());
                }
            });
            let weak = Rc::downgrade(&manager);
            let lid = supply.lid_changed().connect(move |_| {
                if let Some(manager) = weak.upgrade() {
                    manager.on_lid_changed();
                }
            });
            *manager._subscriptions.borrow_mut() = vec![source, presence, lid];
            manager.display_policy.set_lid_present(supply.has_lid());
        }
        manager.apply_policy();
        if power_supply.as_ref().is_some_and(|supply| supply.lid_closed()) {
            manager.display_policy.handle_lid_closed();
        }
        manager
    }

    fn load_settings(&self) {
        self.battery_screen_off.set(read_timeout(&self.settings, &format!("{POWER_GROUP}BatteryScreenOff"), 300));
        self.ac_screen_off.set(read_timeout(&self.settings, &format!("{POWER_GROUP}ACScreenOff"), 1200));
        self.ac_prevent_sleep.set(self.settings.bool_value(&format!("{POWER_GROUP}ACPreventSleep"), false));
    }

    fn apply_policy(&self) {
        let on_battery = self.on_battery.get();
        let timeout = if on_battery { self.battery_screen_off.get() } else { self.ac_screen_off.get() };
        // A delay of zero keeps the system awake while the display is off.
        let suspend_delay = if on_battery { 300 } else if self.ac_prevent_sleep.get() { 0 } else { 900 };
        self.display_policy.set_policy(timeout, suspend_delay);
    }

    pub fn set_battery_screen_off(&self, timeout: i32) {
        self.battery_screen_off.set(normalized_timeout(timeout));
        self.settings.set_int(&format!("{POWER_GROUP}BatteryScreenOff"), i64::from(self.battery_screen_off.get()));
        self.settings.sync();
        self.apply_policy();
    }

    pub fn set_ac_screen_off(&self, timeout: i32) {
        self.ac_screen_off.set(normalized_timeout(timeout));
        self.settings.set_int(&format!("{POWER_GROUP}ACScreenOff"), i64::from(self.ac_screen_off.get()));
        self.settings.sync();
        self.apply_policy();
    }

    pub fn set_ac_prevent_sleep(&self, prevent: bool) {
        self.ac_prevent_sleep.set(prevent);
        self.settings.set_bool(&format!("{POWER_GROUP}ACPreventSleep"), prevent);
        self.settings.sync();
        self.apply_policy();
    }

    pub fn set_dim_display_timeout(&self, timeout: i32) {
        self.set_battery_screen_off(timeout);
        self.set_ac_screen_off(timeout);
    }

    fn on_power_source_changed(&self) {
        self.on_battery.set(self.power_supply.as_ref().is_some_and(|supply| supply.on_battery()));
        self.apply_policy();
    }

    fn on_lid_changed(&self) {
        let Some(supply) = &self.power_supply else { return };
        if supply.lid_closed() {
            self.display_policy.handle_lid_closed();
        } else {
            self.display_policy.handle_lid_opened();
        }
    }
}

/// org.danphe.Services.Power.
pub struct PowerInterface {
    pub part: Part<PowerManager>,
}

#[interface(name = "org.danphe.Services.Power")]
impl PowerInterface {
    #[zbus(name = "setBatteryScreenOff")]
    async fn set_battery_screen_off(&self, value: i32) -> fdo::Result<()> {
        self.part.run(move |manager| manager.set_battery_screen_off(value)).await
    }

    #[zbus(name = "setACScreenOff")]
    async fn set_ac_screen_off(&self, value: i32) -> fdo::Result<()> {
        self.part.run(move |manager| manager.set_ac_screen_off(value)).await
    }

    #[zbus(name = "setACPreventSleep")]
    async fn set_ac_prevent_sleep(&self, value: bool) -> fdo::Result<()> {
        self.part.run(move |manager| manager.set_ac_prevent_sleep(value)).await
    }

    #[zbus(name = "setDimDisplayTimeout")]
    async fn set_dim_display_timeout(&self, value: i32) -> fdo::Result<()> {
        self.part.run(move |manager| manager.set_dim_display_timeout(value)).await
    }
}
