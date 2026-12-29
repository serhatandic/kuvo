//! Which rented computers may still join this setup. The account service says what was paid and
//! names each machine's key, but it can't open a place: only a checkout started in this setup
//! does, for as many computers as the person chose there, and each place is used up by the first
//! that joins. What a service gone wrong can still do is `docs/architecture/security.md`'s to say.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
    pub names: BTreeMap<String, String>,
    /// The key each rental was invited with, by id: which computer it is from the moment it joins.
    #[serde(default)]
    pub keys: BTreeMap<String, String>,
    /// Irreversible erasures by rental id. Keep the invited key, if any, until
    /// the ordinary setup removal succeeds, even across a restart.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub erased: BTreeMap<String, Option<String>>,
    /// Last sent or accepted handover. The sign-in itself stays the same when
    /// the previous holder returns, possibly without seeing our receipt.
    #[serde(default)]
    pub turn: u64,
    /// Sent but not yet acknowledged, by destination. Kept separately so
    /// even a restart or an older build cannot spend one a second time.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    sending: BTreeMap<String, Vec<Checkout>>,
    /// The checkouts that may still let computers in.
    #[serde(default)]
    checkouts: Vec<Checkout>,
}

/// Only the work that changes hands. Closed checkouts and the list of
/// previous guests stay behind. Keys in this message are public identities.
#[derive(Deserialize, Serialize)]
pub(super) struct Handover {
    pub turn: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    checkouts: Vec<Checkout>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    keys: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    names: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    invited: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    erased: BTreeMap<String, String>,
}

impl Handover {
    // The relay checks the uncompressed envelope against its limit. A
    // month of many still payable checkouts can cross that limit before
    // normal mail compression. Bound decoding by the enrollment file limit.
    pub fn mail(&self) -> serde_json::Value {
        let bytes = serde_json::to_vec(self).expect("rental handover serializes");
        if bytes.len() > 48 * 1024 && let Ok(packed) = zstd::bulk::compress(&bytes, 3) {
            return serde_json::Value::String(kuvo_wire::keys::encode(&packed));
        }
        serde_json::json!(self)
    }

    pub fn read(value: &serde_json::Value) -> Option<Self> {
        if let Some(encoded) = value.as_str() {
            let packed = kuvo_wire::keys::decode(encoded)?;
            let bytes = zstd::bulk::decompress(&packed, 256 * 1024).ok()?;
            serde_json::from_slice(&bytes).ok()
        } else {
            serde_json::from_value(value.clone()).ok()
        }
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    epoch: Option<u64>,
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
    pub fn follows_rentals(&self) -> bool {
        !self.holds.is_empty() || !self.invited.is_empty()
    }

    /// Move open places out of local circulation *before* sending. A lost
    /// receipt leaves them available for retransmission to this peer alone.
    pub fn sending_to(&mut self, owner: &str, epoch: u64, now: u64) -> bool {
        if (!self.follows_rentals() && self.turn == 0) || self.invited.iter().any(|key| key == owner) {
            return false;
        }
        // A retry in a later setup epoch must keep its original number.
        // The recipient could already have spent these places.
        if self.sending.is_empty() {
            self.turn = self.turn.saturating_add(1).max(epoch);
        } else if self.checkouts.is_empty() {
            return false;
        }
        self.checkouts.retain(|checkout| checkout.open(now));
        self.sending.entry(owner.to_owned()).or_default().append(&mut self.checkouts);
        true
    }

    pub fn for_holder(mut self, owner: &str, now: u64, member: impl Fn(&str) -> bool) -> Option<Handover> {
        self.checkouts = self.sending.remove(owner)?;
        self.note_joined(&member);
        self.checkouts.retain(|checkout| checkout.open(now));
        self.keys.retain(|_, key| self.invited.contains(key));
        self.invited.retain(|key| member(key) && !self.keys.values().any(|known| known == key));
        let erased = self.erased.into_iter().filter_map(|(id, key)| {
            key.filter(|key| member(key)).map(|key| (id, key))
        }).collect();
        Some(Handover {
            turn: self.turn, checkouts: self.checkouts, keys: self.keys,
            names: self.names, invited: self.invited, erased,
        })
    }

    /// A former holder can sign in again even while its successor is
    /// unreachable. Its old copy must no longer open a place then.
    pub fn handed_over(&mut self, owner: &str, accepted: bool) -> bool {
        let Some(sent) = self.sending.remove(owner) else { return false };
        // Older holders only accepted the sign-in. They could not use
        // these places, so keep them for when the account comes back.
        if !accepted { self.checkouts.extend(sent); }
        true
    }

    /// Never reopen a checkout on a retry. The sender may have taken
    /// another order while we were away and still lack the first receipt.
    pub fn take_over(&mut self, mut from: Handover) -> bool {
        if from.turn < self.turn { return false; }
        if from.turn == self.turn {
            from.checkouts.retain(|checkout| !self.holds.contains(&checkout.id));
            if from.checkouts.is_empty() { return false; }
            from.keys.retain(|id, _| !self.keys.contains_key(id));
            from.names.retain(|id, _| !self.names.contains_key(id));
        } else {
            self.turn = from.turn;
            self.sending.clear();
        }
        // Outgoing places were suspended before we sent them. Local ones
        // (for instance after a session-only receipt) still belong here.
        for checkout in from.checkouts {
            if !self.holds.contains(&checkout.id) {
                self.holds.push(checkout.id.clone());
            }
            if !self.checkouts.iter().any(|local| local.id == checkout.id) {
                self.checkouts.push(checkout);
            }
        }
        for key in from.invited.into_iter().chain(from.keys.values().cloned()) {
            if !self.invited.contains(&key) {
                self.invited.push(key);
            }
        }
        for (id, key) in from.erased {
            if self.erased.get(&id).and_then(Option::as_ref) != Some(&key) {
                self.erased.insert(id, Some(key));
            }
        }
        self.keys.extend(from.keys);
        self.names.extend(from.names);
        true
    }

    /// A completed checkout need no longer travel. The binding to the
    /// exact machine we invited still permits /joined and erasure.
    pub fn invited_for(&self, hold: &str, id: &str, key: &str) -> bool {
        self.invited.iter().any(|known| known == key) && self.keys.get(id).map_or_else(
            || self.holds.iter().any(|known| known == hold), |known| known == key)
    }

    /// After the setup itself has invalidated every offer for this key.
    /// Keep the binding until the broker has taken the answer, so a lost
    /// acknowledgement costs neither a new place nor a day's wait.
    pub fn cancelled(&mut self, hold: &str, id: &str, key: &str) -> Option<bool> {
        if self.keys.get(id).is_none_or(|known| known != key) { return None; }
        let checkout = self.checkouts.iter_mut().find(|checkout| checkout.id == hold)?;
        // Taking another place can already have dropped this cancelled
        // reservation. A lost broker reply still needs the same answer.
        match checkout.places.iter_mut().find(|place| place.key == key) {
            Some(place) if place.joined => None,
            Some(place) => Some(std::mem::take(&mut place.until) != 0),
            None => Some(false),
        }
    }

    /// A replacement offer belongs to this term only once the broker
    /// accepted it. Otherwise it may still be advertising the previous one.
    pub fn bound(&mut self, hold: &str, key: &str, epoch: u64) -> bool {
        let place = self.checkouts.iter_mut().find(|checkout| checkout.id == hold)
            .and_then(|checkout| checkout.places.iter_mut().find(|place| place.key == key && !place.joined));
        if let Some(place) = place && place.epoch != Some(epoch) {
            place.epoch = Some(epoch);
            return true;
        }
        false
    }

    /// An installer invitation belongs to one main's term. A different
    /// main can immediately give the same key a usable one.
    pub fn needs_offer(&self, hold: &str, key: &str, epoch: Option<u64>) -> bool {
        self.checkouts.iter().any(|checkout| checkout.id == hold && checkout.places.iter()
            .any(|place| place.key == key && !place.joined && place.epoch != epoch))
    }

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
    pub fn reserve(&mut self, hold: &str, id: &str, key: &str, now: u64, epoch: Option<u64>) -> bool {
        // (A key has one place, whichever checkout the service names it under.)
        if self.checkouts.iter().any(|checkout| checkout.places.iter().any(|place| place.key == key && (place.joined || checkout.id != hold && now < place.until))) {
            return false;
        }
        let Some(checkout) = self.checkouts.iter_mut().find(|checkout| checkout.id == hold && checkout.open(now)) else { return false };
        checkout.places.retain(|place| place.joined || place.key != key && now < place.until);
        if checkout.places.len() as u64 >= checkout.count {
            return false;
        }
        checkout.places.push(Place { key: key.to_owned(), until: now.saturating_add(INVITED), epoch, joined: false });
        self.keys.insert(id.to_owned(), key.to_owned());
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

    impl Enrolled {
        fn hand_over(mut self, now: u64, member: impl Fn(&str) -> bool) -> Handover {
            self.sending_to("next", 1, now);
            self.for_holder("next", now, member).unwrap()
        }

        fn take_place(&mut self, hold: &str, key: &str, now: u64) -> bool {
            self.reserve(hold, key, key, now, None)
        }
    }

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
    fn a_handover_carries_the_places_that_remain_and_never_reopens_a_joined_one() {
        let mut shop = started(2);
        assert!(shop.reserve("hld_a", "sbx_1", "joined", NOW, Some(1)));
        assert!(shop.reserve("hld_a", "sbx_2", "waiting", NOW, Some(1)));
        let mut home = Enrolled::default();
        assert!(home.take_over(shop.hand_over(NOW, |key| key == "joined")));
        assert!(home.needs_offer("hld_a", "waiting", Some(2)));
        assert!(!home.needs_offer("hld_a", "joined", Some(2)));
        assert_eq!(home.cancelled("hld_a", "sbx_1", "joined"), None);
        assert_eq!(home.cancelled("hld_a", "sbx_1", "waiting"), None);
        assert_eq!(home.cancelled("hld_b", "sbx_2", "waiting"), None);
        assert_eq!(home.cancelled("hld_a", "sbx_2", "waiting"), Some(true));
        assert_eq!(home.cancelled("hld_a", "sbx_2", "waiting"), Some(false));
        assert!(home.reserve("hld_a", "sbx_2", "replacement", NOW, Some(2)));
        assert!(!home.reserve("hld_a", "sbx_2", "waiting", NOW, Some(2)));
        home.erased.insert("sbx_1".into(), Some("joined".into()));
        let mut back = started(2);
        assert!(back.sending_to("home", 1, NOW));
        assert!(back.take_over(home.hand_over(NOW, |_| true)));
        assert!(back.invited_for("hld_a", "sbx_2", "replacement"));
        assert!(!back.invited_for("hld_a", "sbx_2", "waiting"));
        assert_eq!(back.erased["sbx_1"].as_deref(), Some("joined"));
        assert!(!back.take_place("hld_a", "another", NOW + INVITED));
    }

    #[test]
    fn another_invitation_does_not_prevent_retrying_a_lost_cancellation() {
        let mut ledger = started(2);
        assert!(ledger.reserve("hld_a", "sbx_1", "first", NOW, Some(1)));
        assert_eq!(ledger.cancelled("hld_a", "sbx_1", "first"), Some(true));
        assert!(ledger.reserve("hld_a", "sbx_2", "second", NOW, Some(1)));
        assert_eq!(ledger.cancelled("hld_a", "sbx_1", "first"), Some(false));
        assert!(ledger.reserve("hld_a", "sbx_1", "replacement", NOW, Some(1)));
        assert!(!ledger.take_place("hld_a", "third", NOW));
    }

    #[test]
    fn a_lost_receipt_does_not_turn_a_return_transfer_into_a_retry() {
        let mut shop = started(1);
        assert!(shop.sending_to("home", 2, NOW));
        let stored = serde_json::to_vec(&shop).unwrap();
        let restart = || serde_json::from_slice::<Enrolled>(&stored).unwrap();
        let outgoing = || restart().for_holder("home", NOW, |_| false).unwrap();
        let mut home = Enrolled::default();
        assert!(home.take_over(outgoing()));
        assert!(home.take_place("hld_a", "joined", NOW));
        home.note_joined(|_| true);
        assert!(home.started("hld_b", 1, NOW));
        assert!(!home.take_over(outgoing()));
        // The original sender can reconnect to the same holder in a
        // different setup epoch. It is still the same unanswered transfer.
        let mut retry = restart();
        assert!(!retry.sending_to("home", 8, NOW));
        assert!(!home.take_over(retry.for_holder("home", NOW, |_| false).unwrap()));
        assert!(!home.take_place("hld_a", "another", NOW + INVITED));
        let mut again = restart();
        assert!(again.started("hld_c", 1, NOW));
        assert!(again.sending_to("home", 8, NOW));
        assert!(home.take_over(again.for_holder("home", NOW, |_| false).unwrap()));
        assert!(home.take_place("hld_c", "third", NOW));
        assert!(!home.take_place("hld_a", "another", NOW + INVITED));
        // Shop no longer sees Home and still has the session. It cannot
        // spend the same checkout or pass it to yet another computer.
        let mut shop = restart();
        assert!(!shop.take_place("hld_a", "another", NOW));
        assert!(!shop.sending_to("third", 3, NOW));
        assert!(restart().for_holder("third", NOW, |_| false).is_none());
        assert!(shop.take_over(home.hand_over(NOW, |_| true)));
        assert!(!shop.take_place("hld_a", "another", NOW));
        assert!(shop.take_place("hld_b", "second", NOW));
    }

    #[test]
    fn even_an_empty_handover_keeps_the_order_of_later_purchases() {
        let mut first = started(1);
        let mut second = Enrolled::default();
        let mut third = Enrolled::default();
        let later = NOW + OPEN;
        first.sending_to("second", 9, later);
        assert!(second.take_over(first.for_holder("second", later, |_| false).unwrap()));
        second.sending_to("third", 10, later);
        let saved = serde_json::to_vec(&second).unwrap();
        assert!(third.take_over(second.for_holder("third", later, |_| false).unwrap()));
        let mut second: Enrolled = serde_json::from_slice(&saved).unwrap();
        assert!(second.handed_over("third", true));
        assert!(third.started("hld_new", 1, later));
        third.sending_to("second", 11, later);
        assert!(second.take_over(third.for_holder("second", later, |_| false).unwrap()));
        assert!(second.take_place("hld_new", "guest", later));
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
