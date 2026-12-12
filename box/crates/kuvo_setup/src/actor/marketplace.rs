//! Setup-wide Marketplace installations (`SharedKind::MarketplaceInstallations`) read/save helper.

use serde_json::{Value, json};
use kuvo_wire::{documents::{self, Kind}, keys::encode};

use super::{Command, Owner, Response, SetupHandle};
use crate::{
    Error, Receipt, SharedKind,
    model::{Entry, Link, Role},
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
}

// Libraries up to this size were shared by released computers on every heartbeat.
pub(super) fn fits_legacy(entry: &Entry) -> bool {
    serde_json::to_vec(&entry.value).is_ok_and(|v| v.len() <= 110 * 1024)
        && !crate::marketplace_data::needs_large_skills(&entry.value)
}

impl Link {
    pub(super) fn marketplace_sequence(&self) -> u64 {
        self.shared.get(&SharedKind::MarketplaceInstallations).map_or(0, |entry| entry.sequence)
    }

    pub(super) fn marketplace_peer_sequence(&self, message: &Value) -> Option<u64> {
        let sequence = message["marketplaceSequence"].as_u64()?;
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

    // An automatic takeover can race a save or come from an older release.
    // A missing or older revision is never evidence that a skill was removed.
    pub(super) fn keep_newer_marketplace(&self, incoming: &mut crate::model::Shared) {
        let kind = SharedKind::MarketplaceInstallations;
        if let Some(previous) = self.shared.get(&kind)
            && incoming.get(&kind).is_none_or(|entry| entry.sequence < previous.sequence)
        {
            incoming.insert(kind, previous.clone());
        }
    }
}

pub(super) fn accepted(link: &Link) -> Option<MarketplaceSetup> {
    let setup = link.setup().ok()?;
    Some(MarketplaceSetup {
        main_here: setup.role == Role::Primary,
        primary: setup.position.primary.clone(),
        setup: setup.position.id.clone(),
        epoch: setup.position.epoch,
        sign: setup.sign.clone(),
        sequence: link.marketplace_sequence(),
        value: link.value(SharedKind::MarketplaceInstallations).cloned(),
    })
}

impl SetupHandle {
    pub fn marketplace_setup(&self) -> Option<MarketplaceSetup> {
        self.views.borrow().marketplace.clone()
    }

    pub async fn marketplace_snapshot(&self, after: Option<u64>) -> Result<Value, Error> {
        Ok(self.request_command(Command::MarketplaceSnapshot(after)).await?.value)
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
                let setup = self.marketplace_setup().filter(&valid).ok_or(Error::Conflict)?;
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
    /// Signed reply to a member's explicit Marketplace read: the usual full setup replication
    /// can be delayed or an unrelated shared value can be out of date.
    pub(super) fn marketplace_snapshot(&self, after: Option<u64>) -> Result<Response, Error> {
        self.can_write()?;
        let position = &self.link.setup()?.position;
        let Some(entry) = self.link.shared.get(&SharedKind::MarketplaceInstallations) else {
            return if after.unwrap_or(0) == 0 { Ok(Response::ok(Value::Null)) } else { Err(Error::Conflict) };
        };
        if after.is_some_and(|seq| seq > entry.sequence) { return Err(Error::Conflict); }
        if after == Some(entry.sequence) { return Ok(Response::ok(Value::Null)); }
        let snapshot = documents::sign(&self.own()?.seed, Kind::SetupShared, entry.sequence,
            crate::object(json!({"id": position.id, "epoch": position.epoch,
                "marketplaceSnapshot": entry.value})))?;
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
        crate::marketplace_data::parse_installations(Some(value)).map_err(|_| Error::Invalid("Marketplace snapshot"))?;
        if let Some(old) = self.link.shared.get(&SharedKind::MarketplaceInstallations) {
            if old.sequence > doc.n || (old.sequence == doc.n && old.value == *value) {
                return Ok(Response::ok(json!({})));
            }
            if old.sequence == doc.n { return Err(Error::Conflict); }
        }
        let mut next = self.link.clone();
        next.shared.insert(SharedKind::MarketplaceInstallations, Entry {
            sequence: doc.n, value: value.clone(), offline_edits: None,
        });
        next.check_capacity()?;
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
