//! A permanent removal goes in the step that drops the item. When two computers
//! no longer share a line of steps, reconcile their deletion receipts as well.
//! Absence alone is never evidence of deletion (moves and old backups).
use super::*;
use crate::queue::{saved::Place, store};
use kuvo_store::work_queue::Fence;
use std::collections::BTreeMap;

pub(super) fn remember(store: &Store, setup: &str, id: &str, at: i64) -> Result<(), Error> {
    if !store::item_id(id) {
        return Err(io::Error::from(io::ErrorKind::InvalidData).into());
    }
    if crate::queue::items::has_deleted_receipt(store, Some(setup), id)? {
        return Ok(());
    }
    // (Another setup's record of it becomes this one's.)
    let mut kept = store.fence(Fence::Deleted, id)?.unwrap_or_else(|| json!({"id":id}));
    kept["setup"] = setup.into();
    kept["at"] = at.into();
    store.put_fence(Fence::Deleted, id, kept)
}

fn short(v: &Value) -> String {
    kuvo_wire::keys::encode(&kuvo_wire::json::digest(v)[..8])
}

type Deleted = Vec<(String, i64)>;

fn summary(rows: &[(String, i64)]) -> String {
    if rows.is_empty() {
        String::new()
    } else {
        // The same permanent ID may have expired independently on two mains.
        // The local dates only determine the order to try for a shared prefix.
        let mut ids: Vec<_> = rows.iter().map(|(id, _)| id).collect();
        ids.sort_unstable();
        format!("{}.{}", rows.len(), short(&json!(ids)))
    }
}

impl Copies {
    pub(super) async fn deletion_check(&self, setup: &str) -> Result<String, Error> {
        let setup = setup.to_owned();
        self.blocking(move |store| Ok(summary(&store.deleted(&setup)?))).await
    }

    /// An identical set takes one short check. Only differing sets need to compare
    /// addresses, and only an address the other side lacks goes with its stamp.
    pub(super) async fn compare_deleted(&self, setup: &str, from: ComputerKey, said: &Value) -> Result<(), Error> {
        self.compare_before_steps(setup, from, said, &[]).await.map(|_| ())
    }

    /// The reply may itself supply some of the missing receipts. Compare only
    /// the others, including any that went missing before the common check.
    pub(super) async fn compare_before_steps(
        &self,
        setup: &str,
        from: ComputerKey,
        said: &Value,
        diffs: &[Value],
    ) -> Result<bool, Error> {
        if !said.is_string() && !said.is_object() { return Ok(false); }
        let included: HashSet<_> = diffs
            .iter()
            .flat_map(|diff| diff["items"].as_array().into_iter().flatten())
            .filter_map(|part| {
                let id = part[0].as_str()?;
                part.as_array()?
                    .iter()
                    .skip(2)
                    .any(|s| s.as_str().is_some_and(|marker| steps::deleted_at(id, marker).is_some()))
                    .then(|| id.to_owned())
            })
            .collect();
        let held = setup.to_string();
        let said = said.clone();
        let answer = self
            .blocking(move |store| {
                let mut rows = store.deleted(&held)?;
                if !included.is_empty() {
                    if said.as_str() == Some(summary(&rows).as_str()) {
                        return Ok(None);
                    }
                    rows.retain(|(id, _)| !included.contains(id));
                }
                if let Some(check) = said.as_str().or_else(|| said["prefix"].as_str()) {
                    let count = check
                        .split_once('.')
                        .and_then(|(n, _)| n.parse::<usize>().ok())
                        .unwrap_or_default();
                    if count > rows.len() {
                        return Ok(Some(json!({"prefix":summary(&rows)})));
                    }
                    if check == summary(&rows[..count]) {
                        return Ok((count < rows.len()).then(|| json!({"rows":&rows[count..]})));
                    }
                    // Both branches retired items independently. Compare only short keys.
                }
                let ours: BTreeMap<_, _> = rows.into_iter().map(|(id, at)| (short(&json!(id)), (id, at))).collect();
                if let Some(wants) = said["want"].as_array() {
                    let rows: Vec<_> = wants.iter().filter_map(|k| ours.get(k.as_str()?)).collect();
                    return Ok((!rows.is_empty()).then(|| json!({"rows":rows})));
                }
                if let Some(keys) = said["keys"].as_array() {
                    let theirs: HashSet<_> = keys.iter().filter_map(Value::as_str).collect();
                    let want: Vec<_> = theirs.iter().filter(|k| !ours.contains_key(**k)).collect();
                    let rows: Vec<_> = ours
                        .iter()
                        .filter(|(k, _)| in_page(&said, k) && !theirs.contains(k.as_str()))
                        .map(|(_, v)| v)
                        .collect();
                    return Ok((!want.is_empty() || !rows.is_empty()).then(|| json!({"rows":rows,"want":want})));
                }
                Ok(Some(json!({"keys":ours.keys().collect::<Vec<_>>()})))
            })
            .await?;
        if let Some(answer) = answer {
            for mail in mails(setup, answer) {
                self.send_to(&from, mail);
            }
            return Ok(false);
        }
        Ok(true)
    }

    pub(super) async fn take_deleted(&self, setup: &str, from: ComputerKey, said: &Value) -> Result<(), Error> {
        if let Some(rows) = said.get("rows") {
            let rows: Deleted = serde_json::from_value(rows.clone()).map_err(io::Error::other)?;
            let held = setup.to_owned();
            self.in_turn(move |copies| {
                let store = &copies.0.store;
                let main = match copies.role() {
                    Role::Main { setup, .. } if setup == held => true,
                    Role::Member { setup, main } if setup == held && main == from => false,
                    _ => return Ok(()),
                };
                store.change(|| {
                    let mut ids = HashSet::new();
                    for (id, at) in rows {
                        remember(store, &held, &id, at)?;
                        ids.insert(id);
                    }
                    for place in [Place::Merge(held), Place::Copy] {
                        let gone = store.view()?.items(&place).iter()
                            .filter(|i| ids.contains(&i.id))
                            .map(|i| i.id.clone()).collect();
                        store.adopt(place, vec![], gone)?;
                    }
                    if main {
                        crate::queue::items::remove_deleted(store, &ids)?;
                    }
                    Ok::<_, Error>(())
                })
            })
            .await?;
        }
        if said["prefix"].is_string() || said["keys"].is_array() || said["want"].as_array().is_some_and(|v| !v.is_empty()) {
            self.compare_deleted(setup, from, said).await?;
        }
        Ok(())
    }
}

// A receipt has a 24-character ID and an i64. Even a page of the largest
// pairs fits well below the 6 MB limit without relying on compression.
const RECEIPTS_PER_PAGE: usize = 16_384;

fn in_page(page: &Value, key: &str) -> bool {
    page["after"].as_str().is_none_or(|lower| key > lower)
        && page["through"].as_str().is_none_or(|upper| key <= upper)
}

fn mails(setup: &str, mut answer: Value) -> Vec<Value> {
    let fields = ["rows", "want", "keys"];
    if fields.iter().all(|key| store::array(answer.get(key)).len() <= RECEIPTS_PER_PAGE) {
        answer["setup"] = setup.into();
        return vec![json!({"copyDeletes":answer})];
    }
    let mut mails = Vec::new();
    for field in fields {
        let entries = store::array(answer.get(field));
        for (index, chunk) in entries.chunks(RECEIPTS_PER_PAGE).enumerate() {
            let mut page = json!({"setup":setup, (field):chunk});
            if field == "keys" {
                // Only absence within this sorted interval carries information.
                // A lost page cannot make the rest of the other list look absent.
                if index != 0 {
                    page["after"] = entries[index * RECEIPTS_PER_PAGE - 1].clone();
                }
                if (index + 1) * RECEIPTS_PER_PAGE < entries.len() {
                    page["through"] = chunk[chunk.len() - 1].clone();
                }
            }
            mails.push(json!({"copyDeletes":page}));
        }
    }
    mails
}

#[test]
fn a_large_deletion_difference_fits_in_mail_without_losing_any_id() {
    let count = 150_000;
    for field in ["rows", "keys", "want"] {
        let entries = (0..count).map(|n| {
            if field == "rows" { json!([format!("wqi_{n:020}"), 1_700_000_000_000_i64]) }
            else { json!(format!("{n:011}")) }
        }).collect::<Vec<_>>();
        let answers = mails("lab", json!({(field):entries}));
        assert!(answers.len() > 1, "{field} went as one message");
        if field == "keys" {
            for key in ["00000000000", "00000016383", "00000016383a", "00000016384", "zzzzzzzzzzz"] {
                assert_eq!(answers.iter().filter(|mail| in_page(&mail["copyDeletes"], key)).count(), 1);
            }
        }
        let mut seen = Vec::new();
        for mail in answers {
            assert!(mail.to_string().len() < 6_000_000);
            seen.extend(mail["copyDeletes"][field].as_array().unwrap().iter().cloned());
        }
        assert_eq!(seen, entries);
    }
}
