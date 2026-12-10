// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The alarm tones, made from notes rather than recordings: one period of
//! each, which loops without a seam.

use std::f64::consts::PI;

use danphe_base::i18n::tr;

use crate::store::sound_names;

pub const SAMPLE_RATE: usize = 48000;
const RATE: f64 = SAMPLE_RATE as f64;
const TWO_PI: f64 = 2.0 * PI;

/// A note's partial: frequency ratio, level and decay time in seconds.
struct Partial {
    ratio: f64,
    level: f64,
    decay: f64,
}

struct Voice {
    partials: &'static [Partial],
    /// Seconds of the raised-cosine rise at the note's start.
    attack: f64,
}

const fn partial(ratio: f64, level: f64, decay: f64) -> Partial {
    Partial { ratio, level, decay }
}

fn note_frequency(midi: i32) -> f64 {
    440.0 * 2.0f64.powf((midi - 69) as f64 / 12.0)
}

struct Score {
    period: usize,
    samples: Vec<f32>,
}

impl Score {
    fn new(period: f64, tail: f64) -> Score {
        let length = (period * RATE) as usize;
        Score { period: length, samples: vec![0.0; length + (tail * RATE) as usize] }
    }

    /// A struck note whose partials ring out on their own decays.
    fn strike(&mut self, voice: &Voice, frequency: f64, start: f64, level: f64) {
        let first = (start * RATE) as usize;
        let attack = ((voice.attack * RATE) as usize).max(1);
        for partial in voice.partials {
            let f = frequency * partial.ratio;
            if f >= RATE / 2.4 {
                continue;
            }
            let step = TWO_PI * f / RATE;
            let fall = (-1.0 / (partial.decay * RATE)).exp();
            let mut envelope = 1.0;
            let mut i = 0usize;
            while first + i < self.samples.len() {
                let mut rise = 1.0;
                if i < attack {
                    rise = 0.5 - 0.5 * (PI * i as f64 / attack as f64).cos();
                }
                let value = level * partial.level * envelope * rise * (step * i as f64).sin();
                self.samples[first + i] += value as f32;
                envelope *= fall;
                if envelope < 1e-4 {
                    break;
                }
                i += 1;
            }
        }
    }

    /// A held note that swells in and out over its length, a slow shimmer
    /// on top.
    fn swell(&mut self, frequency: f64, start: f64, length: f64, level: f64) {
        let first = (start * RATE) as usize;
        let count = (length * RATE) as usize;
        let step = TWO_PI * frequency / RATE;
        let mut i = 0usize;
        while i < count && first + i < self.samples.len() {
            let t = i as f64 / count as f64;
            let shape = (PI * t).sin().powf(2.0);
            let shimmer = 1.0 + 0.12 * (TWO_PI * 5.2 * i as f64 / RATE).sin();
            let phase = step * i as f64;
            let value = phase.sin() + 0.22 * (2.0 * phase).sin() + 0.06 * (3.0 * phase).sin();
            self.samples[first + i] += (level * shape * shimmer * value) as f32;
            i += 1;
        }
    }

    fn finish(mut self) -> Vec<f32> {
        for i in self.period..self.samples.len() {
            let tail = self.samples[i];
            self.samples[i - self.period] += tail;
        }
        self.samples.truncate(self.period);
        let peak = self.samples.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        if peak > 0.0 {
            for sample in &mut self.samples {
                *sample *= 0.9f32 / peak;
            }
        }
        self.samples
    }
}

// Wooden bars: a strong fundamental, its fourth harmonic gone almost at once.
const MARIMBA: Voice =
    Voice { partials: &[partial(1.0, 1.0, 0.42), partial(3.93, 0.28, 0.07), partial(9.6, 0.06, 0.02)], attack: 0.004 };
// A small bell: its inharmonic partials ring long and fade upward first.
const BELL: Voice = Voice {
    partials: &[
        partial(1.0, 1.0, 1.5),
        partial(2.0, 0.45, 0.9),
        partial(2.76, 0.32, 0.6),
        partial(5.4, 0.14, 0.3),
        partial(8.93, 0.05, 0.15),
    ],
    attack: 0.003,
};
// A rounded beep: nearly a pure tone, a breath of octave.
const BEEP: Voice = Voice { partials: &[partial(1.0, 1.0, 0.16), partial(2.0, 0.12, 0.08)], attack: 0.012 };
// A plucked string, bright at first.
const PLUCK: Voice = Voice {
    partials: &[partial(1.0, 1.0, 0.34), partial(2.0, 0.4, 0.18), partial(3.0, 0.18, 0.09), partial(4.0, 0.08, 0.05)],
    attack: 0.002,
};

fn dawn() -> Vec<f32> {
    // C major rising, then resting on the fifth.
    let mut score = Score::new(2.6, 1.4);
    let notes = [72, 76, 79, 84, 79];
    let times = [0.0, 0.17, 0.34, 0.51, 0.95];
    for i in 0..notes.len() {
        score.strike(&MARIMBA, note_frequency(notes[i]), times[i], if i == 3 { 1.0 } else { 0.8 });
    }
    score.finish()
}

fn chime() -> Vec<f32> {
    let mut score = Score::new(3.2, 3.0);
    score.strike(&BELL, note_frequency(81), 0.0, 1.0);
    score.strike(&BELL, note_frequency(76), 0.42, 0.75);
    score.strike(&BELL, note_frequency(88), 1.5, 0.55);
    score.finish()
}

fn pulse() -> Vec<f32> {
    // Three soft beeps and a breath.
    let mut score = Score::new(1.3, 0.6);
    for i in 0..3 {
        score.strike(&BEEP, note_frequency(84), i as f64 * 0.18, 1.0);
    }
    score.finish()
}

fn ripple() -> Vec<f32> {
    // A pentatonic run falling like drops on water.
    let mut score = Score::new(2.2, 1.0);
    let notes = [88, 86, 83, 81, 79, 76];
    for (i, note) in notes.iter().enumerate() {
        score.strike(&PLUCK, note_frequency(*note), i as f64 * 0.105, 1.0 - i as f64 * 0.08);
    }
    score.finish()
}

fn glow() -> Vec<f32> {
    // A warm major chord breathing in and out.
    let mut score = Score::new(4.0, 0.0);
    for note in [57, 61, 64, 69] {
        score.swell(note_frequency(note), 0.0, 4.0, if note == 57 { 0.5 } else { 0.35 });
    }
    score.finish()
}

/// The tone a sound name stands for; an unknown or empty name is the first.
pub fn resolved(name: &str) -> &'static str {
    let names = sound_names();
    names.iter().find(|known| **known == name).copied().unwrap_or(names[0])
}

/// "Dawn", "Chime", ..., translated.
pub fn display_name(name: &str) -> String {
    match resolved(name) {
        "chime" => tr("Chime"),
        "pulse" => tr("Pulse"),
        "ripple" => tr("Ripple"),
        "glow" => tr("Glow"),
        _ => tr("Dawn"),
    }
}

/// One period of the tone, mono, which loops without a seam: the tail of
/// its last note is folded back over its start.
pub fn synthesize(name: &str) -> Vec<f32> {
    match resolved(name) {
        "chime" => chime(),
        "pulse" => pulse(),
        "ripple" => ripple(),
        "glow" => glow(),
        _ => dawn(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TonesTest.EveryToneLoopsQuietlyAtItsSeam
    #[test]
    fn every_tone_loops_quietly_at_its_seam() {
        for name in sound_names() {
            let samples = synthesize(name);
            assert!(samples.len() > SAMPLE_RATE, "{name}");
            let mut peak = 0.0f32;
            let mut step = 0.0f32;
            for i in 0..samples.len() {
                assert!(samples[i].is_finite(), "{name}");
                peak = peak.max(samples[i].abs());
                if i > 0 {
                    step = step.max((samples[i] - samples[i - 1]).abs());
                }
            }
            assert!((peak - 0.9).abs() <= 0.001, "{name}");
            // The loop's end runs into its start as smoothly as any two
            // samples follow each other inside it: no click.
            assert!((samples[samples.len() - 1] - samples[0]).abs() <= step, "{name}");
            assert!(!display_name(name).is_empty());
        }
    }

    // TonesTest.UnknownNamesFallBack
    #[test]
    fn unknown_names_fall_back() {
        assert_eq!(resolved(""), sound_names()[0]);
        assert_eq!(resolved("siren"), sound_names()[0]);
        assert_eq!(resolved("glow"), "glow");
    }
}
