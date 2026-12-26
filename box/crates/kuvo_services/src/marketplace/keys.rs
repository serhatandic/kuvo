//! A custom integration can use one Vault value at an approved destination.
//! The signed installation carries a reference. The independent Vault copy
//! carries consent, so replacing the URL, header or installation cannot retarget it.
use super::*;
use crate::vault::{self, Kind, Secret, Vault};
use kuvo_setup::marketplace_data::VaultHeader;

pub(in crate::marketplace) fn approval(app: &InstalledApp) -> String {
    let key = app.vault_header.as_ref().expect("bound header");
    sha256_hex(
        crate::config::sorted_json(&json!([
            app.id,
            app.installation,
            app.url,
            key.header,
            key.bearer,
            app.headers
        ]))
        .as_bytes(),
    )
}

fn matches(item: &vault::Item, host: &str) -> bool {
    item.kind == Kind::Key
        && item.ssh_public_key.is_none()
        && !item.fields.iter().any(|f| f == "private_key")
        && item.fields.iter().any(|f| f == "value")
        && item.sites.iter().any(|site| site == host)
}

// Older keys kept just the host. Their approval already covers the full URL,
// including its port. Never use the old spelling for a new selection.
pub(in crate::marketplace) fn approved(item: &vault::Item, app: &InstalledApp) -> bool {
    item.integration_approvals.contains(&approval(app))
        && vault::site_of(&app.url).is_some_and(|site| {
            matches(item, &site)
                || site.split_once(':').is_some_and(|(host, _)| matches(item, host))
        })
}

pub(in crate::marketplace) fn read(
    v: &mut Vault,
    app: &InstalledApp,
    selected: Option<u64>,
) -> Result<(Secret, u64), vault::Error> {
    let missing =
        || vault::Error::refused(409, "Waiting for the current API key on this computer.");
    let key = app.vault_header.as_ref().ok_or_else(missing)?;
    let item = v.item(&key.item)?.ok_or_else(missing)?;
    let allowed = match selected {
        Some(at) => item.changed == at
            && vault::site_of(&app.url).is_some_and(|site| matches(&item, &site)),
        None => approved(&item, app),
    };
    if !allowed || v.paused_for(None, None)?.is_some()
        || v.item_paused(&item.id)?.is_some()
    {
        return Err(missing());
    }
    if v.grants()?.iter().any(|grant| grant.item == item.id) {
        return Err(vault::Error::refused(
            409,
            "Bots can read this key in commands. Paste a fresh key.",
        ));
    }
    let secret = v
        .values_for_use(&item)?
        .remove("value")
        .ok_or_else(missing)?;
    let secret = if key.bearer && secret.expose().starts_with("Bearer ") {
        Secret::new(secret.expose()[7..].to_owned())
    } else {
        secret
    };
    Ok((secret, item.changed))
}

impl MarketplaceService {
    pub(crate) fn label_key_uses(&self, items: &mut [Value]) {
        if !self.list_state().confirmed() {
            return;
        }
        let Ok(state) = self.read_state() else {
            return;
        };
        for item in items.iter_mut().filter(|i| i["integrationOnly"] == true) {
            let uses: Vec<_> = state
                .apps
                .iter()
                .filter(|a| {
                    a.vault_header
                        .as_ref()
                        .is_some_and(|h| item["id"] == h.item)
                })
                .map(|a| json!({"id":a.id,"title":a.title,"url":a.url}))
                .collect();
            item["integrations"] = json!(uses);
        }
    }

    pub(super) async fn suggest_key(&self, host: String) -> Option<Value> {
        let computer = self.computer_name.clone();
        self.connections
            .vault
            .with_vault(move |v| {
                if !v.made() || v.locked() {
                    return Ok(None);
                }
                let grants = v.grants()?;
                let Some(item) = v
                    .items()?
                    .into_iter()
                    .filter(|i| matches(i, &host))
                    .min_by_key(|i| grants.iter().any(|g| g.item == i.id))
                else {
                    return Ok(None);
                };
                let mut answer = json!({"id":item.id,"name":item.name,"changed":item.changed,
                "shared":grants.iter().any(|g| g.item == item.id)});
                if item.only_on_computer.is_some() {
                    answer["computer"] = json!(computer);
                }
                Ok(Some(answer))
            })
            .await
            .ok()
            .flatten()
    }

    pub(super) async fn bind_key(
        &self,
        request: &kuvo_server::DispatchRequest,
        app: &mut InstalledApp,
        key: &Value,
    ) -> Result<Value, (u16, Value)> {
        if let Some(peer) = self
            .peers
            .computers(&self.computer_name)
            .into_iter()
            .find(|p| !p.supports_vault_key)
        {
            return Err(no(
                409,
                &format!("Wait for Kuvo to update on {}.", peer.name),
            ));
        }
        let host =
            vault::site_of(&app.url).ok_or_else(|| no(400, "Enter a valid HTTPS address."))?;
        let header = opt(key, "header")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(VaultHeader::DEFAULT_HEADER);
        let bearer = key["bearer"].as_bool().unwrap_or(true);
        let item = opt(key, "item").map(str::to_owned);
        app.vault_header = Some(VaultHeader {
            item: item.clone().unwrap_or_else(|| "v_pending".into()),
            header: header.into(),
            bearer,
        });
        app.auth = "vault".into();
        app.installation = Some(random_uuid_v4());
        if !valid_installed_app(app) {
            return Err(no(
                400,
                "Check the API key header. Use a different name for each header.",
            ));
        }
        let vault = &self.connections.vault;
        let failed = |e: vault::Error| no(e.status, &e.message);
        let client = vault.settings_client(request).await.map_err(failed)?;
        let (secret, mut given) = if item.is_some() {
            let at = key["changed"]
                .as_u64()
                .ok_or_else(|| no(409, "Choose the key again."))?;
            let proposed = app.clone();
            let (secret, _) = vault
                .with_vault(move |v| read(v, &proposed, Some(at)))
                .await
                .map_err(failed)?;
            (secret, json!({"expectedChanged":at}))
        } else {
            let name = opt(key, "name").unwrap_or(&app.title).trim();
            let raw = str_at(key, "value").trim();
            // A key copied as "Bearer <key>" is the key, whatever header it goes in (a key has no
            // spaces).
            let value = raw.strip_prefix("Bearer ").unwrap_or(raw).trim();
            if name.is_empty()
                || value.is_empty()
                || name.contains(value)
                || serde_json::to_string(&app).map_or(true, |text| text.contains(value))
            {
                return Err(no(400, "Enter a key and give it a separate name."));
            }
            (
                Secret::new(value.to_owned()),
                json!({"kind":"key","name":name,"sites":[host]}),
            )
        };
        if secret.expose().contains("{file:") || secret.expose().contains("{env:") {
            return Err(no(400, "Paste the API key itself."));
        }
        self.connections
            .check_vault_key(app, secret.expose())
            .await
            .map_err(conn_pair)?;
        if !valid_installed_app(app) {
            return Err(no(
                400,
                "Check the API key header. Use a different name for each header.",
            ));
        }
        given["integrationApproval"] = json!(approval(app));
        if item.is_none() {
            given["values"] = json!({"value":secret.expose()});
        }
        let saved = vault
            .approve_integration(
                client,
                item,
                given.as_object_mut().map(std::mem::take).unwrap(),
            )
            .await
            .map_err(failed)?;
        app.vault_header.as_mut().unwrap().item = saved["item"]["id"]
            .as_str()
            .ok_or_else(|| no(503, "Check the Vault before trying again."))?
            .into();
        Ok(
            json!({"id":saved["item"]["id"],"name":saved["item"]["name"],"changed":saved["item"]["changed"],"shared":false}),
        )
    }
}
