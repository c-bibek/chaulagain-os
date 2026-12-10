// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A stopwatch that keeps running while nothing looks at it: what it holds
//! is when it started, not a count, so it reads right after any pause of
//! the program, a suspend or a restart.

use danphe_base::settings_file::SettingsFile;

/// A moment read from two clocks at once: the boot clock, which counts
/// through suspend and never steps, and the wall clock, which outlives a
/// reboot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    pub boot_ns: i64,
    pub wall_ms: i64,
    pub boot_id: String,
}

/// Where the time comes from, so tests can step it.
pub trait TimeSource {
    fn now(&self) -> Reading;
}

fn read_clock(id: libc::clockid_t) -> i64 {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: fills a timespec we own.
    unsafe { libc::clock_gettime(id, &mut time) };
    time.tv_sec as i64 * 1_000_000_000 + time.tv_nsec as i64
}

/// CLOCK_BOOTTIME, CLOCK_REALTIME and the kernel's boot id.
pub struct SystemTimeSource {
    boot_id: String,
}

impl SystemTimeSource {
    pub fn new() -> SystemTimeSource {
        let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
        SystemTimeSource { boot_id: id.lines().next().unwrap_or_default().to_owned() }
    }
}

impl Default for SystemTimeSource {
    fn default() -> Self {
        SystemTimeSource::new()
    }
}

impl TimeSource for SystemTimeSource {
    fn now(&self) -> Reading {
        Reading {
            boot_ns: read_clock(libc::CLOCK_BOOTTIME),
            wall_ms: read_clock(libc::CLOCK_REALTIME) / 1_000_000,
            boot_id: self.boot_id.clone(),
        }
    }
}

/// The fastest and slowest of the completed laps, by index (the first lap
/// is 0), once there are enough of them to tell apart.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LapExtremes {
    pub fastest: usize,
    pub slowest: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Stopwatch {
    // Time counted before the current run.
    accumulated_ns: i64,
    running: bool,
    run_start: Reading,
    // Elapsed time at the end of each lap.
    lap_ends: Vec<i64>,
}

const KEYS: [&str; 6] = ["Running", "Accumulated", "StartBoot", "StartWall", "BootId", "Laps"];

impl Stopwatch {
    /// Laps marked fastest and slowest from this many completed laps on.
    pub const MARKED_LAPS_FROM: usize = 3;

    pub fn new() -> Stopwatch {
        Stopwatch::default()
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Not reset: running, or stopped with time on it.
    pub fn has_time(&self) -> bool {
        self.running || self.accumulated_ns > 0
    }

    pub fn elapsed_ns(&self, now: &Reading) -> i64 {
        if !self.running {
            return self.accumulated_ns;
        }
        self.accumulated_ns + (now.boot_ns - self.run_start.boot_ns).max(0)
    }

    pub fn start(&mut self, now: &Reading) {
        if self.running {
            return;
        }
        self.run_start = now.clone();
        self.running = true;
    }

    pub fn stop(&mut self, now: &Reading) {
        if !self.running {
            return;
        }
        self.accumulated_ns = self.elapsed_ns(now);
        self.running = false;
    }

    /// Ends the current lap at the time; only while running.
    pub fn lap(&mut self, now: &Reading) {
        if !self.running {
            return;
        }
        let end = self.elapsed_ns(now);
        self.lap_ends.push(end);
    }

    pub fn reset(&mut self) {
        self.running = false;
        self.accumulated_ns = 0;
        self.run_start = Reading::default();
        self.lap_ends.clear();
    }

    /// Completed laps, the first first.
    pub fn lap_durations(&self) -> Vec<i64> {
        let mut previous = 0;
        self.lap_ends
            .iter()
            .map(|end| {
                let duration = end - previous;
                previous = *end;
                duration
            })
            .collect()
    }

    pub fn current_lap_ns(&self, now: &Reading) -> i64 {
        self.elapsed_ns(now) - self.lap_ends.last().copied().unwrap_or(0)
    }

    pub fn lap_count(&self) -> usize {
        self.lap_ends.len()
    }

    pub fn lap_extremes(&self) -> Option<LapExtremes> {
        if self.lap_ends.len() < Self::MARKED_LAPS_FROM {
            return None;
        }
        let durations = self.lap_durations();
        let mut extremes = LapExtremes { fastest: 0, slowest: 0 };
        for i in 1..durations.len() {
            if durations[i] < durations[extremes.fastest] {
                extremes.fastest = i;
            }
            if durations[i] > durations[extremes.slowest] {
                extremes.slowest = i;
            }
        }
        (extremes.fastest != extremes.slowest).then_some(extremes)
    }

    /// The "Stopwatch/..." keys of the file.
    pub fn save(&self, settings: &mut SettingsFile) {
        if !self.has_time() {
            for key in KEYS {
                settings.remove(&format!("Stopwatch/{key}"));
            }
            return;
        }
        settings.set_bool("Stopwatch/Running", self.running);
        settings.set_int("Stopwatch/Accumulated", self.accumulated_ns);
        if self.running {
            settings.set_int("Stopwatch/StartBoot", self.run_start.boot_ns);
            settings.set_int("Stopwatch/StartWall", self.run_start.wall_ms);
            settings.set_string("Stopwatch/BootId", &self.run_start.boot_id);
        } else {
            settings.remove("Stopwatch/StartBoot");
            settings.remove("Stopwatch/StartWall");
            settings.remove("Stopwatch/BootId");
        }
        let laps: Vec<String> = self.lap_ends.iter().map(|end| end.to_string()).collect();
        settings.set_string_list("Stopwatch/Laps", &laps);
    }

    /// Reads the keys back; a start made before a reboot moves onto this
    /// boot's clock by the wall clock.
    pub fn load(&mut self, settings: &SettingsFile, now: &Reading) {
        self.reset();
        self.accumulated_ns = settings.int_value("Stopwatch/Accumulated", 0).max(0);
        self.running = settings.bool_value("Stopwatch/Running", false);
        if self.running {
            self.run_start.boot_ns = settings.int_value("Stopwatch/StartBoot", 0);
            self.run_start.wall_ms = settings.int_value("Stopwatch/StartWall", 0);
            self.run_start.boot_id = settings.string_value("Stopwatch/BootId", "");
            if self.run_start.boot_id != now.boot_id || self.run_start.boot_ns > now.boot_ns {
                // The boot clock started again: the wall clock says how long
                // ago the run began, which a clock set backwards makes no
                // less than 0.
                let since_ms = (now.wall_ms - self.run_start.wall_ms).max(0);
                self.run_start.boot_ns = now.boot_ns - since_ms * 1_000_000;
                self.run_start.boot_id = now.boot_id.clone();
            }
        }
        let mut previous = 0;
        for value in settings.string_list_value("Stopwatch/Laps", &[]) {
            let Some(lap_end) = leading_integer(&value) else { break };
            if lap_end < previous {
                break;
            }
            self.lap_ends.push(lap_end);
            previous = lap_end;
        }
        if !self.running && self.accumulated_ns == 0 {
            self.lap_ends.clear();
        }
    }
}

// As strtoll reads one in base 10: white space, a sign, digits, and
// whatever follows ignored; nothing without a digit.
fn leading_integer(text: &str) -> Option<i64> {
    let trimmed = text.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    let (negative, digits) = match trimmed.as_bytes().first() {
        Some(b'-') => (true, &trimmed[1..]),
        Some(b'+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    let end = digits.bytes().take_while(u8::is_ascii_digit).count();
    if end == 0 {
        return None;
    }
    let mut value: i64 = 0;
    for digit in digits[..end].bytes() {
        value = match value.checked_mul(10).and_then(|v| {
            if negative { v.checked_sub((digit - b'0') as i64) } else { v.checked_add((digit - b'0') as i64) }
        }) {
            Some(v) => v,
            None => return Some(if negative { i64::MIN } else { i64::MAX }),
        };
    }
    Some(value)
}

/// "05:07.43", "1:05:07.43" from an hour on: hundredths, truncated.
pub fn format_elapsed(ns: i64) -> String {
    let centis = ns.max(0) / 10_000_000;
    let hundredths = centis % 100;
    let seconds = centis / 100 % 60;
    let minutes = centis / 6000 % 60;
    let hours = centis / 360_000;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}.{hundredths:02}")
    } else {
        format!("{minutes:02}:{seconds:02}.{hundredths:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use danphe_base::file::TemporaryDirectory;

    const SECOND: i64 = 1_000_000_000;

    fn at(boot_seconds: i64, wall_seconds: i64) -> Reading {
        at_boot(boot_seconds, wall_seconds, "boot-a")
    }

    fn at_boot(boot_seconds: i64, wall_seconds: i64, boot: &str) -> Reading {
        Reading { boot_ns: boot_seconds * SECOND, wall_ms: wall_seconds * 1000, boot_id: boot.to_owned() }
    }

    struct File {
        _dir: TemporaryDirectory,
        path: String,
    }

    fn file() -> File {
        let dir = TemporaryDirectory::new(std::env::temp_dir(), "clock-stopwatch-").unwrap();
        let path = dir.path().join("clock.conf").to_string_lossy().into_owned();
        File { _dir: dir, path }
    }

    // Saved to the file and read back by a new program.
    fn round_trip(file: &File, stopwatch: &Stopwatch, now: &Reading) -> Stopwatch {
        {
            let mut settings = SettingsFile::new(file.path.clone());
            stopwatch.save(&mut settings);
            settings.sync();
        }
        let settings = SettingsFile::new(file.path.clone());
        let mut loaded = Stopwatch::new();
        loaded.load(&settings, now);
        loaded
    }

    // Stopwatch.CountsOnlyWhileRunning
    #[test]
    fn counts_only_while_running() {
        let mut stopwatch = Stopwatch::new();
        assert!(!stopwatch.has_time());
        assert_eq!(stopwatch.elapsed_ns(&at(100, 1000)), 0);
        stopwatch.start(&at(100, 1000));
        assert_eq!(stopwatch.elapsed_ns(&at(105, 1005)), 5 * SECOND);
        stopwatch.stop(&at(110, 1010));
        assert_eq!(stopwatch.elapsed_ns(&at(200, 1100)), 10 * SECOND);
        // On again: the pause does not count.
        stopwatch.start(&at(300, 1200));
        assert_eq!(stopwatch.elapsed_ns(&at(302, 1202)), 12 * SECOND);
        stopwatch.reset();
        assert!(!stopwatch.has_time());
        assert_eq!(stopwatch.lap_count(), 0);
    }

    // Stopwatch.LapsSplitTheTime
    #[test]
    fn laps_split_the_time() {
        let mut stopwatch = Stopwatch::new();
        stopwatch.start(&at(0, 0));
        stopwatch.lap(&at(3, 3));
        stopwatch.lap(&at(10, 10));
        assert_eq!(stopwatch.lap_durations(), vec![3 * SECOND, 7 * SECOND]);
        assert_eq!(stopwatch.current_lap_ns(&at(12, 12)), 2 * SECOND);
        // A lap needs the stopwatch running.
        stopwatch.stop(&at(12, 12));
        stopwatch.lap(&at(20, 20));
        assert_eq!(stopwatch.lap_count(), 2);
    }

    // Stopwatch.FastestAndSlowestFromThreeLaps
    #[test]
    fn fastest_and_slowest_from_three_laps() {
        let mut stopwatch = Stopwatch::new();
        stopwatch.start(&at(0, 0));
        stopwatch.lap(&at(5, 5));
        stopwatch.lap(&at(7, 7));
        assert!(stopwatch.lap_extremes().is_none());
        stopwatch.lap(&at(16, 16));
        assert_eq!(stopwatch.lap_extremes(), Some(LapExtremes { fastest: 1, slowest: 2 }));
        // Laps all alike have nothing to mark.
        let mut even = Stopwatch::new();
        even.start(&at(0, 0));
        for i in 1..=3 {
            even.lap(&at(i * 4, i * 4));
        }
        assert!(even.lap_extremes().is_none());
    }

    // StopwatchFile.RunsOnAcrossARestart
    #[test]
    fn runs_on_across_a_restart() {
        let file = file();
        let mut stopwatch = Stopwatch::new();
        stopwatch.start(&at(100, 5000));
        stopwatch.lap(&at(130, 5030));
        // Back later in the same boot, the wall clock set an hour back
        // meanwhile: the boot clock still counts right.
        let loaded = round_trip(&file, &stopwatch, &at(160, 1400));
        assert!(loaded.is_running());
        assert_eq!(loaded.elapsed_ns(&at(160, 1400)), 60 * SECOND);
        assert_eq!(loaded.lap_durations(), vec![30 * SECOND]);
        assert_eq!(loaded.current_lap_ns(&at(160, 1400)), 30 * SECOND);
    }

    // StopwatchFile.RunsOnAcrossAReboot
    #[test]
    fn runs_on_across_a_reboot() {
        let file = file();
        let mut stopwatch = Stopwatch::new();
        stopwatch.start(&at(500, 10000));
        stopwatch.stop(&at(520, 10020));
        stopwatch.start(&at(530, 10030));
        // A new boot: its clock starts from nothing, the wall clock says
        // 70 s passed since the run began.
        let after = at_boot(12, 10100, "boot-b");
        let loaded = round_trip(&file, &stopwatch, &after);
        assert!(loaded.is_running());
        assert_eq!(loaded.elapsed_ns(&after), (20 + 70) * SECOND);
        assert_eq!(loaded.elapsed_ns(&at_boot(22, 10110, "boot-b")), (20 + 80) * SECOND);
        // A wall clock set back before the start counts no time, not less.
        let backwards = round_trip(&file, &stopwatch, &at_boot(12, 9000, "boot-b"));
        assert_eq!(backwards.elapsed_ns(&at_boot(12, 9000, "boot-b")), 20 * SECOND);
    }

    // StopwatchFile.KeepsAStoppedTimeAndForgetsAReset
    #[test]
    fn keeps_a_stopped_time_and_forgets_a_reset() {
        let file = file();
        let mut stopwatch = Stopwatch::new();
        stopwatch.start(&at(0, 0));
        stopwatch.lap(&at(4, 4));
        stopwatch.stop(&at(9, 9));
        let loaded = round_trip(&file, &stopwatch, &at_boot(1000, 1000, "boot-c"));
        assert!(!loaded.is_running());
        assert_eq!(loaded.elapsed_ns(&at(1000, 1000)), 9 * SECOND);
        assert_eq!(loaded.lap_count(), 1);
        {
            let mut settings = SettingsFile::new(file.path.clone());
            settings.set_string("Stopwatch/Face", "dial");
            settings.sync();
        }
        stopwatch.reset();
        let loaded = round_trip(&file, &stopwatch, &at(1000, 1000));
        assert!(!loaded.has_time());
        let settings = SettingsFile::new(file.path.clone());
        assert!(!settings.contains("Stopwatch/Running"));
        assert_eq!(settings.string_value("Stopwatch/Face", ""), "dial");
    }

    // Stopwatch.FormatsHundredths
    #[test]
    fn formats_hundredths() {
        assert_eq!(format_elapsed(0), "00:00.00");
        assert_eq!(format_elapsed(5 * SECOND + 439_000_000), "00:05.43");
        assert_eq!(format_elapsed(65 * SECOND + 999_999_999), "01:05.99");
        assert_eq!(format_elapsed(3600 * SECOND + 7 * SECOND), "1:00:07.00");
        assert_eq!(format_elapsed(-5), "00:00.00");
    }

    #[test]
    fn lap_ends_read_as_strtoll_does() {
        assert_eq!(leading_integer("123"), Some(123));
        assert_eq!(leading_integer(" 12x"), Some(12));
        assert_eq!(leading_integer("-4"), Some(-4));
        assert_eq!(leading_integer("x1"), None);
        assert_eq!(leading_integer(""), None);
    }
}
