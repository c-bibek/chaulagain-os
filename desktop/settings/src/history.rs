// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Back and forward through the pages shown, as the window keeps them.

/// One step: the page shown, and the sidebar page it was reached from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    pub page: String,
    pub root_page: String,
}

/// A long session must not keep every step; the oldest go first.
pub const MAX_LENGTH: usize = 50;

#[derive(Default)]
pub struct History {
    entries: Vec<HistoryEntry>,
    index: Option<usize>,
}

impl History {
    pub fn new() -> History {
        History::default()
    }

    pub fn current(&self) -> Option<&HistoryEntry> {
        self.index.map(|index| &self.entries[index])
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Goes to `page`, dropping the steps ahead. Returns false, and changes
    /// nothing, when it is where the history already stands.
    pub fn navigate(&mut self, page: &str, root_page: &str) -> bool {
        if let Some(current) = self.current() {
            if current.page == page && current.root_page == root_page {
                return false;
            }
        }
        self.entries.truncate(self.index.map_or(0, |index| index + 1));
        self.entries.push(HistoryEntry { page: page.to_owned(), root_page: root_page.to_owned() });
        if self.entries.len() > MAX_LENGTH {
            let extra = self.entries.len() - MAX_LENGTH;
            self.entries.drain(..extra);
        }
        self.index = Some(self.entries.len() - 1);
        true
    }

    /// The index `direction` (-1 or 1) steps away whose sidebar page is still
    /// there (e.g. Bluetooth may have gone), skipping the others.
    pub fn step(&self, direction: isize, in_sidebar: impl Fn(&str) -> bool) -> Option<usize> {
        let mut i = self.index? as isize + direction;
        while i >= 0 && (i as usize) < self.entries.len() {
            if in_sidebar(&self.entries[i as usize].root_page) {
                return Some(i as usize);
            }
            i += direction;
        }
        None
    }

    /// Makes `index` the current step.
    pub fn show(&mut self, index: usize) -> &HistoryEntry {
        self.index = Some(index);
        &self.entries[index]
    }

    pub fn can_go_back(&self, in_sidebar: impl Fn(&str) -> bool) -> bool {
        self.step(-1, in_sidebar).is_some()
    }

    pub fn can_go_forward(&self, in_sidebar: impl Fn(&str) -> bool) -> bool {
        self.step(1, in_sidebar).is_some()
    }

    pub fn current_root(&self) -> Option<&str> {
        self.current().map(|entry| entry.root_page.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_page_is_not_a_step() {
        let mut history = History::new();
        assert!(history.navigate("wlan", "wlan"));
        assert!(!history.navigate("wlan", "wlan"));
        assert!(history.navigate("wlan", "network"));
        assert_eq!(history.len(), 2);
    }

    #[test]
    fn going_somewhere_drops_the_steps_ahead() {
        let mut history = History::new();
        for page in ["a", "b", "c"] {
            history.navigate(page, page);
        }
        let back = history.step(-1, |_| true).unwrap();
        history.show(back);
        assert_eq!(history.current().unwrap().page, "b");
        history.navigate("d", "d");
        assert_eq!(history.len(), 3);
        assert!(!history.can_go_forward(|_| true));
        assert!(history.can_go_back(|_| true));
    }

    #[test]
    fn removed_sidebar_pages_are_skipped() {
        let mut history = History::new();
        for page in ["wlan", "bluetooth", "sound"] {
            history.navigate(page, page);
        }
        let present = |id: &str| id != "bluetooth";
        assert_eq!(history.step(-1, present), Some(0));
        assert_eq!(history.step(1, present), None);
        history.show(0);
        assert_eq!(history.step(1, present), Some(2));
    }

    #[test]
    fn the_oldest_steps_go_first() {
        let mut history = History::new();
        for i in 0..(MAX_LENGTH + 5) {
            history.navigate(&format!("p{i}"), "root");
        }
        assert_eq!(history.len(), MAX_LENGTH);
        assert_eq!(history.current().unwrap().page, format!("p{}", MAX_LENGTH + 4));
        let mut first = history.step(-1, |_| true);
        let mut count = 0;
        while let Some(index) = first {
            history.show(index);
            count += 1;
            first = history.step(-1, |_| true);
        }
        assert_eq!(count, MAX_LENGTH - 1);
        assert_eq!(history.current().unwrap().page, "p5");
    }
}
