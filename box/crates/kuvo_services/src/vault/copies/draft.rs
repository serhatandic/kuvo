//! The Vault's list as the main changes it: many items at once (an import) are each looked up in it,
//! never searched for.
use super::*;
use std::collections::HashSet;

pub(super) struct Draft {
    pub catalogue: Catalogue,
    /// Where each item is in the list.
    places: HashMap<String, usize>,
    /// The items somebody may use.
    granted: HashSet<String>,
    names: Names,
}

impl Draft {
    pub fn of(catalogue: Catalogue) -> Self {
        Self {
            places: places(&catalogue),
            granted: catalogue.grants.iter().map(|grant| grant.item.clone()).collect(),
            names: Names::of(&catalogue),
            catalogue,
        }
    }

    pub fn has(&self, id: &str) -> bool {
        self.places.contains_key(id)
    }

    pub fn item(&self, id: &str) -> Option<&Item> {
        self.places.get(id).map(|place| &self.catalogue.items[*place])
    }

    fn put(&mut self, item: Item) {
        self.names.now(&item.id, Some(&item.name));
        match self.places.get(&item.id) {
            Some(place) => self.catalogue.items[*place] = item,
            None => {
                self.places.insert(item.id.clone(), self.catalogue.items.len());
                self.catalogue.items.push(item);
            }
        }
    }

    fn remove(&mut self, id: &str) {
        self.names.now(id, None);
        self.catalogue.remove(id);
        self.granted.remove(id);
        self.places = places(&self.catalogue);
    }

    /// These may use the item, and nobody else.
    fn grant_only(&mut self, id: &str, grants: Vec<Grant>) {
        if self.granted.remove(id) {
            self.catalogue.grants.retain(|grant| grant.item != id);
        }
        self.grant(id, grants);
    }

    fn grant(&mut self, id: &str, grants: Vec<Grant>) {
        if !grants.is_empty() {
            self.granted.insert(id.into());
            self.catalogue.grants.extend(grants);
        }
    }

    /// Decides a change of one item that computer `from` proposed, and makes it. `takes_add`: whether
    /// the list takes an item it hasn't; `name`: what that computer is called.
    pub fn admit(&mut self, proposal: &mut Proposal, setup: &str, from: &str, here: &str, takes_add: impl FnOnce(&Proposal) -> Result<()>, name: impl FnOnce() -> String) -> Result<()> {
        if !proposal.follows(self.item(&proposal.id)) {
            return Err(conflict());
        }
        super::super::check_id(&proposal.id)?;
        if decode_exact::<16>(&proposal.revision).is_none() {
            return Err(invalid());
        }
        if proposal.item.as_ref().is_some_and(|item| item.only_on_computer.is_none()) {
            let bytes = Zeroizing::new(serde_json::to_vec(&*proposal).map_err(|_| invalid())?);
            if bytes.len() > MAX_BYTES.saturating_sub(1024) {
                return Err(Error::refused(400, "A vault item is too large to copy to your computers."));
            }
        }
        if proposal.item.is_some() && !self.has(&proposal.id) {
            takes_add(&*proposal)?;
        }
        let Some(item) = proposal.item.as_mut() else {
            self.remove(&proposal.id);
            return Ok(());
        };
        let previous = self.item(&item.id);
        if item.local_original.is_some()
            || item.id != proposal.id
            || item.fleet_setup.as_deref() != Some(setup)
            || item.revision.as_deref() != Some(&proposal.revision)
            || item.origin.as_deref() != previous.and_then(|item| item.origin.as_deref()).or(Some(from))
            || item.name.is_empty()
            || item.name.chars().count() > 120
        {
            return Err(invalid());
        }
        let local_only = item.only_on_computer.as_deref();
        if local_only.is_some_and(|owner| owner != from)
            || previous.and_then(|item| item.only_on_computer.as_deref()).is_some_and(|owner| owner != from)
        {
            return Err(Error::refused(409, "Change this item on the computer that keeps it."));
        }
        if local_only.is_some() && from != here {
            if proposal.values.is_some() {
                return Err(invalid());
            }
        } else {
            let values = proposal.values.as_ref().ok_or_else(invalid)?;
            if values.keys().ne(item.fields.iter()) || !item.key_matches(values) {
                return Err(invalid());
            }
        }
        if self.names.taken(&item.name, &item.id) {
            if proposal.migrated_from.is_none() && proposal.migrated_name.is_none() {
                return Err(super::super::items::name_taken(&item.name));
            }
            item.name = self.names.free(&item.name, &item.id, &name()).ok_or_else(conflict)?;
        }
        if !item.integration_approvals.is_empty() && self.granted.contains(&item.id) {
            return Err(Error::refused(409, "Bots can read this key in commands. Paste a fresh key."));
        }
        self.put(item.clone());
        if proposal.migrated_from.is_some() {
            self.grant_only(&item.id, proposal.grants.iter().filter(|grant| grant.item == item.id).cloned().collect());
            if let Some(why) = &proposal.paused {
                self.catalogue.paused_items.insert(item.id.clone(), why.clone());
            }
        } else if proposal.inline_key && proposal.before.is_some() {
            if !proposal.chosen.as_ref().is_some_and(Vec::is_empty) {
                return Err(invalid());
            }
            self.grant_only(&item.id, Vec::new());
        } else if proposal.before.is_none() {
            self.grant(&item.id, Grant::chosen_for(item, proposal.chosen.as_deref(), item.created, Some(from)));
        }
        if let Some(at) = proposal.changed {
            self.catalogue.since.insert(item.id.clone(), at);
        }
        Ok(())
    }
}

fn places(list: &Catalogue) -> HashMap<String, usize> {
    list.items.iter().enumerate().map(|(place, item)| (item.id.clone(), place)).collect()
}

/// Whose name each is, however it's written: no two items have the same.
pub(super) struct Names(HashMap<String, String>, HashMap<String, String>);

impl Names {
    pub fn of(list: &Catalogue) -> Self {
        let mut names = Self(HashMap::new(), HashMap::new());
        list.items.iter().for_each(|item| names.now(&item.id, Some(&item.name)));
        names
    }

    pub fn taken(&self, name: &str, by: &str) -> bool {
        self.0.get(&name.to_lowercase()).is_some_and(|id| id != by)
    }

    /// The name with the computer it's from.
    fn free(&self, name: &str, by: &str, computer: &str) -> Option<String> {
        (1..=1000).map(|number| {
            let suffix = if number == 1 { format!(" ({computer})") } else { format!(" ({computer} {number})") };
            format!("{}{suffix}", name.chars().take(120usize.saturating_sub(suffix.chars().count())).collect::<String>())
        }).find(|name| !self.taken(name, by))
    }

    fn now(&mut self, id: &str, name: Option<&str>) {
        if let Some(old) = self.1.remove(id)
            && self.0.get(&old).is_some_and(|kept| kept == id)
        {
            self.0.remove(&old);
        }
        if let Some(name) = name.map(str::to_lowercase) {
            self.0.entry(name.clone()).or_insert_with(|| id.into());
            self.1.insert(id.into(), name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proposal(n: usize, name: &str) -> Proposal {
        let revision = encode(&[n.to_be_bytes(), n.to_be_bytes()].concat());
        serde_json::from_value(json!({
            "setup": "set_1", "sender": "desk", "id": format!("v_{n:010}"), "revision": revision, "by": "mac", "values": {"password": "test-only"},
            "item": {
                "id": format!("v_{n:010}"), "kind": "login", "name": name, "sites": ["example.test"], "fields": ["password"], "created": 1, "changed": 1,
                "revision": revision, "fleetSetup": "set_1", "origin": "desk",
            },
        })).unwrap()
    }

    fn admit(draft: &mut Draft, proposal: &mut Proposal) -> Result<()> {
        draft.admit(proposal, "set_1", "desk", "lab", |_| Ok(()), || "Desk".into())
    }

    #[test]
    fn a_grant_conflicting_with_a_waiting_integration_key_ends_the_retry() {
        let original = proposal(1, "Service");
        let mut list = Catalogue::default();
        list.items.push(original.item.unwrap());
        list.grants.push(Grant { item: original.id.clone(), who: Who::Bots { bots: true },
            how: How::Own, at: 2, computer: None });
        let mut draft = Draft::of(list);
        let mut edit = proposal(1, "Service");
        edit.before = Some(original.revision);
        edit.revision = proposal(2, "Other").revision;
        let item = edit.item.as_mut().unwrap();
        item.revision = Some(edit.revision.clone());
        item.integration_approvals.push("fixture".into());
        let refused = admit(&mut draft, &mut edit).unwrap_err();
        assert_eq!(refused.status, 409);
        assert!(edit.conflicts_with_grant(&draft.catalogue));
        draft.catalogue.grants.clear();
        assert!(!edit.conflicts_with_grant(&draft.catalogue));
        assert_eq!(draft.item(&edit.id).unwrap().revision, edit.before);
    }

    #[test]
    fn each_change_of_one_list_is_made_on_what_the_ones_before_it_left() {
        let mut draft = Draft::of(Catalogue::default());
        admit(&mut draft, &mut proposal(1, "Bank")).unwrap();
        assert_eq!(admit(&mut draft, &mut proposal(2, "bank")).unwrap_err().status, 409, "its name is taken");
        // One that's brought over comes in under another name, with who could use it.
        let grant = |n: usize| Grant { item: format!("v_{n:010}"), who: Who::Everyone { everyone: true }, how: How::Ask, at: 1, computer: None };
        let mut brought = Proposal { migrated_from: Some("v_old".into()), grants: vec![grant(2), grant(1)], ..proposal(2, "bank") };
        admit(&mut draft, &mut brought).unwrap();
        assert_eq!(draft.item(&brought.id).unwrap().name, "bank (Desk)");
        let of = |draft: &Draft, n: usize| draft.catalogue.grants.iter().filter(|grant| grant.item == format!("v_{n:010}")).map(|grant| grant.how == How::Ask).collect::<Vec<_>>();
        assert_eq!((of(&draft, 1), of(&draft, 2)), (vec![false], vec![true]));
        assert_eq!(admit(&mut draft, &mut proposal(2, "Other")).unwrap_err().status, 409, "it's there already");
        // The first is removed: its name is free, and the second is still found and changed.
        let mut gone = Proposal { before: Some(proposal(1, "").revision), item: None, values: None, ..proposal(1, "") };
        admit(&mut draft, &mut gone).unwrap();
        assert!(!draft.has(&gone.id) && of(&draft, 1).is_empty());
        let mut renamed = Proposal { before: Some(brought.revision.clone()), ..proposal(2, "Bank") };
        admit(&mut draft, &mut renamed).unwrap();
        assert_eq!(draft.catalogue.items.iter().map(|item| &*item.name).collect::<Vec<_>>(), ["Bank"]);
        assert_eq!(of(&draft, 2), [true]);
    }

    /// What the most items in one change take in a long list: `--ignored --nocapture`.
    #[test]
    #[ignore = "a measurement"]
    fn five_thousand_more_in_a_list_of_fifty_thousand() {
        let mut all: Vec<_> = (0..55_000).map(|n| proposal(n, &format!("Shop {n}"))).collect();
        let mut given = all.split_off(50_000);
        given.iter_mut().for_each(|proposal| proposal.migrated_from = Some(proposal.id.clone()));
        let list = Catalogue {
            grants: all.iter().map(|proposal| Grant { item: proposal.id.clone(), who: Who::Bots { bots: true }, how: How::Own, at: 1, computer: None }).collect(),
            items: all.into_iter().filter_map(|proposal| proposal.item).collect(),
            ..Default::default()
        };
        let from = Instant::now();
        let mut draft = Draft::of(list);
        given.iter_mut().for_each(|proposal| admit(&mut draft, proposal).unwrap());
        println!("5,000 more in a list of 50,000: {:.0} ms", from.elapsed().as_secs_f64() * 1000.0);
    }
}
