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
    fn capable_pause(&self, setup: &VaultSetup) -> Result<()> {
        self.capable_setup(setup)?;
        let view = self.peers.view();
        if view
            .roster
            .members
            .iter()
            .any(|peer| view.lacks(&peer.key, PAUSE_FEATURE))
        {
            return Err(Error::refused(
                409,
                "Update the other computers before changing the setup-wide pause.",
            ));
        }
        Ok(())
    }

    pub async fn pause(
        &self,
        resident: &Arc<Resident>,
        target: PauseTarget,
        paused: bool,
        activity: Vec<Entry>,
    ) -> Result<()> {
        let _serial = self.serial.lock().await;
        let setup = self.setup.vault_setup().ok_or_else(offline)?;
        self.capable_pause(&setup)?;
        self.catalogue_available(resident, &setup).await?;
        let catalogue = Catalogue::of(&setup)?;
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
        self.submit_pause(resident, &setup, &pending).await?;
        self.await_pause(&pending.change).await?;
        blocking(resident, move |vault| vault.settle_pending_pause(&pending))
            .await
            .map_err(|_| accepted_pending())?;
        resident.vault_changed();
        Ok(())
    }

    pub(super) async fn submit_pause(
        &self,
        resident: &Arc<Resident>,
        setup: &VaultSetup,
        pending: &PendingPause,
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
        if result.as_ref().is_err_and(|error| error.status != 503) {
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
        let setup = self
            .setup
            .vault_setup()
            .filter(|setup| setup.main_here && setup.id == change.setup)
            .ok_or_else(offline)?;
        self.capable_pause(&setup)?;
        self.catalogue_available(resident, &setup).await?;
        blocking(resident, |vault| vault.check_fleet_health()).await?;
        if from != change.sender || decode_exact::<16>(&change.revision).is_none() {
            return Err(invalid());
        }
        let mut catalogue = Catalogue::of(&setup)?;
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
        self.save(&setup, from, &catalogue).await?;
        resident.vault_changed();
        Ok(())
    }

    async fn await_pause(&self, change: &PauseChange) -> Result<()> {
        let mut changes = self.setup.vault_catalog_changes();
        tokio::time::timeout(WAIT, async {
            loop {
                let setup = self
                    .setup
                    .vault_setup()
                    .filter(|s| s.id == change.setup)
                    .ok_or_else(offline)?;
                let catalogue = Catalogue::of(&setup)?;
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
