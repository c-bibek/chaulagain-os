// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Messages on standard error as Danphe's programs write them: one line
//! each, in a single write, "<category>: <message>", with "warning: " before
//! a warning's text. A program names its category once, in macros of its
//! own around [`write`].

use std::fmt;
use std::io::{self, Write};

/// Writes one message about `category`, such as "danphe.locales".
pub fn write(category: &str, warning: bool, message: fmt::Arguments<'_>) {
    let level = if warning { "warning: " } else { "" };
    let line = format!("{category}: {level}{message}\n");
    let _ = io::stderr().lock().write_all(line.as_bytes());
}

// Categories, levels and rules, as the C++ programs switch their messages:
//
//     static INPUT: LogCategory = LogCategory::new("danphe.input", LogLevel::Info);
//     log_debug!(INPUT, "button {code}");
//
// Fatal messages are always written and then abort.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LogLevel {
    Debug,
    Info,
    Warning,
    Critical,
    Fatal,
}

const FATAL_BIT: u32 = 1 << LogLevel::Fatal as u32;

const fn bits_from(minimum: LogLevel) -> u32 {
    let mut bits = FATAL_BIT;
    let mut level = minimum as u32;
    while level < LogLevel::Fatal as u32 {
        bits |= 1 << level;
        level += 1;
    }
    bits
}

struct LogRule {
    pattern: String,
    levels: u32,
    enabled: bool,
}

impl LogRule {
    // '*' as the first or last character matches anything there.
    fn matches(&self, name: &str) -> bool {
        let leading = self.pattern.starts_with('*');
        let trailing = self.pattern.len() > 1 && self.pattern.ends_with('*');
        let mut core = self.pattern.as_str();
        if leading {
            core = &core[1..];
        }
        if trailing {
            core = &core[..core.len() - 1];
        }
        match (leading, trailing) {
            (true, true) => name.contains(core),
            (true, false) => name.ends_with(core),
            (false, true) => name.starts_with(core),
            (false, false) => name == core,
        }
    }
}

/// Receives every enabled message instead of standard error, on the thread
/// that logs.
pub type Handler = Arc<dyn Fn(&LogCategory, LogLevel, &str) + Send + Sync>;

struct Registry {
    rules: Vec<LogRule>,
    handler: Option<Handler>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry { rules: Vec::new(), handler: None });
// Bumped by every set_rules(); a category applies the rules again when it
// last saw another number. Starts at 1, so a new category applies them.
static GENERATION: AtomicU64 = AtomicU64::new(1);

/// A named switch for a group of messages; levels from `minimum` up are
/// enabled until rules say otherwise.
pub struct LogCategory {
    name: &'static str,
    minimum: LogLevel,
    enabled: AtomicU32,
    generation: AtomicU64,
}

impl LogCategory {
    pub const fn new(name: &'static str, minimum: LogLevel) -> Self {
        LogCategory { name, minimum, enabled: AtomicU32::new(bits_from(minimum)), generation: AtomicU64::new(0) }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    // Applies the rules set since this category last looked.
    fn refresh(&self) {
        let generation = GENERATION.load(Ordering::Acquire);
        if self.generation.load(Ordering::Acquire) == generation {
            return;
        }
        let registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let mut bits = bits_from(self.minimum);
        for rule in registry.rules.iter().filter(|rule| rule.matches(self.name)) {
            if rule.enabled {
                bits |= rule.levels;
            } else {
                bits &= !rule.levels;
            }
        }
        self.enabled.store(bits | FATAL_BIT, Ordering::Relaxed);
        self.generation.store(GENERATION.load(Ordering::Acquire), Ordering::Release);
    }

    pub fn is_enabled(&self, level: LogLevel) -> bool {
        self.refresh();
        self.enabled.load(Ordering::Relaxed) & (1 << level as u32) != 0
    }

    pub fn set_enabled(&self, level: LogLevel, enabled: bool) {
        self.refresh();
        if level == LogLevel::Fatal {
            return;
        }
        if enabled {
            self.enabled.fetch_or(1 << level as u32, Ordering::Relaxed);
        } else {
            self.enabled.fetch_and(!(1 << level as u32), Ordering::Relaxed);
        }
    }

    /// Enables `minimum` and the levels above it, disables those below.
    pub fn set_minimum_level(&self, minimum: LogLevel) {
        self.refresh();
        self.enabled.store(bits_from(minimum), Ordering::Relaxed);
    }

    /// "default", for messages without a category of their own; Info and up.
    pub fn default_category() -> &'static LogCategory {
        static DEFAULT: LogCategory = LogCategory::new("default", LogLevel::Info);
        &DEFAULT
    }
}

fn level_from_name(name: &str) -> Option<LogLevel> {
    match name {
        "debug" => Some(LogLevel::Debug),
        "info" => Some(LogLevel::Info),
        "warning" => Some(LogLevel::Warning),
        "critical" => Some(LogLevel::Critical),
        _ => None,
    }
}

/// Rules, one a line or separated by ';': `<category>[.<level>]=true|false`,
/// level one of debug, info, warning, critical (all four when left out),
/// and '*' as the first or last character of the category matching
/// anything. Later rules win; they replace any earlier set and apply to
/// categories made afterwards too. Malformed rules are ignored.
///
/// `"danphe.*.debug=true;danphe.drm.debug=false"`
pub fn set_rules(text: &str) {
    let mut rules = Vec::new();
    for line in text.split('\n') {
        for entry in line.split(';') {
            let entry = crate::strings::trimmed(entry);
            let Some(equals) = entry.find('=') else { continue };
            if entry.starts_with('#') {
                continue;
            }
            let mut pattern = crate::strings::trimmed(&entry[..equals]);
            let value = crate::strings::trimmed(&entry[equals + 1..]);
            if pattern.is_empty() || (value != "true" && value != "false") {
                continue;
            }
            let mut levels = bits_from(LogLevel::Debug) & !FATAL_BIT;
            if let Some(dot) = pattern.rfind('.') {
                if let Some(level) = level_from_name(&pattern[dot + 1..]) {
                    levels = 1 << level as u32;
                    pattern = &pattern[..dot];
                }
            }
            rules.push(LogRule { pattern: pattern.to_owned(), levels, enabled: value == "true" });
        }
    }
    let mut registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    registry.rules = rules;
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// Sends enabled messages to `handler` instead of standard error; `None`
/// restores standard error.
pub fn set_handler(handler: Option<Handler>) {
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner()).handler = handler;
}

/// What the default output writes for one message, without the line
/// break: "category: message", with "warning: ", "critical: " or "fatal: "
/// before the message at those levels; the default category's name is left
/// out.
pub fn format_line(category: &LogCategory, level: LogLevel, message: &str) -> String {
    let mut line = String::new();
    if category.name != "default" {
        line.push_str(category.name);
        line.push_str(": ");
    }
    line.push_str(match level {
        LogLevel::Debug | LogLevel::Info => "",
        LogLevel::Warning => "warning: ",
        LogLevel::Critical => "critical: ",
        LogLevel::Fatal => "fatal: ",
    });
    line.push_str(message);
    line
}

/// Writes one message of `category` at `level`, whether enabled or not:
/// the macros check first. A fatal message aborts after it is written.
pub fn write_message(category: &LogCategory, level: LogLevel, message: &str) {
    let handler = REGISTRY.lock().unwrap_or_else(|e| e.into_inner()).handler.clone();
    match handler {
        Some(handler) => handler(category, level, message),
        None => {
            // One write, so that lines from several threads never
            // interleave; a closed standard error is no reason to stop.
            let line = format!("{}\n", format_line(category, level, message));
            let _ = io::stderr().lock().write_all(line.as_bytes());
        }
    }
    if level == LogLevel::Fatal {
        std::process::abort();
    }
}

/// A message at a level, formatted only when the category has it enabled.
#[macro_export]
macro_rules! log_at {
    ($category:expr, $level:expr, $($argument:tt)*) => {{
        let category: &$crate::log::LogCategory = &$category;
        if category.is_enabled($level) {
            $crate::log::write_message(category, $level, &::std::format!($($argument)*));
        }
    }};
}

#[macro_export]
macro_rules! log_debug {
    ($category:expr, $($argument:tt)*) => { $crate::log_at!($category, $crate::log::LogLevel::Debug, $($argument)*) };
}

#[macro_export]
macro_rules! log_info {
    ($category:expr, $($argument:tt)*) => { $crate::log_at!($category, $crate::log::LogLevel::Info, $($argument)*) };
}

#[macro_export]
macro_rules! log_warning {
    ($category:expr, $($argument:tt)*) => { $crate::log_at!($category, $crate::log::LogLevel::Warning, $($argument)*) };
}

#[macro_export]
macro_rules! log_critical {
    ($category:expr, $($argument:tt)*) => { $crate::log_at!($category, $crate::log::LogLevel::Critical, $($argument)*) };
}

#[macro_export]
macro_rules! log_fatal {
    ($category:expr, $($argument:tt)*) => { $crate::log_at!($category, $crate::log::LogLevel::Fatal, $($argument)*) };
}

#[cfg(test)]
mod tests {
    use super::*;

    // The rules and the handler are the process's: one test at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    type Captured = Arc<Mutex<Vec<(String, LogLevel, String)>>>;

    fn capture() -> (std::sync::MutexGuard<'static, ()>, Captured) {
        let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        set_rules("");
        let messages: Captured = Arc::default();
        let sink = messages.clone();
        set_handler(Some(Arc::new(move |category: &LogCategory, level, message: &str| {
            sink.lock().unwrap().push((category.name().to_owned(), level, message.to_owned()));
        })));
        (guard, messages)
    }

    #[test]
    fn default_levels() {
        let _capture = capture();
        let category = LogCategory::new("test.levels", LogLevel::Info);
        assert!(!category.is_enabled(LogLevel::Debug));
        assert!(category.is_enabled(LogLevel::Info));
        assert!(category.is_enabled(LogLevel::Critical));
        let quiet = LogCategory::new("test.quiet", LogLevel::Warning);
        assert!(!quiet.is_enabled(LogLevel::Info));
        assert!(quiet.is_enabled(LogLevel::Warning));
        assert!(quiet.is_enabled(LogLevel::Fatal));
    }

    #[test]
    fn messages_reach_the_handler() {
        let (_guard, messages) = capture();
        static CATEGORY: LogCategory = LogCategory::new("test.stream", LogLevel::Info);
        crate::log_info!(CATEGORY, "size {} {} {}", 3, crate::strings::shortest(1.5), true);
        crate::log_warning!(CATEGORY, "a{}b", 1);
        let messages = messages.lock().unwrap();
        assert_eq!(messages[0], ("test.stream".to_owned(), LogLevel::Info, "size 3 1.5 true".to_owned()));
        assert_eq!(messages[1], ("test.stream".to_owned(), LogLevel::Warning, "a1b".to_owned()));
    }

    #[test]
    fn disabled_messages_are_not_evaluated() {
        let (_guard, messages) = capture();
        let category = LogCategory::new("test.lazy", LogLevel::Info);
        let mut evaluated = 0;
        let mut touch = || {
            evaluated += 1;
            evaluated
        };
        crate::log_debug!(category, "{}", touch());
        assert!(messages.lock().unwrap().is_empty());
        crate::log_info!(category, "{}", touch());
        assert_eq!(evaluated, 1);
    }

    #[test]
    fn rules() {
        let _capture = capture();
        let input = LogCategory::new("danphe.input", LogLevel::Info);
        let transitions = LogCategory::new("danphe.input.transitions", LogLevel::Info);
        let drm = LogCategory::new("danphe.drm", LogLevel::Warning);

        set_rules("danphe.input*.debug=true\ndanphe.drm=true; danphe.drm.warning=false");
        assert!(input.is_enabled(LogLevel::Debug));
        assert!(transitions.is_enabled(LogLevel::Debug));
        assert!(drm.is_enabled(LogLevel::Debug));
        assert!(drm.is_enabled(LogLevel::Info));
        assert!(!drm.is_enabled(LogLevel::Warning));
        assert!(drm.is_enabled(LogLevel::Critical));

        let later = LogCategory::new("danphe.input.later", LogLevel::Info);
        assert!(later.is_enabled(LogLevel::Debug));

        set_rules("*=false\n*.critical=true\nbad rule\n*.debug=maybe");
        assert!(!input.is_enabled(LogLevel::Debug));
        assert!(!input.is_enabled(LogLevel::Warning));
        assert!(input.is_enabled(LogLevel::Critical));
        assert!(input.is_enabled(LogLevel::Fatal));

        set_rules("*.transitions.debug=true");
        assert!(transitions.is_enabled(LogLevel::Debug));
        assert!(!input.is_enabled(LogLevel::Debug));
        assert!(input.is_enabled(LogLevel::Info));

        set_rules("*input*.info=false");
        assert!(!transitions.is_enabled(LogLevel::Info));
        assert!(drm.is_enabled(LogLevel::Warning));
    }

    #[test]
    fn programmatic_levels() {
        let _capture = capture();
        let category = LogCategory::new("test.programmatic", LogLevel::Info);
        category.set_enabled(LogLevel::Debug, true);
        assert!(category.is_enabled(LogLevel::Debug));
        category.set_minimum_level(LogLevel::Critical);
        assert!(!category.is_enabled(LogLevel::Warning));
        category.set_enabled(LogLevel::Fatal, false);
        assert!(category.is_enabled(LogLevel::Fatal));
    }

    #[test]
    fn line_format() {
        let category = LogCategory::new("danphe.session", LogLevel::Info);
        assert_eq!(format_line(&category, LogLevel::Info, "started"), "danphe.session: started");
        assert_eq!(format_line(&category, LogLevel::Warning, "x"), "danphe.session: warning: x");
        assert_eq!(format_line(LogCategory::default_category(), LogLevel::Critical, "y"), "critical: y");
    }

    // A fatal message is written and aborts, in a child process of the
    // test binary.
    #[test]
    fn fatal_aborts() {
        if std::env::var_os("DANPHE_LOG_FATAL_TEST").is_some() {
            // SAFETY: plain system calls; no core file for this crash.
            unsafe {
                let limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
                libc::setrlimit(libc::RLIMIT_CORE, &limit);
                libc::prctl(libc::PR_SET_DUMPABLE, 0);
            }
            let category = LogCategory::new("test.fatal", LogLevel::Critical);
            crate::log_fatal!(category, "boom");
            std::process::exit(0);
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "log::tests::fatal_aborts", "--nocapture", "--test-threads=1"])
            .env("DANPHE_LOG_FATAL_TEST", "1")
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("test.fatal: fatal: boom\n"));
    }
}
