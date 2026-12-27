//! What the setup's document signs of the Vault's list (`kuvo_store::vault_list`), which is beside it.
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::watch;

use super::{Command, SetupHandle, View};
use kuvo_wire::documents;
use crate::{
    Error, Receipt, SharedKind, checkpoint,
    model::{Link, Role},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultSetup {
    pub id: String,
    pub epoch: u64,
    /// The relay's number for this main's turn. Two computers that each took over without hearing of
    /// the other lead with the same `epoch`, never with the same term.
    pub term: u64,
    pub primary: String,
    pub main_here: bool,
    /// What the list comes to, and its sequence in the document.
    pub list: Option<(u64, Arc<Value>)>,
    /// The number of a list this main signed and doesn't know of, as another computer has it. Until
    /// it signed above that, it changes nothing.
    pub later: Option<(u64, u64)>,
    /// The setups this computer led alone before it joined another, each with its key there. Everything
    /// in their Vault was this computer's.
    pub led: Vec<(String, String)>,
}

/// The setups this computer led alone, oldest first, and the most kept.
pub(crate) const LED: &str = "setupsLedAlone";
const MOST_LED: usize = 8;

/// Keeps which setup this computer leads alone, as it's about to leave it for another. (One without a
/// Vault list has nothing to bring: it never takes the place of one that has.)
pub(crate) fn note_led(link: &mut Link) {
    let Ok(setup) = link.setup() else { return };
    if !link.shared.contains_key(&SharedKind::VaultList) || setup.role != Role::Primary || !link.member_list().is_ok_and(|members| members.boxes.len() == 1) {
        return;
    }
    let now = (setup.position.id.clone(), setup.position.primary.clone());
    let mut all = led(link);
    all.retain(|(id, _)| *id != now.0);
    all.push(now);
    let from = all.len().saturating_sub(MOST_LED);
    link.extra.insert(LED.into(), serde_json::json!(all[from..]));
}

fn led(link: &Link) -> Vec<(String, String)> {
    link.extra.get(LED).and_then(|led| serde_json::from_value(led.clone()).ok()).unwrap_or_default()
}

pub(crate) const LATER: &str = "vaultListLater";

/// A list's number as it's written.
pub(crate) fn number(at: &Value) -> Option<(u64, u64)> {
    Some((at[0].as_u64()?, at[1].as_u64()?))
}

pub(crate) fn later(link: &Link) -> Option<(u64, u64)> {
    number(link.extra.get(LATER)?)
}

pub(super) fn accepted(link: &Link) -> Option<VaultSetup> {
    let setup = link.setup().ok()?;
    Some(VaultSetup {
        id: setup.position.id.clone(),
        epoch: setup.position.epoch,
        term: link.leadership.get(&setup.position.epoch).and_then(|tip| checkpoint::certificate(&documents::verify(tip.clone()).ok()?).ok()).map_or(setup.position.epoch, |tip| tip.relay_term),
        primary: setup.position.primary.clone(),
        main_here: setup.role == Role::Primary,
        list: link.shared.get(&SharedKind::VaultList).map(|entry| (entry.sequence, Arc::new(entry.value.clone()))),
        later: later(link).filter(|_| setup.role == Role::Primary),
        led: led(link),
    })
}

pub struct VaultCatalogChanges {
    views: watch::Receiver<View>,
    last: Option<VaultSetup>,
}

impl VaultCatalogChanges {
    pub async fn changed(&mut self) -> bool {
        while self.views.changed().await.is_ok() {
            let now = self.views.borrow_and_update().vault_catalog.clone();
            if now != self.last {
                self.last = now;
                return true;
            }
        }
        false
    }
}

impl SetupHandle {
    pub fn vault_setup(&self) -> Option<VaultSetup> {
        self.views.borrow().vault_catalog.clone()
    }

    pub fn vault_catalog_changes(&self) -> VaultCatalogChanges {
        VaultCatalogChanges {
            views: self.views.clone(),
            last: self.vault_setup(),
        }
    }

    /// Fenced and durably signed by the setup's main, like the other shared
    /// values. The caller supplies the exact revision it used to decide.
    pub async fn save_vault_list(&self, expected: &VaultSetup, source: &str, value: Value) -> Result<Receipt, Error> {
        let response = self
            .request_command(Command::VaultSave {
                setup: expected.id.clone(),
                epoch: expected.epoch,
                primary: expected.primary.clone(),
                source: source.into(),
                expected: expected.list.as_ref().map_or(0, |list| list.0),
                value,
            })
            .await?;
        serde_json::from_value(response.value)
            .map_err(|_| Error::Invalid("vault list receipt"))
    }
}
