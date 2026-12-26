//! COMPAT(2027-03-26): the betas of 0.8.0 had the Vault's list in the setup document (`vaultCatalog` in
//! `shared` of `run/link.json`). The main moves it beside the document by itself, once every computer
//! reads it there and none may go back to an older Kuvo. Goes once no setup has it there any more:
//! without this its logins would be gone.
use super::current::Current;
use super::*;

/// The list as it was in the document.
pub const BEFORE: &str = "box/vault/list-in-document-v1.json";

impl Fleet {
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
