// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The world page's motion: the second hand's step and a spring for what
//! glides.

use std::f64::consts::PI;

/// The second hand's step settles by this many milliseconds.
pub const SETTLE_MS: f64 = 320.0;

// Damping and natural frequency: about a twelfth of a step of overshoot,
// most of the way there in the first 90 ms.
const DAMPING: f64 = 0.62;
const FREQUENCY: f64 = 2.0 * PI / 210.0;

/// The second hand's step: an underdamped spring's response, from 0 at the
/// second's start through a slight overshoot back to 1, at rest by
/// [`SETTLE_MS`]. Past that it is 1.
pub fn second_hand_step(elapsed_ms: f64) -> f64 {
    if elapsed_ms <= 0.0 {
        return 0.0;
    }
    if elapsed_ms >= SETTLE_MS {
        return 1.0;
    }
    let damped = FREQUENCY * (1.0 - DAMPING * DAMPING).sqrt();
    let decay = (-DAMPING * FREQUENCY * elapsed_ms).exp();
    let response = 1.0
        - decay
            * ((damped * elapsed_ms).cos() + DAMPING / (1.0 - DAMPING * DAMPING).sqrt() * (damped * elapsed_ms).sin());
    // What is left at SETTLE_MS is blended away so the hand lands on 1
    // without a jump.
    let blend = elapsed_ms / SETTLE_MS;
    response + (1.0 - response) * blend * blend * blend
}

/// A critically damped spring, for positions and fades that may be
/// retargeted mid-flight: advance() moves value and velocity on by the
/// frame's time.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct SpringState {
    pub value: f64,
    pub velocity: f64,
    pub target: f64,
}

impl SpringState {
    /// `settle_ms` is the time it takes to cover nearly all of the
    /// distance.
    pub fn advance(&mut self, elapsed_ms: f64, settle_ms: f64) {
        // Critically damped: omega from the settle time, about 4.6 time
        // constants to within 1%.
        let omega = 4.6 / settle_ms;
        let mut remaining = elapsed_ms;
        // Small steps keep the explicit integration stable on a long frame.
        while remaining > 0.0 {
            let step = if remaining > 4.0 { 4.0 } else { remaining };
            let displacement = self.value - self.target;
            let acceleration = -omega * omega * displacement - 2.0 * omega * self.velocity;
            self.velocity += acceleration * step;
            self.value += self.velocity * step;
            remaining -= step;
        }
        if self.is_at_rest() {
            self.jump(self.target);
        }
    }

    pub fn is_at_rest(&self) -> bool {
        // A hundredth of a pixel or of a fade: no frame would show the rest.
        (self.value - self.target).abs() < 0.01 && self.velocity.abs() < 0.0005
    }

    pub fn jump(&mut self, to: f64) {
        self.value = to;
        self.target = to;
        self.velocity = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Settle.SecondHandStepOvershootsSlightlyAndLands
    #[test]
    fn second_hand_step_overshoots_slightly_and_lands() {
        assert_eq!(second_hand_step(0.0), 0.0);
        assert_eq!(second_hand_step(SETTLE_MS), 1.0);
        assert_eq!(second_hand_step(5000.0), 1.0);
        let mut peak: f64 = 0.0;
        let mut previous = 0.0;
        let mut t = 1.0;
        while t < SETTLE_MS {
            let value = second_hand_step(t);
            peak = peak.max(value);
            // No jump from one millisecond to the next, nor into rest.
            assert!((value - previous).abs() < 0.03, "{t}");
            previous = value;
            t += 1.0;
        }
        assert!((previous - 1.0).abs() < 0.01);
        assert!(peak > 1.02);
        assert!(peak < 1.15);
        assert!(second_hand_step(90.0) > 0.8);
    }

    // Settle.SpringReachesItsTargetAndCanBeRetargeted
    #[test]
    fn spring_reaches_its_target_and_can_be_retargeted() {
        let mut spring = SpringState::default();
        spring.jump(0.0);
        spring.target = 100.0;
        let mut previous = 0.0;
        for _ in 0..60 {
            spring.advance(16.7, 300.0);
            // Critically damped: never past the target.
            assert!(spring.value <= 100.0 + 1e-9);
            assert!(spring.value >= previous);
            previous = spring.value;
        }
        assert!(spring.is_at_rest());
        assert_eq!(spring.value, 100.0);
        // Halfway, back again: the motion turns without a jump.
        spring.target = 0.0;
        spring.advance(50.0, 300.0);
        let midway = spring.value;
        spring.target = 100.0;
        spring.advance(1.0, 300.0);
        assert!((spring.value - midway).abs() < 2.0);
    }
}
