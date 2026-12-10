// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What runs on a window's frames: animations, scroll coasts and the
//! rubber band. A [`FrameClient`] registers with its window through a
//! [`Ticker`]; while ticking it is called once a frame with the frame's
//! time, and the window keeps frames coming.
//!
//! A window runs its clients with [`run_frame`] and tells them of input that
//! stops them with [`interrupt`]. Until windows do so from their own frames,
//! a ticking window's frames are driven by a timer at the display's usual
//! rate on the thread's event loop.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::event_loop::{EventLoop, TimerId};

use crate::window::{Window, WindowInner};

/// Why a window stops or settles what runs on its frames.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Interruption {
    /// A pointer button or a key went down in the window.
    Input,
    /// Fingers came to rest on the touchpad.
    FingersDown,
    /// A touchpad gesture began somewhere in the window.
    ScrollBegan,
    /// The window lost the keyboard.
    Deactivated,
}

/// Something that runs on its window's frames.
pub trait FrameClient {
    /// The frame's time, in nanoseconds of the monotonic clock: a frame
    /// clock stepping by whole refreshes rather than when rendering started.
    fn tick(&self, frame_time_ns: u64);

    fn interrupt(&self, _reason: Interruption) {}
}

/// Now, in nanoseconds of the monotonic clock frames are timed by.
pub fn monotonic_ns() -> u64 {
    let (seconds, nanoseconds) = monotonic();
    seconds * 1_000_000_000 + nanoseconds
}

pub(crate) fn monotonic() -> (u64, u64) {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: fills a timespec we own.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    (now.tv_sec as u64, now.tv_nsec as u64)
}

// A timer standing in for the window's frame callbacks.
const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);

struct Client {
    id: u64,
    window: Weak<WindowInner>,
    client: Weak<dyn FrameClient>,
    ticking: bool,
}

#[derive(Default)]
struct WindowFrames {
    window: Weak<WindowInner>,
    in_frame: bool,
    hover_deferred: bool,
    hover_stale: bool,
    driver: Option<TimerId>,
}

thread_local! {
    static CLIENTS: RefCell<Vec<Client>> = const { RefCell::new(Vec::new()) };
    static WINDOWS: RefCell<Vec<WindowFrames>> = const { RefCell::new(Vec::new()) };
    static NEXT_ID: Cell<u64> = const { Cell::new(1) };
    static MANUAL: Cell<bool> = const { Cell::new(false) };
}

fn with_window<R>(window: &Weak<WindowInner>, change: impl FnOnce(&mut WindowFrames) -> R) -> R {
    WINDOWS.with(|windows| {
        let mut windows = windows.borrow_mut();
        windows.retain(|frames| frames.window.strong_count() > 0);
        let index = match windows.iter().position(|frames| Weak::ptr_eq(&frames.window, window)) {
            Some(index) => index,
            None => {
                windows.push(WindowFrames { window: window.clone(), ..WindowFrames::default() });
                windows.len() - 1
            }
        };
        change(&mut windows[index])
    })
}

/// A frame client's place on its window's frames; dropping it leaves them.
pub struct Ticker {
    id: u64,
    window: Weak<WindowInner>,
}

impl Ticker {
    /// Registers `client` with `window`; without a window it never ticks.
    pub fn new(window: Option<&Window>, client: Weak<dyn FrameClient>) -> Ticker {
        let id = NEXT_ID.with(|next| next.replace(next.get() + 1));
        let window = window.map_or_else(Weak::new, |window| Rc::downgrade(window.inner()));
        CLIENTS.with(|clients| {
            clients.borrow_mut().push(Client { id, window: window.clone(), client, ticking: false });
        });
        Ticker { id, window }
    }

    /// The window whose frames it runs on, while it lives.
    pub fn window(&self) -> Option<Window> {
        self.window.upgrade().map(Window::from_inner)
    }

    pub fn is_ticking(&self) -> bool {
        CLIENTS.with(|clients| clients.borrow().iter().any(|client| client.id == self.id && client.ticking))
    }

    /// Ticks from the window's next frame on.
    pub fn start(&self) {
        let started = CLIENTS.with(|clients| {
            let mut clients = clients.borrow_mut();
            let Some(client) = clients.iter_mut().find(|client| client.id == self.id) else { return false };
            !std::mem::replace(&mut client.ticking, true)
        });
        if started {
            schedule_frames(&self.window);
        }
    }

    pub fn stop(&self) {
        CLIENTS.with(|clients| {
            if let Some(client) = clients.borrow_mut().iter_mut().find(|client| client.id == self.id) {
                client.ticking = false;
            }
        });
    }

    /// From a tick: this frame moves content fast under the pointer, so
    /// hover stays as it is until a frame that does not.
    pub fn defer_hover(&self) {
        if self.window.strong_count() > 0 {
            with_window(&self.window, |frames| frames.hover_deferred = true);
        }
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        // A thread going away has dropped its clients already.
        let _ = CLIENTS.try_with(|clients| clients.borrow_mut().retain(|client| client.id != self.id));
    }
}

/// Runs a window's ticking clients for the frame shown at `frame_time_ns`
/// (see [`FrameClient::tick`]), then has hover follow what moved under the
/// pointer, unless a client deferred it.
pub fn run_frame(window: &Window, frame_time_ns: u64) {
    if tick_clients(window, frame_time_ns) {
        window.inner().hover_maybe_changed();
    }
}

/// Whether the window's hover is stale: a frame of a client that deferred
/// it went by, and none since that left it to follow.
pub(crate) fn hover_stale(window: &Window) -> bool {
    let weak = Rc::downgrade(window.inner());
    with_window(&weak, |frames| frames.hover_stale)
}

pub(crate) fn clear_hover_stale(window: &Window) {
    let weak = Rc::downgrade(window.inner());
    with_window(&weak, |frames| frames.hover_stale = false);
}

/// Ticks the window's clients for the frame, as a window's own frame does
/// before it lays out; false when a client deferred hover this frame.
pub(crate) fn tick_clients(window: &Window, frame_time_ns: u64) -> bool {
    let weak = Rc::downgrade(window.inner());
    let ids: Vec<u64> = CLIENTS.with(|clients| {
        clients.borrow().iter().filter(|client| Weak::ptr_eq(&client.window, &weak)).map(|client| client.id).collect()
    });
    with_window(&weak, |frames| frames.in_frame = true);
    for id in ids {
        // A client may stop, or go away, in an earlier one's tick.
        let client = CLIENTS.with(|clients| {
            clients.borrow().iter().find(|client| client.id == id && client.ticking).and_then(|client| client.client.upgrade())
        });
        if let Some(client) = client {
            client.tick(frame_time_ns);
        }
    }
    with_window(&weak, |frames| {
        frames.in_frame = false;
        if std::mem::take(&mut frames.hover_deferred) {
            frames.hover_stale = true;
            false
        } else {
            frames.hover_stale = false;
            true
        }
    })
}

/// Tells every client of the window, ticking or not.
pub fn interrupt(window: &Window, reason: Interruption) {
    let weak = Rc::downgrade(window.inner());
    let clients: Vec<(u64, Weak<dyn FrameClient>)> = CLIENTS.with(|clients| {
        clients
            .borrow()
            .iter()
            .filter(|client| Weak::ptr_eq(&client.window, &weak))
            .map(|client| (client.id, client.client.clone()))
            .collect()
    });
    for (id, client) in clients {
        let registered = CLIENTS.with(|clients| clients.borrow().iter().any(|client| client.id == id));
        if let (true, Some(client)) = (registered, client.upgrade()) {
            client.interrupt(reason);
        }
    }
}

/// Whether a client of the window ticks, so it needs another frame.
pub fn has_ticking_clients(window: &Window) -> bool {
    let weak = Rc::downgrade(window.inner());
    CLIENTS.with(|clients| clients.borrow().iter().any(|client| client.ticking && Weak::ptr_eq(&client.window, &weak)))
}

/// Frames of this thread's windows run only through [`run_frame`], as in
/// tests that step through them at times of their own.
pub fn set_manual_frames(manual: bool) {
    MANUAL.with(|flag| flag.set(manual));
}

/// Something moved under the pointer outside a frame, as a wheel step: the
/// hover follows.
pub(crate) fn content_moved(window: &Window) {
    let weak = Rc::downgrade(window.inner());
    if !with_window(&weak, |frames| frames.in_frame) {
        window.inner().hover_maybe_changed();
    }
}

fn schedule_frames(window: &Weak<WindowInner>) {
    if window.strong_count() == 0 || MANUAL.with(Cell::get) {
        return;
    }
    // A window on screen runs its frames as the compositor asks for them;
    // the timer below stands in for one that draws none.
    if let Some(inner) = window.upgrade() {
        if inner.draws_frames() {
            inner.request_animation_frame();
            return;
        }
    }
    let Some(event_loop) = EventLoop::current() else { return };
    let running = with_window(window, |frames| frames.driver).is_some_and(|id| event_loop.is_timer_active(id));
    if running {
        return;
    }
    let weak = window.clone();
    let timer: Rc<Cell<Option<TimerId>>> = Rc::new(Cell::new(None));
    let own = timer.clone();
    let id = event_loop.start_timer(FRAME_INTERVAL, true, move || {
        let window = weak.upgrade().map(Window::from_inner);
        let done = match &window {
            Some(window) => {
                run_frame(window, monotonic_ns());
                !has_ticking_clients(window)
            }
            None => true,
        };
        if done {
            if let (Some(id), Some(event_loop)) = (own.get(), EventLoop::current()) {
                event_loop.stop_timer(id);
            }
        }
    });
    timer.set(Some(id));
    with_window(window, |frames| frames.driver = Some(id));
}

/// How an animation's progress follows its time.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Easing {
    Linear,
    #[default]
    InOutCubic,
    OutCubic,
    OutSine,
    InOutQuad,
    OutQuad,
    InQuad,
}

impl Easing {
    /// The eased progress at `t`, from 0 to 1.
    pub fn apply(self, t: f64) -> f64 {
        match self {
            Easing::Linear => t,
            Easing::InOutCubic => {
                if t < 0.5 {
                    4.0 * t * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powf(3.0) / 2.0
                }
            }
            Easing::OutCubic => 1.0 - (1.0 - t).powf(3.0),
            Easing::OutSine => (t * std::f64::consts::PI / 2.0).sin(),
            Easing::InOutQuad => {
                if t < 0.5 {
                    2.0 * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powf(2.0) / 2.0
                }
            }
            Easing::OutQuad => 1.0 - (1.0 - t) * (1.0 - t),
            Easing::InQuad => t * t,
        }
    }
}

/// How many times an animation runs.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Loops {
    Count(u32),
    Forever,
}

/// A value running from 0 to 1 over a duration, on its window's frames;
/// every frame shows it once.
pub struct Animation {
    state: Rc<AnimationState>,
}

struct AnimationState {
    ticker: Ticker,
    duration: Cell<Duration>,
    easing: Cell<Easing>,
    loops: Cell<Loops>,
    alternating: Cell<bool>,
    running: Cell<bool>,
    paused: Cell<bool>,
    // Set by the first frame after a start or a resume.
    start_ns: Cell<Option<u64>>,
    elapsed_ns: Cell<u64>,
    on_update: RefCell<Option<Rc<dyn Fn(f64)>>>,
    on_finished: RefCell<Option<Rc<dyn Fn()>>>,
}

impl Animation {
    /// A quarter of a second, eased in and out, once.
    pub fn new(window: Option<&Window>) -> Animation {
        let state = Rc::new_cyclic(|this: &Weak<AnimationState>| {
            let client: Weak<dyn FrameClient> = this.clone();
            AnimationState {
                ticker: Ticker::new(window, client),
                duration: Cell::new(Duration::from_millis(250)),
                easing: Cell::new(Easing::InOutCubic),
                loops: Cell::new(Loops::Count(1)),
                alternating: Cell::new(false),
                running: Cell::new(false),
                paused: Cell::new(false),
                start_ns: Cell::new(None),
                elapsed_ns: Cell::new(0),
                on_update: RefCell::new(None),
                on_finished: RefCell::new(None),
            }
        });
        Animation { state }
    }

    pub fn window(&self) -> Option<Window> {
        self.state.ticker.window()
    }

    pub fn set_duration(&self, duration: Duration) {
        self.state.duration.set(duration);
    }

    pub fn set_easing(&self, easing: Easing) {
        self.state.easing.set(easing);
    }

    pub fn set_loops(&self, loops: Loops) {
        self.state.loops.set(loops);
    }

    /// Every other loop runs backwards.
    pub fn set_alternating(&self, alternating: bool) {
        self.state.alternating.set(alternating);
    }

    /// With the eased progress, from 0 to 1, every frame.
    pub fn set_on_update(&self, update: impl Fn(f64) + 'static) {
        *self.state.on_update.borrow_mut() = Some(Rc::new(update));
    }

    pub fn set_on_finished(&self, finished: impl Fn() + 'static) {
        *self.state.on_finished.borrow_mut() = Some(Rc::new(finished));
    }

    /// From the beginning, at the next frame.
    pub fn start(&self) {
        let state = &self.state;
        state.running.set(true);
        state.paused.set(false);
        state.start_ns.set(None);
        state.elapsed_ns.set(0);
        state.ticker.start();
    }

    pub fn stop(&self) {
        self.state.stop();
    }

    pub fn pause(&self) {
        let state = &self.state;
        if !state.running.get() || state.paused.get() {
            return;
        }
        state.paused.set(true);
        state.ticker.stop();
    }

    /// Goes on from the progress made before the pause.
    pub fn resume(&self) {
        let state = &self.state;
        if !state.running.get() || !state.paused.get() {
            return;
        }
        state.paused.set(false);
        state.start_ns.set(None);
        state.ticker.start();
    }

    pub fn is_running(&self) -> bool {
        self.state.running.get()
    }
}

impl AnimationState {
    fn stop(&self) {
        self.running.set(false);
        self.paused.set(false);
        self.ticker.stop();
    }

    fn update(&self, value: f64) {
        let update = self.on_update.borrow().clone();
        if let Some(update) = update {
            update(value);
        }
    }
}

impl FrameClient for AnimationState {
    fn tick(&self, frame_time_ns: u64) {
        let start = self.start_ns.get().unwrap_or(frame_time_ns.wrapping_sub(self.elapsed_ns.get()));
        self.start_ns.set(Some(start));
        let elapsed = frame_time_ns.wrapping_sub(start);
        self.elapsed_ns.set(elapsed);

        let duration = (self.duration.get().as_nanos() as f64).max(1.0);
        let cycles = elapsed as f64 / duration;
        if let Loops::Count(loops) = self.loops.get() {
            if cycles >= loops as f64 {
                let backwards = self.alternating.get() && loops % 2 == 0;
                self.stop();
                self.update(if backwards { 0.0 } else { 1.0 });
                let finished = self.on_finished.borrow().clone();
                if let Some(finished) = finished {
                    finished();
                }
                return;
            }
        }

        let cycle = cycles.floor();
        let mut t = cycles - cycle;
        if self.alternating.get() && cycle as i64 % 2 == 1 {
            t = 1.0 - t;
        }
        self.update(self.easing.get().apply(t));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::Container;

    const START: u64 = 1_000_000_000;

    fn at(milliseconds: u64) -> u64 {
        START + milliseconds * 1_000_000
    }

    fn window() -> Window {
        set_manual_frames(true);
        let window = Window::new();
        window.resize(crate::geometry::SizeF::new(10.0, 10.0));
        window.set_content_view(Container::new());
        window
    }

    fn recorder(animation: &Animation) -> Rc<Cell<f64>> {
        let value = Rc::new(Cell::new(-1.0));
        let sink = value.clone();
        animation.set_on_update(move |v| sink.set(v));
        value
    }

    #[test]
    fn follows_frame_times() {
        let window = window();
        let animation = Animation::new(Some(&window));
        animation.set_duration(Duration::from_millis(1200));
        animation.set_easing(Easing::InOutCubic);
        animation.set_loops(Loops::Forever);
        animation.set_alternating(true);
        let value = recorder(&animation);
        animation.start();

        // The first frame anchors the start.
        run_frame(&window, at(0));
        assert_eq!(value.get(), 0.0);
        run_frame(&window, at(600));
        assert_eq!(value.get(), 0.5);
        run_frame(&window, at(1500));
        assert_eq!(value.get(), 0.9375);
    }

    #[test]
    fn pause_keeps_progress() {
        let window = window();
        let animation = Animation::new(Some(&window));
        animation.set_duration(Duration::from_millis(1000));
        animation.set_easing(Easing::Linear);
        let value = recorder(&animation);
        animation.start();

        run_frame(&window, at(0));
        run_frame(&window, at(250));
        animation.pause();
        run_frame(&window, at(5000));
        assert_eq!(value.get(), 0.25);
        animation.resume();
        run_frame(&window, at(6000));
        run_frame(&window, at(6500));
        assert_eq!(value.get(), 0.75);
    }

    #[test]
    fn finishes_at_its_end() {
        let window = window();
        let animation = Animation::new(Some(&window));
        animation.set_duration(Duration::from_millis(100));
        let value = recorder(&animation);
        let finished = Rc::new(Cell::new(false));
        let flag = finished.clone();
        animation.set_on_finished(move || flag.set(true));
        animation.start();

        run_frame(&window, at(0));
        assert!(has_ticking_clients(&window));
        run_frame(&window, at(150));
        assert!(finished.get());
        assert!(!animation.is_running());
        assert_eq!(value.get(), 1.0);
        assert!(!has_ticking_clients(&window));
    }

    // One animation's update drops another before its turn in the frame.
    #[test]
    fn a_client_may_go_away_in_a_frame() {
        let window = window();
        let first = Animation::new(Some(&window));
        let second = Rc::new(RefCell::new(Some(Animation::new(Some(&window)))));
        let updates = Rc::new(Cell::new(0));
        let count = updates.clone();
        second.borrow().as_ref().unwrap().set_on_update(move |_| count.set(count.get() + 1));
        let slot = second.clone();
        first.set_on_update(move |_| drop(slot.borrow_mut().take()));
        first.start();
        second.borrow().as_ref().unwrap().start();

        run_frame(&window, at(0));
        assert_eq!(updates.get(), 0);
        assert!(has_ticking_clients(&window));
    }

    #[test]
    fn interruptions_reach_every_client_of_the_window() {
        struct Listener(Cell<Option<Interruption>>);
        impl FrameClient for Listener {
            fn tick(&self, _: u64) {}
            fn interrupt(&self, reason: Interruption) {
                self.0.set(Some(reason));
            }
        }
        let window = window();
        let other = Window::new();
        let here = Rc::new(Listener(Cell::new(None)));
        let there = Rc::new(Listener(Cell::new(None)));
        let _a = Ticker::new(Some(&window), Rc::downgrade(&here) as Weak<dyn FrameClient>);
        let _b = Ticker::new(Some(&other), Rc::downgrade(&there) as Weak<dyn FrameClient>);
        interrupt(&window, Interruption::FingersDown);
        assert_eq!(here.0.get(), Some(Interruption::FingersDown));
        assert_eq!(there.0.get(), None);
    }

    #[test]
    fn easings_meet_at_their_ends() {
        for easing in [
            Easing::Linear,
            Easing::InOutCubic,
            Easing::OutCubic,
            Easing::OutSine,
            Easing::InOutQuad,
            Easing::OutQuad,
            Easing::InQuad,
        ] {
            assert_eq!(easing.apply(0.0), 0.0, "{easing:?}");
            assert!((easing.apply(1.0) - 1.0).abs() < 1e-12, "{easing:?}");
        }
        assert_eq!(Easing::InOutCubic.apply(0.25), 0.0625);
        assert_eq!(Easing::OutQuad.apply(0.5), 0.75);
    }
}
