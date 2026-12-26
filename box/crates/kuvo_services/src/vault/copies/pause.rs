//! A Pause is a signed metadata change, not a secret copy. Its per-target
//! revision lets each computer distinguish a later user decision from its
//! own immediate safety pause.
use super::*;
use crate::vault::activity::Entry;

pub(super) const PAUSE_FEATURE: &str = "vault.pause-setup";

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "scope", content = "id", rename_all = "camelCase")]
pub(in crate::vault) enum PauseTarget {
    All,
    Bot(String),
    Item(String),
}
impl PauseTarget {
    pub fn key(&self) -> String {
        match self {
            Self::All => "all".into(),
            Self::Bot(bot) => format!("bot:{bot}"),
            Self::Item(item) => format!("item:{item}"),
        }
    }
    pub(in crate::vault) fn valid_bot(bot: &str) -> bool {
        !bot.is_empty()
            && bot.len() <= 100
            && bot
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    }
    pub(super) fn valid(&self, catalogue: &Catalogue) -> bool {
        match self {
            Self::All => true,
            Self::Bot(bot) => Self::valid_bot(bot),
            Self::Item(id) => super::super::check_id(id).is_ok() && catalogue.item(id).is_some(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::vault) struct PauseChange {
    pub setup: String,
    pub sender: String,
    pub revision: String,
    pub target: PauseTarget,
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
}

impl PauseChange {
    fn version<'a>(&self, catalogue: &'a Catalogue) -> Option<&'a String> {
        catalogue.pause_versions.get(&self.target.key())
    }
    pub(super) fn accepted(&self, catalogue: &Catalogue) -> bool {
        self.version(catalogue) == Some(&self.revision)
    }
    pub(super) fn fits(&self, catalogue: &Catalogue) -> bool {
        self.version(catalogue) == self.before.as_ref()
    }
    /// A pause goes on from what the list says now where the main lacked what it was asked for on:
    /// `unheard` are the rows it did, or it knows of none at all. Any other choice there came later.
    pub(super) fn stricter_on(&mut self, catalogue: &Catalogue, unheard: &BTreeSet<String>) -> bool {
        let now = self.version(catalogue).cloned();
        if !self.paused || now.is_some() && !unheard.contains(rows::target_row(&self.target.key())) {
            return false;
        }
        self.before = now;
        true
    }
    fn apply(&self, catalogue: &mut Catalogue) {
        let change = |values: &mut BTreeMap<String, String>, id: &str| {
            if self.paused {
                values.insert(id.into(), "Paused by you.".into());
            } else {
                values.remove(id);
            }
        };
        match &self.target {
            PauseTarget::All => catalogue.paused_all = self.paused,
            PauseTarget::Bot(bot) => change(&mut catalogue.paused_bots, bot),
            PauseTarget::Item(item) => change(&mut catalogue.paused_items, item),
        }
        catalogue
            .pause_versions
            .insert(self.target.key(), self.revision.clone());
    }
}

#[derive(Serialize, Deserialize)]
pub(in crate::vault) struct PendingPause {
    pub change: PauseChange,
    pub activity: Vec<Entry>,
}

impl Fleet {
    pub async fn pause(
        &self,
        resident: &Arc<Resident>,
        target: PauseTarget,
        paused: bool,
        activity: Vec<Entry>,
    ) -> Result<()> {
        let _serial = self.serial.lock().await;
        let setup = self.current().ok_or_else(offline)?;
        self.capable_setup(&setup)?;
        self.catalogue_available(resident, &setup).await?;
        let catalogue = setup.catalogue()?;
        if let PauseTarget::Item(id) = &target
            && !paused
            && catalogue.item(id).is_none()
            && self.relist(resident, &setup, id).await?
        {
            return Ok(());
        }
        if !target.valid(&catalogue) {
            return Err(invalid());
        }
        let change = PauseChange {
            setup: setup.id.clone(),
            sender: self.here()?,
            revision: token()?,
            before: catalogue.pause_versions.get(&target.key()).cloned(),
            target,
            paused,
        };
        let pending = PendingPause { change, activity };
        let (pending, ()) =
            lend(resident, pending, |vault, pending| vault.keep_pending_pause(pending)).await?;
        self.submit_pause(resident, &setup, &pending, false).await?;
        self.await_pause(&pending.change).await?;
        blocking(resident, move |vault| vault.settle_pending_pause(&pending))
            .await
            .map_err(|_| accepted_pending())?;
        resident.vault_changed();
        Ok(())
    }

    /// `waits`: as for `submit_grant`.
    pub(super) async fn submit_pause(
        &self,
        resident: &Arc<Resident>,
        setup: &Current,
        pending: &PendingPause,
        waits: bool,
    ) -> Result<()> {
        let change = &pending.change;
        let result = if setup.main_here {
            self.decide_pause(resident, &change.sender, change).await
        } else {
            self.request(
                setup,
                &change.revision,
                json!({"kind":"pause","change":change}),
            )
            .await
        };
        if result.as_ref().is_err_and(|error| if waits { refused_for_good(error.status) } else { error.status != 503 }) {
            let revision = change.revision.clone();
            blocking(resident, move |vault| vault.drop_pending_pause(&revision)).await?;
        }
        result
    }

    pub(super) async fn decide_pause(
        &self,
        resident: &Arc<Resident>,
        from: &str,
        change: &PauseChange,
    ) -> Result<()> {
        let setup = self.current()
            .filter(|setup| setup.main_here && setup.id == change.setup)
            .ok_or_else(offline)?;
        self.capable_setup(&setup)?;
        self.catalogue_available(resident, &setup).await?;
        blocking(resident, |vault| vault.check_fleet_pausable()).await?;
        if from != change.sender || decode_exact::<16>(&change.revision).is_none() {
            return Err(invalid());
        }
        let mut catalogue = (*setup.catalogue()?).clone();
        if !change.target.valid(&catalogue) {
            return Err(invalid());
        }
        if change.accepted(&catalogue) {
            return Ok(());
        }
        if !change.fits(&catalogue) {
            return Err(conflict());
        }
        change.apply(&mut catalogue);
        self.save(&setup, from, &catalogue, [super::rows::target_row(&change.target.key()).to_owned()].into()).await?;
        resident.vault_changed();
        Ok(())
    }

    async fn await_pause(&self, change: &PauseChange) -> Result<()> {
        let mut changes = self.changes();
        tokio::time::timeout(WAIT, async {
            loop {
                let setup = self.current()
                    .filter(|s| s.id == change.setup)
                    .ok_or_else(offline)?;
                let catalogue = setup.catalogue()?;
                if change.accepted(&catalogue) {
                    return Ok(());
                }
                if !change.fits(&catalogue) {
                    return Err(conflict());
                }
                if !changes.changed().await {
                    return Err(offline());
                }
            }
        })
        .await
        .map_err(|_| offline())?
    }
}
