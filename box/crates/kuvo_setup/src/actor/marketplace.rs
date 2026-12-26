//! Setup-wide Marketplace installations (`SharedKind::MarketplaceInstallations`) read/save helper.

use std::cmp::Ordering;
use crate::marketplace_data::blobs;

use serde_json::{Value, json};
use kuvo_wire::{documents::{self, Kind}, keys::encode};

use super::{Command, Owner, Response, SetupHandle};
use crate::{
    Error, Receipt, SharedKind, marketplace_data,
    model::{Entry, Identity, Link, Role, Shared},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketplaceSetup {
    pub main_here: bool,
    pub primary: String,
    pub setup: String,
    pub epoch: u64,
    pub sign: String,
    pub sequence: u64,
    pub value: Option<Value>,
    /// Skills this member kept though the main's own list lacks them: it ran an older version.
    pub kept: Vec<String>,
    pub behind: bool,
    pub waiting_for_skills: bool,
}

/// Names of those skills, in the link file while they wait to be back in the main's list.
const KEPT: &str = "marketplaceKept";
const KIND: SharedKind = SharedKind::MarketplaceInstallations;

// Libraries up to this size were shared by released computers on every heartbeat.
pub(super) fn fits_legacy(entry: &Entry) -> bool {
    serde_json::to_vec(&entry.value).is_ok_and(|v| v.len() <= 110 * 1024)
        && !crate::marketplace_data::needs_large_skills(&entry.value)
}

impl Link {
    /// The library as a computer on an older version can keep it, where it can't keep all of it.
    pub(crate) fn marketplace_for_older_computers(&self) -> Option<Entry> {
        let entry = self.shared.get(&KIND)?;
        Some(Entry {
            sequence: entry.sequence,
            value: marketplace_data::for_older_computers(&entry.value)?,
            offline_edits: entry.offline_edits.clone(),
        })
    }

    /// The revision a member tells its main it has. A copy that lacks skills counts as behind,
    /// so the main sends the whole one as soon as this computer can read it.
    pub(super) fn marketplace_reported(&self) -> u64 {
        self.shared.get(&KIND).map_or(0, |entry| {
            entry.sequence.saturating_sub(u64::from(marketplace_data::lacks_skills(&entry.value)))
        })
    }

    /// A delayed replica must never lower the revision we are waiting for.
    pub(super) fn marketplace_head(&self) -> u64 {
        let Ok(setup) = self.setup() else { return 0 };
        self.extra.get("marketplaceHead")
            .filter(|head| head["setup"] == setup.position.id && head["epoch"] == setup.position.epoch)
            .and_then(|head| head["n"].as_u64())
            .unwrap_or(0)
    }

    /// What a copy with `sequence` known to its reader needs of the library, if anything.
    pub(super) fn marketplace_copy(&self, sequence: Option<u64>) -> Option<Entry> {
        let entry = self.shared.get(&KIND)?;
        // A member fetches file-backed revisions separately by their signed head.
        if blobs::separate(&entry.value) { return None; }
        if fits_legacy(entry) || sequence.is_some_and(|known| known < entry.sequence) {
            return Some(entry.clone());
        }
        // Not known to read larger skills: older, away, or not heard from yet.
        sequence.is_none().then(|| self.marketplace_for_older_computers()).flatten().filter(fits_legacy)
    }

    /// Whether that copy has skills an older computer can't read.
    pub(super) fn marketplace_copy_is_large(&self, sequence: Option<u64>) -> bool {
        sequence.is_some_and(|known| known < self.marketplace_sequence())
            && self.shared.get(&KIND).is_some_and(|entry| !blobs::separate(&entry.value) && marketplace_data::needs_large_skills(&entry.value))
    }

    /// Settles the library a main sent with the one here, before the rest is taken. A missing,
    /// older or partial one never replaces it, nor holds up the other settings. A newer one is
    /// taken, with the skills here its writer couldn't have had. Says whether it is to be taken.
    pub(super) fn take_marketplace(&self, incoming: &mut Shared, checkpoint: bool) -> Option<Vec<String>> {
        let given = incoming.get_mut(&KIND)?;
        let Some(ours) = self.shared.get(&KIND) else { return Some(Vec::new()) };
        let partial = marketplace_data::lacks_skills(&given.value);
        let take = match given.sequence.cmp(&ours.sequence) {
            Ordering::Less => false,
            Ordering::Greater => true,
            Ordering::Equal => !partial && given.value != ours.value
                && ((checkpoint && !blobs::separate(&ours.value)) || marketplace_data::lacks_skills(&ours.value)),
        };
        if take && let Ok(kept) = marketplace_data::keep_unknown_skills(&ours.value, &mut given.value, &self.kept_skills()) {
            return Some(kept);
        }
        incoming.remove(&KIND);
        None
    }

    pub(super) fn note_kept_skills(&mut self, kept: Vec<String>) {
        if kept.is_empty() {
            self.extra.shift_remove(KEPT);
        } else {
            self.extra.insert(KEPT.into(), json!(kept));
        }
    }

    fn kept_skills(&self) -> Vec<String> {
        // (A partial copy is completed by the main, so it has nothing to give back.)
        if self.shared.get(&KIND).is_none_or(|entry| marketplace_data::lacks_skills(&entry.value)) {
            return Vec::new();
        }
        self.extra.get(KEPT).cloned().and_then(|names| serde_json::from_value(names).ok()).unwrap_or_default()
    }

    /// Once this computer leads, what it kept is the setup's: a new revision takes it to the
    /// members whose list has the same revision without it.
    pub(super) fn share_kept_skills(&mut self, own: &Identity) -> Result<bool, Error> {
        if self.kept_skills().is_empty() {
            return Ok(false);
        }
        let value = self.shared[&KIND].value.clone();
        self.put(own, KIND, value, None, None)?;
        self.note_kept_skills(Vec::new());
        Ok(true)
    }

    pub(super) fn marketplace_sequence(&self) -> u64 {
        self.shared.get(&SharedKind::MarketplaceInstallations).map_or(0, |entry| entry.sequence)
    }

    pub(super) fn marketplace_peer_sequence(&self, message: &Value) -> Option<u64> {
        let sequence = message["marketplaceSequence"].as_u64()?;
        if message["skillFiles"] != true && self.shared.get(&KIND).is_some_and(|e| blobs::separate(&e.value)) {
            return None;
        }
        if message["largeSkills"] != true && self.shared.get(&SharedKind::MarketplaceInstallations)
            .is_some_and(|e| crate::marketplace_data::needs_large_skills(&e.value)) {
            return None;
        }
        Some(sequence)
    }

    pub(super) fn marketplace_ready(&self, sequence: Option<u64>) -> bool {
        match sequence {
            Some(sequence) => sequence == self.marketplace_sequence(),
            None => self.shared.get(&SharedKind::MarketplaceInstallations).is_none_or(fits_legacy),
        }
    }
}

pub(super) fn accepted(link: &Link, waiting_for_skills: bool) -> Option<MarketplaceSetup> {
    let setup = link.setup().ok()?;
    let main_here = setup.role == Role::Primary;
    Some(MarketplaceSetup {
        main_here,
        waiting_for_skills: !main_here && waiting_for_skills,
        primary: setup.position.primary.clone(),
        setup: setup.position.id.clone(),
        epoch: setup.position.epoch,
        sign: setup.sign.clone(),
        sequence: if main_here { link.marketplace_sequence() } else { link.marketplace_reported() },
        value: link.value(SharedKind::MarketplaceInstallations).cloned(),
        behind: !main_here && link.marketplace_head() > link.marketplace_reported(),
        kept: if main_here { Vec::new() } else { link.kept_skills() },
    })
}

impl SetupHandle {
    pub fn marketplace_setup(&self) -> Option<MarketplaceSetup> {
        self.views.borrow().marketplace.clone()
    }

    pub async fn marketplace_snapshot(&self, after: Option<u64>) -> Result<Value, Error> {
        self.marketplace_snapshot_for(after, Value::Null).await
    }

    pub async fn marketplace_snapshot_for(&self, after: Option<u64>, known: Value) -> Result<Value, Error> {
        Ok(self.request_command(Command::MarketplaceSnapshot(after, known)).await?.value)
    }

    // Check authority before asking a peer for any bytes. Acceptance rechecks
    // both the signature and the base after the transfer.
    pub fn snapshot_files(&self, snapshot: &Value) -> Result<Value, Error> {
        let setup = self.marketplace_setup().ok_or(Error::Conflict)?;
        let envelope = serde_json::from_value(snapshot.clone()).map_err(|_| Error::Invalid("Marketplace snapshot"))?;
        let doc = documents::verify(envelope)?;
        if setup.main_here || doc.kind != Kind::SetupShared || setup.sign != encode(&doc.origin)
            || doc.body.get("id") != Some(&json!(setup.setup)) || doc.body.get("epoch") != Some(&json!(setup.epoch))
            || doc.n < setup.sequence { return Err(Error::Conflict); }
        let value = blobs::expand(doc.body.get("marketplaceSnapshot").ok_or(Error::Conflict)?, setup.value.as_ref())?;
        marketplace_data::parse_installations(Some(&value)).map_err(|_| Error::Invalid("Marketplace snapshot"))?;
        Ok(value)
    }

    pub async fn accept_marketplace_snapshot(&self, snapshot: Value) -> Result<(), Error> {
        self.request_command(Command::MarketplaceAccept(snapshot)).await?;
        Ok(())
    }

    /// Older mains return a signed receipt, but may answer before publishing their new state.
    /// A successful transport reply is not proof of deletion: wait for that committed revision.
    pub async fn confirm_marketplace_removal(&mut self, id: &str, before: u64, receipt: Value) -> Result<(), Error> {
        let receipt: Receipt = serde_json::from_value(receipt).map_err(|_| Error::Invalid("Marketplace receipt"))?;
        let doc = documents::verify(receipt.proof)?;
        if doc.n <= before { return Err(Error::Conflict); }
        let valid = |setup: &MarketplaceSetup| {
            receipt.status == "committed" && receipt.setup == setup.setup && receipt.epoch == setup.epoch
                && doc.kind == Kind::SetupShared && encode(&doc.origin) == setup.sign
                && doc.body.get("id") == Some(&json!(setup.setup))
                && doc.body.get("epoch") == Some(&json!(setup.epoch))
                && doc.body.get("kind") == Some(&json!(SharedKind::MarketplaceInstallations))
                && doc.body.get("operation") == Some(&json!(receipt.operation))
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                // (Not `filter(&valid)`: clippy's needless_borrows_for_generic_args never ends on it.)
                let setup = self.marketplace_setup().filter(|setup| valid(setup)).ok_or(Error::Conflict)?;
                if setup.sequence >= doc.n {
                    let value = setup.value.ok_or(Error::Conflict)?;
                    if setup.sequence == doc.n
                        && doc.body.get("proposal") != Some(&json!(crate::model::fingerprint(&json!({
                            "kind": SharedKind::MarketplaceInstallations, "value": value, "operation": receipt.operation
                        })))) {
                        return Err(Error::Conflict);
                    }
                    let state = crate::marketplace_data::parse_installations(Some(&value))
                        .map_err(|_| Error::Invalid("Marketplace receipt"))?;
                    return if state.apps.iter().any(|app| app.id == id) { Err(Error::Conflict) } else { Ok(()) };
                }
                if !self.changed().await { return Err(Error::SetupUnavailable); }
            }
        }).await.map_err(|_| Error::SetupUnavailable)?
    }

    pub async fn save_marketplace_installations(
        &self,
        expected: Option<u64>,
        value: Value,
    ) -> Result<Receipt, Error> {
        let response = self
            .request_command(Command::MarketplaceSave { expected, value })
            .await?;
        serde_json::from_value(response.value)
            .map_err(|_| Error::Invalid("marketplace installations receipt"))
    }
}

impl Owner {
    /// A checkpoint can omit large skills. Verify their files here too, before
    /// taking the lease away from another candidate with a complete copy.
    pub(super) async fn marketplace_can_lead(&self) -> bool {
        if self.link.marketplace_head() > self.link.marketplace_reported() {
            return false;
        }
        let Some(entry) = self.link.shared.get(&KIND) else { return true };
        if marketplace_data::lacks_skills(&entry.value) {
            return false;
        }
        let value = entry.value.clone();
        let home = self.files.root().to_owned();
        tokio::task::spawn_blocking(move || {
            marketplace_data::parse_installations(Some(&value)).is_ok()
                && blobs::references(&value).into_iter()
                    .all(|(hash, size)| blobs::read(&home, &hash, size).is_some())
        }).await.unwrap_or(false)
    }

    /// A failure leaves them kept here and is tried again: it never holds up leading the setup.
    pub(super) async fn share_kept_marketplace(&mut self) -> Result<(), Error> {
        if self.link.kept_skills().is_empty() {
            return Ok(());
        }
        let mut next = self.link.clone();
        match next.share_kept_skills(self.own()?) {
            Ok(false) => return Ok(()),
            Ok(true) => {}
            Err(error) => {
                eprintln!("sharing kept Marketplace skills: {error}");
                return Ok(());
            }
        }
        self.commit(next).await
    }

    /// Signed reply to a member's explicit Marketplace read: the usual full setup replication
    /// can be delayed or an unrelated shared value can be out of date.
    pub(super) fn marketplace_snapshot(&self, after: Option<u64>, known: &Value) -> Result<Response, Error> {
        self.can_write()?;
        let position = &self.link.setup()?.position;
        let Some(entry) = self.link.shared.get(&SharedKind::MarketplaceInstallations) else {
            return if after.unwrap_or(0) == 0 { Ok(Response::ok(Value::Null)) } else { Err(Error::Conflict) };
        };
        if after.is_some_and(|seq| seq > entry.sequence) { return Err(Error::Conflict); }
        // (A list that came from an older main lacks skills: its readers may still have them.)
        if after == Some(entry.sequence) && !marketplace_data::lacks_skills(&entry.value) {
            return Ok(Response::ok(Value::Null));
        }
        let value = if known.is_array() {
            blobs::compact(&entry.value, known)
        } else {
            blobs::inline(self.files.root(), &entry.value, true).map_err(|_| Error::Invalid("Marketplace files"))?
        };
        let snapshot = documents::sign(&self.own()?.seed, Kind::SetupShared, entry.sequence,
            crate::object(json!({"id": position.id, "epoch": position.epoch,
                "marketplaceSnapshot": value})))?;
        Ok(Response::ok(json!(snapshot)))
    }

    pub(super) async fn accept_marketplace_snapshot(&mut self, snapshot: Value) -> Result<Response, Error> {
        let envelope = serde_json::from_value(snapshot).map_err(|_| Error::Invalid("Marketplace snapshot"))?;
        let doc = documents::verify(envelope)?;
        let setup = self.link.setup()?;
        if setup.role != Role::Member || doc.kind != Kind::SetupShared
            || setup.sign != encode(&doc.origin)
            || doc.body.get("id") != Some(&json!(setup.position.id))
            || doc.body.get("epoch") != Some(&json!(setup.position.epoch))
        { return Err(Error::Conflict); }
        let value = doc.body.get("marketplaceSnapshot").ok_or(Error::Invalid("Marketplace snapshot"))?;
        let expanded = blobs::expand(value, self.link.value(KIND))?;
        let value = &expanded;
        blobs::load(self.files.root(), Some(value)).map_err(|_| Error::Invalid("Marketplace snapshot"))?;
        let mut given = Shared::from([(KIND, Entry {
            sequence: doc.n, value: value.clone(), offline_edits: None,
        })]);
        let Some(kept) = self.link.take_marketplace(&mut given, false) else {
            if doc.n > self.link.marketplace_sequence() { return Err(Error::Capacity); }
            let Some(ours) = self.link.shared.get(&KIND)
                .filter(|old| old.sequence == doc.n && old.value != *value)
            else { return Ok(Response::ok(json!({}))) };
            let mut kept = self.link.kept_skills();
            if marketplace_data::lacks_skills(value) && !marketplace_data::lacks_skills(&ours.value) {
                // The main's own list lacks skills, so it needs them back from here. (Only this
                // answer says so: what it sends for older computers always lacks them.)
                kept = marketplace_data::keep_unknown_skills(&ours.value, &mut value.clone(), &kept)?;
            } else if kept.is_empty() {
                return Err(Error::Conflict);
            }
            if kept != self.link.kept_skills() {
                let mut next = self.link.clone();
                next.note_kept_skills(kept);
                self.commit(next).await?;
            }
            return Ok(Response::ok(json!({})));
        };
        let mut next = self.link.clone();
        next.shared.extend(given);
        next.note_kept_skills(kept);
        next.check_capacity(self.link.room())?;
        self.commit(next).await?;
        Ok(Response::ok(json!({})))
    }

    pub(super) async fn save_marketplace_installations(
        &mut self,
        expected: Option<u64>,
        value: Value,
    ) -> Result<Response, Error> {
        let receipt = self
            .save(SharedKind::MarketplaceInstallations, value, expected, None)
            .await?;
        Ok(Response::ok(json!(receipt)))
    }
}
