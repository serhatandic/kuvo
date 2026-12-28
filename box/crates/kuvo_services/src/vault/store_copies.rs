//! The setup catalogue is authoritative; this inventory contains usable local
//! values only. Every installation and retirement uses the vault redo record.
use super::*;
use crate::vault::copies::{Batch, Catalogue, Closed, Copied, Edit, PendingGrant, Proposal, Returned};
use kuvo_store::vault_list::At;
use std::{collections::HashMap, sync::Arc};

#[path = "store_pause.rs"]
mod pause;

const PENDING: &str = "box/vault/copy-intents-v1";
const AAD: &str = "kuvo-vault-copy-intent-v1";
const BATCHES: &str = "box/vault/copy-batches-v1";
const CATALOGUES_SEEN: &str = "box/vault/catalogues-seen-v1.json";
const GRANT_PENDING: &str = "box/vault/grant-intents-v1";
const STILL_WAITING: &str = "A preceding change to this item is still waiting for the main computer.";

struct Listed {
    name: String,
    allowed_revision: Option<String>,
}

pub(super) struct Fence {
    setup: String,
    listed: BTreeMap<String, Listed>,
    accepted: bool,
    here: String,
    catalogue: Arc<Catalogue>,
    /// The logins that ask first for now, as what changed about them can't be had.
    closed: Option<Closed>,
}

impl Vault {
    pub(in crate::vault) fn set_fleet_fence(
        &mut self,
        setup: &str,
        here: &str,
        catalogue: &Arc<Catalogue>,
        closed: Option<Closed>,
    ) -> Result<()> {
        if self.fence.as_ref().is_some_and(|fence| {
            fence.accepted && fence.setup == setup && fence.here == here && fence.closed == closed && Arc::ptr_eq(&fence.catalogue, catalogue)
        }) {
            return Ok(());
        }
        if self
            .fence
            .as_ref()
            .is_none_or(|fence| fence.setup != setup || !fence.accepted)
        {
            let _writer = Writer::acquire(&self.home)?;
            let mut seen = self.catalogues_seen()?;
            if seen.insert(setup.into()) {
                files::write_secret(
                    &self.home.join(CATALOGUES_SEEN),
                    &serde_json::to_vec(&seen).map_err(|_| bad_intent())?,
                )
                .map_err(|error| {
                    Error::disk("Couldn't keep which setup vault list was received.", error)
                })?;
            }
        }
        self.fence = Some(Fence {
            setup: setup.into(),
            accepted: true,
            here: here.into(),
            catalogue: catalogue.clone(),
            closed,
            listed: catalogue.items.iter().map(|item| {
                let here_allowed = item.only_on_computer.as_deref().is_none_or(|owner| owner == here);
                let allowed_revision = item.revision.clone().filter(|_| here_allowed);
                (item.id.clone(), Listed { name: item.name.clone(), allowed_revision })
            }).collect(),
        });
        Ok(())
    }

    fn catalogues_seen(&self) -> Result<BTreeSet<String>> {
        files::read(&self.home.join(CATALOGUES_SEEN))
            .map_err(|error| {
                Error::disk("Couldn't read which setup vault list was received.", error)
            })?
            .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| bad_intent()))
            .transpose()
            .map(Option::unwrap_or_default)
    }

    pub(in crate::vault) fn had_fleet_catalogue(&mut self, setup: &str) -> Result<bool> {
        Ok(self.catalogues_seen()?.contains(setup)
            || self.locked()
            || self
                .fleet_items()?
                .iter()
                .any(|item| item.fleet_setup.as_deref() == Some(setup)))
    }

    pub(in crate::vault) fn check_fleet_health(&mut self) -> Result<()> {
        self.check_health(true)
    }

    /// The same for a pause, which doesn't need to know who may use what: it's what the person has
    /// left where that was changed from outside.
    pub(in crate::vault) fn check_fleet_pausable(&mut self) -> Result<()> {
        self.check_health(false)
    }

    fn check_health(&mut self, permissions: bool) -> Result<()> {
        if self.locked() {
            return Err(self.locked_error());
        }
        if !self.made() {
            return Ok(());
        }
        let _writer = Writer::acquire(&self.home)?;
        self.recover_when_due()?;
        let roster: Option<Vec<Item>> = self.read_for_change(File::Items)?;
        let pause: Option<Pause> = self.read_for_change(File::Paused)?;
        if roster.as_ref().is_some_and(|items| !items.is_empty()) && pause.is_none() {
            return Err(Error::refused(409, TAMPERED));
        }
        if permissions {
            let _: Option<Vec<Grant>> = self.read_for_change(File::Grants)?;
        }
        Activity::new(&self.home).check(&[])
    }

    /// Whether the items here and who may use them can all be read now, so one that isn't listed
    /// isn't here. (A setup's copies are left out until its list is accepted.)
    pub(in crate::vault) fn check_whole(&mut self) -> Result<()> {
        self.check_fleet_health()?;
        let waiting = self.fence.as_ref().filter(|fence| !fence.accepted).map(|fence| fence.setup.clone());
        if let Some(setup) = waiting
            && self.fleet_items()?.iter().any(|item| item.fleet_setup.as_deref() == Some(&setup))
        {
            return Err(Error::refused(503, "This computer hasn't read its setup's vault list yet."));
        }
        Ok(())
    }

    pub(in crate::vault) fn uncertain_fleet(&mut self, setup: &str) {
        // Keep the last accepted fence during a mixed-version handover. On
        // restart without the catalogue, all same-setup copies are hidden.
        if self.fence.as_ref().is_none_or(|fence| fence.setup != setup) {
            self.fence = Some(Fence {
                setup: setup.into(),
                listed: BTreeMap::new(),
                accepted: false,
                here: String::new(),
                catalogue: Arc::default(),
                closed: None,
            });
        }
    }

    pub(in crate::vault) fn clear_fleet_fence(&mut self) {
        self.fence = None;
    }

    // An item can be taken before its copy arrives, or kept only on a peer.
    pub(in crate::vault) fn listed_items(&self) -> impl Iterator<Item = (&str, &str)> {
        self.fence.iter().flat_map(|fence| fence.listed.iter())
            .map(|(id, item)| (id.as_str(), item.name.as_str()))
    }

    pub(super) fn fleet_visible(&self, item: &Item) -> bool {
        if item.fleet_setup.is_none() {
            return true;
        }
        if let Some(fence) = &self.fence
            && item.fleet_setup.as_deref() == Some(&fence.setup)
        {
            return item
                .revision
                .as_ref()
                .is_some_and(|revision| fence.listed.get(&item.id).and_then(|known| known.allowed_revision.as_ref()) == Some(revision));
        }
        // Without an accepted catalogue (including unlink or an unrelated
        // setup), never turn a former peer's copy into this computer's item.
        item.local_original == Some(true)
    }

    fn make_for_copy(&mut self) -> Result<()> {
        if !self.made() {
            self.make()?;
        }
        if self.locked() {
            return Err(self.locked_error());
        }
        Ok(())
    }

    /// With the writer lock already held. Recovery also needs to know which
    /// revision is still waiting, without settling it or touching its file.
    pub(super) fn waiting_change(&self, id: &str, key: &Key) -> Result<Option<Proposal>> {
        check_id(id)?;
        let Some(bytes) = files::read(&self.home.join(PENDING).join(id))
            .map_err(|error| Error::disk("Couldn't read a kept vault change.", error))?
        else {
            return Ok(None);
        };
        let text = std::str::from_utf8(&bytes).map_err(|_| bad_intent())?;
        let plain = crypto::open(key, text, &format!("{AAD}:{id}")).ok_or_else(bad_intent)?;
        let proposal: Proposal = serde_json::from_slice(&plain).map_err(|_| bad_intent())?;
        if proposal.id != id {
            return Err(bad_intent());
        }
        Ok(Some(proposal))
    }

    pub(in crate::vault) fn keep_fleet_pending(&mut self, proposal: &Proposal) -> Result<()> {
        check_id(&proposal.id)?;
        self.make_for_copy()?;
        let _writer = Writer::acquire(&self.home)?;
        self.recover_locked()?;
        let roster: Option<Vec<Item>> = self.read_for_change(File::Items)?;
        if roster.is_none() && !self.on_host() {
            match std::fs::read_dir(self.home.join("box/vault/values")) {
                Ok(mut entries) => {
                    if entries.next().is_some() {
                        return Err(Error::refused(409, TAMPERED));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(Error::disk("Couldn't read the vault's values.", error)),
            }
        }
        let pause: Option<Pause> = self.read_for_change(File::Paused)?;
        if roster.as_ref().is_some_and(|items| !items.is_empty()) && pause.is_none() {
            return Err(Error::refused(409, TAMPERED));
        }
        let _: Option<Vec<Grant>> = self.read_for_change(File::Grants)?;
        Activity::new(&self.home).check(&[])?;
        let key = self.require_file_key()?;
        let preceding = self.waiting_change(&proposal.id, &key)?;
        // The requesting computer sends once. There must be no intent
        // for reconnect to replay after a refusal or missing reply.
        // (One that replaces an item waits for its earlier change, whose only copy may be that intent.)
        if proposal.inline_key && proposal.before.as_ref() != Some(&proposal.revision) {
            return if preceding.is_some() { Err(Error::refused(409, STILL_WAITING)) } else { Ok(()) };
        }
        if let Some(prior) = preceding {
            if prior.revision != proposal.revision || prior.sender != proposal.sender {
                return Err(Error::refused(409, STILL_WAITING));
            }
        }
        let mut plain = Zeroizing::new(Vec::new());
        serde_json::to_writer(&mut *plain, proposal).map_err(|_| bad_intent())?;
        let sealed = crypto::seal(&key, plain, &format!("{AAD}:{}", proposal.id))?;
        files::write_secret(
            &self.home.join(PENDING).join(&proposal.id),
            sealed.as_bytes(),
        )
        .map_err(|error| Error::disk("Couldn't keep the encrypted vault change.", error))
    }

    /// Whether a change of this item waits here.
    pub(in crate::vault) fn waits(&self, id: &str) -> bool {
        self.home.join(PENDING).join(id).exists()
    }

    pub(in crate::vault) fn fleet_pending(&mut self) -> Result<Vec<Proposal>> {
        let directory = self.home.join(PENDING);
        let entries = match std::fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(Error::disk(
                    "Couldn't read the vault's pending changes.",
                    error,
                ));
            }
        };
        let _writer = Writer::acquire(&self.home)?;
        let key = self.require_file_key()?;
        let mut out = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| {
                Error::disk("Couldn't read the vault's pending changes.", error)
            })?;
            let id = entry.file_name().into_string().map_err(|_| bad_intent())?;
            if check_id(&id).is_err() {
                if id.starts_with(".kuvo-write-")
                    && entry.file_type().is_ok_and(|kind| kind.is_file())
                {
                    files::remove_file_synced(&entry.path()).map_err(|error| {
                        Error::disk("Couldn't retire a vault write draft.", error)
                    })?;
                }
                continue;
            }
            let path = entry.path();
            let proposal = self.waiting_change(&id, &key)?.ok_or_else(bad_intent)?;
            files::seal_file(&path)
                .map_err(|error| Error::disk("Couldn't seal a kept vault change.", error))?;
            out.push(proposal);
        }
        Ok(out)
    }

    pub(in crate::vault) fn drop_fleet_pending(&mut self, id: &str) -> Result<()> {
        check_id(id)?;
        let _writer = Writer::acquire(&self.home)?;
        files::remove_file_synced(&self.home.join(PENDING).join(id))
            .map_err(|error| Error::disk("Couldn't retire the vault change.", error))
    }

    pub(in crate::vault) fn quarantine_fleet_pending(&mut self, proposal: &Proposal) -> Result<()> {
        check_id(&proposal.id)?;
        let _writer = Writer::acquire(&self.home)?;
        let source = self.home.join(PENDING).join(&proposal.id);
        let Some(bytes) = files::read(&source)
            .map_err(|error| Error::disk("Couldn't read the pending vault change.", error))?
        else {
            return Ok(());
        };
        if kuvo_wire::keys::decode_exact::<16>(&proposal.revision).is_none() {
            return Err(bad_intent());
        }
        let name = format!("{}-{}", proposal.id, proposal.revision);
        let target = self
            .home
            .join("box/vault/copy-intents-quarantine-v1")
            .join(name);
        files::write_secret(&target, &bytes).map_err(|error| {
            Error::disk(
                "Couldn't quarantine the preceding setup's vault change.",
                error,
            )
        })?;
        files::remove_file_synced(&source).map_err(|error| {
            Error::disk("Couldn't retire the preceding setup's vault change.", error)
        })
    }

    pub(in crate::vault) fn keep_pending_grant(&mut self, pending: &PendingGrant) -> Result<()> {
        self.keep_policy_pending(GRANT_PENDING, "grant", &pending.change.revision, pending, &pending.activity)
    }

    fn keep_policy_pending<T: Serialize>(&mut self, dir: &str, kind: &str, revision: &str, pending: &T, activity: &[Entry]) -> Result<()> {
        if kuvo_wire::keys::decode_exact::<16>(revision).is_none() { return Err(bad_intent()); }
        self.make_for_copy()?;
        let _writer = Writer::acquire(&self.home)?;
        self.recover_locked()?;
        Activity::new(&self.home).check(activity)?;
        let key = self.require_file_key()?;
        let mut plain = Zeroizing::new(Vec::new());
        serde_json::to_writer(&mut *plain, pending).map_err(|_| bad_intent())?;
        let sealed = crypto::seal(&key, plain, &format!("{AAD}:{kind}:{revision}"))?;
        files::write_secret(&self.home.join(dir).join(revision), sealed.as_bytes())
            .map_err(|error| Error::disk("Couldn't keep the vault permission change.", error))
    }

    pub(in crate::vault) fn pending_grants(&mut self) -> Result<Vec<PendingGrant>> {
        self.policy_pending(GRANT_PENDING, "grant", |pending: &PendingGrant| &pending.change.revision)
    }

    fn policy_pending<T: serde::de::DeserializeOwned>(&mut self, dir: &str, kind: &str, revision_of: fn(&T) -> &str) -> Result<Vec<T>> {
        let entries = match std::fs::read_dir(self.home.join(dir)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(Error::disk("Couldn't read kept vault permission changes.", error)),
        };
        let _writer = Writer::acquire(&self.home)?;
        let key = self.require_file_key()?;
        let mut out = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| Error::disk("Couldn't read a kept permission change.", error))?;
            let revision = entry.file_name().into_string().map_err(|_| bad_intent())?;
            if kuvo_wire::keys::decode_exact::<16>(&revision).is_none() {
                if revision.starts_with(".kuvo-write-") && entry.file_type().is_ok_and(|kind| kind.is_file()) {
                    files::remove_file_synced(&entry.path()).map_err(|error| Error::disk("Couldn't retire a permission write draft.", error))?;
                }
                continue;
            }
            let bytes = files::read(&entry.path()).map_err(|error| Error::disk("Couldn't read the kept permission change.", error))?.ok_or_else(bad_intent)?;
            let text = std::str::from_utf8(&bytes).map_err(|_| bad_intent())?;
            let plain = crypto::open(&key, text, &format!("{AAD}:{kind}:{revision}")).ok_or_else(bad_intent)?;
            let pending: T = serde_json::from_slice(&plain).map_err(|_| bad_intent())?;
            if revision_of(&pending) != revision { return Err(bad_intent()); }
            files::seal_file(&entry.path()).map_err(|error| Error::disk("Couldn't seal a kept permission change.", error))?;
            out.push(pending);
        }
        Ok(out)
    }

    pub(in crate::vault) fn drop_pending_grant(&mut self, revision: &str) -> Result<()> {
        self.drop_policy_pending(GRANT_PENDING, revision)
    }

    fn drop_policy_pending(&mut self, dir: &str, revision: &str) -> Result<()> {
        if kuvo_wire::keys::decode_exact::<16>(revision).is_none() { return Err(bad_intent()); }
        let _writer = Writer::acquire(&self.home)?;
        files::remove_file_synced(&self.home.join(dir).join(revision))
            .map_err(|error| Error::disk("Couldn't retire the permission change.", error))
    }

    pub(in crate::vault) fn settle_pending_grant(&mut self, pending: &PendingGrant) -> Result<()> {
        let revision = &pending.change.revision;
        if kuvo_wire::keys::decode_exact::<16>(revision).is_none() {
            return Err(bad_intent());
        }
        let _writer = Writer::acquire(&self.home)?;
        self.recover_when_due()?;
        let transaction = Transaction {
            activity: pending.activity.clone(),
            ..Default::default()
        };
        self.start_transaction(transaction)?;
        files::remove_file_synced(&self.home.join(GRANT_PENDING).join(revision))
            .map_err(|error| Error::disk("Couldn't retire the permission change.", error))
    }

    pub(super) fn fleet_grants(&mut self, mut grants: Vec<Grant>) -> Result<Vec<Grant>> {
        let items = self.fleet_items()?;
        // (What's usable here, and whether it's the setup's.)
        let setup = self.fence.as_ref().map(|fence| fence.setup.as_str());
        let usable: HashMap<&str, bool> = items.iter().filter(|item| self.fleet_visible(item))
            .map(|item| (item.id.as_str(), setup.is_some() && item.fleet_setup.as_deref() == setup)).collect();
        grants.retain(|grant| usable.get(grant.item.as_str()) == Some(&false));
        let Some(fence) = &self.fence else { return Ok(grants) };
        grants.extend(
            fence
                .catalogue
                .grants
                .iter()
                .filter(|grant| {
                    grant
                        .computer
                        .as_deref()
                        .is_none_or(|computer| computer == fence.here)
                        && usable.get(grant.item.as_str()) == Some(&true)
                })
                .cloned()
                .map(|grant| match fence.closed.as_ref().is_some_and(|closed| closed.has(&grant.item)) {
                    true => Grant { how: How::Ask, ..grant },
                    false => grant,
                }),
        );
        Ok(grants)
    }

    pub(in crate::vault) fn reconcile_fleet_grants(&mut self, catalogue: &Catalogue) -> Result<()> {
        if !self.made() || self.locked() {
            return Ok(());
        }
        let _writer = Writer::acquire(&self.home)?;
        self.recover_when_due()?;
        let local_items: Vec<Item> = self.read_for_change(File::Items)?.unwrap_or_default();
        let mut local: Vec<Grant> = self.read_for_change(File::Grants)?.unwrap_or_default();
        // A retained revision can be waiting to go back to a restored main.
        // It must not inherit the permissions of a different revision.
        let listed = catalogue.by_id();
        let managed: HashMap<_, _> = local_items.iter().filter(|item| item.revision.is_some()).map(|item| {
            let matches = listed.get(item.id.as_str()).is_some_and(|current| {
                current.fleet_setup == item.fleet_setup && current.revision == item.revision
            });
            (item.id.as_str(), matches)
        }).collect();
        let before = serde_json::to_value(&local).map_err(|_| bad_intent())?;
        local.retain(|grant| !managed.contains_key(grant.item.as_str()));
        local.extend(catalogue.grants.iter()
            .filter(|grant| managed.get(grant.item.as_str()) == Some(&true)).cloned());
        if serde_json::to_value(&local).map_err(|_| bad_intent())? == before {
            return Ok(());
        }
        let transaction = Transaction {
            grants: Some(self.plan(File::Grants, local)?),
            ..Default::default()
        };
        self.start_transaction(transaction)
    }

    pub(in crate::vault) fn prepare_fleet_edit(
        &mut self,
        setup: &str,
        here: &str,
        catalogue: &Catalogue,
        by: String,
        edit: Edit,
    ) -> Result<Proposal> {
        let now = super::super::helper::millis();
        let revision = kuvo_wire::keys::encode(&*crypto::random::<16>()?);
        let mut chosen = None;
        let mut inline_key = false;
        let (item, values, id, before) = match edit {
            Edit::Add(mut given, who) => {
                chosen = who;
                inline_key = given.remove("inlineKey") == Some(Value::Bool(true));
                if inline_key && (given.get("onlyHere") == Some(&Value::Bool(true)) || !chosen.as_ref().is_some_and(Vec::is_empty)) {
                    return Err(bad_intent());
                }
                if given.contains_key("replaceSaved") && !inline_key { return Err(bad_intent()); }
                let mut item = Item::from_card(&given, &catalogue.items, now)?;
                let mut values = Values::new();
                if given.contains_key("generate") && given.get("values").and_then(Value::as_object).is_some_and(|fields| fields.contains_key("private_key")) { return Err(Error::refused(400, "Paste a key or generate one, not both.")); }
                items::merge(&mut values, items::changes(given.remove("values"), false)?);
                item.finish_values(&mut values, &given)?;
                let id = item.id.clone();
                let before = item.revision.clone();
                (Some(item), Some(values), id, before)
            }
            Edit::Change(id, mut given) => {
                check_id(&id)?;
                let previous = catalogue
                    .items
                    .iter()
                    .find(|item| item.id == id)
                    .ok_or_else(missing)?;
                if previous
                    .only_on_computer
                    .as_deref()
                    .is_some_and(|owner| owner != here)
                {
                    return Err(Error::refused(
                        409,
                        "Change this item on the computer that keeps it.",
                    ));
                }
                let mut item = previous.clone().apply(&given, &catalogue.items, now)?;
                let mut values = self.values(&id).map_err(|error| {
                    if error.status == 404 {
                        Error::refused(409, "This computer hasn't received the item's copy yet.")
                    } else {
                        error
                    }
                })?;
                let changes = items::changes(given.remove("values"), true)?;
                if given.contains_key("generate") && changes.iter().any(|(field, _)| field == "private_key") { return Err(Error::refused(400, "Paste a key or generate one, not both.")); }
                if !changes.is_empty() || given.contains_key("generate") {
                    items::merge(&mut values, changes);
                    item.finish_values(&mut values, &given)?;
                }
                (Some(item), Some(values), id, previous.revision.clone())
            }
            Edit::Remove(id) => {
                check_id(&id)?;
                let previous = catalogue
                    .items
                    .iter()
                    .find(|item| item.id == id)
                    .ok_or_else(missing)?;
                (None, None, id, previous.revision.clone())
            }
        };
        let item = item.map(|mut item| {
            item.fleet_setup = Some(setup.into());
            item.revision = Some(revision.clone());
            item.local_original = None;
            item.origin.get_or_insert_with(|| here.into());
            if item.only_on_computer.is_some() {
                item.only_on_computer = Some(here.into());
            }
            item
        });
        Ok(Proposal {
            inline_key,
            setup: setup.into(),
            sender: here.into(),
            id,
            revision,
            before,
            item,
            values,
            migrated_from: None,
            migrated_name: None,
            grants: Vec::new(),
            chosen,
            at: None,
            paused: None,
            changed: None,
            by,
        })
    }

    pub(in crate::vault) fn prepare_fleet_migration(
        &mut self,
        setup: &str,
        here: &str,
        known: bool,
        legacy: &Item,
    ) -> Result<Proposal> {
        if !legacy.can_adopt() {
            return Err(Error::refused(
                409,
                "A copy from another setup cannot be brought over.",
            ));
        }
        let values = self.values(&legacy.id)?;
        let grants = if legacy.fleet_setup.is_none() { self.grants()? } else { Vec::new() };
        let id = if known { items::new_id("v_")? } else { legacy.id.clone() };
        let paused = self.paused_items()?.remove(&legacy.id);
        Ok(Proposal { paused, ..migration(setup, here, legacy, id, values, grants.iter().filter(|grant| grant.item == legacy.id))? })
    }

    /// The setups the items here are of. None: it can't be read yet, as while the Vault is locked.
    pub(in crate::vault) fn setups_held(&mut self) -> Result<Option<BTreeSet<String>>> {
        if !self.made() {
            return Ok(Some(BTreeSet::new()));
        }
        if self.file_key().is_none() {
            return Ok(None);
        }
        let _writer = Writer::acquire(&self.home)?;
        self.recover_when_due()?;
        let items: Vec<Item> = self.read_for_change(File::Items)?.unwrap_or_default();
        Ok(Some(items.into_iter().filter_map(|item| item.fleet_setup).collect()))
    }

    /// What was in the Vault of a setup this computer led alone is its own, whoever made it: as if from
    /// before there was a setup, with who may use it and what's paused. `list`: that setup's, as it was
    /// left. Without it nobody may use them until the person says so again.
    pub(in crate::vault) fn keep_led(&mut self, setup: &str, key: &str, list: Option<&Catalogue>) -> Result<bool> {
        let _writer = Writer::acquire(&self.home)?;
        self.recover_when_due()?;
        let mut items: Vec<Item> = self.read_for_change(File::Items)?.unwrap_or_default();
        let mut own = BTreeSet::new();
        for item in &mut items {
            if item.fleet_setup.as_deref() == Some(setup) && item.only_on_computer.as_deref().is_none_or(|owner| owner == key) {
                (item.fleet_setup, item.revision, item.local_original) = (None, None, None);
                own.insert(item.id.clone());
            }
        }
        if own.is_empty() {
            return Ok(false);
        }
        let mut grants: Vec<Grant> = self.read_for_change(File::Grants)?.unwrap_or_default();
        grants.retain(|grant| !own.contains(&grant.item));
        // (A project is a folder on its own computer.)
        grants.extend(list.into_iter().flat_map(|list| &list.grants)
            .filter(|grant| own.contains(&grant.item) && grant.computer.as_deref().is_none_or(|computer| computer == key)).cloned());
        let mut pause: Pause = self.read_for_change(File::Paused)?.ok_or_else(|| Error::refused(409, TAMPERED))?;
        if let Some(list) = list {
            pause.keep_all_of(list, &own);
        }
        let transaction = Transaction {
            items: Some(self.plan(File::Items, items)?),
            grants: Some(self.plan(File::Grants, grants)?),
            pause: Some(self.plan(File::Paused, pause)?),
            ..Default::default()
        };
        self.start_transaction(transaction).map(|()| true)
    }

    /// Many at once, each under its own ID, up to this many bytes of values. One that can't be read
    /// here isn't among them.
    pub(in crate::vault) fn prepare_fleet_migrations(&mut self, setup: &str, here: &str, legacy: Vec<Item>, bytes: usize) -> Result<Vec<Proposal>> {
        let (grants, mut paused) = (self.grants()?, self.paused_items()?);
        let mut whose: HashMap<&str, Vec<&Grant>> = HashMap::new();
        for grant in &grants {
            whose.entry(&grant.item).or_default().push(grant);
        }
        let _writer = Writer::acquire(&self.home)?;
        self.recover_when_due()?;
        let (mut proposals, mut size) = (Vec::new(), 0);
        for legacy in legacy {
            let Ok(values) = self.backend_values(&legacy.id) else { continue };
            if values.keys().ne(legacy.fields.iter()) {
                continue;
            }
            size += 1024 + values.iter().map(|(field, secret)| field.len() + secret.expose().len()).sum::<usize>();
            if size > bytes && !proposals.is_empty() {
                break;
            }
            let grants = whose.get(legacy.id.as_str()).filter(|_| legacy.fleet_setup.is_none());
            proposals.push(Proposal { paused: paused.remove(&legacy.id), ..migration(setup, here, &legacy, legacy.id.clone(), values, grants.into_iter().flatten().copied())? });
        }
        Ok(proposals)
    }

    /// An item of the setup's this computer keeps, for the main to take again as it was here
    /// (`before`: over that revision of it). None: this computer hasn't that one's values.
    pub(in crate::vault) fn prepare_fleet_return(&mut self, setup: &str, here: &str, item: Item, at: Option<At>, before: Option<String>) -> Result<Option<Proposal>> {
        let (mut made, _) = self.prepare_fleet_returns(setup, here, vec![Returned { item, grants: Vec::new(), paused: None, changed: None }], at, before, 0)?;
        Ok(made.pop())
    }

    /// The same for many, up to this many bytes of values; and the IDs of those whose values aren't
    /// here. Each keeps its revision: its values are the ones here, so there's nothing to keep again.
    /// One whose values can't be read now is neither: it's still to be given back.
    pub(in crate::vault) fn prepare_fleet_returns(&mut self, setup: &str, here: &str, items: Vec<Returned>, at: Option<At>, before: Option<String>, bytes: usize) -> Result<(Vec<Proposal>, Vec<String>)> {
        let _writer = Writer::acquire(&self.home)?;
        self.recover_when_due()?;
        // (Where what's here can't be told now, nothing is said not to be: it's still to be given back.)
        let kept: HashMap<String, Option<String>> = self.read_for_change::<Vec<Item>>(File::Items)?.unwrap_or_default().into_iter()
            .filter(|kept| kept.fleet_setup.as_deref() == Some(setup)).map(|kept| (kept.id, kept.revision)).collect();
        let (mut made, mut without, mut unread, mut size) = (Vec::new(), Vec::new(), Vec::new(), 0);
        for Returned { mut item, grants, paused, changed } in items {
            let id = item.id.clone();
            let Some(revision) = item.revision.clone().filter(|_| kept.get(&id) == Some(&item.revision)) else {
                without.push(id);
                continue;
            };
            let values = match self.backend_values(&id) {
                Ok(values) => values,
                // (Changed from outside: no longer the ones that were kept.)
                Err(error) if error.status == 409 => {
                    without.push(id);
                    continue;
                }
                // (It holds up no other. After a few it's all of them: a Keychain that doesn't answer.)
                Err(error) => {
                    unread.push(error);
                    if unread.len() == 3 { break } else { continue }
                }
            };
            if values.keys().ne(item.fields.iter()) {
                without.push(id);
                continue;
            }
            size += 1024 + values.iter().map(|(field, secret)| field.len() + secret.expose().len()).sum::<usize>();
            if size > bytes && !made.is_empty() {
                break;
            }
            item.local_original = None;
            let returns = before.is_none();
            if returns {
                item.origin = Some(here.into());
            }
            made.push(Proposal {
                inline_key: false,
                setup: setup.into(),
                sender: here.into(),
                id: id.clone(),
                revision,
                migrated_from: returns.then_some(id),
                migrated_name: Some(item.name.clone()),
                before: before.clone(),
                chosen: None,
                at,
                paused,
                changed,
                item: Some(item),
                values: Some(values),
                grants,
                by: "vault-return".into(),
            });
        }
        match unread.pop() {
            Some(error) if made.is_empty() && without.is_empty() => Err(error),
            _ => Ok((made, without)),
        }
    }

    /// Names items here as the setup's list does.
    pub(in crate::vault) fn rename_fleet(&mut self, mut named: BTreeMap<String, String>) -> Result<()> {
        if named.is_empty() || !self.made() || self.locked() {
            return Ok(());
        }
        let _writer = Writer::acquire(&self.home)?;
        self.recover_when_due()?;
        let mut items: Vec<Item> = self.read_for_change(File::Items)?.unwrap_or_default();
        for item in &mut items {
            if let Some(name) = named.remove(&item.id) {
                item.name = name;
            }
        }
        let transaction = Transaction { items: Some(self.plan(File::Items, items)?), ..Default::default() };
        self.start_transaction(transaction)
    }

    /// Many new items on their way to the list, in one file: their only copy until they're kept.
    pub(in crate::vault) fn keep_batch(&mut self, name: &str, batch: &Batch) -> Result<()> {
        self.make_for_copy()?;
        let _writer = Writer::acquire(&self.home)?;
        self.recover_locked()?;
        let key = self.require_file_key()?;
        let mut plain = Zeroizing::new(Vec::new());
        serde_json::to_writer(&mut *plain, batch).map_err(|_| bad_intent())?;
        let sealed = crypto::seal(&key, plain, &format!("{AAD}:batch:{name}"))?;
        files::write_secret(&self.home.join(BATCHES).join(name), sealed.as_bytes())
            .map_err(|error| Error::disk("Couldn't keep the encrypted vault change.", error))?;
        super::super::cut("batch kept")
    }

    /// Clears what writes left that were stopped halfway, at a start: sealed, never read again, and as
    /// large as an import. Where only the vault writes, under its lock, none of them is under way.
    /// Whether that's done: not while something else has the lock.
    pub(in crate::vault) fn sweep_drafts(&self) -> Result<bool> {
        use std::time::Duration;
        if !self.home.join("box/vault").exists() {
            return Ok(true);
        }
        let Some(_writer) = Writer::now(&self.home)? else { return Ok(false) };
        if !kuvo_store::kuvo_updates::on_trial(&self.home)
            && let Err(error) = self.signed.rows.retire_archives()
        {
            eprintln!("Vault: couldn't retire older damaged records: {error}");
        }
        for (folder, age) in [("box/vault/values", Duration::ZERO), (BATCHES, Duration::ZERO), (PENDING, Duration::ZERO), ("box/vault", Duration::from_secs(60))] {
            files::sweep_drafts(&self.home.join(folder), age).map_err(|error| Error::disk("Couldn't clear what a stopped write left.", error))?;
        }
        Ok(true)
    }

    pub(in crate::vault) fn batches(&mut self) -> Result<Vec<String>> {
        match std::fs::read_dir(self.home.join(BATCHES)) {
            Ok(entries) => Ok(entries.filter_map(|entry| entry.ok()?.file_name().into_string().ok()).filter(|name| kuvo_wire::keys::decode_exact::<16>(name).is_some()).collect()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(Error::disk("Couldn't read the vault's pending changes.", error)),
        }
    }

    pub(in crate::vault) fn batch(&mut self, name: &str) -> Result<Batch> {
        let key = self.require_file_key()?;
        let bytes = files::read(&self.home.join(BATCHES).join(name))
            .map_err(|error| Error::disk("Couldn't read a kept vault change.", error))?
            .ok_or_else(bad_intent)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| bad_intent())?;
        let plain = crypto::open(&key, text, &format!("{AAD}:batch:{name}")).ok_or_else(bad_intent)?;
        serde_json::from_slice(&plain).map_err(|_| bad_intent())
    }

    /// The items of all batches that can be read.
    pub(in crate::vault) fn in_batches(&mut self) -> Result<BTreeSet<String>> {
        let names = self.batches()?;
        Ok(names.iter().filter_map(|name| self.batch(name).ok()).flat_map(|batch| batch.proposals).flat_map(|proposal| [Some(proposal.id), proposal.migrated_from]).flatten().collect())
    }

    pub(in crate::vault) fn drop_batch(&mut self, name: &str) -> Result<()> {
        let _writer = Writer::acquire(&self.home)?;
        files::remove_file_synced(&self.home.join(BATCHES).join(name))
            .map_err(|error| Error::disk("Couldn't retire the vault change.", error))
    }

    /// Keeps what the list has of a batch, and lets go of it.
    pub(in crate::vault) fn settle_batch(&mut self, name: &str, batch: Vec<Proposal>, catalogue: &Catalogue, here: &str) -> Result<()> {
        let now = super::super::helper::millis();
        let known = catalogue.by_id();
        let (mut copies, mut activity, mut brought) = (Vec::new(), Vec::new(), BTreeSet::new());
        for proposal in batch {
            let Some(item) = known.get(proposal.id.as_str()).filter(|item| item.revision.as_deref() == Some(&proposal.revision)) else { continue };
            let Some(values) = proposal.values.filter(|_| item.only_on_computer.as_deref().is_none_or(|owner| owner == here)) else { continue };
            match &proposal.migrated_name {
                None => activity.push(Entry::client(Action::Added, Some(item), None, None, proposal.by, now)?),
                Some(name) if *name != item.name => activity.push(renamed(name, item, proposal.by, now)?),
                Some(_) => {}
            }
            if proposal.sender == here && proposal.migrated_from.as_deref() == Some(&proposal.id) {
                brought.insert(proposal.id);
            }
            copies.push(((*item).clone(), values));
        }
        self.install_many(copies, catalogue, activity, &brought, here)?;
        super::super::cut("batch settled")?;
        self.drop_batch(name)
    }

    /// Keeps these of a batch that the setup's main won't take, or that were for a setup this
    /// computer isn't in any more: as items of its own, for the person to decide about.
    pub(in crate::vault) fn keep_rest(&mut self, name: &str, ids: &BTreeSet<String>) -> Result<()> {
        let here: BTreeSet<String> = self.fleet_items()?.into_iter().map(|item| item.id).collect();
        let mut of: BTreeMap<String, Vec<(Item, Values)>> = BTreeMap::new();
        for proposal in self.batch(name)?.proposals {
            if let (Some(item), Some(values), true) = (proposal.item, proposal.values, ids.contains(&proposal.id) && !here.contains(&proposal.id)) {
                of.entry(proposal.sender).or_default().push((item, values));
            }
        }
        for (sender, copies) in of {
            self.install_many(copies, &Catalogue::default(), Vec::new(), &BTreeSet::new(), &sender)?;
        }
        Ok(())
    }

    /// Copies of these items, off the front, up to this many bytes of values; one at least.
    pub(in crate::vault) fn copies_of(&mut self, items: &mut std::collections::VecDeque<Item>, bytes: usize) -> Result<Vec<Copied>> {
        let kept = self.fleet_items()?;
        let kept: HashMap<&str, &Item> = kept.iter().map(|item| (item.id.as_str(), item)).collect();
        let _writer = Writer::acquire(&self.home)?;
        let (mut copies, mut size) = (Vec::new(), 0);
        while size < bytes
            && let Some(item) = items.pop_front()
        {
            let Some(here) = kept.get(item.id.as_str()).filter(|here| here.revision == item.revision && here.fleet_setup == item.fleet_setup && here.only_on_computer.is_none()) else { continue };
            // (One that can't be read here is another computer's to give.)
            let Ok(values) = self.backend_values(&item.id) else { continue };
            if values.keys().ne(here.fields.iter()) {
                continue;
            }
            size += 128 + values.iter().map(|(field, secret)| field.len() + secret.expose().len()).sum::<usize>();
            copies.push(Copied { id: item.id, revision: item.revision.unwrap_or_default(), values });
        }
        Ok(copies)
    }

    /// Keeps these copies, with who the list says may use them, in one write. `brought`: those the
    /// list took from this computer.
    pub(in crate::vault) fn install_many(&mut self, copies: Vec<(Item, Values)>, catalogue: &Catalogue, activity: Vec<Entry>, brought: &BTreeSet<String>, here: &str) -> Result<()> {
        self.make_for_copy()?;
        let _writer = Writer::acquire(&self.home)?;
        self.recover_when_due()?;
        let mut current: Vec<Item> = self.read_for_change(File::Items)?.unwrap_or_default();
        let had_items = !current.is_empty();
        let mut places: HashMap<String, usize> = current.iter().enumerate().map(|(n, item)| (item.id.clone(), n)).collect();
        let (mut puts, mut ids) = (Vec::new(), BTreeSet::new());
        for (mut item, values) in copies {
            check_id(&item.id)?;
            if values.keys().ne(item.fields.iter()) || !item.key_matches(&values) {
                continue;
            }
            let place = places.get(&item.id).copied();
            // (Never over an older item of this computer's own that isn't brought over yet.)
            if place.is_some_and(|place| current[place].fleet_setup != item.fleet_setup && !brought.contains(&item.id) || current[place].revision == item.revision && current[place].fleet_setup == item.fleet_setup) {
                continue;
            }
            item.local_original = Some(item.origin.as_deref() == Some(here) || item.only_on_computer.as_deref() == Some(here));
            ids.insert(item.id.clone());
            puts.push(Put { id: item.id.clone(), values });
            match place {
                Some(place) => current[place] = item,
                None => {
                    places.insert(item.id.clone(), current.len());
                    current.push(item);
                }
            }
        }
        if puts.is_empty() {
            return Ok(());
        }
        let pause = match self.read_for_change::<Pause>(File::Paused)? {
            Some(_) => None,
            None if had_items => return Err(Error::refused(409, TAMPERED)),
            None => Some(self.plan(File::Paused, Pause::default())?),
        };
        let mut grants: Vec<Grant> = self.read_for_change(File::Grants)?.unwrap_or_default();
        grants.retain(|grant| !ids.contains(&grant.item));
        grants.extend(catalogue.grants.iter().filter(|grant| ids.contains(&grant.item)).cloned());
        let transaction = Transaction {
            items: Some(self.plan(File::Items, current)?),
            pause,
            grants: Some(self.plan(File::Grants, grants)?),
            values: Some(ValueChange::PutMany(puts)),
            activity,
        };
        self.start_transaction(transaction)
    }

    /// A refused replacement is a separate, unlisted item. Only release the original
    /// ID for edits once the typed value is durable. Its revision identifies a retry
    /// after a stop between installation and retiring the intent.
    pub(in crate::vault) fn keep_conflicting_key(&mut self, proposal: &Proposal, here: &str) -> Result<()> {
        let mut item = proposal.item.clone().ok_or_else(bad_intent)?;
        let values = proposal.values.as_ref().ok_or_else(bad_intent)?;
        if !self.fleet_items()?.iter().any(|kept| kept.id != proposal.id
            && kept.fleet_setup == item.fleet_setup && kept.revision == item.revision
            && kept.only_on_computer.as_deref() == Some(here))
        {
            item.id = items::new_id("v_")?;
            item.origin = Some(here.into());
            item.only_on_computer = Some(here.into());
            let values = values.iter().map(|(name, secret)| (name.clone(), Secret::new(secret.expose().into()))).collect();
            self.install_fleet_copy(item, values, None, None, false, here)?;
            super::super::cut("key kept")?;
        }
        self.drop_fleet_pending(&proposal.id)
    }

    /// Keeps a new item the main can't take, for the person to decide about.
    pub(in crate::vault) fn keep_unlisted(&mut self, proposal: &Proposal, here: &str) -> Result<()> {
        let (Some(item), Some(values)) = (&proposal.item, &proposal.values) else { return Ok(()) };
        let values = values.iter().map(|(name, secret)| (name.clone(), Secret::new(secret.expose().into()))).collect();
        self.install_fleet_copy(item.clone(), values, None, None, false, here)
    }

    pub(in crate::vault) fn settle_fleet_pending(
        &mut self,
        proposal: &Proposal,
        catalogue: &Catalogue,
        here: &str,
    ) -> Result<()> {
        if let Some(accepted) = catalogue.items.iter().find(|item| item.id == proposal.id) {
            if accepted.revision.as_deref() != Some(&proposal.revision) {
                return Err(bad_intent());
            }
            if accepted
                .only_on_computer
                .as_deref()
                .is_none_or(|owner| owner == here)
            {
                let Some(values) = proposal.values.as_ref() else {
                    return Err(bad_intent());
                };
                let values = values
                    .iter()
                    .map(|(name, secret)| (name.clone(), Secret::new(secret.expose().into())))
                    .collect();
                let changed = proposal
                    .migrated_name
                    .as_ref()
                    .is_some_and(|name| *name != accepted.name);
                let activity = if proposal.migrated_from.is_some() {
                    if changed {
                        Some(renamed(proposal.migrated_name.as_ref().unwrap(), accepted, proposal.by.clone(), super::super::helper::millis())?)
                    } else {
                        None
                    }
                } else {
                    Some(Entry::client(
                        if proposal.before.is_some() && !proposal.inline_key {
                            Action::Changed
                        } else {
                            Action::Added
                        },
                        Some(accepted),
                        None,
                        None,
                        proposal.by.clone(),
                        super::super::helper::millis(),
                    )?)
                };
                self.install_fleet_copy(
                    accepted.clone(),
                    values,
                    Some(
                        catalogue
                            .grants
                            .iter()
                            .filter(|grant| grant.item == accepted.id)
                            .cloned()
                            .collect(),
                    ),
                    activity,
                    proposal.sender == here
                        && proposal.migrated_from.as_deref() == Some(&proposal.id),
                    here,
                )?;
                if let Some(old) = proposal
                    .migrated_from
                    .as_ref()
                    .filter(|old| proposal.sender == here && *old != &proposal.id)
                    && self.fleet_items()?.iter().any(|item| {
                        &item.id == old && item.fleet_setup.as_deref() != Some(&proposal.setup)
                    })
                {
                    self.remove(old)?;
                }
            } else if self
                .fleet_items()?
                .iter()
                .any(|item| item.id == proposal.id)
            {
                self.remove(&proposal.id)?;
            }
        } else if proposal.item.is_none() {
            if self
                .fleet_items()?
                .iter()
                .any(|item| item.id == proposal.id)
            {
                self.remove_logged(
                    &proposal.id,
                    Some(proposal.by.clone()),
                    super::super::helper::millis(),
                )?;
            }
        } else {
            return Err(bad_intent());
        }
        self.drop_fleet_pending(&proposal.id)
    }

    pub(in crate::vault) fn install_fleet_copy(
        &mut self,
        mut item: Item,
        values: Values,
        grants: Option<Vec<Grant>>,
        activity: Option<Entry>,
        adopt: bool,
        here: &str,
    ) -> Result<()> {
        check_id(&item.id)?;
        if values.keys().ne(item.fields.iter()) || !item.key_matches(&values) {
            return Err(bad_intent());
        }
        self.make_for_copy()?;
        super::super::cut("vault made")?;
        let _writer = Writer::acquire(&self.home)?;
        self.recover_when_due()?;
        let roster: Option<Vec<Item>> = self.read_for_change(File::Items)?;
        if roster.is_none() && !self.on_host() {
            match std::fs::read_dir(self.home.join("box/vault/values")) {
                Ok(mut entries) => {
                    if entries.next().is_some() {
                        return Err(Error::refused(409, TAMPERED));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(Error::disk("Couldn't read the vault's values.", error)),
            }
        }
        let mut current = roster.unwrap_or_default();
        let had_items = !current.is_empty();
        if current.iter().any(|old| {
            old.id == item.id
                && old.revision == item.revision
                && old.fleet_setup == item.fleet_setup
        }) {
            return Ok(());
        }
        // A catalogue collision must not erase a private, unmigrated value. The
        // migration path explicitly preserves it as a separate item first.
        if current
            .iter()
            .any(|old| old.id == item.id && old.fleet_setup != item.fleet_setup && !adopt)
        {
            // COMPAT(2027-03-11): When the same legacy ID is being adopted the caller is settling
            // its durable intent, not accepting an unsolicited peer copy.
            // Goes when supported upgrades, restores and rollbacks no longer need the old records.
            return Err(Error::refused(
                409,
                "An older vault item needs to be brought over first.",
            ));
        }
        current.retain(|old| old.id != item.id);
        item.local_original = Some(
            item.origin.as_deref() == Some(here) || item.only_on_computer.as_deref() == Some(here),
        );
        current.push(item.clone());
        let pause: Option<Pause> = self.read_for_change(File::Paused)?;
        let pause = if pause.is_none() {
            if had_items {
                return Err(Error::refused(409, TAMPERED));
            }
            Some(self.plan(File::Paused, Pause::default())?)
        } else {
            None
        };
        let grants = grants
            .map(|grants| -> Result<_> {
                let mut local: Vec<Grant> = self.read_for_change(File::Grants)?.unwrap_or_default();
                local.retain(|grant| grant.item != item.id);
                local.extend(grants);
                self.plan(File::Grants, local)
            })
            .transpose()?;
        let transaction = Transaction {
            items: Some(self.plan(File::Items, current)?),
            pause,
            grants,
            values: Some(ValueChange::Put {
                id: item.id,
                values,
            }),
            activity: activity.into_iter().collect(),
            ..Default::default()
        };
        self.start_transaction(transaction)
    }
}

fn renamed(from: &str, accepted: &Item, by: String, now: u64) -> Result<Entry> {
    Entry::client(Action::Changed, Some(accepted), None, Some(format!("Renamed from {from} while bringing this computer's vault over.")), by, now)
}

/// An item from before this computer had the setup's list, on its way there under `id`.
fn migration<'a>(setup: &str, here: &str, legacy: &Item, id: String, values: Values, grants: impl Iterator<Item = &'a Grant>) -> Result<Proposal> {
    let mut item = legacy.clone();
    let revision = kuvo_wire::keys::encode(&*crypto::random::<16>()?);
    if let Some(secret) = values.get("private_key") {
        item.ssh_public_key = super::super::ssh_keys::Key::read(secret).and_then(|key| key.public_openssh()).ok();
    }
    let grants = grants.cloned().map(|mut grant| {
        grant.item = id.clone();
        if matches!(grant.who, Who::Project { .. }) {
            grant.computer = Some(here.into());
        }
        grant
    }).collect();
    item.id.clone_from(&id);
    item.fleet_setup = Some(setup.into());
    item.revision = Some(revision.clone());
    item.local_original = None;
    item.origin = Some(here.into());
    if item.only_on_computer.is_some() {
        item.only_on_computer = Some(here.into());
    }
    Ok(Proposal {
        inline_key: false,
        setup: setup.into(),
        sender: here.into(),
        id,
        revision,
        before: None,
        migrated_from: Some(legacy.id.clone()),
        migrated_name: Some(legacy.name.clone()),
        chosen: None,
        at: None,
        paused: None,
        changed: None,
        item: Some(item),
        values: Some(values),
        grants,
        by: "vault-migration".into(),
    })
}

fn bad_intent() -> Error {
    Error::refused(409, "The kept vault copy cannot be verified.")
}

#[cfg(test)]
mod scenarios {
    use super::*;
    use serde_json::json;

    /// #5655, #5656: who an item is added for travels to the main with the add, each with its own
    /// Asks First, and the main gives exactly that (a project on the computer that added it; `[]`:
    /// nobody). An older computer's add (no `chosen`) still means the default.
    #[test]
    fn who_an_item_is_added_for_travels_with_the_add() {
        let fixture = tempfile::tempdir().unwrap();
        let mut vault = Vault::open_fixture(fixture.path());
        vault.make().unwrap();
        let given = json!({"kind":"key","name":"OPENAI_API_KEY","values":{"value":"test-only"}});
        let chosen = vec![
            Choice { who: Who::Bot { bot: "bot_one".into() }, how: How::Own },
            Choice { who: Who::Project { project: "/work/app".into() }, how: How::Ask },
        ];
        let proposal = vault.prepare_fleet_edit("setup-a", "here", &Catalogue::default(), "mac".into(),
            Edit::Add(given.as_object().unwrap().clone(), Some(chosen))).unwrap();
        let item = proposal.item.clone().unwrap();
        let sent = serde_json::to_value(&proposal).unwrap();
        assert_eq!(sent["chosen"], json!([{"bot":"bot_one"},{"project":"/work/app","how":"ask"}]));
        let read: Proposal = serde_json::from_value(sent.clone()).unwrap();
        let given_by_main: Vec<_> = Grant::chosen_for(&item, read.chosen.as_deref(), 1, Some("computer-a")).into_iter()
            .map(|grant| (grant.who, grant.how, grant.computer)).collect();
        assert!(given_by_main == [
            (Who::Bot { bot: "bot_one".into() }, How::Own, None),
            (Who::Project { project: "/work/app".into() }, How::Ask, Some("computer-a".into())),
        ]);
        let mut older = sent;
        older.as_object_mut().unwrap().remove("chosen");
        let read: Proposal = serde_json::from_value(older).unwrap();
        assert!(read.chosen.is_none());
        assert!(Grant::chosen_for(&item, None, 1, Some("computer-a")).iter().map(|grant| grant.who.clone()).eq([Who::Bots { bots: true }]));
    }

    /// Restored from a backup with nobody allowed, a login, a note or a file is open to no one, in
    /// the main's catalogue too: `[]` travels as itself, never as "nothing chosen". A choice that
    /// isn't well formed (a bot that isn't a bot's id, a folder that isn't absolute, `bots: false`)
    /// gives nothing, so it can only narrow.
    #[test]
    fn nobody_chosen_stays_nobody_and_a_malformed_choice_gives_nothing() {
        let fixture = tempfile::tempdir().unwrap();
        let mut vault = Vault::open_fixture(fixture.path());
        vault.make().unwrap();
        for given in [
            json!({"kind":"login","name":"Fleet Bank","sites":["bank.example.test"],"onlyHere":true,"values":{"password":"test-only"}}),
            json!({"kind":"note","name":"Fleet Note","values":{"text":"test-only"}}),
            json!({"kind":"file","name":"Fleet Cert","fileName":"cert.pem","values":{"file":"dGVzdC1vbmx5"}}),
        ] {
            let proposal = vault.prepare_fleet_edit("setup-a", "here", &Catalogue::default(), "mac".into(),
                Edit::Add(given.as_object().unwrap().clone(), Some(Vec::new()))).unwrap();
            let sent = serde_json::to_value(&proposal).unwrap();
            assert_eq!(sent["chosen"], json!([]));
            let read: Proposal = serde_json::from_value(sent).unwrap();
            assert!(Grant::chosen_for(proposal.item.as_ref().unwrap(), read.chosen.as_deref(), 1, Some("computer-a")).is_empty());
        }
        let item = Item::new(json!({"kind":"key","name":"K"}).as_object().unwrap(), &[], 1).unwrap();
        let malformed: Vec<Choice> = serde_json::from_value(json!([{"bot":"robot"},{"bot":"bot_a-b"},{"project":"relative/app"},{"bots":false},{"everyone":false}])).unwrap();
        assert!(Grant::chosen_for(&item, Some(&malformed), 1, Some("computer-a")).is_empty());
        // (A project is read as its own computer names it: a Windows folder on a Mac main too.)
        let elsewhere: Vec<Choice> = serde_json::from_value(json!([{"project":"C:\\work\\app"},{"project":"\\\\server\\share"},{"project":"/work/app","how":"ask"}])).unwrap();
        assert_eq!(Grant::chosen_for(&item, Some(&elsewhere), 1, Some("computer-a")).len(), 3);
    }

    /// The computer said it keeps an import until the main is back, and is in another setup by then.
    #[test]
    fn a_waiting_import_outlives_the_setup_it_was_for() {
        let fixture = tempfile::tempdir().unwrap();
        let mut vault = Vault::open_fixture(fixture.path());
        vault.make().unwrap();
        let proposals: Vec<_> = ["Bank", "Shop", "Mail"].into_iter().map(|name| {
            let given = json!({"kind":"login","name":name,"sites":["fixture.test"],"values":{"password":format!("fixture-{name}")}});
            vault.prepare_fleet_edit("setup-a", "old-key", &Catalogue::default(), "mac".into(), Edit::Add(given.as_object().unwrap().clone(), None)).unwrap()
        }).collect();
        let ids: Vec<String> = proposals.iter().map(|proposal| proposal.id.clone()).collect();
        let name = kuvo_wire::keys::encode(&*crypto::random::<16>().unwrap());
        vault.keep_batch(&name, &Batch { mine: true, proposals }).unwrap();
        // (The second is in the Vault already, as its owner changed it since.)
        let mut changed = vault.batch(&name).unwrap().proposals[1].item.clone().unwrap();
        changed.revision = Some(kuvo_wire::keys::encode(&*crypto::random::<16>().unwrap()));
        vault.install_fleet_copy(changed, BTreeMap::from([("password".into(), Secret::new("newer".into()))]), None, None, false, "old-key").unwrap();
        vault.keep_rest(&name, &ids[..2].iter().cloned().collect()).unwrap();
        assert_eq!(vault.batches().unwrap(), [name.clone()], "it's let go of once they're kept");
        vault.uncertain_fleet("setup-b");
        let items = vault.items().unwrap();
        assert!(items.len() == 2 && items.iter().all(Item::can_adopt), "both go to the setup it's in now");
        assert_eq!(vault.values(&ids[0]).unwrap()["password"].expose(), "fixture-Bank");
        assert_eq!(vault.values(&ids[1]).unwrap()["password"].expose(), "newer");
    }

    #[test]
    fn loss_of_a_setup_catalogue_never_adopts_a_former_peers_copy() {
        let fixture = tempfile::tempdir().unwrap();
        let mut vault = Vault::open_fixture(fixture.path());
        vault.make().unwrap();
        let create = |name: &str, origin: &str| {
            let given = json!({"kind":"login","name":name,"sites":["fixture.test"]});
            let mut item = Item::new(given.as_object().unwrap(), &[], 1).unwrap();
            item.fields = vec!["password".into()];
            item.fleet_setup = Some("setup-a".into());
            item.revision = Some(kuvo_wire::keys::encode(&*crypto::random::<16>().unwrap()));
            item.origin = Some(origin.into());
            item
        };
        let foreign = create("A copied login", "other");
        let original = create("My original login", "here");
        let catalogue = Catalogue {
            items: vec![foreign.clone(), original.clone()],
            ..Default::default()
        };
        vault
            .set_fleet_fence("setup-a", "here", &Arc::new(catalogue.clone()), None)
            .unwrap();
        for item in [&foreign, &original] {
            vault
                .install_fleet_copy(
                    item.clone(),
                    BTreeMap::from([("password".into(), Secret::new("fixture-secret".into()))]),
                    None,
                    None,
                    false,
                    "here",
                )
                .unwrap();
        }
        assert_eq!(vault.items().unwrap().len(), 2);
        assert_eq!(
            vault.values(&foreign.id).unwrap()["password"].expose(),
            "fixture-secret"
        );
        // An older current main can drop the unfamiliar shared catalogue.
        // On restart the cached marker prevents treating absence as an empty list.
        drop(vault);
        let mut vault = Vault::open_fixture(fixture.path());
        vault.prime().unwrap();
        vault.uncertain_fleet("setup-a");
        assert!(vault.had_fleet_catalogue("setup-a").unwrap());
        assert!(vault.items().unwrap().is_empty());
        assert!(vault.values(&foreign.id).is_err());
        assert_eq!(vault.fleet_items().unwrap().len(), 2);
        // A new unrelated setup can adopt only what this computer originated.
        vault.uncertain_fleet("setup-b");
        let visible = vault.items().unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, original.id);
        assert!(visible[0].can_adopt());
        let raw = vault.fleet_items().unwrap();
        assert!(
            !raw.iter()
                .find(|item| item.id == foreign.id)
                .unwrap()
                .can_adopt()
        );
    }

    /// A computer that led a setup alone joins another: also what a computer it removed had made comes
    /// along, with who may use it and what's paused. A copy of a setup it was only in doesn't.
    #[test]
    fn what_a_setup_led_alone_had_is_this_computers_own() {
        let fixture = tempfile::tempdir().unwrap();
        let mut vault = Vault::open_fixture(fixture.path());
        vault.make().unwrap();
        let create = |name: &str, setup: &str, origin: &str| {
            let mut item = Item::new(json!({"kind":"login","name":name,"sites":["fixture.test"]}).as_object().unwrap(), &[], 1).unwrap();
            item.fields = vec!["password".into()];
            item.fleet_setup = Some(setup.into());
            item.revision = Some(kuvo_wire::keys::encode(&*crypto::random::<16>().unwrap()));
            item.origin = Some(origin.into());
            item
        };
        let (own, removed, other) = (create("Bank", "led", "old-key"), create("Shop", "led", "gone"), create("Mail", "was-in", "gone"));
        for item in [&own, &removed, &other] {
            vault.install_fleet_copy(item.clone(), BTreeMap::from([("password".into(), Secret::new(item.name.clone()))]), None, None, false, "old-key").unwrap();
        }
        let grant = |item: &Item, who: serde_json::Value, computer: Option<&str>| Grant { item: item.id.clone(), who: serde_json::from_value(who).unwrap(), how: How::Ask, at: 1, computer: computer.map(Into::into) };
        let list = Catalogue {
            items: vec![own.clone(), removed.clone()],
            grants: vec![grant(&own, json!({"project":"/work/app"}), Some("old-key")), grant(&removed, json!({"bot":"bot_a"}), None), grant(&removed, json!({"project":"/work/app"}), Some("gone"))],
            paused_items: BTreeMap::from([(removed.id.clone(), "Paused by you.".into())]),
            paused_bots: BTreeMap::from([("bot_b".into(), "Paused by you.".into())]),
            ..Default::default()
        };
        assert!(vault.keep_led("led", "old-key", Some(&list)).unwrap());
        assert!(!vault.keep_led("led", "old-key", Some(&list)).unwrap(), "once");
        vault.uncertain_fleet("joined");
        let items = vault.fleet_items().unwrap();
        assert_eq!(items.iter().filter(|item| item.can_adopt()).map(|item| &*item.name).collect::<BTreeSet<_>>(), BTreeSet::from(["Bank", "Shop"]));
        let brought = vault.prepare_fleet_migrations("joined", "new-key", items.into_iter().filter(Item::can_adopt).collect(), usize::MAX).unwrap();
        let of = |name: &str| brought.iter().find(|proposal| proposal.item.as_ref().unwrap().name == name).unwrap();
        assert_eq!(of("Bank").grants.iter().map(|grant| grant.computer.as_deref()).collect::<Vec<_>>(), [Some("new-key")]);
        assert_eq!(of("Shop").grants.len(), 1, "not the other computer's folder");
        assert_eq!((of("Bank").paused.is_some(), of("Shop").paused.is_some()), (false, true));
        assert!(vault.paused_for(Some("bot_b"), None).unwrap().is_some());
        assert_eq!(of("Shop").values.as_ref().unwrap()["password"].expose(), "Shop");
        // All paused there: each of them is, whatever the setup it joins did with all of its own.
        for item in [&own, &removed] {
            vault.install_fleet_copy(item.clone(), BTreeMap::from([("password".into(), Secret::new(item.name.clone()))]), None, None, true, "old-key").unwrap();
        }
        assert!(vault.keep_led("led", "old-key", Some(&Catalogue { paused_all: true, ..list })).unwrap());
        vault.reconcile_fleet_pauses(&Catalogue { pause_versions: BTreeMap::from([("all".into(), "resumed".into())]), ..Default::default() }).unwrap();
        let items = vault.fleet_items().unwrap().into_iter().filter(Item::can_adopt).collect();
        let brought = vault.prepare_fleet_migrations("joined", "new-key", items, usize::MAX).unwrap();
        assert!(brought.len() == 2 && brought.iter().all(|proposal| proposal.paused.is_some()));
        // The same where it was never in a list: paused all together, on this computer alone.
        let entry = Entry::client(Action::Paused, None, None, None, "fixture".into(), 1).unwrap();
        vault.set_local_pause(crate::vault::copies::PauseTarget::All, true, "Paused by you.", entry).unwrap();
        let given = json!({"kind":"login","name":"Alone","sites":["fixture.test"],"values":{"password":"fixture"}});
        let alone = vault.add(given.as_object().unwrap().clone(), 1).unwrap();
        let of = |vault: &mut Vault| vault.fleet_items().unwrap().into_iter().filter(|item| item.id == alone.id).collect();
        let items = of(&mut vault);
        assert!(vault.prepare_fleet_migrations("joined", "new-key", items, usize::MAX).unwrap()[0].paused.is_some());
        // Until its key is there nobody can say what it holds: not that it's nothing.
        drop(vault);
        let mut vault = Vault::open_fixture(fixture.path());
        assert!(vault.setups_held().unwrap().is_none());
        vault.prime().unwrap();
        assert_eq!(vault.setups_held().unwrap(), Some(BTreeSet::from(["was-in".into()])));
    }

    /// The first shared copy a new computer is given makes its vault key, then keeps the copy
    /// in one transaction. A kill at any step leaves a computer that either has no vault yet,
    /// or one whose key opens it; never a half-written key, a key file it can't use, or an
    /// item listed without its value. The main asks again until the copy is kept, and the
    /// copy that arrives again is kept once.
    #[test]
    fn a_first_copy_to_a_new_computer_survives_a_kill_at_every_step() {
        use super::super::super::{cut_at, system_key::{Missing, Store}};
        let steps = [
            "key kept", "key wrapped", "vault made", "intent kept", "pause", "values", "items",
            "grants", "activity",
        ];
        let ways: [(&str, fn(&std::path::Path) -> Vault); 2] = [
            ("a test safe store", Vault::open_fixture),
            ("a key file, no safe store", |home| {
                Vault::open_with_key(home, |folder| Store::with_file(folder, Missing))
            }),
        ];
        for (way, open) in ways {
            for step in steps {
                let home = tempfile::tempdir().unwrap();
                let given = json!({"kind":"login","name":"Shared","sites":["fixture.test"]});
                let mut item = Item::new(given.as_object().unwrap(), &[], 1).unwrap();
                item.fields = vec!["password".into()];
                item.fleet_setup = Some("setup-a".into());
                item.revision = Some("r1".into());
                item.origin = Some("main".into());
                let grant = Grant::default_for(&item, 1).unwrap();
                let catalogue = Catalogue {
                    items: vec![item.clone()],
                    grants: vec![grant.clone()],
                    ..Default::default()
                };
                let deliver = |vault: &mut Vault| {
                    vault.set_fleet_fence("setup-a", "here", &Arc::new(catalogue.clone()), None)?;
                    vault.install_fleet_copy(
                        item.clone(),
                        BTreeMap::from([("password".into(), Secret::new("fixture-secret".into()))]),
                        Some(vec![grant.clone()]),
                        None,
                        false,
                        "here",
                    )
                };
                let reopen = || {
                    let mut vault = open(home.path());
                    vault.prime().unwrap();
                    vault
                };
                let kept = |vault: &mut Vault| -> Vec<String> {
                    vault.set_fleet_fence("setup-a", "here", &Arc::new(catalogue.clone()), None).unwrap();
                    vault.items().unwrap().into_iter().map(|item| {
                        assert_eq!(vault.values(&item.id).unwrap()["password"].expose(), "fixture-secret",
                            "{way}, killed at {step}: an item listed without its value");
                        item.id
                    }).collect()
                };

                let mut vault = reopen();
                cut_at(Some(step));
                let killed = deliver(&mut vault);
                cut_at(None);
                assert!(killed.is_err_and(|error| error.message.contains(step)), "{way}: {step} never ran");
                drop(vault);

                // The next start: what the computer says it has is what it has.
                let mut vault = reopen();
                assert!(!vault.locked(), "{way}, killed at {step}: the new vault's key was lost: {:?}", vault.locked_why());
                let before = kept(&mut vault);
                assert!(before.is_empty() || before == [item.id.clone()], "{way}, killed at {step}");
                assert_eq!(vault.state(false).unwrap().made, vault.made());

                // The main sends the copy again (reconcile asks until it's kept), then once more.
                deliver(&mut vault).unwrap();
                deliver(&mut vault).unwrap();
                assert_eq!(kept(&mut vault), [item.id.clone()], "{way}, killed at {step}");
                assert_eq!(vault.grants().unwrap().len(), 1, "{way}, killed at {step}");
                let key = std::fs::read(home.path().join("box/vault/key.json")).unwrap();
                drop(vault);
                let mut vault = reopen();
                assert_eq!(kept(&mut vault), [item.id.clone()], "{way}, killed at {step}");
                assert!(!home.path().join("box/vault/transaction-v1").exists());
                assert_eq!(std::fs::read(home.path().join("box/vault/key.json")).unwrap(), key, "never re-keyed");
            }
        }
    }
    /// An import's logins are their only copy until they're kept: whatever step it's killed at, the
    /// next start has all of them, each with its password, or still has the batch to settle.
    #[test]
    fn a_batch_killed_at_any_step_is_kept_whole_at_the_next_start() {
        use super::super::super::cut_at;
        for step in ["batch kept", "intent kept", "first values", "values", "items", "grants", "activity", "batch settled"] {
            let home = tempfile::tempdir().unwrap();
            let mut vault = Vault::open_fixture(home.path());
            vault.make().unwrap();
            let proposals: Vec<Proposal> = (0..40).map(|n| {
                let given = json!({"kind":"login","name":format!("Shop {n}"),"sites":["fixture.test"],"values":{"password":format!("fixture-secret-{n}")}});
                vault.prepare_fleet_edit("setup-a", "here", &Catalogue::default(), "mac".into(), Edit::Add(given.as_object().unwrap().clone(), None)).unwrap()
            }).collect();
            let items: Vec<Item> = proposals.iter().map(|proposal| proposal.item.clone().unwrap()).collect();
            let grants = items.iter().filter_map(|item| Grant::default_for(item, 1)).collect();
            // (The list took all but the last.)
            let catalogue = Catalogue { items: items[..39].to_vec(), grants, ..Default::default() };
            let name = kuvo_wire::keys::encode(&*crypto::random::<16>().unwrap());
            vault.set_fleet_fence("setup-a", "here", &Arc::new(catalogue.clone()), None).unwrap();
            let batch = Batch { mine: true, proposals };
            cut_at(Some(step));
            let killed = vault.keep_batch(&name, &batch).and_then(|()| vault.settle_batch(&name, batch.proposals, &catalogue, "here"));
            cut_at(None);
            assert!(killed.is_err_and(|error| error.message.contains(step)), "{step} never ran");
            drop(vault);
            // (One killed within a write leaves its draft, too.)
            let drafts = ["values", "copy-batches-v1"].map(|folder| home.path().join("box/vault").join(folder).join(".kuvo-write-fixture"));
            for draft in &drafts {
                std::fs::create_dir_all(draft.parent().unwrap()).unwrap();
                std::fs::write(draft, "sealed").unwrap();
            }

            let mut vault = Vault::open_fixture(home.path());
            vault.prime().unwrap();
            assert!(drafts.iter().all(|draft| !draft.exists()), "{step}");
            for left in vault.batches().unwrap() {
                let batch = vault.batch(&left).unwrap().proposals;
                assert_eq!(batch.len(), 40, "{step}");
                vault.settle_batch(&left, batch, &catalogue, "here").unwrap();
            }
            vault.set_fleet_fence("setup-a", "here", &Arc::new(catalogue.clone()), None).unwrap();
            assert!(vault.batches().unwrap().is_empty());
            assert_eq!(vault.items().unwrap().len(), 39, "{step}");
            for (n, item) in items[..39].iter().enumerate() {
                assert_eq!(vault.values(&item.id).unwrap()["password"].expose(), format!("fixture-secret-{n}"), "{step}");
            }
            assert_eq!(std::fs::read_dir(home.path().join("box/vault/values")).unwrap().count(), 39, "{step}");
            assert_eq!(std::fs::read_to_string(home.path().join("box/vault/activity.jsonl")).unwrap().lines().count(), 39, "{step}: each told once");
        }
    }

    /// An import on a computer alone is one write: killed at any step, the next start has all of it
    /// or none, each with its password and who may use it.
    #[test]
    fn many_added_at_once_are_all_there_or_none_wherever_its_killed() {
        use super::super::super::cut_at;
        let given = |n: usize| {
            let given = json!({"kind":"login","name":format!("Shop {n}"),"sites":["fixture.test"],"values":{"password":format!("fixture-secret-{n}")}});
            (given.as_object().unwrap().clone(), Some(vec![Choice { who: Who::Bots { bots: true }, how: How::Ask }]))
        };
        for step in [None, Some("intent kept"), Some("first values"), Some("values"), Some("items"), Some("grants"), Some("activity")] {
            let home = tempfile::tempdir().unwrap();
            let mut vault = Vault::open_fixture(home.path());
            vault.make().unwrap();
            let (first, who) = given(3);
            vault.add_for(first, 1, Some("mac".into()), who.as_deref()).unwrap();
            cut_at(step);
            let added = vault.add_many_for((0..40).map(given).collect(), 2, "mac");
            cut_at(None);
            match (&added, step) {
                (Ok(added), None) => assert!(added.iter().enumerate().all(|(n, item)| item.is_ok() == (n != 3)), "a name that's taken is refused by itself"),
                (added, Some(step)) => assert!(added.as_ref().is_err_and(|error| error.message.contains(step)), "{step} never ran"),
                _ => panic!("{step:?}"),
            }
            drop(vault);
            let mut vault = Vault::open_fixture(home.path());
            vault.prime().unwrap();
            let items = vault.items().unwrap();
            assert_eq!(items.len(), 40, "{step:?}");
            assert_eq!(vault.grants().unwrap().iter().filter(|grant| grant.how == How::Ask).count(), 40, "{step:?}");
            for item in &items {
                assert_eq!(vault.values(&item.id).unwrap()["password"].expose(), item.name.replace("Shop ", "fixture-secret-"), "{step:?}");
            }
            assert_eq!(std::fs::read_to_string(home.path().join("box/vault/activity.jsonl")).unwrap().lines().count(), 40, "{step:?}");
        }
    }

    #[test]
    fn a_conflicting_key_is_kept_once_before_the_original_can_be_removed() {
        let fixture = tempfile::tempdir().unwrap();
        let mut vault = Vault::open_fixture(fixture.path());
        vault.make().unwrap();
        let given = json!({"kind":"key","name":"Staging","values":{"value":"typed-fixture"}});
        let mut waiting = vault.prepare_fleet_edit("setup-a", "here", &Catalogue::default(), "mac".into(),
            Edit::Add(given.as_object().unwrap().clone(), Some(vec![]))).unwrap();
        waiting.before = Some("previous".into());
        waiting.item.as_mut().unwrap().integration_approvals.push("integration".into());
        vault.keep_fleet_pending(&waiting).unwrap();
        crate::vault::cut_at(Some("key kept"));
        assert!(vault.keep_conflicting_key(&waiting, "here").is_err());
        crate::vault::cut_at(None);
        drop(vault);
        let mut vault = Vault::open_fixture(fixture.path());
        vault.prime().unwrap();
        let waiting = vault.fleet_pending().unwrap().pop().unwrap();
        vault.keep_conflicting_key(&waiting, "here").unwrap();
        assert!(!vault.waits(&waiting.id));
        let kept = vault.fleet_items().unwrap();
        assert_eq!(kept.len(), 1);
        assert_ne!(kept[0].id, waiting.id);
        assert_eq!(vault.backend_values(&kept[0].id).unwrap()["value"].expose(), "typed-fixture");
        let removal = Proposal { item: None, values: None, ..waiting };
        vault.keep_fleet_pending(&removal).unwrap();
        vault.drop_fleet_pending(&removal.id).unwrap();
        assert_eq!(vault.backend_values(&kept[0].id).unwrap()["value"].expose(), "typed-fixture");
    }

    #[test]
    fn inline_key_is_never_replayed_after_a_missing_reply() {
        let fixture = tempfile::tempdir().unwrap();
        let mut vault = Vault::open_fixture(fixture.path());
        vault.make().unwrap();
        let given = json!({"kind":"key","name":"Staging","values":{"value":"test-only"},"inlineKey":true});
        let proposal = vault.prepare_fleet_edit("setup-a", "here", &Catalogue::default(), "mac".into(),
            Edit::Add(given.as_object().unwrap().clone(), Some(vec![]))).unwrap();
        vault.keep_fleet_pending(&proposal).unwrap();
        assert!(vault.fleet_pending().unwrap().is_empty());

        // One that replaces an item never takes an earlier change to it that still waits.
        let mut earlier = json!({"kind":"key","name":"Nightly","values":{"value":"fixture-edit"}});
        let waiting = vault.prepare_fleet_edit("setup-a", "here", &Catalogue::default(), "mac".into(),
            Edit::Add(earlier.as_object_mut().unwrap().clone(), Some(vec![]))).unwrap();
        vault.keep_fleet_pending(&waiting).unwrap();
        let mut replacing = vault.prepare_fleet_edit("setup-a", "here", &Catalogue::default(), "mac".into(),
            Edit::Add(given.as_object().unwrap().clone(), Some(vec![]))).unwrap();
        replacing.id.clone_from(&waiting.id);
        replacing.before = Some("r1".into());
        assert_eq!(vault.keep_fleet_pending(&replacing).unwrap_err().status, 409);
        assert_eq!(vault.fleet_pending().unwrap().pop().unwrap().revision, waiting.revision);
        vault.drop_fleet_pending(&waiting.id).unwrap();

        // Nor does removing the item: what waits may be the only place that has its password.
        let waiting = Proposal { before: Some("r1".into()), ..waiting };
        vault.keep_fleet_pending(&waiting).unwrap();
        assert!(vault.waits(&waiting.id) && !vault.waits(&proposal.id));
        replacing.inline_key = false;
        (replacing.item, replacing.values) = (None, None);
        assert_eq!(vault.keep_fleet_pending(&replacing).unwrap_err().status, 409);
        assert_eq!(vault.fleet_pending().unwrap().pop().unwrap().revision, waiting.revision);
        vault.drop_fleet_pending(&waiting.id).unwrap();

        // Even the main's crash recovery can only finish an accepted copy.
        let publication = proposal.for_publication();
        vault.keep_fleet_pending(&publication).unwrap();
        let pending = vault.fleet_pending().unwrap().pop().unwrap();
        assert!(!pending.fits(&Catalogue::default()));
        let mut committed = Catalogue::default();
        committed.items.push(publication.item.unwrap());
        assert!(pending.accepted(&committed));
    }
}

#[cfg(test)]
impl Vault {
    pub(crate) fn receive_test_copy(&mut self, mut item: Item, values: Values) -> Result<()> {
        item.origin = Some("main".into());
        item.fleet_setup = Some("setup-a".into());
        item.revision = Some("r1".into());
        let catalogue = Catalogue { items: vec![item.clone()], ..Default::default() };
        self.set_fleet_fence("setup-a", "here", &Arc::new(catalogue), None)?;
        self.install_fleet_copy(item, values, Some(vec![]), None, false, "here")
    }
}
