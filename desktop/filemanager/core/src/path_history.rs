// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A tab's back and forward history, with each folder's scroll offset and
//! selection as it was left.

#[derive(Clone, Debug)]
struct Entry {
    url: String,
    position: f64,
    selection: Vec<String>,
}

impl Entry {
    fn new(url: &str) -> Entry {
        Entry { url: url.to_owned(), position: f64::NAN, selection: Vec::new() }
    }
}

const MAX_ENTRIES: usize = 200;

#[derive(Clone, Debug, Default)]
pub struct PathHistory {
    previous: Vec<Entry>,
    // The newest step back is last, as it is taken first.
    post: Vec<Entry>,
}

impl PathHistory {
    pub fn new() -> PathHistory {
        PathHistory::default()
    }

    pub fn append(&mut self, url: &str) {
        // A new destination ends the forward branch, as in a browser; the back
        // list is bounded so a long-lived tab does not keep every step.
        self.post.clear();
        self.previous.push(Entry::new(url));
        while self.previous.len() > MAX_ENTRIES {
            self.previous.remove(0);
        }
    }

    pub fn replace_current(&mut self, url: &str) {
        if self.previous.is_empty() {
            self.previous.push(Entry::new(url));
            return;
        }

        let last = self.previous.len() - 1;
        self.previous[last].url = url.to_owned();
        if self.previous.len() > 1 && self.previous[self.previous.len() - 2].url == url {
            self.previous.pop();
        }
    }

    pub fn last(&self) -> String {
        self.previous.last().map(|entry| entry.url.clone()).unwrap_or_default()
    }

    pub fn is_empty(&self) -> bool {
        self.previous.is_empty()
    }

    pub fn can_go_back(&self) -> bool {
        self.previous.len() >= 2
    }

    pub fn can_go_forward(&self) -> bool {
        !self.post.is_empty()
    }

    /// Steps through the history and returns the folder now current, or an
    /// empty string when there is nothing that way.
    pub fn posterior_path(&mut self) -> String {
        let Some(entry) = self.post.pop() else { return String::new() };
        self.previous.push(entry);
        self.last()
    }

    pub fn previous_path(&mut self) -> String {
        if !self.can_go_back() {
            return String::new();
        }
        if let Some(entry) = self.previous.pop() {
            self.post.push(entry);
        }
        self.last()
    }

    /// Where the view was scrolled in the current folder; NaN until it is left.
    pub fn current_position(&self) -> f64 {
        self.previous.last().map_or(f64::NAN, |entry| entry.position)
    }

    pub fn set_current_position(&mut self, position: f64) {
        if let Some(entry) = self.previous.last_mut() {
            entry.position = position;
        }
    }

    pub fn current_selection(&self) -> Vec<String> {
        self.previous.last().map(|entry| entry.selection.clone()).unwrap_or_default()
    }

    pub fn set_current_selection(&mut self, selection: Vec<String>) {
        if let Some(entry) = self.previous.last_mut() {
            entry.selection = selection;
        }
    }

    /// The folders before the current one, oldest first.
    pub fn backward(&self) -> Vec<String> {
        let count = self.previous.len().saturating_sub(1);
        self.previous[..count].iter().map(|entry| entry.url.clone()).collect()
    }

    /// The folders after the current one, oldest first.
    pub fn forward(&self) -> Vec<String> {
        self.post.iter().map(|entry| entry.url.clone()).collect()
    }

    /// Puts them around the current folder, as a tab carried to another window had them.
    pub fn restore(&mut self, backward: &[String], forward: &[String]) {
        let current = self.last();
        self.previous.clear();
        for url in backward {
            self.previous.push(Entry::new(url));
        }
        if !current.is_empty() {
            self.previous.push(Entry::new(&current));
        }
        self.post.clear();
        for url in forward {
            self.post.push(Entry::new(url));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_back_and_forward() {
        let mut history = PathHistory::new();
        for url in ["a", "b", "c"] {
            history.append(url);
        }
        assert!(history.can_go_back());
        assert_eq!(history.previous_path(), "b");
        assert_eq!(history.previous_path(), "a");
        assert!(!history.can_go_back());
        assert_eq!(history.previous_path(), "");
        assert_eq!(history.posterior_path(), "b");
        assert_eq!(history.forward(), vec!["c"]);
        assert_eq!(history.backward(), vec!["a"]);
        history.append("d");
        assert!(!history.can_go_forward());
        assert!(history.current_position().is_nan());
    }

    #[test]
    fn keeps_at_most_two_hundred_steps_and_replaces_the_current() {
        let mut history = PathHistory::new();
        for i in 0..250 {
            history.append(&i.to_string());
        }
        assert_eq!(history.backward().len(), 199);
        assert_eq!(history.backward()[0], "50");
        history.replace_current("248");
        assert_eq!(history.last(), "248");
        assert_eq!(history.backward().len(), 198);
    }
}
