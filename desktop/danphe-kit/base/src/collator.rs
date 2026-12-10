// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Locale-aware string order through ICU, with options: numeric mode
//! compares digit runs by value, so "Episode 2" sorts before "Episode 10";
//! case-insensitive ignores case (ICU's secondary strength) and ignoring
//! punctuation skips spaces and symbols. The C locale compares UTF-8 bytes,
//! which orders by code point, case folded by ASCII when case-insensitive.
//! Clones are cheap; a collator may be used from several threads.

use std::cmp::Ordering;
use std::sync::{Arc, OnceLock};

use crate::icu::{self, Handle, c_string, failed, ffi};
use crate::locale::Locale;

#[derive(Clone)]
pub struct Collator {
    id: String,
    numeric: bool,
    case_sensitive: bool,
    ignore_punctuation: bool,
    // Opened on first use with the options set then; shared by clones.
    collator: OnceLock<Option<Arc<Handle>>>,
}

impl Default for Collator {
    /// The session's LC_COLLATE.
    fn default() -> Self {
        Collator::new(&Locale::system())
    }
}

impl Collator {
    /// The locale's LC_COLLATE.
    pub fn new(locale: &Locale) -> Collator {
        Collator {
            id: locale.collation_id().to_owned(),
            numeric: false,
            case_sensitive: true,
            ignore_punctuation: false,
            collator: OnceLock::new(),
        }
    }

    pub fn set_numeric_mode(&mut self, numeric: bool) {
        if numeric != self.numeric {
            self.numeric = numeric;
            self.collator = OnceLock::new();
        }
    }

    pub fn numeric_mode(&self) -> bool {
        self.numeric
    }

    pub fn set_case_sensitive(&mut self, sensitive: bool) {
        if sensitive != self.case_sensitive {
            self.case_sensitive = sensitive;
            self.collator = OnceLock::new();
        }
    }

    pub fn is_case_sensitive(&self) -> bool {
        self.case_sensitive
    }

    pub fn set_ignore_punctuation(&mut self, ignore: bool) {
        if ignore != self.ignore_punctuation {
            self.ignore_punctuation = ignore;
            self.collator = OnceLock::new();
        }
    }

    pub fn ignore_punctuation(&self) -> bool {
        self.ignore_punctuation
    }

    fn collator(&self) -> Option<&Handle> {
        if self.id.is_empty() {
            return None;
        }
        self.collator
            .get_or_init(|| {
                let id = c_string(&self.id);
                let mut status = 0;
                // SAFETY: a terminated id.
                let opened = Handle::new(unsafe { ffi::ucol_open(id.as_ptr(), &mut status) }, ffi::ucol_close)?;
                if failed(status) {
                    return None;
                }
                // Numeric collation for numeric mode, secondary strength for
                // case-insensitive, shifted alternates for ignoring
                // punctuation.
                // SAFETY: a live collator not yet shared.
                unsafe {
                    if self.numeric {
                        ffi::ucol_setAttribute(opened.as_ptr(), icu::UCOL_NUMERIC_COLLATION, icu::UCOL_ON, &mut status);
                    }
                    if !self.case_sensitive {
                        ffi::ucol_setAttribute(opened.as_ptr(), icu::UCOL_STRENGTH, icu::UCOL_SECONDARY, &mut status);
                    }
                    if self.ignore_punctuation {
                        ffi::ucol_setAttribute(opened.as_ptr(), icu::UCOL_ALTERNATE_HANDLING, icu::UCOL_SHIFTED, &mut status);
                    }
                }
                Some(Arc::new(opened))
            })
            .as_deref()
    }

    /// An empty string sorts first.
    pub fn compare(&self, a: &str, b: &str) -> Ordering {
        if a.is_empty() || b.is_empty() {
            return (!a.is_empty()).cmp(&!b.is_empty());
        }
        let Some(collator) = self.collator() else { return self.folded_compare(a, b) };
        let mut status = 0;
        // SAFETY: a live collator and the strings' own lengths.
        let order = unsafe {
            ffi::ucol_strcollUTF8(collator.as_ptr(), a.as_ptr().cast(), a.len() as i32, b.as_ptr().cast(), b.len() as i32, &mut status)
        };
        if failed(status) {
            return self.folded_compare(a, b);
        }
        match order {
            icu::UCOL_LESS => Ordering::Less,
            icu::UCOL_GREATER => Ordering::Greater,
            _ => Ordering::Equal,
        }
    }

    fn folded_compare(&self, a: &str, b: &str) -> Ordering {
        if self.case_sensitive {
            a.cmp(b)
        } else {
            a.bytes().map(|c| c.to_ascii_lowercase()).cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
        }
    }

    /// For sorting: `items.sort_by(|a, b| collator.compare(a, b))`; or with
    /// [`Collator::sort_key`] for many strings.
    pub fn less(&self, a: &str, b: &str) -> bool {
        self.compare(a, b) == Ordering::Less
    }

    /// A byte string whose plain order is [`Collator::compare`]'s, for
    /// sorting many strings or keeping keys.
    pub fn sort_key(&self, text: &str) -> Vec<u8> {
        let Some(collator) = self.collator() else {
            return if self.case_sensitive { text.as_bytes().to_vec() } else { text.to_ascii_lowercase().into_bytes() };
        };
        let utf16 = icu::to_utf16(text);
        let mut key = vec![0u8; 64];
        // SAFETY: a live collator, the text's own length, a buffer of the
        // capacity given.
        let mut length = unsafe {
            ffi::ucol_getSortKey(collator.as_ptr(), utf16.as_ptr(), utf16.len() as i32, key.as_mut_ptr(), key.len() as i32)
        };
        if length > key.len() as i32 {
            key.resize(length as usize, 0);
            // SAFETY: as above.
            length = unsafe {
                ffi::ucol_getSortKey(collator.as_ptr(), utf16.as_ptr(), utf16.len() as i32, key.as_mut_ptr(), key.len() as i32)
            };
        }
        // Without the terminating zero, so keys compare as byte strings.
        key.truncate(if length > 0 { (length - 1) as usize } else { 0 });
        key
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted<'a>(mut items: Vec<&'a str>, collator: &Collator) -> Vec<&'a str> {
        items.sort_by(|a, b| collator.compare(a, b));
        items
    }

    #[test]
    fn numeric_mode_orders_numbers_by_value() {
        let mut collator = Collator::new(&Locale::new("en_US"));
        assert_eq!(collator.compare("Episode 2", "Episode 10"), Ordering::Greater);
        collator.set_numeric_mode(true);
        assert_eq!(collator.compare("Episode 2", "Episode 10"), Ordering::Less);
        assert_eq!(
            sorted(vec!["Episode 10.mkv", "Episode 1.mkv", "Episode 2.mkv", "Episode 09.mkv"], &collator),
            ["Episode 1.mkv", "Episode 2.mkv", "Episode 09.mkv", "Episode 10.mkv"]
        );
    }

    #[test]
    fn case_insensitive_uses_secondary_strength() {
        let mut collator = Collator::new(&Locale::new("en_US"));
        assert_eq!(collator.compare("abc", "ABC"), Ordering::Less);
        collator.set_case_sensitive(false);
        assert_eq!(collator.compare("abc", "ABC"), Ordering::Equal);
        assert_ne!(collator.compare("resume", "résumé"), Ordering::Equal);
    }

    #[test]
    fn ignore_punctuation_skips_spaces_and_symbols() {
        let mut collator = Collator::new(&Locale::new("en_US"));
        assert_ne!(collator.compare("a-b", "ab"), Ordering::Equal);
        collator.set_ignore_punctuation(true);
        assert_eq!(collator.compare("a-b", "ab"), Ordering::Equal);
    }

    #[test]
    fn empty_strings_sort_first() {
        let collator = Collator::new(&Locale::new("en_US"));
        assert_eq!(collator.compare("", ""), Ordering::Equal);
        assert_eq!(collator.compare("", "a"), Ordering::Less);
        assert_eq!(collator.compare("a", ""), Ordering::Greater);
    }

    #[test]
    fn c_locale_compares_bytes() {
        let mut collator = Collator::new(&Locale::new("C"));
        assert_eq!(collator.compare("B", "a"), Ordering::Less);
        collator.set_case_sensitive(false);
        assert_eq!(collator.compare("B", "a"), Ordering::Greater);
        assert_eq!(collator.compare("ABC", "abc"), Ordering::Equal);
    }

    #[test]
    fn chinese_follows_pinyin() {
        let collator = Collator::new(&Locale::new("zh_CN"));
        assert_eq!(collator.compare("北京", "上海"), Ordering::Less);
    }

    #[test]
    fn sort_keys_order_as_compare() {
        let mut collator = Collator::new(&Locale::new("en_US"));
        collator.set_numeric_mode(true);
        collator.set_case_sensitive(false);
        let names = ["file 10", "File 9", "file 1", "FILE 100", "file 9b", "été"];
        for a in names {
            for b in names {
                assert_eq!(collator.sort_key(a).cmp(&collator.sort_key(b)), collator.compare(a, b), "{a} vs {b}");
            }
        }
    }

    #[test]
    fn copies_keep_options_and_change_alone() {
        let mut numeric = Collator::new(&Locale::new("en_US"));
        numeric.set_numeric_mode(true);
        assert_eq!(numeric.compare("2", "10"), Ordering::Less);
        let mut copy = numeric.clone();
        assert_eq!(copy.compare("2", "10"), Ordering::Less);
        copy.set_numeric_mode(false);
        assert_eq!(copy.compare("2", "10"), Ordering::Greater);
        assert_eq!(numeric.compare("2", "10"), Ordering::Less);
    }

    #[test]
    fn shared_across_threads() {
        let mut collator = Collator::new(&Locale::new("en_US"));
        collator.set_numeric_mode(true);
        let collator = &collator;
        std::thread::scope(|scope| {
            let threads: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(move || {
                        (0..2000).filter(|_| collator.compare("Episode 2", "Episode 10") != Ordering::Less).count()
                    })
                })
                .collect();
            for thread in threads {
                assert_eq!(thread.join().unwrap(), 0);
            }
        });
    }
}
