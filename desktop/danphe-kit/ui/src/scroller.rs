// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Touchpad and wheel scrolling of one view, so every view of the session
//! scrolls alike.
//!
//! Fingers on the touchpad drag the content one to one; their samples are
//! resampled to each frame a few milliseconds in the past, so frames show
//! smooth movement however unevenly events arrive. Lifted with speed, the
//! content coasts and slows with friction; past an end it stretches and a
//! critically damped spring pulls it back. A wheel steps at once. A paged
//! view moves along one axis and settles on a viewport-sized page.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::event_loop::{EventLoop, TimerId};

use crate::animation::{self, FrameClient, Interruption, Ticker};
use crate::event::{CONTROL, Modifiers, SHIFT, ScrollEvent};
use crate::geometry::PointF;
use crate::window::Window;

// Coasting slows by this rate, per second.
const FRICTION: f64 = 4.5;
// The rubber band's spring, critically damped, per second.
const SPRING_FREQUENCY: f64 = 18.0;
const RUBBER_BAND_RESISTANCE: f64 = 0.55;
// Pixels per second.
const MINIMUM_FLICK_SPEED: f64 = 40.0;
const MAXIMUM_FLICK_SPEED: f64 = 6000.0;
const STOP_SPEED: f64 = 5.0;
// Hover follows a coast again below this speed, with about 22 pixels of it left.
const HOVER_RESUME_SPEED: f64 = 100.0;
// Times from here on are in milliseconds.
// Fingers that rest this long before lifting don't flick.
const VELOCITY_TIMEOUT: f64 = 80.0;
// The flick velocity is a line fitted to the last samples of this window.
const VELOCITY_WINDOW: f64 = 100.0;
const VELOCITY_SAMPLES: usize = 10;
// Frames predict past the last sample only while samples arrive at a steady rate.
const MINIMUM_SAMPLE_INTERVAL: f64 = 2.0;
const MAXIMUM_SAMPLE_INTERVAL: f64 = 20.0;
const MAXIMUM_PREDICTION: f64 = 8.0;
// Pixels per second: a release faster than this turns the page however little it moved.
const PAGE_FLICK_SPEED: f64 = 400.0;
const SNAP_DURATION: f64 = 180.0;
const SNAP_PAGE_DURATION: f64 = 220.0;
const MINIMUM_SNAP_DURATION: f64 = 120.0;
// A wheel counts as scrolling this long after its last step.
const WHEEL_STEP_DURATION: Duration = Duration::from_millis(120);
// Three lines of 15 pixels per wheel click.
const WHEEL_PIXELS_PER_120: f64 = 45.0 / 120.0;
// The compositor sends 10 axis units per click.
const WHEEL_PIXELS_PER_UNIT: f64 = 4.5;
const NEVER: f64 = f64::NEG_INFINITY;

/// Where one direction of a view may scroll.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Axis {
    pub minimum: f64,
    pub maximum: f64,
    pub viewport: f64,
    pub enabled: bool,
}

/// The view being scrolled.
pub trait ScrollTarget {
    fn horizontal_axis(&self) -> Axis;
    fn vertical_axis(&self) -> Axis;
    fn position(&self) -> PointF;
    /// A position past the bounds shows the view stretched over its edge.
    fn apply_position(&self, position: PointF);
    /// From the first movement until the view comes to rest.
    fn moving_changed(&self, _moving: bool) {}
}

thread_local! {
    static CLOCK: Cell<Option<fn() -> f64>> = const { Cell::new(None) };
    // Event times come from the compositor's clock; its offset to ours is
    // the smallest delivery delay seen.
    static EVENT_CLOCK_OFFSET: Cell<Option<f64>> = const { Cell::new(None) };
}

fn monotonic_ms() -> f64 {
    let (seconds, nanoseconds) = animation::monotonic();
    seconds as f64 * 1000.0 + nanoseconds as f64 / 1e6
}

// Between the bounds, or at the minimum when they cross; never panics.
fn bounded(position: f64, minimum: f64, maximum: f64) -> f64 {
    let maximum = if minimum < maximum { maximum } else { minimum };
    if position < minimum {
        minimum
    } else if maximum < position {
        maximum
    } else {
        position
    }
}

// Fuzzy, at 1e-12: the stop conditions were tuned with this comparison.
fn same(a: PointF, b: PointF) -> bool {
    (a.x - b.x).abs() <= 1e-12 && (a.y - b.y).abs() <= 1e-12
}

fn within(point: PointF, x: &Axis, y: &Axis) -> bool {
    point.x == bounded(point.x, x.minimum, x.maximum) && point.y == bounded(point.y, y.minimum, y.maximum)
}

const NO_AXES: u8 = 0;
const HORIZONTAL: u8 = 1;
const VERTICAL: u8 = 2;
const BOTH_AXES: u8 = HORIZONTAL | VERTICAL;

#[derive(Copy, Clone, Debug)]
struct Sample {
    time: f64,
    position: PointF,
}

// Positions of fingers ("drag positions") run unbounded; the content shows
// them through the rubber band (`drag_position`).
struct State {
    samples: Vec<Sample>,
    drag_position: PointF,
    shown_drag_position: PointF,
    coast_position: PointF,
    velocity: PointF,
    snap_target: PointF,
    snap_duration: PointF,
    snap_velocity: PointF,
    accumulated_delta: PointF,
    shown_time: f64,
    coast_time: f64,
    axes: u8,
    drag_axes: u8,
    input_gesture: bool,
    axis_chosen: bool,
    gesture: bool,
    coasting: bool,
    extrapolated: bool,
    consumed: bool,
    cancelled: bool,
    elastic: bool,
    paged: bool,
    scrolling: bool,
    frame_requested: bool,
}

impl State {
    fn new() -> State {
        State {
            samples: Vec::new(),
            drag_position: PointF::default(),
            shown_drag_position: PointF::default(),
            coast_position: PointF::default(),
            velocity: PointF::default(),
            snap_target: PointF::default(),
            snap_duration: PointF::default(),
            snap_velocity: PointF::default(),
            accumulated_delta: PointF::default(),
            shown_time: NEVER,
            coast_time: 0.0,
            axes: BOTH_AXES,
            drag_axes: NO_AXES,
            input_gesture: false,
            axis_chosen: false,
            gesture: false,
            coasting: false,
            extrapolated: false,
            consumed: false,
            cancelled: false,
            elastic: true,
            paged: false,
            scrolling: false,
            frame_requested: false,
        }
    }

    fn is_active(&self) -> bool {
        self.gesture || self.coasting
    }

    // Where the content shows fingers at `position`: one to one inside the
    // bounds, ever less past them.
    fn drag_position(&self, position: f64, axis: &Axis) -> f64 {
        let edge = bounded(position, axis.minimum, axis.maximum);
        if !self.elastic || axis.viewport <= 0.0 {
            return edge;
        }
        let distance = position - edge;
        if self.paged {
            // Each pixel past an end gives less, up to a quarter of a page.
            let limit = axis.viewport / 4.0;
            return edge + limit * distance / (distance.abs() + limit);
        }
        edge + distance * RUBBER_BAND_RESISTANCE / (1.0 + distance.abs() * RUBBER_BAND_RESISTANCE / axis.viewport)
    }

    // The inverse: where fingers would be to show the content at `position`.
    fn unbounded_position(&self, position: f64, axis: &Axis) -> f64 {
        let edge = bounded(position, axis.minimum, axis.maximum);
        let distance = position - edge;
        if !self.elastic || axis.viewport <= 0.0 {
            return edge;
        }
        if self.paged {
            let limit = axis.viewport / 4.0;
            return edge + limit * distance / 1.0f64.max(limit - distance.abs());
        }
        edge + distance / (RUBBER_BAND_RESISTANCE * 0.01f64.max(1.0 - distance.abs() / axis.viewport))
    }

    fn content_position(&self, target: &dyn ScrollTarget, drag: PointF) -> PointF {
        let mut content = target.position();
        if self.drag_axes & HORIZONTAL != 0 {
            content.x = self.drag_position(drag.x, &target.horizontal_axis());
        }
        if self.drag_axes & VERTICAL != 0 {
            content.y = self.drag_position(drag.y, &target.vertical_axis());
        }
        content
    }

    // The fingers at `time`, between samples or, with `extrapolate`, a
    // little past the last; whether it was past.
    fn resampled(&self, time: f64, extrapolate: bool) -> (PointF, bool) {
        let count = self.samples.len();
        let last = self.samples[count - 1];
        if time >= last.time {
            if !extrapolate || time == last.time || count < 2 {
                return (last.position, false);
            }
            let previous = self.samples[count - 2];
            let interval = last.time - previous.time;
            if !(MINIMUM_SAMPLE_INTERVAL..=MAXIMUM_SAMPLE_INTERVAL).contains(&interval) {
                return (last.position, false);
            }
            let ahead = (time - last.time).min((interval / 2.0).min(MAXIMUM_PREDICTION));
            return (last.position + (last.position - previous.position) * (ahead / interval), true);
        }
        for i in (1..count).rev() {
            let before = self.samples[i - 1];
            if before.time > time {
                continue;
            }
            let after = self.samples[i];
            let fraction = (time - before.time) / (after.time - before.time);
            return (before.position + (after.position - before.position) * fraction, false);
        }
        (self.samples[0].position, false)
    }

    // A least-squares line through the last samples is steadier than the
    // last interval, with millisecond timestamps and uneven delivery.
    fn flick_velocity(&self, target: &dyn ScrollTarget) -> PointF {
        let count = self.samples.len();
        let end = self.samples[count - 1].time;
        let mut first = count - 1;
        while first > 0 && count - first < VELOCITY_SAMPLES && end - self.samples[first - 1].time <= VELOCITY_WINDOW {
            first -= 1;
        }
        let samples = &self.samples[first..];
        let n = samples.len() as f64;
        let mut mean_time = 0.0;
        let mut mean_position = PointF::default();
        for sample in samples {
            mean_time += sample.time / n;
            mean_position += self.content_position(target, sample.position) / n;
        }
        let mut time_variance = 0.0;
        let mut covariance = PointF::default();
        for sample in samples {
            let time = sample.time - mean_time;
            time_variance += time * time;
            covariance += (self.content_position(target, sample.position) - mean_position) * time;
        }
        if time_variance <= 0.0 {
            return PointF::default();
        }
        let limit = |velocity: f64| {
            if velocity.abs() < MINIMUM_FLICK_SPEED {
                0.0
            } else {
                bounded(velocity, -MAXIMUM_FLICK_SPEED, MAXIMUM_FLICK_SPEED)
            }
        };
        let velocity = covariance * (1000.0 / time_variance);
        PointF::new(limit(velocity.x), limit(velocity.y))
    }

    // The page a release at `velocity` lands on.
    fn page_target(position: f64, velocity: f64, axis: &Axis) -> f64 {
        if !axis.enabled || axis.viewport <= 0.0 {
            return position;
        }
        let page = (position - axis.minimum) / axis.viewport;
        let mut target = page.round();
        if velocity > PAGE_FLICK_SPEED {
            target = page.floor() + 1.0;
        } else if velocity < -PAGE_FLICK_SPEED {
            target = page.ceil() - 1.0;
        }
        bounded(axis.minimum + target * axis.viewport, axis.minimum, axis.maximum)
    }

    fn nearest_page(position: f64, axis: &Axis) -> f64 {
        State::page_target(position, 0.0, axis)
    }

    // A page snap's duration and start velocity from `from` to `to`.
    fn snap(&self, from: f64, to: f64, velocity: f64, axis: &Axis) -> (f64, f64) {
        let distance = (to - from).abs();
        let mut duration = SNAP_DURATION + SNAP_PAGE_DURATION * 1.0f64.min(distance / axis.viewport);
        if axis.enabled && (to - from) * velocity < 0.0 {
            // Heading away, as past an end, the page turns round from the
            // speed it was shown at instead of jumping back.
            let unbounded = self.unbounded_position(from, axis);
            let start = velocity * (self.drag_position(unbounded + 0.5, axis) - self.drag_position(unbounded - 0.5, axis));
            return (duration, start);
        }
        // The ease out starts at three times its average speed. Fingers
        // faster than that shorten it, so a quick release doesn't brake.
        if (to - from) * velocity > 0.0 {
            duration = MINIMUM_SNAP_DURATION.max(duration.min(3000.0 * distance / velocity.abs()));
        }
        if distance == 0.0 {
            duration = 0.0;
        }
        let start = if duration > 0.0 { 3000.0 * (to - from) / duration } else { 0.0 };
        (duration, start)
    }

    // Moves one axis of a coast on by `seconds`: friction inside the
    // bounds, the spring past them.
    fn advance_axis(&self, position: &mut f64, velocity: &mut f64, axis: &Axis, seconds: f64) {
        let edge = bounded(*position, axis.minimum, axis.maximum);
        if !axis.enabled || (!self.elastic && edge != *position) {
            *position = edge;
            *velocity = 0.0;
            return;
        }

        if edge != *position {
            let offset = *position - edge;
            let coefficient = *velocity + SPRING_FREQUENCY * offset;
            let decay = (-SPRING_FREQUENCY * seconds).exp();
            *position = edge + (offset + coefficient * seconds) * decay;
            *velocity = (*velocity - SPRING_FREQUENCY * coefficient * seconds) * decay;
            if (*position - edge).abs() < 0.5 && velocity.abs() < STOP_SPEED {
                *position = edge;
                *velocity = 0.0;
            }
            return;
        }

        let initial_position = *position;
        let initial_velocity = *velocity;
        let decay = (-FRICTION * seconds).exp();
        *position += *velocity * (1.0 - decay) / FRICTION;
        *velocity *= decay;
        let limit = bounded(*position, axis.minimum, axis.maximum);
        if limit != *position {
            if self.elastic {
                // The frame splits at the edge, so the rebound doesn't
                // depend on the refresh rate.
                let crossing = -(-(limit - initial_position) * FRICTION / initial_velocity).ln_1p() / FRICTION;
                let remaining = 0.0f64.max(seconds - crossing);
                let edge_velocity = initial_velocity * (-FRICTION * crossing).exp();
                let spring_decay = (-SPRING_FREQUENCY * remaining).exp();
                *position = limit + edge_velocity * remaining * spring_decay;
                *velocity = edge_velocity * (1.0 - SPRING_FREQUENCY * remaining) * spring_decay;
            } else {
                *position = limit;
                *velocity = 0.0;
            }
        } else if velocity.abs() < STOP_SPEED {
            *velocity = 0.0;
        }
    }
}

/// Scrolls one view by the touchpad and the wheel, on its window's frames.
pub struct Scroller {
    this: Weak<Scroller>,
    target: Rc<dyn ScrollTarget>,
    ticker: Ticker,
    // Never borrowed across a call to the target, which may call back.
    state: RefCell<State>,
    writing: Cell<bool>,
    wheel_step: Cell<Option<TimerId>>,
}

impl Scroller {
    /// A frame shows the fingers this many milliseconds in the past, so
    /// most frames interpolate between samples.
    pub const RESAMPLE_LATENCY: f64 = 5.0;

    /// Scrolls `target` on the frames of `window`. The target usually holds
    /// its view weakly, as the view holds the scroller.
    pub fn new(window: Option<&Window>, target: Rc<dyn ScrollTarget>) -> Rc<Scroller> {
        Rc::new_cyclic(|this: &Weak<Scroller>| {
            let client: Weak<dyn FrameClient> = this.clone();
            Scroller {
                this: this.clone(),
                target,
                ticker: Ticker::new(window, client),
                state: RefCell::new(State::new()),
                writing: Cell::new(false),
                wheel_step: Cell::new(None),
            }
        })
    }

    /// Milliseconds of the monotonic clock, or of the clock tests set.
    pub fn clock() -> f64 {
        CLOCK.with(Cell::get).map_or_else(monotonic_ms, |clock| clock())
    }

    /// Replaces the clock on this thread; `None` restores the monotonic one.
    pub fn set_clock(clock: Option<fn() -> f64>) {
        CLOCK.with(|slot| slot.set(clock));
        EVENT_CLOCK_OFFSET.with(|offset| offset.set(None));
    }

    pub fn window(&self) -> Option<Window> {
        self.ticker.window()
    }

    /// Past the ends the content stretches and springs back.
    pub fn set_elastic(&self, elastic: bool) {
        self.state.borrow_mut().elastic = elastic;
    }

    /// Settles on whole viewport-sized pages, along one axis at a time.
    pub fn set_paged(&self, paged: bool) {
        self.state.borrow_mut().paged = paged;
    }

    /// A gesture or a coast is under way.
    pub fn is_active(&self) -> bool {
        self.state.borrow().is_active()
    }

    /// The view moves, or a wheel stepped it a moment ago.
    pub fn is_scrolling(&self) -> bool {
        self.state.borrow().scrolling
    }

    /// Whether the event moved the view, or belongs to a gesture that did.
    pub fn handle_scroll(&self, event: &ScrollEvent) -> bool {
        let handled = self.handle_event(event);
        self.update_scrolling();
        handled
    }

    /// Stops what is under way. With `restore_bounds` an overscrolled view
    /// goes back inside its bounds, and a paged one to the page it was
    /// heading for.
    pub fn cancel(&self, restore_bounds: bool) {
        self.reset(restore_bounds);
        self.update_scrolling();
    }

    /// Ends a coast where it is shown; an overscrolled view still settles.
    pub fn stop_coast(&self) {
        if self.state.borrow().coasting {
            self.settle();
        }
    }

    /// Something else moved the view.
    pub fn view_moved(&self) {
        if !self.writing.get() {
            self.cancel(false);
        }
    }

    fn set_position(&self, position: PointF) {
        self.writing.set(true);
        self.target.apply_position(position);
        self.writing.set(false);
    }

    fn schedule_frame(&self) {
        self.state.borrow_mut().frame_requested = true;
        if !self.ticker.is_ticking() {
            self.ticker.start();
        }
    }

    fn event_time(event: &ScrollEvent) -> f64 {
        let now = Scroller::clock();
        if event.time == 0 {
            return now;
        }
        let timestamp = event.time as f64;
        let offset = now - timestamp;
        EVENT_CLOCK_OFFSET.with(|known| {
            // A jump the other way is a new clock or a wrapped timestamp.
            let current = match known.get() {
                Some(known_offset) if offset >= known_offset && offset <= known_offset + 1000.0 => known_offset,
                _ => {
                    known.set(Some(offset));
                    offset
                }
            };
            timestamp + current
        })
    }

    fn update_scrolling(&self) {
        let changed = {
            let mut state = self.state.borrow_mut();
            let scrolling = (state.gesture && state.consumed) || state.coasting || self.wheel_step.get().is_some();
            (scrolling != state.scrolling).then(|| {
                state.scrolling = scrolling;
                scrolling
            })
        };
        if let Some(scrolling) = changed {
            self.target.moving_changed(scrolling);
        }
    }

    fn reset(&self, restore_bounds: bool) {
        let (was_active, snapping, moved, paged, snap_target) = {
            let mut state = self.state.borrow_mut();
            let was_active = state.is_active();
            let snapping = state.paged && state.coasting;
            let moved = state.paged && state.gesture && state.consumed;
            state.gesture = false;
            state.coasting = false;
            state.extrapolated = false;
            state.consumed = false;
            state.velocity = PointF::default();
            state.samples.clear();
            state.cancelled |= was_active;
            (was_active, snapping, moved, state.paged, state.snap_target)
        };
        if !restore_bounds || !was_active {
            return;
        }
        let x = self.target.horizontal_axis();
        let y = self.target.vertical_axis();
        let current = self.target.position();
        if snapping {
            self.set_position(snap_target);
        } else if moved {
            self.set_position(PointF::new(State::nearest_page(current.x, &x), State::nearest_page(current.y, &y)));
        } else if !paged {
            self.set_position(PointF::new(bounded(current.x, x.minimum, x.maximum), bounded(current.y, y.minimum, y.maximum)));
        }
    }

    // Lets what moves come to rest by itself from where it is shown.
    fn settle(&self) {
        let time = {
            let state = self.state.borrow();
            // A page snap is how a paged view settles.
            if state.paged && state.coasting {
                return;
            }
            if state.shown_time == NEVER { Scroller::clock() - Scroller::RESAMPLE_LATENCY } else { state.shown_time }
        };
        self.reset(false);
        self.start_coast(self.target.position(), time);
        self.update_scrolling();
    }

    fn begin(&self) {
        let x = self.target.horizontal_axis();
        let y = self.target.vertical_axis();
        let current = self.target.position();
        let mut state = self.state.borrow_mut();
        state.gesture = true;
        // A page snap runs on until the fingers move.
        state.coasting = state.paged && state.coasting;
        state.extrapolated = false;
        state.consumed = false;
        state.cancelled = false;
        state.velocity = PointF::default();
        state.accumulated_delta = PointF::default();
        state.samples.clear();
        state.axes = BOTH_AXES;
        state.drag_axes = NO_AXES;
        state.axis_chosen = false;
        state.shown_time = NEVER;
        state.drag_position = PointF::new(state.unbounded_position(current.x, &x), state.unbounded_position(current.y, &y));
        state.shown_drag_position = state.drag_position;
    }

    fn handle_event(&self, event: &ScrollEvent) -> bool {
        let time = Scroller::event_time(event);
        // Deltas here point the way the fingers drag the content: away from
        // the end the event's deltas point to.
        if !event.precise {
            // A wheel is left to the paged view's own paging.
            if self.state.borrow().paged {
                return false;
            }
            let delta = if event.value120_x != 0 || event.value120_y != 0 {
                PointF::new(-(event.value120_x as f64) * WHEEL_PIXELS_PER_120, -(event.value120_y as f64) * WHEEL_PIXELS_PER_120)
            } else {
                PointF::new(-event.delta_x, -event.delta_y) * WHEEL_PIXELS_PER_UNIT
            };
            return self.handle_delta(delta, time, true, event.modifiers);
        }

        // A touchpad gesture has no begin of its own: the first finger event
        // starts it, and the stop ends it.
        if event.stop {
            let consumed = {
                let mut state = self.state.borrow_mut();
                state.input_gesture = false;
                if !state.gesture {
                    return false;
                }
                state.consumed
            };
            self.release(time);
            return consumed;
        }
        let begins = {
            let mut state = self.state.borrow_mut();
            if !state.input_gesture {
                state.input_gesture = true;
                true
            } else {
                !state.gesture && !state.cancelled
            }
        };
        if begins {
            self.begin();
        }
        if self.state.borrow().cancelled {
            return true;
        }
        self.handle_delta(PointF::new(-event.delta_x, -event.delta_y), time, false, event.modifiers)
    }

    fn handle_delta(&self, delta: PointF, time: f64, wheel: bool, modifiers: Modifiers) -> bool {
        let x = self.target.horizontal_axis();
        let y = self.target.vertical_axis();
        let mut delta = delta;

        if wheel {
            self.cancel(true);
            if modifiers & SHIFT != 0 || (!y.enabled && x.enabled && delta.x == 0.0) {
                delta = PointF::new(delta.y, 0.0);
            }
            if modifiers & CONTROL != 0 {
                // A page at a time.
                delta.x = if delta.x == 0.0 { 0.0 } else { x.viewport.copysign(delta.x) };
                delta.y = if delta.y == 0.0 { 0.0 } else { y.viewport.copysign(delta.y) };
            }
        }

        let gesture = {
            let mut state = self.state.borrow_mut();
            if state.gesture && !state.axis_chosen {
                state.accumulated_delta += delta;
                let dx = state.accumulated_delta.x.abs();
                let dy = state.accumulated_delta.y.abs();
                if dx.max(dy) >= 6.0 {
                    if state.paged {
                        state.axes = if dx > dy { HORIZONTAL } else { VERTICAL };
                    } else if dx > 2.5 * dy {
                        state.axes = HORIZONTAL;
                    } else if dy > 2.5 * dx {
                        state.axes = VERTICAL;
                    }
                    state.axis_chosen = true;
                    // A pager moves only once the direction is known, then by all of it.
                    if state.paged {
                        delta = state.accumulated_delta;
                        // The seed took the first movement on both axes; keep the pager's.
                        let (drag, axes) = (state.drag_position, state.axes);
                        if let Some(seed) = state.samples.first_mut() {
                            if !x.enabled || axes != HORIZONTAL {
                                seed.position.x = drag.x;
                            }
                            if !y.enabled || axes != VERTICAL {
                                seed.position.y = drag.y;
                            }
                        }
                    }
                } else if state.paged {
                    // Frames then ease into the held-back movement instead of jumping to it.
                    if state.samples.is_empty() && !state.coasting && !delta.is_null() {
                        let position = state.drag_position - delta;
                        state.samples.push(Sample { time, position });
                    }
                    return false;
                }
            }
            if !x.enabled || (state.gesture && state.axes & HORIZONTAL == 0) {
                delta.x = 0.0;
            }
            if !y.enabled || (state.gesture && state.axes & VERTICAL == 0) {
                delta.y = 0.0;
            }
            if delta.is_null() {
                return state.gesture && state.consumed;
            }
            state.gesture
        };

        if gesture {
            let moved = {
                let mut state = self.state.borrow_mut();
                if state.coasting {
                    // Moving fingers catch a page snap where it is shown.
                    state.coasting = false;
                    let current = self.target.position();
                    state.drag_position = PointF::new(state.unbounded_position(current.x, &x), state.unbounded_position(current.y, &y));
                    state.shown_drag_position = state.drag_position;
                }
                // After a pause, movement goes on from the predicted position
                // on screen rather than stepping back to the last sample.
                let paused = state.samples.last().is_some_and(|last| time - last.time > MAXIMUM_SAMPLE_INTERVAL);
                if state.extrapolated && paused {
                    state.drag_position = state.shown_drag_position;
                    let sample = Sample { time: state.shown_time, position: state.shown_drag_position };
                    state.samples.push(sample);
                    state.extrapolated = false;
                }
                if delta.x != 0.0 {
                    state.drag_axes |= HORIZONTAL;
                }
                if delta.y != 0.0 {
                    state.drag_axes |= VERTICAL;
                }
                let previous = state.content_position(&*self.target, state.drag_position);
                state.drag_position -= delta;
                if !state.elastic {
                    state.drag_position = PointF::new(
                        bounded(state.drag_position.x, x.minimum, x.maximum),
                        bounded(state.drag_position.y, y.minimum, y.maximum),
                    );
                }
                let next = state.content_position(&*self.target, state.drag_position);
                let moved = !same(next, previous);
                state.consumed |= moved;
                moved
            };
            self.add_sample(time);
            return moved || self.state.borrow().consumed;
        }

        let previous = self.target.position();
        let next = PointF::new(bounded(previous.x - delta.x, x.minimum, x.maximum), bounded(previous.y - delta.y, y.minimum, y.maximum));
        self.set_position(next);
        let moved = !same(next, previous);
        if wheel && moved {
            self.restart_wheel_step();
        }
        let mut state = self.state.borrow_mut();
        if state.coasting {
            state.coast_position = next;
        }
        state.consumed |= moved;
        moved || (state.gesture && state.consumed)
    }

    fn restart_wheel_step(&self) {
        let Some(event_loop) = EventLoop::current() else { return };
        if let Some(timer) = self.wheel_step.take() {
            event_loop.stop_timer(timer);
        }
        let this = self.this.clone();
        let timer = event_loop.start_timer(WHEEL_STEP_DURATION, false, move || {
            if let Some(scroller) = this.upgrade() {
                scroller.wheel_step.set(None);
                scroller.update_scrolling();
            }
        });
        self.wheel_step.set(Some(timer));
    }

    fn add_sample(&self, time: f64) {
        let time = {
            let mut state = self.state.borrow_mut();
            let time = state.samples.last().map_or(time, |last| time.max(last.time));
            let position = state.drag_position;
            state.samples.push(Sample { time, position });
            state.extrapolated = false;
            let oldest = time - 2.0 * VELOCITY_WINDOW;
            let stale = state.samples.iter().take_while(|sample| sample.time < oldest).count();
            state.samples.drain(..stale);
            time
        };
        if self.window().is_some() {
            self.schedule_frame();
        } else {
            self.advance(time + Scroller::RESAMPLE_LATENCY);
        }
    }

    fn release(&self, time: f64) {
        let (position, start) = {
            let mut state = self.state.borrow_mut();
            state.gesture = false;
            // Fingers that never moved a paged view leave it as it is, snapping or not.
            if state.paged && !state.consumed {
                if !state.coasting {
                    state.samples.clear();
                }
                return;
            }
            let Some(last) = state.samples.last().copied() else {
                state.velocity = PointF::default();
                if state.coasting {
                    return;
                }
                drop(state);
                self.start_coast(self.target.position(), time);
                return;
            };
            state.velocity = if time - last.time > VELOCITY_TIMEOUT { PointF::default() } else { state.flick_velocity(&*self.target) };
            if !state.velocity.is_null() {
                // The fingers left with the last sample; frames before it still show samples.
                (state.content_position(&*self.target, last.position), last.time)
            } else if state.extrapolated {
                state.samples.clear();
                (state.content_position(&*self.target, state.shown_drag_position), state.shown_time.max(time))
            } else {
                (state.content_position(&*self.target, last.position), last.time.max(time))
            }
        };
        self.start_coast(position, start);
    }

    fn start_coast(&self, position: PointF, time: f64) {
        let x = self.target.horizontal_axis();
        let y = self.target.vertical_axis();
        let current = self.target.position();
        let coasting = {
            let mut state = self.state.borrow_mut();
            state.coast_position = position;
            state.coast_time = time;
            if state.paged {
                let target = PointF::new(
                    State::page_target(position.x, state.velocity.x, &x),
                    State::page_target(position.y, state.velocity.y, &y),
                );
                let (duration_x, velocity_x) = state.snap(position.x, target.x, state.velocity.x, &x);
                let (duration_y, velocity_y) = state.snap(position.y, target.y, state.velocity.y, &y);
                state.snap_target = target;
                state.snap_duration = PointF::new(duration_x, duration_y);
                state.snap_velocity = PointF::new(velocity_x, velocity_y);
                state.coasting = !same(position, target) || !state.snap_velocity.is_null() || !same(position, current);
            } else {
                state.coasting = !state.velocity.is_null() || !same(position, current) || !within(position, &x, &y);
            }
            if !state.coasting {
                state.samples.clear();
            }
            state.coasting
        };
        if coasting {
            self.schedule_frame();
        }
    }

    // Shows the frame for `frame_time`, in clock milliseconds.
    fn advance(&self, frame_time: f64) {
        let time = frame_time - Scroller::RESAMPLE_LATENCY;
        let (next, pending) = {
            let mut state = self.state.borrow_mut();
            if !state.is_active() {
                return;
            }
            // A frame clock that ran ahead and was set back shows nothing new
            // until it catches up, but must not stop asking for frames.
            if time < state.shown_time {
                drop(state);
                self.schedule_frame();
                return;
            }
            let shown = if state.gesture && !state.coasting {
                let Some(last) = state.samples.last().copied() else { return };
                let (drag, extrapolated) = state.resampled(time, true);
                state.shown_drag_position = drag;
                state.extrapolated = extrapolated;
                (state.content_position(&*self.target, drag), time < last.time)
            } else if state.coasting && time < state.coast_time {
                let next = if state.samples.is_empty() {
                    self.target.position()
                } else {
                    state.content_position(&*self.target, state.resampled(time, false).0)
                };
                (next, true)
            } else if state.coasting && state.paged {
                let elapsed = time - state.coast_time;
                // A cubic Hermite from the start velocity to rest on the target.
                let eased = |from: f64, to: f64, velocity: f64, duration: f64| {
                    if elapsed >= duration {
                        return to;
                    }
                    let progress = elapsed / duration;
                    let remaining = 1.0 - progress;
                    to + (from - to) * (1.0 + 2.0 * progress) * remaining * remaining
                        + velocity * duration / 1000.0 * progress * remaining * remaining
                };
                let next = PointF::new(
                    eased(state.coast_position.x, state.snap_target.x, state.snap_velocity.x, state.snap_duration.x),
                    eased(state.coast_position.y, state.snap_target.y, state.snap_velocity.y, state.snap_duration.y),
                );
                if elapsed >= state.snap_duration.x.max(state.snap_duration.y) {
                    state.coasting = false;
                    state.samples.clear();
                }
                (next, state.coasting)
            } else if state.coasting {
                let x = self.target.horizontal_axis();
                let y = self.target.vertical_axis();
                let seconds = (time - state.coast_time) / 1000.0;
                let (mut position, mut velocity) = (state.coast_position, state.velocity);
                state.advance_axis(&mut position.x, &mut velocity.x, &x, seconds);
                state.advance_axis(&mut position.y, &mut velocity.y, &y, seconds);
                state.coast_position = position;
                state.velocity = velocity;
                state.coast_time = time;
                if velocity.is_null()
                    && position.x >= x.minimum
                    && position.x <= x.maximum
                    && position.y >= y.minimum
                    && position.y <= y.maximum
                {
                    state.coasting = false;
                    state.samples.clear();
                }
                (position, state.coasting)
            } else {
                return;
            };
            state.shown_time = time;
            shown
        };
        let changed = !same(next, self.target.position());
        self.set_position(next);
        if changed || pending {
            self.schedule_frame();
        }
        self.update_scrolling();
    }

    // Whether this frame moves the content fast under the pointer.
    fn moves_fast(&self) -> bool {
        let state = self.state.borrow();
        if state.gesture && state.consumed {
            return true;
        }
        if !state.coasting {
            return false;
        }
        // A rubber band's speed crosses zero where it turns round.
        state.paged
            || !within(self.target.position(), &self.target.horizontal_axis(), &self.target.vertical_axis())
            || state.velocity.x.hypot(state.velocity.y) > HOVER_RESUME_SPEED
    }
}

impl FrameClient for Scroller {
    fn tick(&self, frame_time_ns: u64) {
        self.state.borrow_mut().frame_requested = false;
        self.advance(frame_time_ns as f64 / 1e6);
        if !self.state.borrow().frame_requested {
            self.ticker.stop();
        }
        if self.moves_fast() {
            self.ticker.defer_hover();
        }
    }

    fn interrupt(&self, reason: Interruption) {
        match reason {
            Interruption::Input | Interruption::Deactivated => self.cancel(true),
            Interruption::FingersDown => self.stop_coast(),
            // An untouched overscrolled view still settles; the touched view takes over.
            Interruption::ScrollBegan => {
                if self.is_active() {
                    self.settle();
                }
            }
        }
    }
}

impl Drop for Scroller {
    fn drop(&mut self) {
        if let (Some(timer), Some(event_loop)) = (self.wheel_step.take(), EventLoop::current()) {
            event_loop.stop_timer(timer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elastic() -> State {
        State::new()
    }

    fn axis(maximum: f64, viewport: f64) -> Axis {
        Axis { minimum: 0.0, maximum, viewport, enabled: true }
    }

    #[test]
    fn rubber_band_gives_ever_less_and_inverts() {
        let state = elastic();
        let axis = axis(1000.0, 300.0);
        assert_eq!(state.drag_position(500.0, &axis), 500.0);
        let past = state.drag_position(1100.0, &axis);
        assert!(past > 1000.0 && past < 1055.0);
        assert!((state.unbounded_position(past, &axis) - 1100.0).abs() < 1e-9);
        let before = state.drag_position(-100.0, &axis);
        assert!((state.unbounded_position(before, &axis) + 100.0).abs() < 1e-9);
    }

    #[test]
    fn pages_follow_the_release() {
        let axis = axis(1200.0, 300.0);
        assert_eq!(State::page_target(140.0, 0.0, &axis), 0.0);
        assert_eq!(State::page_target(160.0, 0.0, &axis), 300.0);
        assert_eq!(State::page_target(40.0, 500.0, &axis), 300.0);
        assert_eq!(State::page_target(260.0, -500.0, &axis), 0.0);
        assert_eq!(State::page_target(1250.0, 900.0, &axis), 1200.0);
    }

    #[test]
    fn friction_slows_a_coast_and_the_spring_brings_it_back() {
        let state = elastic();
        let axis = axis(1000.0, 300.0);
        let (mut position, mut velocity) = (500.0, 1000.0);
        state.advance_axis(&mut position, &mut velocity, &axis, 0.1);
        assert!(position > 580.0 && position < 600.0);
        assert!(velocity < 1000.0 && velocity > 600.0);

        let (mut position, mut velocity) = (1050.0, 0.0);
        for _ in 0..200 {
            state.advance_axis(&mut position, &mut velocity, &axis, 1.0 / 60.0);
        }
        assert_eq!((position, velocity), (1000.0, 0.0));
    }

    // A target the scroller moves on its own, without a window.
    struct Plain {
        position: Cell<PointF>,
        moving: Cell<bool>,
    }

    impl ScrollTarget for Plain {
        fn horizontal_axis(&self) -> Axis {
            Axis::default()
        }
        fn vertical_axis(&self) -> Axis {
            axis(1700.0, 300.0)
        }
        fn position(&self) -> PointF {
            self.position.get()
        }
        fn apply_position(&self, position: PointF) {
            self.position.set(position);
        }
        fn moving_changed(&self, moving: bool) {
            self.moving.set(moving);
        }
    }

    #[test]
    fn without_a_window_fingers_move_the_target_at_once() {
        thread_local!(static NOW: Cell<f64> = const { Cell::new(0.0) });
        Scroller::set_clock(Some(|| NOW.with(Cell::get)));
        let target = Rc::new(Plain { position: Cell::new(PointF::new(0.0, 500.0)), moving: Cell::new(false) });
        let scroller = Scroller::new(None, target.clone());
        for (i, time) in [1016u32, 1032].into_iter().enumerate() {
            NOW.with(|now| now.set(time as f64));
            let event = ScrollEvent { delta_y: 10.0, precise: true, time, ..ScrollEvent::default() };
            assert!(scroller.handle_scroll(&event));
            assert_eq!(target.position.get().y, 510.0 + 10.0 * i as f64);
        }
        assert!(target.moving.get());
        Scroller::set_clock(None);
    }
}
