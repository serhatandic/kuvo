//! COMPAT(0.8.0 betas): their setups have the Vault's list in the setup document. The main moves it
//! beside the document once every computer reads it there and none may go back to an older Kuvo.
//! Goes once no computer has been a beta of 0.8.0. Left to move: a `vaultCatalog` in `shared` of
//! `run/link.json`.
use super::current::Current;
use super::*;

/// The list as it was in the document.
pub const BEFORE: &str = "box/vault/list-in-document-v1.json";

pub(super) const TAKEN_THERE: &str = "It’s in your setup’s Vault. This computer shows it once Kuvo updates, which it does by itself.";

impl Fleet {
    /// Whether that computer can't read the list this setup has, as far as is known.
    pub(super) fn reads_no_list(&self, setup: &Current, key: &ComputerKey) -> bool {
        setup.list.is_some() && !self.peers.view().advertises(key, LIST_FEATURE)
    }

    /// What a computer that can't read the list sent. It never sees that its change was taken, so it
    /// sends it on and on, and lets go of the password on any refusal: a new item is taken first and
    /// refused then (`TAKEN_THERE`). Anything else isn't answered, and it keeps it until it's updated.
    pub(super) async fn decide_unread(&self, resident: &Arc<Resident>, setup: &Current, from: &str, mut proposal: Proposal) -> Result<()> {
        let new = proposal.before.is_none() && proposal.migrated_from.is_none();
        let Some(item) = proposal.item.as_ref().filter(|item| new && item.only_on_computer.is_none()) else { return Err(offline()) };
        proposal.migrated_name = Some(item.name.clone());
        proposal.at = self.standing(setup)?;
        let catalogue = setup.catalogue()?;
        let Some(taken) = catalogue.item(&proposal.id).cloned() else {
            self.decide(resident, from, proposal).await?;
            return Err(Error::refused(409, TAKEN_THERE));
        };
        if taken.origin.as_deref() != Some(from) {
            return Err(offline());
        }
        // (Taken before, maybe by another main that went before anyone had its password.)
        if taken.revision.as_deref() == Some(&proposal.revision) {
            let (values, here) = (proposal.values.ok_or_else(invalid)?, self.here()?);
            let grants = catalogue.grants.iter().filter(|grant| grant.item == taken.id).cloned().collect();
            let installed = blocking(resident, move |vault| {
                if vault.item(&taken.id)?.is_some_and(|kept| kept.revision == taken.revision && kept.fleet_setup == taken.fleet_setup) {
                    return Ok(false);
                }
                vault.install_fleet_copy(taken, values, Some(grants), None, false, &here).map(|()| true)
            }).await?;
            if installed {
                resident.vault_changed();
            }
        }
        Err(Error::refused(409, TAKEN_THERE))
    }

    /// Moves the list, in one signed change: until that's signed nothing has happened. Whether it did.
    pub(super) async fn move_list(&self, resident: &Arc<Resident>, setup: &Current) -> Result<bool> {
        let Some(value) = setup.value.clone().filter(|_| setup.main_here && setup.list.is_none() && self.all_read_lists() && !self.peers.view().any_on_trial()) else {
            return Ok(false);
        };
        let catalogue = setup.catalogue()?;
        let (epoch, by, home) = (setup.term, setup.primary.clone(), self.home.clone());
        let made = self.on_list(move |list| {
            let bytes = serde_json::to_vec(&*value).map_err(|_| invalid())?;
            kuvo_store::files::write_secret(&home.join(BEFORE), &bytes).map_err(|error| Error::disk("Couldn't keep the vault's list as it was.", error))?;
            super::super::cut("list kept as it was")?;
            Ok((list.first(epoch, &by, &catalogue)?, false))
        }).await?;
        super::super::cut("list written")?;
        self.sign(setup, &setup.primary, made).await?;
        eprintln!("Vault: the setup's list is beside the setup document now.");
        resident.vault_changed();
        Ok(true)
    }
}
