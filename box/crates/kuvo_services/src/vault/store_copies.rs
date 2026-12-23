//! The setup catalogue is authoritative; this inventory contains usable local
//! values only. Every installation and retirement uses the vault redo record.
use super::*;
use crate::vault::copies::{Catalogue, Edit, PendingGrant, Proposal};

#[path = "store_pause.rs"]
mod pause;

const PENDING: &str = "box/vault/copy-intents-v1";
const AAD: &str = "kuvo-vault-copy-intent-v1";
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
    grants: Vec<Grant>,
    here: String,
    paused_all: bool,
    paused_bots: BTreeMap<String, String>,
    paused_items: BTreeMap<String, String>,
    pause_versions: BTreeMap<String, String>,
}

impl Vault {
    pub(in crate::vault) fn set_fleet_fence(
        &mut self,
        setup: &str,
        here: &str,
        catalogue: &Catalogue,
    ) -> Result<()> {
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
            grants: catalogue.grants.clone(),
            here: here.into(),
            paused_all: catalogue.paused_all,
            paused_bots: catalogue.paused_bots.clone(),
            paused_items: catalogue.paused_items.clone(),
            pause_versions: catalogue.pause_versions.clone(),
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
        if self.locked() {
            return Err(self.locked_error());
        }
        if !self.made() {
            return Ok(());
        }
        let _writer = Writer::acquire(&self.home)?;
        self.recover_locked()?;
        let roster: Option<Vec<Item>> = self.read_for_change(File::Items)?;
        let pause: Option<Pause> = self.read_for_change(File::Paused)?;
        if roster.as_ref().is_some_and(|items| !items.is_empty()) && pause.is_none() {
            return Err(Error::refused(409, TAMPERED));
        }
        let _: Option<Vec<Grant>> = self.read_for_change(File::Grants)?;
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
                grants: Vec::new(),
                here: String::new(),
                paused_all: false,
                paused_bots: BTreeMap::new(),
                paused_items: BTreeMap::new(),
                pause_versions: BTreeMap::new(),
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
        let path = self.home.join(PENDING).join(&proposal.id);
        let preceding = files::read(&path)
            .map_err(|error| Error::disk("Couldn't read the preceding vault change.", error))?;
        // The requesting computer sends once. There must be no intent
        // for reconnect to replay after a refusal or missing reply.
        // (One that replaces an item waits for its earlier change, whose only copy may be that intent.)
        if proposal.inline_key && proposal.before.as_ref() != Some(&proposal.revision) {
            return if preceding.is_some() { Err(Error::refused(409, STILL_WAITING)) } else { Ok(()) };
        }
        if let Some(raw) = preceding {
            let prior = std::str::from_utf8(&raw)
                .ok()
                .and_then(|text| crypto::open(&key, text, &format!("{AAD}:{}", proposal.id)))
                .and_then(|plain| serde_json::from_slice::<Proposal>(&plain).ok())
                .ok_or_else(bad_intent)?;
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
            let bytes = files::read(&path)
                .map_err(|error| Error::disk("Couldn't read a kept vault change.", error))?
                .ok_or_else(bad_intent)?;
            let text = std::str::from_utf8(&bytes).map_err(|_| bad_intent())?;
            let plain = crypto::open(&key, text, &format!("{AAD}:{id}")).ok_or_else(bad_intent)?;
            let proposal: Proposal = serde_json::from_slice(&plain).map_err(|_| bad_intent())?;
            if proposal.id != id {
                return Err(bad_intent());
            }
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
        self.recover_locked()?;
        let transaction = Transaction {
            activity: pending.activity.clone(),
            ..Default::default()
        };
        self.start_transaction(&transaction)?;
        files::remove_file_synced(&self.home.join(GRANT_PENDING).join(revision))
            .map_err(|error| Error::disk("Couldn't retire the permission change.", error))
    }

    pub(super) fn fleet_grants(&mut self, mut grants: Vec<Grant>) -> Result<Vec<Grant>> {
        let items = self.fleet_items()?;
        let Some(fence) = &self.fence else {
            grants.retain(|grant| {
                items
                    .iter()
                    .any(|item| item.id == grant.item && self.fleet_visible(item))
            });
            return Ok(grants);
        };
        grants.retain(|grant| {
            !items.iter().any(|item| {
                item.id == grant.item && item.fleet_setup.as_deref() == Some(&fence.setup)
            }) && items
                .iter()
                .any(|item| item.id == grant.item && self.fleet_visible(item))
        });
        grants.extend(
            fence
                .grants
                .iter()
                .filter(|grant| {
                    grant
                        .computer
                        .as_deref()
                        .is_none_or(|computer| computer == fence.here)
                        && items.iter().any(|item| {
                            item.id == grant.item
                                && item.fleet_setup.as_deref() == Some(&fence.setup)
                                && self.fleet_visible(item)
                        })
                })
                .cloned(),
        );
        Ok(grants)
    }

    pub(in crate::vault) fn reconcile_fleet_grants(&mut self, catalogue: &Catalogue) -> Result<()> {
        if !self.made() || self.locked() {
            return Ok(());
        }
        let _writer = Writer::acquire(&self.home)?;
        self.recover_locked()?;
        let local_items: Vec<Item> = self.read_for_change(File::Items)?.unwrap_or_default();
        let mut local: Vec<Grant> = self.read_for_change(File::Grants)?.unwrap_or_default();
        let managed = |id: &str| {
            local_items
                .iter()
                .any(|item| item.id == id && item.revision.is_some())
        };
        let before = serde_json::to_value(&local).map_err(|_| bad_intent())?;
        local.retain(|grant| !managed(&grant.item));
        local.extend(
            catalogue
                .grants
                .iter()
                .filter(|grant| managed(&grant.item))
                .cloned(),
        );
        if serde_json::to_value(&local).map_err(|_| bad_intent())? == before {
            return Ok(());
        }
        let transaction = Transaction {
            grants: Some(self.plan(File::Grants, local)?),
            ..Default::default()
        };
        self.start_transaction(&transaction)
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
            by,
        })
    }

    pub(in crate::vault) fn prepare_fleet_migration(
        &mut self,
        setup: &str,
        here: &str,
        catalogue: &Catalogue,
        legacy: &Item,
    ) -> Result<Proposal> {
        if !legacy.can_adopt() {
            return Err(Error::refused(
                409,
                "A copy from another setup cannot be brought over.",
            ));
        }
        let mut item = legacy.clone();
        let revision = kuvo_wire::keys::encode(&*crypto::random::<16>()?);
        let old_id = item.id.clone();
        let values = self.values(&old_id)?;
        if let Some(secret) = values.get("private_key") {
            item.ssh_public_key = super::super::ssh_keys::Key::read(secret).and_then(|key| key.public_openssh()).ok();
        }
        if catalogue.items.iter().any(|kept| kept.id == item.id) {
            item.id = items::new_id("v_")?;
        }
        let grants = if legacy.fleet_setup.is_none() {
            self.grants()?
                .into_iter()
                .filter(|grant| grant.item == old_id)
                .map(|mut grant| {
                    grant.item = item.id.clone();
                    if matches!(grant.who, Who::Project { .. }) {
                        grant.computer = Some(here.into());
                    }
                    grant
                })
                .collect()
        } else {
            Vec::new()
        };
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
            id: item.id.clone(),
            revision,
            before: None,
            migrated_from: Some(old_id),
            migrated_name: Some(legacy.name.clone()),
            chosen: None,
            item: Some(item),
            values: Some(values),
            grants,
            by: "vault-migration".into(),
        })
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
                        Some(Entry::client(
                            Action::Changed,
                            Some(accepted),
                            None,
                            Some(format!(
                                "Renamed from {} while bringing this computer's vault over.",
                                proposal.migrated_name.as_ref().unwrap()
                            )),
                            proposal.by.clone(),
                            super::super::helper::millis(),
                        )?)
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
        self.start_transaction(&transaction)
    }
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
            .set_fleet_fence("setup-a", "here", &catalogue)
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
                    vault.set_fleet_fence("setup-a", "here", &catalogue)?;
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
                    vault.set_fleet_fence("setup-a", "here", &catalogue).unwrap();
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
        self.set_fleet_fence("setup-a", "here", &catalogue)?;
        self.install_fleet_copy(item, values, Some(vec![]), None, false, "here")
    }
}
