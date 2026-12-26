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
    if store.fence(Fence::Deleted, id)?.is_none() {
        store.put_fence(Fence::Deleted, id, json!({"id":id,"setup":setup,"at":at}))?;
    }
    Ok(())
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
        self.compare_before_steps(setup, from, said, &[]).await
    }

    /// The reply may itself supply some of the missing receipts. Compare only
    /// the others, including any that went missing before the common check.
    pub(super) async fn compare_before_steps(
        &self,
        setup: &str,
        from: ComputerKey,
        said: &Value,
        diffs: &[Value],
    ) -> Result<(), Error> {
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
                        .filter(|(k, _)| !theirs.contains(k.as_str()))
                        .map(|(_, v)| v)
                        .collect();
                    return Ok((!want.is_empty() || !rows.is_empty()).then(|| json!({"rows":rows,"want":want})));
                }
                Ok(Some(json!({"keys":ours.keys().collect::<Vec<_>>()})))
            })
            .await?;
        if let Some(mut answer) = answer {
            answer["setup"] = setup.into();
            self.send_to(&from, json!({"copyDeletes":answer}));
        }
        Ok(())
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
                    let place = Place::Merge(held);
                    let gone = store
                        .view()?
                        .items(&place)
                        .iter()
                        .filter(|i| ids.contains(&i.id))
                        .map(|i| i.id.clone())
                        .collect();
                    store.adopt(place, vec![], gone)?;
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
