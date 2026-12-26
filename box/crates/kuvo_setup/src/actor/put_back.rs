//! A main put back to an earlier day, as from a backup: its members have what it signed since, and
//! give it that back (`protocol/PROTOCOL.md`, "A main put back to an earlier day").
use std::cmp::Ordering;

use super::replication::{Replica, place};
use super::*;
use crate::document;
use crate::model::{Entry, Outcomes, Status, membership, safe_token, validate_shared};

/// The main as a member sees it that seems to be from an earlier day: since when it's told, when
/// last and how often.
pub(super) struct HandedBack {
    first: Instant,
    last: Instant,
    times: u32,
}

impl HandedBack {
    /// Whether it does nothing with that, as one on an older version. It's followed as before then.
    pub fn in_vain(&self) -> bool {
        self.times >= 3 && self.first.elapsed() >= Duration::from_secs(120)
    }

    fn due(&self) -> bool {
        self.last.elapsed() >= Duration::from_secs(15 << self.times.min(9))
    }
}

/// Whether the change `sequence` of this kind is one here and another one there: the main went on from
/// before it. Each names its last changes, so where either doesn't name that one it isn't known.
pub(super) fn apart(here: &Outcomes, there: &Outcomes, kind: SharedKind, epoch: u64, sequence: u64) -> bool {
    let of = |outcomes: &Outcomes| -> Vec<String> {
        outcomes.iter().filter(|(_, outcome)| outcome.known().is_some_and(|known| {
            known.status == Status::Committed && (known.kind, known.epoch, known.sequence) == (kind, epoch, sequence)
        })).map(|(operation, _)| operation.clone()).collect()
    };
    let (here, there) = (of(here), of(there));
    !here.is_empty() && !there.is_empty() && !here.iter().any(|operation| there.contains(operation))
}

/// Whether the main's list doesn't know of a computer that was removed. (Nothing takes one out of
/// `left`, so the main was put back to before that, however often it changed the list since.)
pub(super) fn forgets(known: &Value, main: &Value) -> bool {
    let left = |of: &Value| of["left"].as_array().cloned().unwrap_or_default();
    let has = left(main);
    left(known).iter().any(|key| !has.contains(key))
}

impl Owner {
    /// What a member has of the main's values, back at the main that signed them. Where one of the two
    /// went on further it counts, and is signed above the other. Who is in the setup is taken from
    /// both, and the Vault's list back row by row, by the Vault.
    pub(super) async fn take_back(&mut self, doc: Document) -> Result<(), Error> {
        if self.can_write().is_err() {
            return Ok(());
        }
        let own = self.own()?;
        let setup = self.link.setup()?;
        let given: Replica = serde_json::from_value(Value::Object(doc.body)).map_err(|_| Error::Invalid("setup replica"))?;
        if given.id != setup.position.id || given.epoch != setup.position.epoch {
            return Ok(());
        }
        validate_shared(&given.replica)?;
        membership(&given.replica, &setup.position, &setup.sign)?;
        let mut next = self.link.clone();
        let mut changed = false;
        for (kind, theirs) in given.replica.known.into_iter().filter(|(kind, _)| kind.published() && *kind != SharedKind::MarketplaceInstallations) {
            let Some(ours) = self.link.shared.get(&kind) else {
                next.shared.insert(kind, theirs);
                changed = true;
                continue;
            };
            let order = place(kind, &theirs).cmp(&place(kind, ours));
            if order == Ordering::Equal && ours.value == theirs.value
                || order == Ordering::Less && !apart(&given.outcomes, &self.link.shared_outcomes, kind, doc.n, theirs.sequence)
                    && !(kind == SharedKind::MembershipAndAccess && forgets(&theirs.value, &ours.value))
            {
                continue;
            }
            changed = true;
            let later = order == Ordering::Greater;
            match kind {
                SharedKind::VaultList => {
                    let at = &theirs.value["at"];
                    if vault_catalog::later(&next) < vault_catalog::number(at) {
                        next.extra.insert(vault_catalog::LATER.into(), at.clone());
                    }
                }
                SharedKind::MembershipAndAccess => {
                    let all = if later { joined(&theirs.value, &ours.value) } else { joined(&ours.value, &theirs.value) };
                    let same = later && all == theirs.value;
                    if later {
                        next.shared.insert(kind, theirs);
                    }
                    if !same {
                        next.put(own, kind, all, None, None)?;
                    }
                }
                _ if later => drop(next.shared.insert(kind, theirs)),
                // (Settled by its own numbers, and saved by nobody else.)
                SharedKind::SetupSecurityAndReleaseChoice => {
                    let ours = Entry { sequence: ours.sequence.max(theirs.sequence) + 1, ..ours.clone() };
                    next.shared.insert(kind, ours);
                }
                _ => drop(next.put(own, kind, ours.value.clone(), None, None)?),
            }
        }
        if !changed {
            return Ok(());
        }
        eprintln!("This main computer was put back to an earlier day: another one had later settings it signed.");
        for (operation, outcome) in given.outcomes.into_iter().take(256) {
            if safe_token(&operation, 22, 43) && outcome.valid_through(doc.n) {
                next.shared_outcomes.entry(operation).or_insert(outcome);
            }
        }
        next.shared.one_vault_list();
        self.commit(next).await?;
        self.publish(false).await
    }

    /// Gives the main back what it signed last for this member, as it seems to be from before that.
    /// Less and less often: a main on an older version does nothing with it.
    pub(super) async fn hand_back(&mut self, from: &str) -> Result<(), Error> {
        if from != self.link.setup()?.position.primary || !self.handed_back.as_ref().is_none_or(HandedBack::due) {
            return Ok(());
        }
        if let Some(main) = self.host(from) && let Some(doc) = document::cached(&self.link, Kind::SetupShared)
            && self.send_doc(&main, doc.envelope).await
        {
            let now = Instant::now();
            let told = self.handed_back.get_or_insert(HandedBack { first: now, last: now, times: 0 });
            (told.last, told.times) = (now, told.times + 1);
        }
        Ok(())
    }
}

/// Who is in the setup, by two lists that went on from the same one. Whoever either of them removed is
/// out, and whoever either of them added is in. Everything else is as `later` says.
fn joined(later: &Value, other: &Value) -> Value {
    let rows = |of: &Value| of.as_array().cloned().unwrap_or_default();
    let mut all = later.clone();
    let known = rows(&later["left"]);
    let mut left = known.clone();
    left.extend(rows(&other["left"]).into_iter().filter(|key| !known.contains(key)));
    for key in left.iter().skip(known.len()).filter_map(Value::as_str) {
        for field in ["removals", "removalRevisions"] {
            if let Some(record) = other[field].get(key) {
                all[field][key] = record.clone();
            }
        }
        if let Some(name) = other["computerHistory"]["retiredNames"].get(key) {
            all["computerHistory"]["retiredNames"][key] = name.clone();
        }
    }
    let mut retired = rows(&later["computerHistory"]["retiredSigns"]);
    let news: Vec<_> = rows(&other["computerHistory"]["retiredSigns"]).into_iter().filter(|sign| !retired.contains(sign)).collect();
    if !news.is_empty() {
        retired.extend(news);
        let history = &mut all["computerHistory"];
        if history["setup"].is_null() {
            history["setup"] = other["computerHistory"]["setup"].clone();
        }
        let mut slots = rows(&history["slots"]);
        slots.extend(rows(&other["computerHistory"]["slots"]).into_iter().filter(|slot| !rows(&history["slots"]).iter().any(|has| has["key"] == slot["key"])));
        history["slots"] = json!(slots);
        history["retiredSigns"] = json!(retired);
    }
    let mut boxes = rows(&later["boxes"]);
    boxes.extend(rows(&other["boxes"]).into_iter().filter(|row| !rows(&later["boxes"]).iter().any(|has| has["key"] == row["key"] || has["sign"].is_string() && has["sign"] == row["sign"])));
    boxes.retain(|row| !left.contains(&row["key"]) && !retired.contains(&row["sign"]));

    let same = |a: &Value, b: &Value| a["key"] == b["key"] && a["pairing"] == b["pairing"];
    let (devices, others) = (&later["devices"], &other["devices"]);
    let mut removed = rows(&devices["removed"]);
    removed.extend(rows(&others["removed"]).into_iter().filter(|row| !rows(&devices["removed"]).iter().any(|has| same(has, row))));
    let mut phones = rows(&devices["phones"]);
    phones.extend(rows(&others["phones"]).into_iter().filter(|row| !rows(&devices["phones"]).iter().any(|has| has["key"] == row["key"])));
    phones.retain(|row| !removed.iter().any(|gone| same(gone, row)) && boxes.iter().any(|has| has["key"] == row["by"]));

    all["left"] = json!(left);
    all["boxes"] = json!(boxes);
    if all["devices"].is_object() || !phones.is_empty() || !removed.is_empty() {
        all["devices"]["phones"] = json!(phones);
        all["devices"]["removed"] = json!(removed);
    }
    all
}

#[test]
fn whoever_either_list_removed_is_out_and_whoever_either_added_is_in() {
    let row = |n: &str| json!({"key": n, "sign": format!("sign-{n}"), "name": n});
    let phone = |n: &str| json!({"key": n, "pairing": "p1", "name": n, "by": if n == "losts" { "Lost" } else { "Studio" }});
    let list = |boxes: &[&str], left: &[&str], phones: &[&str], removed: &[&str]| json!({
        "boxes": boxes.iter().map(|n| row(n)).collect::<Vec<_>>(), "left": left, "moved": [],
        "devices": {"phones": phones.iter().map(|n| phone(n)).collect::<Vec<_>>(), "removed": removed.iter().map(|n| json!({"key": n, "pairing": "p1"})).collect::<Vec<_>>()},
    });
    // The backup has Lost and the old phone. Lost was removed, Desk added and the phone revoked after
    // it; put back, the main added Attic and paired another phone.
    let mut since = list(&["Studio", "Lab", "Desk"], &["Lost"], &[], &["old"]);
    // (Lost's own app went with it.)
    since["computerHistory"] = json!({"setup": "set", "slots": [{"key": "Lost"}], "retiredSigns": ["sign-Lost"], "retiredNames": {"Lost": "Lost"}});
    since["removals"] = json!({"Lost": {"operation": "op"}});
    since["removalRevisions"] = json!({"Lost": 1});
    let again = list(&["Studio", "Lab", "Lost", "Attic"], &[], &["old", "new", "losts"], &[]);
    let keys = |of: &Value| of.as_array().unwrap().iter().map(|row| row["key"].as_str().unwrap().to_owned()).collect::<std::collections::HashSet<_>>();
    let set = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<std::collections::HashSet<_>>();
    for all in [joined(&since, &again), joined(&again, &since)] {
        assert_eq!(keys(&all["boxes"]), set(&["Studio", "Lab", "Desk", "Attic"]));
        assert_eq!((&all["left"], keys(&all["devices"]["phones"]), keys(&all["devices"]["removed"])), (&json!(["Lost"]), set(&["new"]), set(&["old"])));
        for field in ["computerHistory", "removals", "removalRevisions"] {
            assert_eq!(all[field], since[field], "{field}");
        }
    }
    assert!(forgets(&since, &again) && !forgets(&again, &since));
    assert_eq!(joined(&since, &list(&["Studio", "Lab", "Lost"], &[], &["old"], &[])), since, "nothing more in the older one");
}
