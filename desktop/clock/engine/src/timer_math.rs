// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A timer's time, from the store's record of it and the wall clock (Unix
//! milliseconds), which is what the alarm service rings it by.

use danphe_base::i18n::{format, tr};
use danphe_base::settings_file::SettingsFile;

use crate::store::{ClockStore, RunningTimer};

/// The longest duration the picker sets: 23:59:59.
pub const MAXIMUM_DURATION_MS: i64 = (23 * 3600 + 59 * 60 + 59) * 1000;

pub fn make(duration_ms: i64, label: &str, sound: &str, now_ms: i64) -> RunningTimer {
    let duration_ms = duration_ms.clamp(1000, MAXIMUM_DURATION_MS);
    RunningTimer {
        id: String::new(),
        label: label.to_owned(),
        duration_ms,
        ends_at_ms: now_ms + duration_ms,
        remaining_ms: 0,
        sound: sound.to_owned(),
    }
}

pub fn remaining_ms(timer: &RunningTimer, now_ms: i64) -> i64 {
    if !timer.is_running() {
        return timer.remaining_ms.clamp(0, timer.duration_ms.max(0));
    }
    (timer.ends_at_ms - now_ms).clamp(0, timer.duration_ms.max(0))
}

/// From 1 when it starts to 0 when it ends.
pub fn fraction_left(timer: &RunningTimer, now_ms: i64) -> f64 {
    if timer.duration_ms <= 0 {
        return 0.0;
    }
    remaining_ms(timer, now_ms) as f64 / timer.duration_ms as f64
}

pub fn is_finished(timer: &RunningTimer, now_ms: i64) -> bool {
    timer.is_running() && now_ms >= timer.ends_at_ms
}

pub fn pause(timer: &mut RunningTimer, now_ms: i64) {
    if !timer.is_running() || is_finished(timer, now_ms) {
        return;
    }
    timer.remaining_ms = remaining_ms(timer, now_ms);
    timer.ends_at_ms = 0;
}

pub fn resume(timer: &mut RunningTimer, now_ms: i64) {
    if timer.is_running() {
        return;
    }
    timer.ends_at_ms = now_ms + remaining_ms(timer, now_ms).max(1);
    timer.remaining_ms = 0;
}

/// Running again from its full duration.
pub fn restart(timer: &mut RunningTimer, now_ms: i64) {
    timer.ends_at_ms = now_ms + timer.duration_ms;
    timer.remaining_ms = 0;
}

/// The stored timer of the id restarted and written, as Repeat does from
/// the page or the alarm service's notification; false for an unknown id.
pub fn repeat_timer(store: &ClockStore, id: &str, now_ms: i64) -> bool {
    let Some(mut timer) = store.timer(id) else { return false };
    restart(&mut timer, now_ms);
    store.set_timer(timer);
    true
}

/// Whole seconds, rounded up so a timer reads 0:00 only once it is over:
/// "4:05", "12:00", "1:02:03".
pub fn format_remaining(ms: i64) -> String {
    let total = (ms.max(0) + 999) / 1000;
    let hours = total / 3600;
    let minutes = total / 60 % 60;
    let seconds = total % 60;
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

/// "5 min", "1 hr 30 min", "45 sec" style, for a recent timer.
pub fn format_duration(ms: i64) -> String {
    let total = ms.max(0) / 1000;
    let hours = (total / 3600).to_string();
    let minutes = (total / 60 % 60).to_string();
    let seconds = (total % 60).to_string();
    let mut text = String::new();
    let mut add = |part: String| {
        if !text.is_empty() {
            text.push(' ');
        }
        text += &part;
    };
    if total >= 3600 {
        add(format(&tr("{n} hr"), &[("n", &hours)]));
    }
    if total % 3600 >= 60 {
        add(format(&tr("{n} min"), &[("n", &minutes)]));
    }
    if total % 60 > 0 || total == 0 {
        add(format(&tr("{n} sec"), &[("n", &seconds)]));
    }
    text
}

/// A timer started before, to start again with one click.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recent {
    pub duration_ms: i64,
    pub label: String,
    pub sound: String,
}

pub const MAXIMUM_RECENTS: usize = 6;

/// Puts the timer first, dropping an equal one further down and the oldest
/// past the limit.
pub fn remember(recents: &mut Vec<Recent>, recent: &Recent) {
    recents.retain(|other| other != recent);
    recents.insert(0, recent.clone());
    recents.truncate(MAXIMUM_RECENTS);
}

pub fn forget(recents: &mut Vec<Recent>, index: usize) {
    if index < recents.len() {
        recents.remove(index);
    }
}

/// "Timers/Recent", one "duration|sound|label" entry each.
pub fn load_recents(settings: &SettingsFile) -> Vec<Recent> {
    let mut recents: Vec<Recent> = Vec::new();
    for entry in settings.string_list_value("Timers/Recent", &[]) {
        let Some(first) = entry.find('|') else { continue };
        let Some(second) = entry[first + 1..].find('|').map(|at| first + 1 + at) else { continue };
        // As strtoll: the digits must run right up to the first '|'.
        let Some(duration) = whole_number(&entry[..first]) else { continue };
        if !(1000..=MAXIMUM_DURATION_MS).contains(&duration) {
            continue;
        }
        let recent = Recent {
            duration_ms: duration,
            sound: entry[first + 1..second].to_owned(),
            label: entry[second + 1..].to_owned(),
        };
        if !recents.contains(&recent) {
            recents.push(recent);
        }
        if recents.len() == MAXIMUM_RECENTS {
            break;
        }
    }
    recents
}

// strtoll over all of the text: leading white space and a sign allowed,
// then digits and nothing else.
fn whole_number(text: &str) -> Option<i64> {
    let trimmed = text.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    let digits = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(trimmed.parse::<i64>().unwrap_or(if trimmed.starts_with('-') { i64::MIN } else { i64::MAX }))
}

pub fn save_recents(settings: &mut SettingsFile, recents: &[Recent]) {
    let entries: Vec<String> = recents
        .iter()
        .map(|recent| format!("{}|{}|{}", recent.duration_ms, recent.sound, recent.label))
        .collect();
    if entries.is_empty() {
        settings.remove("Timers/Recent");
    } else {
        settings.set_string_list("Timers/Recent", &entries);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use danphe_base::file::TemporaryDirectory;

    const START: i64 = 1795167660000;

    fn recent(duration_ms: i64, label: &str, sound: &str) -> Recent {
        Recent { duration_ms, label: label.into(), sound: sound.into() }
    }

    // TimerMath.RemainingRunsDownToZero
    #[test]
    fn remaining_runs_down_to_zero() {
        let timer = make(5 * 60 * 1000, "Tea", "chime", START);
        assert!(timer.is_running());
        assert_eq!(timer.ends_at_ms, START + 300000);
        assert_eq!(remaining_ms(&timer, START), 300000);
        assert_eq!(fraction_left(&timer, START), 1.0);
        assert_eq!(remaining_ms(&timer, START + 120000), 180000);
        assert_eq!(fraction_left(&timer, START + 150000), 0.5);
        assert!(!is_finished(&timer, START + 299999));
        assert!(is_finished(&timer, START + 300000));
        assert_eq!(remaining_ms(&timer, START + 400000), 0);
        // A clock set back before the start shows no more than the duration.
        assert_eq!(remaining_ms(&timer, START - 60000), 300000);
    }

    // TimerMath.PauseKeepsWhatIsLeft
    #[test]
    fn pause_keeps_what_is_left() {
        let mut timer = make(60000, "", "", START);
        pause(&mut timer, START + 20000);
        assert!(!timer.is_running());
        assert_eq!(timer.remaining_ms, 40000);
        // Paused, time passing changes nothing, and it never finishes.
        assert_eq!(remaining_ms(&timer, START + 500000), 40000);
        assert!(!is_finished(&timer, START + 500000));
        resume(&mut timer, START + 100000);
        assert!(timer.is_running());
        assert_eq!(timer.ends_at_ms, START + 140000);
        assert_eq!(remaining_ms(&timer, START + 110000), 30000);
        // Pausing twice, or a finished timer, keeps it as it is.
        pause(&mut timer, START + 120000);
        pause(&mut timer, START + 130000);
        assert_eq!(timer.remaining_ms, 20000);
        let mut over = make(1000, "", "", START);
        pause(&mut over, START + 5000);
        assert!(over.is_running());
        restart(&mut over, START + 9000);
        assert_eq!(remaining_ms(&over, START + 9000), 1000);
    }

    // TimerMath.DurationsAreClamped
    #[test]
    fn durations_are_clamped() {
        assert_eq!(make(0, "", "", START).duration_ms, 1000);
        assert_eq!(make(100 * 3600 * 1000, "", "", START).duration_ms, MAXIMUM_DURATION_MS);
    }

    // TimerMath.FormatsTheTimeLeft
    #[test]
    fn formats_the_time_left() {
        assert_eq!(format_remaining(0), "0:00");
        // Rounded up: a timer shows 0:00 only once it is over.
        assert_eq!(format_remaining(1), "0:01");
        assert_eq!(format_remaining(4200), "0:05");
        assert_eq!(format_remaining(12 * 60 * 1000), "12:00");
        assert_eq!(format_remaining((3600 + 120 + 3) * 1000), "1:02:03");
        assert_eq!(format_duration(5 * 60 * 1000), "5 min");
        assert_eq!(format_duration(45 * 1000), "45 sec");
        assert_eq!(format_duration((3600 + 30 * 60) * 1000), "1 hr 30 min");
        assert_eq!(format_duration((7200 + 5) * 1000), "2 hr 5 sec");
    }

    // TimerMath.RecentsKeepTheNewestFirst
    #[test]
    fn recents_keep_the_newest_first() {
        let mut recents = Vec::new();
        remember(&mut recents, &recent(60000, "Eggs", "dawn"));
        remember(&mut recents, &recent(300000, "Tea", "chime"));
        remember(&mut recents, &recent(60000, "Eggs", "dawn"));
        assert_eq!(recents.len(), 2);
        assert_eq!(recents[0].label, "Eggs");
        for i in 1..=10 {
            remember(&mut recents, &recent(i * 1000, "", "dawn"));
        }
        assert_eq!(recents.len(), MAXIMUM_RECENTS);
        assert_eq!(recents[0].duration_ms, 10000);
        forget(&mut recents, 0);
        assert_eq!(recents[0].duration_ms, 9000);
        forget(&mut recents, 99);
        assert_eq!(recents.len(), MAXIMUM_RECENTS - 1);
    }

    // TimerMath.RecentsRoundTripTheFile
    #[test]
    fn recents_round_trip_the_file() {
        let dir = TemporaryDirectory::new(std::env::temp_dir(), "clock-timers-").unwrap();
        let path = dir.path().join("clock.conf").to_string_lossy().into_owned();
        let recents = vec![recent(300000, "Tea, green | strong", "chime"), recent(90000, "", "dawn")];
        {
            let mut settings = SettingsFile::new(path.clone());
            save_recents(&mut settings, &recents);
            settings.set_int("Timers/Other", 1);
            settings.sync();
        }
        {
            let mut settings = SettingsFile::new(path.clone());
            assert_eq!(load_recents(&settings), recents);
            save_recents(&mut settings, &[]);
            settings.sync();
        }
        let settings = SettingsFile::new(path);
        assert!(load_recents(&settings).is_empty());
        assert!(settings.contains("Timers/Other"));
    }

    // TimerMath.RepeatRestartsTheStoredTimer
    #[test]
    fn repeat_restarts_the_stored_timer() {
        let dir = TemporaryDirectory::new(std::env::temp_dir(), "clock-timers-").unwrap();
        let store = ClockStore::new(&crate::store::path_in(&dir.path().to_string_lossy()));
        let id = store.set_timer(make(90000, "Tea", "chime", START));
        assert!(!repeat_timer(&store, "unknown", START + 100000));
        assert!(repeat_timer(&store, &id, START + 100000));
        let timer = store.timer(&id).unwrap();
        assert_eq!(timer.ends_at_ms, START + 190000);
        assert_eq!(timer.label, "Tea");
        // A paused timer starts over too.
        let mut paused = store.timer(&id).unwrap();
        pause(&mut paused, START + 120000);
        store.set_timer(paused);
        assert!(repeat_timer(&store, &id, START + 200000));
        assert!(store.timer(&id).unwrap().is_running());
        assert_eq!(remaining_ms(&store.timer(&id).unwrap(), START + 200000), 90000);
    }
}
