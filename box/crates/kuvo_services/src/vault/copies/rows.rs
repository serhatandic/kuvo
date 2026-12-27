//! The setup's vault list as rows (`kuvo_store::vault_list`): one per item, with who may use it and
//! whether it's paused, so those change together; and one for each other thing that can be paused.
//! What a newer Kuvo put in a row stays in it, and a row this one can't read stays as it is.
use super::*;
use kuvo_store::vault_list::{At, Change, Row, made, removal, removal_time};
use std::collections::BTreeSet;

/// The row of what's paused as a whole, and what a bot's starts with. (An item's is its ID.)
const ALL: &str = "all";
const BOT: &str = "bot:";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItemRow {
    item: Item,
    /// The list's number at which the item itself last changed, and at which anything here did.
    #[serde(default)]
    at: At,
    #[serde(default)]
    last: At,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    grants: Vec<Grant>,
    #[serde(flatten)]
    pause: PauseRow,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PauseRow {
    /// Why it's paused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paused: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pause_version: Option<String>,
    /// The list's number at which that last changed, where it's a row of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<At>,
}

/// Whether this row is of something other than an item that's paused.
pub(super) fn is_pause(id: &str) -> bool {
    id == ALL || id.starts_with(BOT)
}

/// The rows of a change that touched these items or paused things (`PauseTarget::key`).
pub(super) fn target_row(key: &str) -> &str {
    key.strip_prefix("item:").unwrap_or(key)
}

impl Catalogue {
    /// The whole list, of its rows.
    pub(super) fn of_rows(rows: &[Row]) -> Self {
        let mut list = Self::default();
        for Row { id, json } in rows {
            if is_pause(id) {
                let Ok(row) = serde_json::from_str::<PauseRow>(json) else {
                    // (Paused in a way this Kuvo can't read is paused.)
                    match id.strip_prefix(BOT) {
                        Some(bot) => drop(list.paused_bots.insert(bot.into(), PAUSED.into())),
                        None => list.paused_all = true,
                    }
                    continue;
                };
                if let Some(version) = row.pause_version {
                    list.pause_versions.insert(id.clone(), version);
                }
                match (id.strip_prefix(BOT), row.paused) {
                    (Some(bot), Some(why)) => drop(list.paused_bots.insert(bot.into(), why)),
                    (None, paused) => list.paused_all = paused.is_some(),
                    _ => {}
                }
            } else if let Ok(row) = serde_json::from_str::<ItemRow>(json)
                && row.item.id == *id
            {
                if let Some(version) = row.pause.pause_version {
                    list.pause_versions.insert(PauseTarget::Item(id.clone()).key(), version);
                }
                if let Some(why) = row.pause.paused {
                    list.paused_items.insert(id.clone(), why);
                }
                list.grants.extend(row.grants.into_iter().filter(|grant| grant.item == *id));
                list.items.push(row.item);
            }
        }
        // (In the order they were made, as a list always was.)
        list.items.sort_by(|a, b| (a.created, &a.id).cmp(&(b.created, &b.id)));
        list.grants.sort_by(|a, b| (a.at, &a.item).cmp(&(b.at, &b.item)));
        list
    }

    /// What `touched` rows come to in this list as its number `at`, over what they were (`before`).
    /// An item that's gone from it was removed, on this day.
    pub(super) fn change(&self, touched: &BTreeSet<String>, at: At, day: u64, before: impl Fn(&str) -> Result<Option<String>>) -> Result<Change> {
        let mut change = Change::default();
        // (An import touches thousands: each is looked up, not searched for.)
        let items: HashMap<&str, &Item> = self.items.iter().filter(|item| touched.contains(&item.id)).map(|item| (item.id.as_str(), item)).collect();
        let mut grants: HashMap<&str, Vec<Grant>> = HashMap::new();
        for grant in self.grants.iter().filter(|grant| items.contains_key(grant.item.as_str())) {
            grants.entry(&grant.item).or_default().push(grant.clone());
        }
        for id in touched {
            let old = before(id)?;
            let made = if is_pause(id) {
                let paused = match id.strip_prefix(BOT) {
                    Some(bot) => self.paused_bots.get(bot).cloned(),
                    None => self.paused_all.then(|| PAUSED.to_owned()),
                };
                let was = old.as_deref().and_then(|old| serde_json::from_str::<PauseRow>(old).ok());
                let mut row = PauseRow { paused, pause_version: self.pause_versions.get(id).cloned(), since: was.and_then(|was| was.since) };
                (old.is_some() || row.paused.is_some() || row.pause_version.is_some()).then(|| {
                    if carried(&row, old.as_deref()).ok() != old {
                        row.since = Some(at);
                    }
                    carried(&row, old.as_deref())
                })
            } else {
                let was = old.as_deref().and_then(|old| serde_json::from_str::<ItemRow>(old).ok());
                items.get(id.as_str()).map(|item| {
                    let last = was.as_ref().map_or(at, |was| was.last);
                    let made = was.filter(|was| serde_json::to_value(&was.item).ok() == serde_json::to_value(item).ok()).map_or_else(|| self.since.get(id).map_or(at, |since| at.min(*since)), |was| was.at);
                    let pause = PauseRow {
                        paused: self.paused_items.get(id).cloned(),
                        pause_version: self.pause_versions.get(&PauseTarget::Item(id.clone()).key()).cloned(),
                        since: None,
                    };
                    let mut row = ItemRow { item: (*item).clone(), at: made, last, grants: grants.remove(id.as_str()).unwrap_or_default(), pause };
                    if carried(&row, old.as_deref()).ok() != old {
                        row.last = at;
                    }
                    carried(&row, old.as_deref())
                })
            };
            match made.transpose()? {
                Some(json) if old.as_ref() != Some(&json) => change.rows.push(Row { id: id.clone(), json }),
                Some(_) => {}
                None if old.as_deref().map_or(self.gone.contains_key(id), |old| removal(old).is_none()) => {
                    // (Later than its last change, by whichever computer's clock that was.)
                    let changed = old.as_deref().and_then(login).map_or(0, |(item, ..)| item.changed);
                    let (made, time) = self.gone.get(id).copied().unwrap_or_else(|| (at, Some(super::super::helper::millis().max(changed.saturating_add(1)))));
                    change.rows.push(Row::late_removal(id, made, at, day).timed(time));
                }
                None => {}
            }
        }
        Ok(change)
    }

    /// Every row the list has.
    #[cfg(test)]
    pub(super) fn touched(&self) -> BTreeSet<String> {
        self.items.iter().map(|item| item.id.clone())
            .chain(self.paused_all.then(|| ALL.to_owned()))
            .chain(self.paused_bots.keys().map(|bot| format!("{BOT}{bot}")))
            .chain(self.pause_versions.keys().map(|key| target_row(key).to_owned()))
            .collect()
    }

    /// The items by ID: a list may have thousands, each looked up.
    pub(in crate::vault) fn by_id(&self) -> HashMap<&str, &Item> {
        self.items.iter().map(|item| (item.id.as_str(), item)).collect()
    }

    /// Takes an item out, with who may use it and its pause.
    pub(super) fn remove(&mut self, id: &str) {
        self.items.retain(|item| item.id != id);
        self.grants.retain(|grant| grant.item != id);
        self.paused_items.remove(id);
        self.pause_versions.remove(&PauseTarget::Item(id.into()).key());
    }
}

const PAUSED: &str = "Paused by you.";

/// What a row said that its main never got, after `since`, for the main now.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Late {
    pub id: String,
    /// The login was removed, as this number: one that changed later stays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<At>,
    /// When that was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<u64>,
    /// Who could use it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants: Option<Vec<Grant>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<String>,
}

/// `since`, none: the main never had the row at all.
pub(super) fn late(row: &Row, since: Option<At>) -> Option<Late> {
    let nothing = Late { id: row.id.clone(), removed: None, time: None, grants: None, paused: None };
    let news = |at: At| since.is_none_or(|since| at > since);
    if let Some((at, _)) = removal(&row.json) {
        return news(at).then(|| Late { removed: Some(made(&row.json)), time: removal_time(&row.json), ..nothing });
    }
    if is_pause(&row.id) {
        let pause: PauseRow = serde_json::from_str(&row.json).ok()?;
        return (news(pause.since.unwrap_or_default()) && pause.paused.is_some()).then_some(Late { paused: pause.paused, ..nothing });
    }
    let old: ItemRow = serde_json::from_str(&row.json).ok()?;
    news(old.last).then_some(Late { grants: Some(old.grants), paused: old.pause.paused, ..nothing })
}

/// The login a row had, with who could use it, and the number at which the item itself last changed.
pub(super) fn login(json: &str) -> Option<(Item, Vec<Grant>, At)> {
    serde_json::from_str::<ItemRow>(json).ok().map(|row| (row.item, row.grants, row.at))
}

/// A login whose row the main never had, for it to be added as it was. Where the main went back from
/// more than this computer has (`last`), whoever may use it asks first: that may have been narrowed.
pub(super) fn lost(json: &str, last: bool) -> Option<Returned> {
    let mut row: ItemRow = serde_json::from_str(json).ok()?;
    if !last {
        row.grants.iter_mut().for_each(|grant| grant.how = How::Ask);
    }
    Some(Returned { item: row.item, grants: row.grants, paused: row.pause.paused, changed: Some(row.at) })
}

pub(in crate::vault) struct Returned {
    pub item: Item,
    pub grants: Vec<Grant>,
    pub paused: Option<String>,
    pub changed: Option<At>,
}

impl Late {
    /// Whether it's news over the list, which has `now` as its row.
    pub fn adds(&self, now: &Row, list: &Catalogue) -> bool {
        if removal(&now.json).is_some() {
            return false;
        }
        let mut now = match is_pause(&self.id) {
            true => Catalogue { paused_all: list.paused_all, paused_bots: list.paused_bots.clone(), ..Default::default() },
            false => Catalogue::of_rows(std::slice::from_ref(now)),
        };
        self.apply(&mut now)
    }

    /// Takes it into the list where that's stricter, and answers whether it was.
    pub fn apply(&self, list: &mut Catalogue) -> bool {
        let mut changed = false;
        let paused = |entries: &mut BTreeMap<String, String>, id: &str| match &self.paused {
            Some(why) if !entries.contains_key(id) => {
                entries.insert(id.into(), why.clone());
                true
            }
            _ => false,
        };
        if self.id == ALL {
            let pauses = self.paused.is_some() && !list.paused_all;
            list.paused_all |= pauses;
            return pauses;
        }
        if let Some(bot) = self.id.strip_prefix(BOT) {
            return paused(&mut list.paused_bots, bot);
        }
        if list.item(&self.id).is_none() {
            // (Another computer that still has it isn't to bring it back.)
            return self.removed.is_some_and(|at| list.gone.insert(self.id.clone(), (at, self.time)).is_none());
        }
        if let Some(at) = self.removed {
            list.remove(&self.id);
            list.gone.insert(self.id.clone(), (at, self.time));
            return true;
        }
        changed |= paused(&mut list.paused_items, &self.id);
        if let Some(old) = &self.grants {
            list.grants.retain_mut(|grant| {
                if grant.item != self.id {
                    return true;
                }
                let same = old.iter().find(|old| old.who == grant.who && old.computer == grant.computer);
                if same.is_some_and(|old| old.how == How::Ask) && grant.how == How::Own {
                    grant.how = How::Ask;
                    changed = true;
                }
                changed |= same.is_none();
                same.is_some()
            });
        }
        changed
    }
}

/// The same row, where whoever may use the login asks first. None: it already is so.
pub(super) fn asks_first(json: &str) -> Option<String> {
    let mut row: ItemRow = serde_json::from_str(json).ok()?;
    row.grants.iter().any(|grant| grant.how == How::Own).then_some(())?;
    row.grants.iter_mut().for_each(|grant| grant.how = How::Ask);
    carried(&row, Some(json)).ok()
}

/// A row's text, with what a newer Kuvo keeps in the one before: in the row, and in its item.
fn carried<T: Serialize + for<'a> Deserialize<'a>>(row: &T, before: Option<&str>) -> Result<String> {
    let mut made = serde_json::to_value(row).map_err(|_| invalid())?;
    if let Some(before) = before.and_then(|text| serde_json::from_str::<Value>(text).ok())
        && let Some(known) = T::deserialize(&before).ok().and_then(|known| serde_json::to_value(known).ok())
    {
        keep_unknown(&mut made, &before, &known);
        if let (Some(item), Some(before), Some(known)) = (made.get_mut("item"), before.get("item"), known.get("item")) {
            keep_unknown(item, before, known);
        }
    }
    Ok(kuvo_wire::json::canonical(&made))
}

fn keep_unknown(made: &mut Value, before: &Value, known: &Value) {
    let (Some(made), Some(before)) = (made.as_object_mut(), before.as_object()) else { return };
    for (name, value) in before {
        // (An empty one of ours is left out as it's written: it isn't unknown.)
        if known.get(name).is_none() && !made.contains_key(name) && !value.as_array().is_some_and(Vec::is_empty) && !value.is_null() {
            made.insert(name.clone(), value.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, name: &str) -> Item {
        serde_json::from_value(json!({
            "id": id, "kind": "login", "name": name, "sites": ["example.test"], "fields": ["password"],
            "username": "sam@example.test", "created": 1, "changed": 2, "revision": format!("r-{name}"), "fleetSetup": "set_1"
        })).unwrap()
    }

    fn list() -> Catalogue {
        let grant = |id: &str| Grant { item: id.into(), who: Who::Bots { bots: true }, how: How::Own, at: 3, computer: None };
        Catalogue {
            items: vec![item("v_a", "Bank"), item("v_b", "Shop")],
            grants: vec![grant("v_a"), grant("v_b")],
            paused_all: false,
            paused_bots: [("bot_a".to_owned(), "Paused by you.".to_owned())].into(),
            paused_items: [("v_b".to_owned(), "Paused by you.".to_owned())].into(),
            since: BTreeMap::new(),
            gone: BTreeMap::new(),
            pause_versions: [("bot:bot_a", "p1"), ("item:v_b", "p2"), ("all", "p3")].map(|(key, version)| (key.to_owned(), version.to_owned())).into(),
        }
    }

    fn rows(list: &Catalogue) -> Vec<Row> {
        list.change(&list.touched(), At(1, 1), 20_000, |_| Ok(None)).unwrap().rows
    }

    #[test]
    fn a_list_and_its_rows_are_the_same() {
        let list = list();
        let made = rows(&list);
        assert_eq!(made.len(), 4);
        let mut turned = made.clone();
        turned.reverse();
        assert_eq!(serde_json::to_value(Catalogue::of_rows(&turned)).unwrap(), serde_json::to_value(&list).unwrap());
    }

    #[test]
    fn a_change_is_only_the_rows_it_touched_and_a_removal_takes_its_permissions_along() {
        let before: BTreeMap<String, String> = rows(&list()).into_iter().map(|row| (row.id, row.json)).collect();
        let kept = |id: &str| Ok(before.get(id).cloned());
        let mut next = list();
        next.items[0].name = "Bank of Trees".into();
        next.items.pop();
        next.grants.retain(|grant| grant.item != "v_b");
        next.paused_items.clear();
        next.pause_versions.remove("item:v_b");
        let change = next.change(&["v_a", "v_b", "bot:bot_a"].map(String::from).into(), At(1, 2), 20_001, kept).unwrap();
        assert_eq!(change.rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["v_a", "v_b"]);
        assert!(change.rows[0].json.contains(r#""at":[1,2]"#), "{}", change.rows[0].json);
        assert_eq!(removal(&change.rows[1].json), Some((At(1, 2), 20_001)));
        assert!(change.gone.is_empty());
        // Removed is later than changed, also where the computer that changed it has a clock that's ahead.
        let mut fast = list();
        fast.items[1].changed = 9_000_000_000_000_000;
        let fast: BTreeMap<String, String> = rows(&fast).into_iter().map(|row| (row.id, row.json)).collect();
        let change = next.change(&["v_b".to_owned()].into(), At(1, 2), 20_001, |id| Ok(fast.get(id).cloned())).unwrap();
        assert_eq!(removal_time(&change.rows[0].json), Some(9_000_000_000_000_001));
        // Who may use it isn't the item itself.
        let mut open = list();
        open.grants.remove(0);
        let change = open.change(&["v_a".to_owned()].into(), At(1, 3), 20_001, kept).unwrap();
        assert!(change.rows[0].json.contains(r#""at":[1,1]"#) && change.rows[0].json.contains(r#""last":[1,3]"#));
        assert!(list().change(&list().touched(), At(1, 3), 20_001, kept).unwrap().is_empty());
    }

    #[test]
    fn what_an_old_main_said_since_only_makes_it_stricter() {
        let kept: BTreeMap<String, String> = rows(&list()).into_iter().map(|row| (row.id, row.json)).collect();
        let old = |change: fn(&mut Catalogue)| -> Vec<Late> {
            let mut old = list();
            change(&mut old);
            let touched = ["v_a", "v_b", "all", "bot:bot_a"].map(String::from).into();
            old.change(&touched, At(1, 5), 20_000, |id| Ok(kept.get(id).cloned())).unwrap().rows.iter().filter_map(|row| late(row, Some(At(1, 1)))).collect()
        };
        // Nothing it said since: what it had is no news, however the list has changed.
        assert!(rows(&list()).iter().all(|row| late(row, Some(At(1, 1))).is_none()));
        let mut now = list();
        now.grants[0].how = How::Ask;
        for late in old(|old| {
            old.remove("v_b");
            old.paused_all = true;
            old.grants.push(Grant { who: Who::Everyone { everyone: true }, ..old.grants[0].clone() });
        }) {
            assert!(late.apply(&mut now) || late.id == "v_a");
        }
        assert!(now.item("v_b").is_none() && now.paused_all);
        assert!(now.grants.len() == 1 && now.grants[0].how == How::Ask, "a wider one is given again by the person");
        let mut now = list();
        for late in old(|old| old.grants.retain(|grant| grant.item != "v_a")) {
            assert!(late.apply(&mut now));
        }
        assert!(now.grants.iter().all(|grant| grant.item != "v_a"));
    }

    /// A login one computer has from before its last change, or its removal, that only the old main made.
    #[test]
    fn an_item_thats_in_the_list_again_is_as_old_as_it_was_and_a_removal_counts_without_it() {
        let mut now = list();
        now.items.push(item("v_c", "Back"));
        now.since.insert("v_c".into(), At(1, 5));
        let made = now.change(&["v_c".to_owned()].into(), At(2, 7), 20_000, |_| Ok(None)).unwrap();
        let (_, _, at) = login(&made.rows[0].json).unwrap();
        assert!(at == At(1, 5) && made.rows[0].json.contains(r#""last":[2,7]"#), "{}", made.rows[0].json);
        assert!(lost(&made.rows[0].json, true).unwrap().changed == Some(At(1, 5)));
        let mut now = list();
        let removed = late(&Row::removal("v_c", At(1, 6), 20_000), None).unwrap();
        assert!(removed.removed == Some(At(1, 6)) && removed.apply(&mut now));
        let made = now.change(&["v_c".to_owned()].into(), At(2, 7), 20_001, |_| Ok(None)).unwrap();
        assert_eq!(removal(&made.rows[0].json), Some((At(2, 7), 20_001)));
        assert_eq!(super::made(&made.rows[0].json), At(1, 6), "a change after it is still the later one");
        // What says nothing the list doesn't say isn't told.
        let list = list();
        assert!(!removed.adds(&made.rows[0], &list));
        let row = rows(&list).remove(2);
        assert!(!late(&row, None).unwrap().adds(&row, &list));
        let open: Late = Late { grants: Some(Vec::new()), ..late(&row, None).unwrap() };
        assert!(open.adds(&row, &list));
    }

    #[test]
    fn what_a_newer_kuvo_keeps_in_a_row_stays_in_it() {
        let mut newer: Value = serde_json::from_str(&rows(&list()).into_iter().find(|row| row.id == "v_a").unwrap().json).unwrap();
        newer["shared with"] = json!(["kim"]);
        newer["item"]["icon"] = json!("bank");
        let text = kuvo_wire::json::canonical(&newer);
        let mut next = Catalogue::of_rows(&[Row { id: "v_a".into(), json: text.clone() }]);
        assert_eq!(next.items[0].name, "Bank");
        next.items[0].username = None;
        next.grants.clear();
        let change = next.change(&["v_a".to_owned()].into(), At(1, 2), 20_001, |_| Ok(Some(text.clone()))).unwrap();
        let made: Value = serde_json::from_str(&change.rows[0].json).unwrap();
        assert_eq!((&made["shared with"], &made["item"]["icon"]), (&json!(["kim"]), &json!("bank")));
        assert!(made.get("grants").is_none() && made["item"].get("username").is_none(), "{made}");
    }
}
