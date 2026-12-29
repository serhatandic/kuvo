//! Which rented computers may still join this setup. The account service says what was paid and
//! names each machine's key, but it can't open a place: only a checkout started on this computer
//! does, for as many computers as the person chose there, and each place is used up by the first
//! that joins. What a service gone wrong can still do is `docs/architecture/security.md`'s to say.
use serde::{Deserialize, Serialize};

const DAY: u64 = 24 * 60 * 60_000;
/// How long a checkout lets computers in, whether or not its payment was seen (only the service
/// says so). Someone pays and leaves this computer off for a while, and a provider may be out of
/// machines for days.
const OPEN: u64 = 30 * DAY;
/// An invitation given out may still be used for this long, so its place is taken that long
/// (with an hour for clocks that differ).
const INVITED: u64 = kuvo_setup::installer::INVITATION_LIVES + 60 * 60_000;
/// The most one checkout is for (the service's own limit).
const MOST: u64 = 10;

/// What this setup itself rented and invited, kept beside its session. Only computers invited as
/// rentals are ever removed on the service's word.
#[derive(Default, Deserialize, Serialize)]
pub(super) struct Enrolled {
    /// Every checkout started here, by id: whose rentals are followed. It lets nobody in (an
    /// earlier version took it for that).
    #[serde(default)]
    pub holds: Vec<String>,
    #[serde(default)]
    pub invited: Vec<String>,
    /// The name each rental was given here before it joined ("Sandbox", "Sandbox 2"…), by id.
    #[serde(default)]
    pub names: std::collections::BTreeMap<String, String>,
    /// The key each rental was invited with, by id: which computer it is from the moment it joins.
    #[serde(default)]
    pub keys: std::collections::BTreeMap<String, String>,
    /// Irreversible erasures by rental id. Keep the invited key, if any, until
    /// the ordinary setup removal succeeds, even across a restart.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub erased: std::collections::BTreeMap<String, Option<String>>,
    /// The checkouts that may still let computers in.
    #[serde(default)]
    checkouts: Vec<Checkout>,
}

#[derive(Deserialize, Serialize)]
struct Checkout {
    id: String,
    /// How many computers it's for.
    count: u64,
    /// When it was started.
    at: u64,
    #[serde(default)]
    places: Vec<Place>,
}

/// A place given to one computer: until its invitation can't be used any more, or for good once
/// it joined.
#[derive(Deserialize, Serialize)]
struct Place {
    key: String,
    until: u64,
    #[serde(default)]
    joined: bool,
}

impl Checkout {
    fn open(&self, now: u64) -> bool {
        now < self.at.saturating_add(OPEN)
            && (self.places.iter().filter(|place| place.joined).count() as u64) < self.count
    }
}

impl Enrolled {
    /// A checkout started here at `now`, for `count` computers that aren't in the setup (none: one that is goes on).
    pub fn started(&mut self, hold: &str, count: u64, now: u64) -> bool {
        if self.holds.iter().any(|known| known == hold) {
            return false;
        }
        self.holds.push(hold.to_owned());
        self.checkouts.retain(|checkout| checkout.open(now));
        if count > 0 {
            self.checkouts.push(Checkout { id: hold.to_owned(), count: count.min(MOST), at: now, places: Vec::new() });
        }
        true
    }

    /// Each place whose computer is in the setup now is used up. Whether that's news.
    pub fn note_joined(&mut self, member: impl Fn(&str) -> bool) -> bool {
        let mut news = false;
        for place in self.checkouts.iter_mut().flat_map(|checkout| &mut checkout.places).filter(|place| !place.joined) {
            place.joined = member(&place.key);
            news |= place.joined;
        }
        news
    }

    /// Takes a place of `hold` for the computer with `key`, to be saved before it's invited (so one
    /// let in is always one it may remove). False: it isn't invited.
    pub fn take_place(&mut self, hold: &str, key: &str, now: u64) -> bool {
        // (A key has one place, whichever checkout the service names it under.)
        if self.checkouts.iter().any(|checkout| checkout.places.iter().any(|place| place.key == key && (place.joined || checkout.id != hold && now < place.until))) {
            return false;
        }
        let Some(checkout) = self.checkouts.iter_mut().find(|checkout| checkout.id == hold && checkout.open(now)) else { return false };
        checkout.places.retain(|place| place.joined || place.key != key && now < place.until);
        if checkout.places.len() as u64 >= checkout.count {
            return false;
        }
        checkout.places.push(Place { key: key.to_owned(), until: now.saturating_add(INVITED), joined: false });
        if !self.invited.iter().any(|known| known == key) {
            self.invited.push(key.to_owned());
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn started(count: u64) -> Enrolled {
        let mut enrolled = Enrolled::default();
        assert!(enrolled.started("hld_a", count, NOW));
        enrolled
    }

    #[test]
    fn a_checkout_lets_in_as_many_computers_as_were_chosen_and_no_more() {
        let mut two = started(2);
        assert!(two.take_place("hld_a", "one", NOW));
        assert!(two.take_place("hld_a", "two", NOW));
        assert!(!two.take_place("hld_a", "three", NOW), "both are given");
        assert!(two.take_place("hld_a", "one", NOW + DAY), "the same computer is invited again");
        assert!(two.note_joined(|key| key == "one" || key == "two"));
        assert!(!two.note_joined(|_| true), "said once");
        for key in ["one", "three"] {
            assert!(!two.take_place("hld_a", key, NOW + 3 * DAY), "{key}: used up for good, also once it left");
        }
        assert_eq!(two.invited, ["one", "two"]);
    }

    #[test]
    fn a_machine_made_again_before_it_joined_gets_the_place_once_the_first_can_no_longer_use_it() {
        let mut one = started(1);
        assert!(one.take_place("hld_a", "first", NOW));
        assert!(!one.take_place("hld_a", "second", NOW + DAY), "the first may still be joining");
        assert!(one.take_place("hld_a", "second", NOW + INVITED));
        assert!(!one.take_place("hld_a", "first", NOW + INVITED));
    }

    #[test]
    fn a_checkout_is_shut_after_a_month() {
        assert!(started(1).take_place("hld_a", "in time", NOW + OPEN - 1));
        assert!(!started(1).take_place("hld_a", "late", NOW + OPEN));
    }

    #[test]
    fn only_a_checkout_started_here_lets_anyone_in_and_a_key_has_one_place() {
        let mut enrolled = started(1);
        assert!(!enrolled.take_place("hld_unknown", "key", NOW));
        assert!(enrolled.started("hld_back", 0, NOW), "the plan of one that's here taken again");
        assert!(!enrolled.take_place("hld_back", "key", NOW));
        assert!(enrolled.started("hld_b", 1, NOW));
        assert!(!enrolled.started("hld_b", 5, NOW), "a checkout is started once");
        assert!(enrolled.take_place("hld_a", "key", NOW));
        assert!(!enrolled.take_place("hld_b", "key", NOW));
    }

    #[test]
    fn what_an_earlier_version_kept_lets_nobody_in_and_still_follows_its_sandboxes() {
        let mut older: Enrolled = serde_json::from_str(r#"{"holds":["hld_a"],"invited":["joined"],"names":{"sbx_1":"Sandbox"}}"#).unwrap();
        assert!(!older.take_place("hld_a", "key", NOW));
        assert_eq!((older.holds.len(), older.invited.len(), older.names.len()), (1, 1, 1));
    }
}
