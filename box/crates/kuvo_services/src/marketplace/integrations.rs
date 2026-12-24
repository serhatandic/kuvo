//! The machine-local integration rows. A setup-wide app is represented by its Marketplace
//! installation, never again by the MCP projection into each computer's settings.

use std::{collections::HashMap, time::Duration};

use serde_json::{Value, json};

use crate::{
    config::SettingsRead,
    integrations::upgrade::{integration_catalog, integrations_file_for},
};

use super::{
    connections::MARKETPLACE_SERVER_PREFIX,
    routes::{MarketplaceComputer, MarketplaceService, PeerAct},
};

/// Only the HTTP(S) origin is safe to show: even a URL path may contain a token.
pub(super) fn display_address(value: &str) -> Option<String> {
    let url = url::Url::parse(value).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

fn local_id(computer: &str, server: &str) -> String {
    format!("local:{computer}:{server}")
}

/// The row owns its computer-qualified ID, including if another machine (or the shared catalog)
/// uses the same server name. The receiver names the computer from its own setup roster.
pub(super) fn identify(row: &mut Value, computer: &MarketplaceComputer, server: &str) {
    row["id"] = json!(local_id(&computer.key, server));
    row["server"] = json!(server);
    row["computer"] = json!(computer.key);
    row["computerName"] = json!(computer.name);
}

impl MarketplaceService {
    pub(super) async fn local_integration_cards(&self) -> Vec<Value> {
        let Some(here) = self
            .peers
            .computers(&self.computer_name)
            .into_iter()
            .find(|c| c.here)
        else {
            return Vec::new();
        };
        let SettingsRead::Ok(settings) = self.config.read_settings() else {
            return Vec::new();
        };
        let Some(servers) = settings
            .get("mcp")
            .and_then(|m| m.get("servers"))
            .and_then(Value::as_object)
        else {
            return Vec::new();
        };
        // Managed integrations have their own routes. The projection and our browser are not
        // commands the user added, so never put them in this list or offer to remove them.
        let managed =
            integration_catalog(&integrations_file_for(&self.home, self.is_mac), self.is_mac);
        let mut entries = servers
            .iter()
            .filter(|(name, entry)| {
                ![kuvo_store::own_tools::SERVER, kuvo_store::own_tools::OLD_SERVER].contains(&name.as_str())
                    && !name.starts_with(MARKETPLACE_SERVER_PREFIX)
                    && !managed.iter().any(|i| i.id == **name)
                    && matches!(entry["type"].as_str(), Some("local" | "remote"))
            })
            .collect::<Vec<_>>();
        entries.sort_by(|(a, _), (b, _)| a.cmp(b));
        if entries.is_empty() {
            return Vec::new();
        }
        let engine = &self.skills.engine;
        let live = tokio::time::timeout(Duration::from_secs(5), async {
            let target = engine.target().await?;
            engine
                .call(&target, reqwest::Method::GET, "api/mcp", None)
                .await
        })
        .await
        .ok()
        .flatten();
        let live = live.as_ref().and_then(Value::as_array);
        let running = self
            .tool_relay
            .get()
            .map(|relay| relay.running_command_servers())
            .unwrap_or_default();
        entries
            .into_iter()
            .map(|(name, entry)| {
                let status = live
                    .and_then(|list| list.iter().find(|s| s["name"] == name.as_str()))
                    .and_then(|s| s["status"]["status"].as_str());
                let is_command = entry["type"] == "local";
                let (connection, words, tone) = if entry["disabled"] == true {
                    ("off", "Off", "quiet")
                } else if is_command && running.contains(name.as_str()) {
                    ("running", "Running", "good")
                } else {
                    match status {
                        Some("connected") if is_command => ("running", "Running", "good"),
                        Some("connected") => ("ready", "Connected", "good"),
                        Some("pending") => ("connecting", "Connecting…", "busy"),
                        Some("needs_auth" | "needs_client_registration") => {
                            ("sign-in", "Needs sign-in", "warning")
                        }
                        Some("failed") => ("failed", "Couldn’t connect", "failed"),
                        Some("disabled") => ("off", "Off", "quiet"),
                        _ => ("added", "Added", "quiet"),
                    }
                };
                // Command arguments, full URLs and headers may contain secrets. Only the origin
                // of a remote link is safe to send in the listing, including over peer mail.
                let mut row = json!({
                    "title": name, "category": "", "summary": "",
                    "kind": "local", "transport": if is_command { "local" } else { "remote" },
                    "origin": "custom", "installed": true, "added": true,
                    "connection": connection, "status": { "words": words, "tone": tone },
                    "actions": [{ "id": "remove", "title": "Remove", "style": "destructive", "confirm": {
                        "title": format!("Remove {name}?"), "body": format!("Agents on {} can’t reach it any more.", here.name), "button": "Remove" } }],
                });
                if !is_command && let Some(address) = entry["url"].as_str().and_then(display_address) {
                    row["address"] = json!(address);
                }
                identify(&mut row, &here, name);
                super::routes::switch::switch_of_server(&mut row);
                row
            })
            .collect()
    }

    pub(super) async fn integration_cards(&self) -> Vec<Value> { self.each_computers_own().await.0 }

    /// Every computer's own servers, and which of the shared services without a sign-in are off on
    /// the others (their names, by the service): both in the one answer they give.
    pub(super) async fn each_computers_own(&self) -> (Vec<Value>, HashMap<String, Vec<String>>) {
        let computers = self.peers.computers(&self.computer_name);
        let local = self.local_integration_cards();
        let remote = futures_util::future::join_all(
            computers
                .iter()
                .filter(|c| !c.here && c.available && c.supports_integrations)
                .map(|computer| async move {
                    // (The page never waits on another computer: one that's late shows its
                    // servers the next time it's read.)
                    let reply = tokio::time::timeout(
                        super::routes::PAGE_WAIT,
                        self.peers.forward(
                            &computer.key,
                            PeerAct {
                                method: "GET".into(),
                                item: "local-integrations".into(),
                                body: json!({}),
                            },
                        ),
                    )
                    .await;
                    // COMPAT(2027-03-11): Older boxes do not answer this peer request. Keep their shared apps and the other
                    // computers' results available rather than failing the Marketplace as a whole.
                    // Goes when all supported peers, clients and rollback releases use the replacement.
                    let Ok((200, value)) = reply else {
                        return (Vec::new(), Vec::new());
                    };
                    self.heard_with_its_own(computer, &value["off"]);
                    let off: Vec<(String, String)> = value["off"].as_array().into_iter().flatten().filter_map(Value::as_str)
                        .map(|id| (id.to_owned(), computer.name.clone())).collect();
                    let cards = value["items"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|row| {
                            let server = row["server"].as_str()?;
                            let mut row = row.clone();
                            identify(&mut row, computer, server);
                            Some(row)
                        })
                        .collect::<Vec<_>>();
                    (cards, off)
                }),
        );
        let (mut cards, others) = tokio::join!(local, remote);
        let mut off: HashMap<String, Vec<String>> = HashMap::new();
        for (theirs, theirs_off) in others {
            cards.extend(theirs);
            for (id, name) in theirs_off { off.entry(id).or_default().push(name); }
        }
        (cards, off)
    }
}
