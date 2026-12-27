//! A local safety pause overlays the accepted setup policy until an explicit
//! action on that same target arrives. Pause stamps are opaque metadata, not
//! wall-clock comparisons or a global reset of unrelated targets.
use super::*;
use crate::vault::copies::{PauseTarget, PendingPause};

const PAUSE_PENDING: &str = "box/vault/pause-intents-v1";
/// Why an item is paused that was among all of them.
const ALL: &str = "Paused by you.";

fn still_local(pause: &Pause, versions: &BTreeMap<String, String>, target: &PauseTarget) -> bool {
    let key = target.key();
    // An absent version is not proof of a newer decision: an older computer
    // may have rewritten metadata without preserving its revision stamps.
    versions.get(&key).is_none_or(|current| {
        pause
            .observed
            .as_ref()
            .and_then(|observed| observed.get(&key))
            == Some(current)
    })
}

fn apply_local(
    pause: &mut Pause,
    target: &PauseTarget,
    paused: bool,
    why: &str,
    version: Option<&str>,
) {
    let key = target.key();
    let change = |entries: &mut Option<BTreeMap<String, String>>, id: &str| {
        if paused {
            entries
                .get_or_insert_with(BTreeMap::new)
                .insert(id.into(), items::one_line(why, 300));
        } else if let Some(entries) = entries.as_mut() {
            entries.remove(id);
        }
    };
    match target {
        PauseTarget::All => pause.all = Some(paused),
        PauseTarget::Bot(id) => change(&mut pause.bots, id),
        PauseTarget::Item(id) => change(&mut pause.items, id),
    }
    if paused {
        pause
            .observed
            .get_or_insert_with(BTreeMap::new)
            .insert(key, version.unwrap_or("").into());
    } else if let Some(observed) = pause.observed.as_mut() {
        observed.remove(&key);
    }
}

impl Pause {
    /// What's paused in `list`: the bots, and these items, each by itself where all of them were. (In another
    /// setup all of them are others too, which may have been resumed.)
    pub(super) fn keep_all_of(&mut self, list: &Catalogue, items: &BTreeSet<String>) {
        for (bot, why) in &list.paused_bots {
            apply_local(self, &PauseTarget::Bot(bot.clone()), true, why, None);
        }
        for item in items {
            if let Some(why) = list.paused_items.get(item).map(String::as_str).or(list.paused_all.then_some(ALL)) {
                apply_local(self, &PauseTarget::Item(item.clone()), true, why, None);
            }
        }
    }
}

impl Vault {
    /// The items paused on this computer, each with why: every one where all of them are.
    pub(super) fn paused_items(&mut self) -> Result<BTreeMap<String, String>> {
        let Some(pause) = self.read_for_change::<Pause>(File::Paused)? else { return Ok(BTreeMap::new()) };
        let mut paused = pause.items.unwrap_or_default();
        if pause.all == Some(true) {
            for item in self.read_for_change::<Vec<Item>>(File::Items)?.unwrap_or_default() {
                paused.entry(item.id).or_insert_with(|| ALL.into());
            }
        }
        Ok(paused)
    }
}

fn clear_superseded(pause: &mut Pause, versions: &BTreeMap<String, String>) {
    let mut targets = Vec::new();
    if pause.all == Some(true) {
        targets.push(PauseTarget::All);
    }
    targets.extend(
        pause
            .bots
            .as_ref()
            .into_iter()
            .flat_map(|bots| bots.keys().cloned())
            .map(PauseTarget::Bot),
    );
    targets.extend(
        pause
            .items
            .as_ref()
            .into_iter()
            .flat_map(|items| items.keys().cloned())
            .map(PauseTarget::Item),
    );
    for target in targets {
        if !still_local(pause, versions, &target) {
            apply_local(pause, &target, false, "", None);
        }
    }
}

impl Vault {
    pub(in crate::vault) fn has_fleet_policy(&self) -> bool {
        self.fence.as_ref().is_some_and(|fence| fence.accepted)
    }

    pub(in crate::vault::store) fn effective_pause(&mut self) -> Result<Pause> {
        let local = self.pause()?;
        // A deleted/corrupt local pause file stays fail-closed even if the
        // setup's current policy says it is not paused.
        if self.signed.was_tampered(File::Paused) {
            return Ok(local);
        }
        let Some(fence) = self.fence.as_ref().filter(|fence| fence.accepted) else {
            return Ok(local);
        };
        let mut merged = Pause {
            all: Some(
                fence.catalogue.paused_all
                    || local.all == Some(true)
                        && still_local(&local, &fence.catalogue.pause_versions, &PauseTarget::All),
            ),
            bots: Some(fence.catalogue.paused_bots.clone()),
            items: Some(fence.catalogue.paused_items.clone()),
            observed: None,
        };
        for (id, why) in local.bots.iter().flat_map(|bots| bots.iter()) {
            if still_local(&local, &fence.catalogue.pause_versions, &PauseTarget::Bot(id.clone())) {
                merged
                    .bots
                    .as_mut()
                    .expect("bots initialized")
                    .entry(id.clone())
                    .or_insert_with(|| why.clone());
            }
        }
        for (id, why) in local.items.iter().flat_map(|items| items.iter()) {
            if still_local(
                &local,
                &fence.catalogue.pause_versions,
                &PauseTarget::Item(id.clone()),
            ) {
                merged
                    .items
                    .as_mut()
                    .expect("items initialized")
                    .entry(id.clone())
                    .or_insert_with(|| why.clone());
            }
        }
        Ok(merged)
    }

    /// A browser or agent on this computer may pause itself for immediate
    /// safety even while the main is unavailable. Explicit client pauses use
    /// the canonical path instead whenever the setup is managed.
    pub(in crate::vault) fn set_local_pause(
        &mut self,
        target: PauseTarget,
        paused: bool,
        why: &str,
        entry: Entry,
    ) -> Result<()> {
        let _writer = Writer::acquire(&self.home)?;
        self.recover_locked()?;
        let local: Option<Pause> = self.read_for_change(File::Paused)?;
        if local.is_none() && self.signed.exists(File::Items) {
            return Err(Error::refused(409, TAMPERED));
        }
        let mut now = local.unwrap_or_default();
        let version = self
            .fence
            .as_ref()
            .and_then(|fence| fence.catalogue.pause_versions.get(&target.key()))
            .map(String::as_str);
        apply_local(&mut now, &target, paused, why, version);
        let transaction = Transaction {
            pause: Some(self.plan(File::Paused, now)?),
            activity: vec![entry],
            ..Default::default()
        };
        self.start_transaction(transaction)
    }

    pub fn item_paused(&mut self, id: &str) -> Result<Option<String>> {
        self.recover_if_pending()?;
        Ok(self
            .effective_pause()?
            .items
            .and_then(|items| items.get(id).cloned())
            .map(|why| format!("The user paused this item's use: {why}")))
    }

    pub(in crate::vault) fn keep_pending_pause(&mut self, pending: &PendingPause) -> Result<()> {
        self.keep_policy_pending(
            PAUSE_PENDING,
            "pause",
            &pending.change.revision,
            pending,
            &pending.activity,
        )
    }

    pub(in crate::vault) fn pending_pauses(&mut self) -> Result<Vec<PendingPause>> {
        self.policy_pending(PAUSE_PENDING, "pause", |pending: &PendingPause| {
            &pending.change.revision
        })
    }

    pub(in crate::vault) fn drop_pending_pause(&mut self, revision: &str) -> Result<()> {
        self.drop_policy_pending(PAUSE_PENDING, revision)
    }

    pub(in crate::vault) fn settle_pending_pause(&mut self, pending: &PendingPause) -> Result<()> {
        let revision = &pending.change.revision;
        if kuvo_wire::keys::decode_exact::<16>(revision).is_none() {
            return Err(bad_intent());
        }
        let _writer = Writer::acquire(&self.home)?;
        self.recover_when_due()?;
        let local: Option<Pause> = self.read_for_change(File::Paused)?;
        let pause = if let Some(mut local) = local {
            let before = local.clone();
            // A later accepted revision may already have been observed by a
            // newer automatic safety pause. Retire only a superseded stamp.
            if self.fence.as_ref().is_some_and(|fence| fence.accepted && !still_local(&local, &fence.catalogue.pause_versions, &pending.change.target)) {
                apply_local(&mut local, &pending.change.target, false, "", None);
            }
            if local != before {
                Some(self.plan(File::Paused, local)?)
            } else {
                None
            }
        } else {
            None
        };
        let transaction = Transaction {
            pause,
            activity: pending.activity.clone(),
            ..Default::default()
        };
        self.start_transaction(transaction)?;
        files::remove_file_synced(&self.home.join(PAUSE_PENDING).join(revision))
            .map_err(|error| Error::disk("Couldn't retire the pause change.", error))
    }

    /// Peers retire precisely the older local overlays superseded by accepted
    /// explicit target actions. Never recreate a missing signed pause file.
    pub(in crate::vault) fn reconcile_fleet_pauses(&mut self, catalogue: &Catalogue) -> Result<()> {
        if !self.made() || self.locked() {
            return Ok(());
        }
        let _writer = Writer::acquire(&self.home)?;
        self.recover_when_due()?;
        let Some(mut local): Option<Pause> = self.read_for_change(File::Paused)? else {
            return Ok(());
        };
        let before = local.clone();
        clear_superseded(&mut local, &catalogue.pause_versions);
        if before == local {
            return Ok(());
        }
        let transaction = Transaction {
            pause: Some(self.plan(File::Paused, local)?),
            ..Default::default()
        };
        self.start_transaction(transaction)
    }
}

#[cfg(test)]
mod scenarios {
    use super::*;

    #[test]
    fn settling_an_older_resume_keeps_a_newer_local_pause() {
        use crate::vault::copies::PauseChange;
        let home = tempfile::tempdir().unwrap();
        let mut vault = Vault::open_fixture(home.path());
        vault.make().unwrap();
        let old = kuvo_wire::keys::encode(&[1;16]);
        let new = kuvo_wire::keys::encode(&[2;16]);
        let target = PauseTarget::Bot("bot_a".into());
        let catalogue = Catalogue { pause_versions: BTreeMap::from([(target.key(),new)]), ..Default::default() };
        vault.set_fleet_fence("setup", "here", &Arc::new(catalogue.clone()), None).unwrap();
        let entry = Entry::client(Action::Paused,None,Some("bot_a".into()),None,"fixture".into(),1).unwrap();
        vault.set_local_pause(target.clone(),true,"Safety pause",entry).unwrap();
        let pending = PendingPause { change: PauseChange { setup:"setup".into(),sender:"here".into(),revision:old,target,paused:false,before:None },activity:Vec::new() };
        vault.settle_pending_pause(&pending).unwrap();
        assert!(vault.paused_for(Some("bot_a"),None).unwrap().is_some());
    }

    #[test]
    fn an_explicit_resume_supersedes_only_its_earlier_local_safety_pause() {
        let home = tempfile::tempdir().unwrap();
        let mut vault = Vault::open_fixture(home.path());
        vault.make().unwrap();
        // Establish a real signed local pause and a known accepted version.
        let mut catalogue = Catalogue {
            pause_versions: BTreeMap::from([("bot:bot_a".into(), "first".into())]),
            ..Default::default()
        };
        vault.set_fleet_fence("setup", "here", &Arc::new(catalogue.clone()), None).unwrap();
        for bot in ["bot_a", "bot_b"] {
            let entry = Entry::client(
                Action::Paused,
                None,
                Some(bot.into()),
                None,
                "fixture".into(),
                1,
            )
            .unwrap();
            vault
                .set_local_pause(PauseTarget::Bot(bot.into()), true, "Safety pause", entry)
                .unwrap();
        }
        let seen = vault.effective_pause().unwrap().bots.unwrap();
        assert_eq!(seen.len(), 2);
        catalogue
            .pause_versions
            .insert("all".into(), "unrelated".into());
        vault.set_fleet_fence("setup", "here", &Arc::new(catalogue.clone()), None).unwrap();
        vault.reconcile_fleet_pauses(&catalogue).unwrap();
        assert_eq!(vault.effective_pause().unwrap().bots.unwrap().len(), 2);
        catalogue
            .pause_versions
            .insert("bot:bot_a".into(), "later-resume".into());
        vault.set_fleet_fence("setup", "here", &Arc::new(catalogue.clone()), None).unwrap();
        vault.reconcile_fleet_pauses(&catalogue).unwrap();
        let seen = vault.effective_pause().unwrap().bots.unwrap();
        assert!(!seen.contains_key("bot_a"));
        assert_eq!(seen["bot_b"], "Safety pause");
        drop(vault);
        let mut reopened = Vault::open_fixture(home.path());
        reopened.prime().unwrap();
        reopened
            .set_fleet_fence("setup", "here", &Arc::new(catalogue.clone()), None)
            .unwrap();
        assert!(reopened.paused_for(Some("bot_a"), None).unwrap().is_none());
        assert!(reopened.paused_for(Some("bot_b"), None).unwrap().is_some());
    }
}
