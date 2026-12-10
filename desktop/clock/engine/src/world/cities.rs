// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The user's cities, in their order, as zone ids. Unknown and repeated
//! zones are dropped on the way in.

use std::cell::RefCell;
use std::rc::Rc;

use danphe_base::signal::Signal;

use super::city_database::CityDatabase;

pub struct Cities {
    database: Rc<CityDatabase>,
    zone_ids: RefCell<Vec<String>>,
    pub changed: Signal<()>,
}

impl Cities {
    pub fn new(database: Rc<CityDatabase>) -> Cities {
        Cities { database, zone_ids: RefCell::new(Vec::new()), changed: Signal::new() }
    }

    /// A first run's cities after the local one, spread round the world.
    pub fn default_zone_ids() -> &'static [&'static str] {
        &["America/New_York", "Europe/London", "Europe/Paris", "Asia/Tokyo", "Australia/Sydney"]
    }

    /// From clock.conf. Nothing saved yet is a first run: the local city,
    /// then the defaults that are not in its zone.
    pub fn load(&self, zone_ids: Option<&[String]>, local_zone_id: &str) {
        self.zone_ids.borrow_mut().clear();
        for id in zone_ids.unwrap_or(&[]) {
            if !self.contains(id) && self.database.find(id).is_some() {
                self.zone_ids.borrow_mut().push(id.clone());
            }
        }
        if zone_ids.is_none() {
            if self.database.find(local_zone_id).is_some() {
                self.zone_ids.borrow_mut().push(local_zone_id.to_owned());
            }
            for id in Self::default_zone_ids() {
                if !self.contains(id) && self.database.find(id).is_some() {
                    self.zone_ids.borrow_mut().push((*id).to_owned());
                }
            }
        }
        self.changed.fire();
    }

    pub fn zone_ids(&self) -> Vec<String> {
        self.zone_ids.borrow().clone()
    }

    pub fn len(&self) -> usize {
        self.zone_ids.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.zone_ids.borrow().is_empty()
    }

    pub fn contains(&self, zone_id: &str) -> bool {
        self.zone_ids.borrow().iter().any(|id| id == zone_id)
    }

    /// At the end; false when it is there already or unknown.
    pub fn add(&self, zone_id: &str) -> bool {
        if self.contains(zone_id) || self.database.find(zone_id).is_none() {
            return false;
        }
        self.zone_ids.borrow_mut().push(zone_id.to_owned());
        self.changed.fire();
        true
    }

    pub fn remove(&self, index: usize) {
        if index >= self.len() {
            return;
        }
        self.zone_ids.borrow_mut().remove(index);
        self.changed.fire();
    }

    /// `to` is the index the city has afterwards.
    pub fn move_city(&self, from: usize, to: usize) {
        let count = self.len();
        if from >= count || to >= count || from == to {
            return;
        }
        {
            let mut ids = self.zone_ids.borrow_mut();
            let id = ids.remove(from);
            ids.insert(to, id);
        }
        self.changed.fire();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    const ZONE_TAB: &str = "SG\t+0117+10351\tAsia/Singapore\n\
        GB\t+513030-0000731\tEurope/London\n\
        JP\t+353916+1394441\tAsia/Tokyo\n\
        US\t+404251-0740023\tAmerica/New_York\n\
        FR\t+4852+00220\tEurope/Paris\n\
        AU\t-3352+15113\tAustralia/Sydney\n";

    fn database() -> Rc<CityDatabase> {
        Rc::new(CityDatabase::new(ZONE_TAB, "en"))
    }

    fn list(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    // Cities.FirstRunIsTheLocalCityThenTheDefaults
    #[test]
    fn first_run_is_the_local_city_then_the_defaults() {
        let cities = Cities::new(database());
        cities.load(None, "Asia/Singapore");
        assert_eq!(
            cities.zone_ids(),
            list(&["Asia/Singapore", "America/New_York", "Europe/London", "Europe/Paris", "Asia/Tokyo", "Australia/Sydney"])
        );
    }

    // Cities.FirstRunHasNoSecondCopyOfTheLocalZone
    #[test]
    fn first_run_has_no_second_copy_of_the_local_zone() {
        let cities = Cities::new(database());
        cities.load(None, "Europe/London");
        assert_eq!(cities.zone_ids(), list(&["Europe/London", "America/New_York", "Europe/Paris", "Asia/Tokyo", "Australia/Sydney"]));
    }

    // Cities.ARemovedDefaultStaysGoneAfterARestart
    #[test]
    fn a_removed_default_stays_gone_after_a_restart() {
        let database = database();
        let first = Cities::new(database.clone());
        first.load(None, "Asia/Singapore");
        first.remove(2);
        let saved = first.zone_ids();
        assert!(!first.contains("Europe/London"));
        let second = Cities::new(database);
        second.load(Some(&saved), "Asia/Singapore");
        assert_eq!(second.zone_ids(), saved);
        assert!(!second.contains("Europe/London"));
        // An emptied list stays empty.
        second.load(Some(&[]), "Asia/Singapore");
        assert!(second.zone_ids().is_empty());
    }

    // Cities.LoadDropsUnknownAndRepeatedZones
    #[test]
    fn load_drops_unknown_and_repeated_zones() {
        let cities = Cities::new(database());
        cities.load(Some(&list(&["Asia/Tokyo", "Nowhere/Atlantis", "Asia/Tokyo", "Etc/UTC"])), "Europe/London");
        assert_eq!(cities.zone_ids(), list(&["Asia/Tokyo", "Etc/UTC"]));
    }

    // Cities.AddRemoveMove
    #[test]
    fn add_remove_move() {
        let cities = Cities::new(database());
        cities.load(Some(&[]), "");
        let changes = Rc::new(Cell::new(0));
        let counter = changes.clone();
        let _subscription = cities.changed.connect(move |_| counter.set(counter.get() + 1));
        assert!(cities.add("Asia/Singapore"));
        assert!(cities.add("Europe/London"));
        assert!(cities.add("Asia/Tokyo"));
        assert!(!cities.add("Asia/Tokyo"));
        assert!(!cities.add("Nowhere/Atlantis"));
        assert_eq!(changes.get(), 3);
        cities.move_city(0, 2);
        assert_eq!(cities.zone_ids(), list(&["Europe/London", "Asia/Tokyo", "Asia/Singapore"]));
        cities.move_city(2, 0);
        assert_eq!(cities.zone_ids(), list(&["Asia/Singapore", "Europe/London", "Asia/Tokyo"]));
        cities.move_city(1, 5);
        assert_eq!(changes.get(), 5);
        cities.remove(1);
        assert_eq!(cities.zone_ids(), list(&["Asia/Singapore", "Asia/Tokyo"]));
        cities.remove(9);
        assert_eq!(changes.get(), 6);
        assert!(cities.contains("Asia/Tokyo"));
        assert!(!cities.contains("Europe/London"));
    }
}
