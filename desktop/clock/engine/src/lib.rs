// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What the Clock knows without a window: the alarms and timers it keeps,
//! when alarms ring, the stopwatch's and the timers' time, the tones and
//! their player, and the world's cities and times.

pub mod alarm_time;
pub mod pipewire;
pub mod stopwatch;
pub mod store;
pub mod timer_math;
pub mod tone_player;
pub mod tones;
pub mod world;
