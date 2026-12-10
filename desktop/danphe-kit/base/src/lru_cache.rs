// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A cache that owns up to a total cost of values; inserting past it drops
//! the least recently used ones. Each value costs 1 unless given otherwise.

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;

struct Entry<V> {
    value: V,
    cost: usize,
    // When it was last used; the order's key.
    used: u64,
}

pub struct LruCache<K, V> {
    max_cost: usize,
    total_cost: usize,
    clock: u64,
    entries: HashMap<K, Entry<V>>,
    order: BTreeMap<u64, K>,
}

impl<K: Eq + Hash + Clone, V> LruCache<K, V> {
    pub fn new(max_cost: usize) -> Self {
        LruCache { max_cost, total_cost: 0, clock: 0, entries: HashMap::new(), order: BTreeMap::new() }
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    /// False, and the value dropped, when it alone costs more than the
    /// cache holds.
    pub fn insert(&mut self, key: K, value: V, cost: usize) -> bool {
        self.remove(&key);
        if cost > self.max_cost {
            return false;
        }
        let used = self.tick();
        self.order.insert(used, key.clone());
        self.entries.insert(key, Entry { value, cost, used });
        self.total_cost += cost;
        self.trim(self.max_cost);
        true
    }

    /// Marks the entry as used.
    pub fn find(&mut self, key: &K) -> Option<&mut V> {
        let used = self.tick();
        let entry = self.entries.get_mut(key)?;
        self.order.remove(&entry.used);
        entry.used = used;
        self.order.insert(used, key.clone());
        Some(&mut entry.value)
    }

    pub fn contains(&self, key: &K) -> bool {
        self.entries.contains_key(key)
    }

    pub fn remove(&mut self, key: &K) -> bool {
        let Some(entry) = self.entries.remove(key) else { return false };
        self.total_cost -= entry.cost;
        self.order.remove(&entry.used);
        true
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.total_cost = 0;
    }

    pub fn size(&self) -> usize {
        self.entries.len()
    }

    pub fn total_cost(&self) -> usize {
        self.total_cost
    }

    pub fn max_cost(&self) -> usize {
        self.max_cost
    }

    pub fn set_max_cost(&mut self, max_cost: usize) {
        self.max_cost = max_cost;
        self.trim(max_cost);
    }

    fn trim(&mut self, limit: usize) {
        while self.total_cost > limit {
            let Some((_, oldest)) = self.order.pop_first() else { break };
            if let Some(entry) = self.entries.remove(&oldest) {
                self.total_cost -= entry.cost;
            }
        }
    }
}

impl<K: Eq + Hash + Clone, V> Default for LruCache<K, V> {
    fn default() -> Self {
        LruCache::new(100)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_the_least_recently_used() {
        let mut cache: LruCache<String, i32> = LruCache::new(3);
        let key = |k: &str| k.to_owned();
        cache.insert(key("a"), 1, 1);
        cache.insert(key("b"), 2, 1);
        cache.insert(key("c"), 3, 1);
        assert!(cache.find(&key("a")).is_some());
        cache.insert(key("d"), 4, 1);
        assert!(!cache.contains(&key("b")));
        assert_eq!(cache.find(&key("a")), Some(&mut 1));
        assert_eq!(cache.size(), 3);
        assert!(cache.insert(key("big"), 5, 2));
        assert_eq!(cache.total_cost(), 3);
        assert!(!cache.insert(key("huge"), 6, 4));
        assert!(!cache.contains(&key("huge")));
        cache.insert(key("a"), 7, 1);
        assert_eq!(cache.find(&key("a")), Some(&mut 7));
        assert!(cache.remove(&key("a")));
        cache.set_max_cost(1);
        assert!(cache.total_cost() <= 1);
        cache.clear();
        assert_eq!(cache.size(), 0);
    }
}
