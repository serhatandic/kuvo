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
    /// Our sequence, independent of a session or any other sender.
    #[serde(default)]
    turn: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sending: Option<Delivery>,
    /// One decision per current sender. This must survive spending the
    /// place, changing main and running a build that only knows sessions.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    received: BTreeMap<String, Receipt>,
    #[serde(default)]
    pub forward: bool,
    /// The checkouts that may still let computers in.
    #[serde(default)]
    checkouts: Vec<Checkout>,
}

#[derive(Deserialize, Serialize)]
struct Delivery {
    to: String,
    work: Handover,
}

#[derive(Deserialize, Serialize)]
struct Receipt {
    turn: u64,
    accepted: bool,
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
    fn tag(&self, slot: u64) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::new().chain_update(b"kuvo rental place v1\0")
            .chain_update(self.id.as_bytes()).chain_update(slot.to_be_bytes()).finalize();
        kuvo_wire::keys::encode(&digest)
    }

    fn open(&self, now: u64) -> bool {
        now < self.at.saturating_add(OPEN)
            && (self.places.iter().filter(|place| place.joined).count() as u64) < self.count
    }
}

impl Enrolled {
    pub fn follows_rentals(&self) -> bool {
        !self.holds.is_empty() || !self.invited.is_empty()
    }

    /// One outstanding delivery at a time. Its identity and contents survive
    /// a restart, a sign-out and a later change of main.
    pub fn sending_to(&mut self, owner: &str, epoch: u64, now: u64, member: impl Fn(&str) -> bool) -> bool {
        if !self.forward || self.sending.is_some() || self.invited.iter().any(|key| key == owner) {
            return false;
        }
        self.note_joined(&member);
        self.checkouts.retain(|checkout| checkout.open(now));
        let keys: BTreeMap<_, _> = self.keys.iter().filter(|(_, key)| self.invited.contains(key))
            .map(|(id, key)| (id.clone(), key.clone())).collect();
        let invited: Vec<_> = self.invited.iter()
            .filter(|key| member(key) && !keys.values().any(|known| known == *key)).cloned().collect();
        let erased: BTreeMap<_, _> = self.erased.iter().filter_map(|(id, key)| {
            key.as_ref().filter(|key| member(key)).map(|key| (id.clone(), key.clone()))
        }).collect();
        self.forward = false;
        if self.checkouts.is_empty() && keys.is_empty() && self.names.is_empty() && invited.is_empty() && erased.is_empty() {
            return true;
        }
        self.turn = self.turn.saturating_add(1).max(epoch);
        self.sending = Some(Delivery {
            to: owner.into(),
            work: Handover {
                turn: self.turn, checkouts: std::mem::take(&mut self.checkouts), keys,
                names: self.names.clone(), invited, erased,
            },
        });
        true
    }

    pub fn destination(&self) -> Option<&str> {
        self.sending.as_ref().map(|delivery| delivery.to.as_str())
    }

    pub fn for_holder(self, owner: &str) -> Option<Handover> {
        Some(self.sending.filter(|sent| sent.to == owner)?.work)
    }

    /// A signed retirement prevents the destination from making any more
    /// setup changes. It may already have used or passed on these places,
    /// so their original slot numbers must survive the redirect.
    pub fn retired(&mut self, removed: &[String]) -> bool {
        let Some(sent) = &self.sending else { return false };
        if !removed.contains(&sent.to) { return false; }
        let sent = self.sending.take().expect("retired destination");
        for checkout in sent.work.checkouts {
            if !self.checkouts.iter().any(|here| here.id == checkout.id) {
                self.checkouts.push(checkout);
            }
        }
        self.forward = true;
        true
    }

    /// A session-only receipt never concludes a delivery. A negative
    /// decision is durable at the original recipient before we redirect.
    pub fn settle(&mut self, owner: &str, turn: u64, accepted: bool) -> bool {
        if self.destination() != Some(owner) || self.turn != turn { return false; }
        let sent = self.sending.take().expect("same destination");
        if !accepted {
            self.checkouts.extend(sent.work.checkouts);
            self.forward = true;
        }
        true
    }

    pub fn receipt(&self, sender: &str, turn: u64) -> Option<bool> {
        self.received.get(sender).filter(|receipt| receipt.turn == turn).map(|receipt| receipt.accepted)
    }

    /// Resolve and delivery race through the same atomic write. Remember
    /// the outcome even for a refusal, so late mail can never undo it.
    pub fn decide(&mut self, sender: &str, turn: u64, work: Option<Handover>, member: impl Fn(&str) -> bool) -> bool {
        if turn == 0 || self.received.get(sender).is_some_and(|old| turn <= old.turn) { return false; }
        self.received.retain(|key, _| member(key));
        self.received.insert(sender.into(), Receipt { turn, accepted: work.is_some() });
        if let Some(from) = work {
            self.include(from);
            self.forward = true;
        }
        true
    }

    /// Take in a 0.8.0 purchase only once. Its previous holder may no
    /// longer have a session by the time it upgrades.
    pub fn import(&mut self, mut old: Enrolled) {
        old.checkouts.retain(|checkout| !self.holds.contains(&checkout.id));
        self.forward |= !old.checkouts.is_empty() || old.invited.iter().any(|key| !self.invited.contains(key));
        for hold in old.holds {
            if !self.holds.contains(&hold) { self.holds.push(hold); }
        }
        self.erased.extend(old.erased);
        self.include(Handover {
            turn: 0, checkouts: old.checkouts, keys: old.keys, names: old.names,
            invited: old.invited, erased: BTreeMap::new(),
        });
    }

    fn include(&mut self, from: Handover) {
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
            self.erased.insert(id, Some(key));
        }
        self.keys.extend(from.keys);
        self.names.extend(from.names);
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
            self.forward = true;
            self.checkouts.push(Checkout { id: hold.to_owned(), count: count.min(MOST), at: now, places: Vec::new() });
        }
        true
    }

    /// Only activation uses up a place. A provisional admission can still fail.
    pub fn note_joined(&mut self, member: impl Fn(&str) -> bool) -> bool {
        let mut news = false;
        for place in self.checkouts.iter_mut().flat_map(|checkout| &mut checkout.places).filter(|place| !place.joined) {
            place.joined = member(&place.key);
            news |= place.joined;
        }
        news
    }

    /// Time only makes an invitation eligible for review. We may have
    /// missed both a join and a removal while away. Only the setup main
    /// can tell, and can close the invitation against a concurrent join.
    pub fn expired(&self, hold: &str, key: &str, now: u64) -> Vec<String> {
        let Some(order) = self.checkouts.iter().find(|order| order.id == hold && order.open(now)) else {
            return Vec::new();
        };
        if order.places.iter().any(|p| p.key == key)
            || order.places.iter().filter(|p| p.joined || p.until != 0).count() < order.count as usize
        {
            return Vec::new();
        }
        order.places.iter().filter(|p| !p.joined && p.until != 0 && p.until <= now)
            .map(|p| p.key.clone()).collect()
    }

    pub fn release_expired(&mut self, hold: &str, key: &str, now: u64) -> bool {
        let Some(order) = self.checkouts.iter_mut().find(|order| order.id == hold) else { return false };
        let Some(place) = order.places.iter_mut().find(|p| !p.joined && p.key == key && p.until <= now) else { return false };
        std::mem::take(&mut place.until) != 0
    }

    /// Only this opaque identifier goes to the setup. No account or
    /// checkout identifiers are added to membership.
    pub fn place(&self, hold: &str, key: &str) -> Option<String> {
        let order = self.checkouts.iter().find(|order| order.id == hold)?;
        let slot = order.places.iter().position(|p| p.key == key && !p.joined && p.until != 0)?;
        Some(order.tag(slot as u64))
    }

    pub fn open(&self, hold: &str, now: u64) -> bool {
        self.checkouts.iter().any(|order| order.id == hold && order.open(now))
    }

    /// A removed holder may have admitted any of this order's guests
    /// before its receipt arrived. Ready guests never prompt a broker
    /// lookup of their own, so account for all the signed slots together.
    pub fn admissions(&mut self, hold: &str, id: &str, key: &str, now: u64,
        lookup: impl Fn(&str) -> Option<(String, bool)>) -> bool {
        let Some(order) = self.checkouts.iter_mut().find(|order| order.id == hold) else { return false };
        let mut changed = false;
        for slot in 0..order.count.min(MOST) {
            let Some((guest, provisional)) = lookup(&order.tag(slot)) else { continue };
            let index = slot as usize;
            if order.places.len() <= index {
                order.places.resize_with(index + 1, || Place { key: String::new(), until: 0, epoch: None, joined: false });
            }
            let place = &mut order.places[index];
            if place.key != guest {
                *place = Place { key: guest.clone(), until: now.saturating_add(INVITED), epoch: None, joined: !provisional };
                changed = true;
            } else if !provisional && !place.joined {
                place.joined = true;
                changed = true;
            }
            if !self.invited.contains(&guest) {
                self.invited.push(guest.clone());
                changed = true;
            }
            if guest == key && self.keys.get(id) != Some(&guest) {
                self.keys.insert(id.into(), guest);
                changed = true;
            }
        }
        changed
    }

    /// Takes a place of `hold` for the computer with `key`, to be saved before it's invited (so one
    /// let in is always one it may remove). False: it isn't invited.
    pub fn reserve(&mut self, hold: &str, id: &str, key: &str, now: u64, epoch: Option<u64>) -> bool {
        // (A key has one place, whichever checkout the service names it under.)
        if self.checkouts.iter().any(|checkout| checkout.places.iter().any(|place| place.key == key && (place.joined || checkout.id != hold && place.until != 0))) {
            return false;
        }
        let Some(checkout) = self.checkouts.iter_mut().find(|checkout| checkout.id == hold && checkout.open(now)) else { return false };
        // Slots never shift. A replacement inherits precisely the authority
        // of its predecessor, even if an earlier delivery turns up later.
        let place = Place { key: key.to_owned(), until: now.saturating_add(INVITED), epoch, joined: false };
        if let Some(index) = checkout.places.iter().position(|p| p.key == key)
            .or_else(|| checkout.places.iter().position(|p| !p.joined && p.until == 0))
        {
            checkout.places[index] = place;
        } else if (checkout.places.len() as u64) < checkout.count {
            checkout.places.push(place);
        } else {
            return false;
        }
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
            self.sending_to("next", 1, now, member);
            self.for_holder("next").unwrap()
        }

        fn take_over(&mut self, from: Handover) -> bool {
            self.decide("sender", from.turn, Some(from), |_| true)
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
        assert!(!one.take_place("hld_a", "second", NOW + INVITED));
        assert_eq!(one.expired("hld_a", "second", NOW + INVITED), ["first"]);
        assert!(one.release_expired("hld_a", "first", NOW + INVITED));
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
        assert!(back.sending_to("home", 1, NOW, |_| false));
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
    fn a_duplicate_delivery_cannot_reopen_a_spent_checkout_or_overwrite_a_return() {
        let mut shop = started(1);
        assert!(shop.sending_to("home", 2, NOW, |_| false));
        let stored = serde_json::to_vec(&shop).unwrap();
        let restart = || serde_json::from_slice::<Enrolled>(&stored).unwrap();
        let outgoing = || restart().for_holder("home").unwrap();
        let mut home = Enrolled::default();
        assert!(home.take_over(outgoing()));
        assert!(home.take_place("hld_a", "joined", NOW));
        home.note_joined(|_| true);
        assert!(home.started("hld_b", 1, NOW));
        let after = serde_json::to_vec(&home).unwrap();
        let mut home: Enrolled = serde_json::from_slice(&after).unwrap();
        assert!(!home.take_over(outgoing()));
        assert!(!home.decide("sender", 2, None, |_| true));
        assert_eq!(home.receipt("sender", 2), Some(true));
        assert_eq!(serde_json::to_vec(&home).unwrap(), after);
        let mut retry = restart();
        assert!(!retry.sending_to("third", 8, NOW, |_| false));
        assert!(!retry.take_place("hld_a", "another", NOW));
        assert!(retry.take_over(home.hand_over(NOW, |_| true)));
        assert!(retry.settle("home", 2, true));
        assert!(!retry.take_place("hld_a", "another", NOW));
        assert!(retry.take_place("hld_b", "second", NOW));
    }

    #[test]
    fn a_redirect_and_a_replacement_keep_the_original_places() {
        let mut shop = started(2);
        let first = "hld_a";
        assert!(shop.take_place(first, "one", NOW));
        assert!(shop.take_place(first, "two", NOW));
        let a = shop.place(first, "one").unwrap();
        let b = shop.place(first, "two").unwrap();
        assert_ne!(a, b);
        assert!(shop.sending_to("home", 2, NOW, |_| false));
        assert!(!shop.retired(&["other".into()]));
        assert!(shop.retired(&["home".into()]));
        assert!(!shop.settle("home", 2, true));
        assert!(shop.release_expired(first, "one", NOW + INVITED));
        assert!(shop.take_place(first, "three", NOW + INVITED));
        assert_eq!(shop.place(first, "three"), Some(a));
        assert_eq!(shop.place(first, "two").as_ref(), Some(&b));
        let mut behind = started(2);
        let history = |tag: &str| (tag == b).then(|| ("two".into(), true));
        assert!(!behind.admissions(first, "sbx_a", "two", NOW, |_| None));
        assert!(behind.admissions(first, "sbx_a", "two", NOW, history));
        assert!(!behind.admissions(first, "sbx_a", "two", NOW, history));
        assert!(behind.note_joined(|key| key == "two"));
        assert!(behind.take_place(first, "other", NOW));
        assert!(!behind.take_place(first, "third", NOW));
    }

    #[test]
    fn a_durable_decline_fences_late_mail_before_redirecting() {
        let mut shop = started(1);
        assert!(shop.sending_to("home", 2, NOW, |_| false));
        let late = serde_json::from_value::<Enrolled>(serde_json::json!(shop)).unwrap().for_holder("home").unwrap();
        assert!(shop.started("hld_c", 1, NOW));
        assert!(!shop.sending_to("third", 3, NOW, |_| false));
        let mut home = Enrolled::default();
        assert!(home.decide("sender", 2, None, |_| true));
        let mut home: Enrolled = serde_json::from_value(serde_json::json!(home)).unwrap();
        assert_eq!(home.receipt("sender", 2), Some(false));
        assert!(!home.take_over(late));
        assert!(!shop.settle("third", 2, false));
        assert!(shop.settle("home", 2, false));
        assert!(shop.sending_to("third", 3, NOW, |_| false));
        let mut third = Enrolled::default();
        assert!(third.take_over(shop.for_holder("third").unwrap()));
        assert!(third.take_place("hld_a", "first", NOW));
        assert!(third.take_place("hld_c", "second", NOW));
    }

    #[test]
    fn importing_the_same_legacy_record_after_a_crash_cannot_open_a_second_place() {
        let saved = serde_json::to_vec(&started(1)).unwrap();
        let mut upgraded = Enrolled::default();
        upgraded.import(serde_json::from_slice(&saved).unwrap());
        assert!(upgraded.take_place("hld_a", "joined", NOW));
        upgraded.note_joined(|_| true);
        assert!(upgraded.sending_to("home", 1, NOW, |_| true));
        assert!(upgraded.settle("home", 1, true));
        upgraded.import(serde_json::from_slice(&saved).unwrap());
        assert!(!upgraded.take_place("hld_a", "second", NOW));
        assert!(!upgraded.forward);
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
