//! The current main's signed, setup-wide vault catalogue. It contains item
//! metadata and grants, not values or the computers' vault keys.
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::watch;

use super::{Command, SetupHandle, View};
use crate::{
    Error, Receipt, SharedKind,
    model::{Link, Role},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultSetup {
    pub id: String,
    pub epoch: u64,
    pub primary: String,
    pub main_here: bool,
    pub sequence: u64,
    pub value: Option<Arc<Value>>,
}

pub(super) fn accepted(link: &Link) -> Option<VaultSetup> {
    let setup = link.setup().ok()?;
    Some(VaultSetup {
        id: setup.position.id.clone(),
        epoch: setup.position.epoch,
        primary: setup.position.primary.clone(),
        main_here: setup.role == Role::Primary,
        sequence: link
            .shared
            .get(&SharedKind::VaultCatalog)
            .map_or(0, |entry| entry.sequence),
        value: link.value(SharedKind::VaultCatalog).cloned().map(Arc::new),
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
    pub async fn save_vault_catalog(
        &self,
        expected: &VaultSetup,
        source: &str,
        value: Value,
    ) -> Result<Receipt, Error> {
        let response = self
            .request_command(Command::VaultCatalogSave {
                setup: expected.id.clone(),
                epoch: expected.epoch,
                primary: expected.primary.clone(),
                source: source.into(),
                expected: expected.sequence,
                value,
            })
            .await?;
        serde_json::from_value(response.value)
            .map_err(|_| Error::Invalid("vault catalogue receipt"))
    }
}
