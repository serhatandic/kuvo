//! Peer bridge for Marketplace routes inside `kuvo-box`: lists setup computers and forwards
//! shared mutations / agent queries to the setup primary or addressed peer.

use std::{collections::HashMap, sync::Arc};

use kuvo_peers::{directory::AgentKind, memory_read::{self, Handle, Read, Kind}, setup_lists::Reader};
use kuvo_services::marketplace::{
    bots::AgentBotRef,
    routes::{MarketplaceComputer, MarketplacePeers, PeerAct, PeerActFuture, PeerChangeFuture, PeerChanges},
};
use kuvo_wire::keys::{decode_exact, encode};
use kuvo_work::queue::MarketplaceForward;
use serde_json::json;

pub struct PeerBridge {
    peers: Reader,
    forward: MarketplaceForward,
    memory: Handle,
    vault: Arc<kuvo_services::vault::Resident>,
}

impl PeerBridge {
    pub fn new(peers: Reader, forward: MarketplaceForward, memory: Handle, vault: Arc<kuvo_services::vault::Resident>) -> Self {
        Self { peers, forward, memory, vault }
    }
}

struct Changes(Reader);

impl PeerChanges for Changes {
    fn changed(&mut self) -> PeerChangeFuture<'_> {
        Box::pin(async move {
            if self.0.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        })
    }
}

impl MarketplacePeers for PeerBridge {
    fn computers(&self, here_name: &str) -> Vec<MarketplaceComputer> {
        let view = self.peers.view();
        let now = self.peers.now();
        let local = view.roster.local();
        let mut list = vec![MarketplaceComputer {
            key: local.id,
            name: if here_name.is_empty() { local.name } else { here_name.into() },
            here: true,
            available: true,
            present: true,
            standby: false,
            supports_skill_removal: true,
            supports_integrations: true, supports_vault_key: true,
            supports_fleet: true,
            supports_remote_sign_in: true,
            supports_app_snapshot: true,
            supports_token_copy: true,
            supports_switch: true,
        }];
        for peer in &view.roster.members {
            let online = view.relay_connected && !view.standing(peer.key, now).away();
            list.push(MarketplaceComputer {
                key: encode(&peer.key),
                name: peer.name.clone(),
                here: false,
                available: online && view.advertises(&peer.key, "marketplace"),
                present: online,
                standby: view.on_standby(&peer.key, now) && view.advertises(&peer.key, "marketplace"),
                supports_skill_removal: view.advertises(&peer.key, "marketplace.skills.remove"),
                supports_vault_key: view.advertises(&peer.key, "marketplace.vault-key"),
                supports_integrations: view.advertises(&peer.key, "marketplace.integrations"),
                supports_fleet: view.advertises(&peer.key, "marketplace.sign-in-all"),
                supports_remote_sign_in: view.advertises(&peer.key, "marketplace.remote-sign-in"),
                supports_app_snapshot: view.advertises(&peer.key, "marketplace.app-snapshot"),
                supports_token_copy: view.advertises(&peer.key, "marketplace.token-copies"),
                supports_switch: view.advertises(&peer.key, "marketplace.turn-off"),
            });
        }
        list
    }

    fn changes(&self) -> Box<dyn PeerChanges> { Box::new(Changes(self.peers.watch())) }

    fn peer_bots(&self) -> HashMap<String, Vec<AgentBotRef>> {
        let view = self.peers.view();
        let mut bots: HashMap<String, Vec<AgentBotRef>> = HashMap::new();
        for peer in &view.roster.members {
            let computer = encode(&peer.key);
            for bot in view.told_agents(&peer.key) {
                if let (AgentKind::Bot, Some(agent), Some(id)) =
                    (bot.kind, bot.marketplace_agent, bot.id)
                {
                    bots.entry(agent).or_default().push(AgentBotRef {
                        id,
                        name: bot.name,
                        computer: computer.clone(),
                    });
                }
            }
        }
        bots
    }

    fn send_token<'a>(&'a self, peer_key: &'a str, app: &'a str, name: &'a str, token: &'a str) -> PeerActFuture<'a> {
        Box::pin(async move {
            match self.vault.send_token(peer_key, app, name, token).await {
                Ok(()) => (200, json!({})),
                Err(error) => (error.status, json!({"message": error.message})),
            }
        })
    }

    fn forward<'a>(&'a self, peer_key: &'a str, act: PeerAct) -> PeerActFuture<'a> {
        Box::pin(async move {
            let view = self.peers.view();
            let Some(key) = decode_exact::<32>(peer_key) else {
                return (400, json!({"message":"Choose a computer in your setup."}));
            };
            let Some(peer) = view.roster.member(&key) else {
                return (409, json!({"message":"That computer is no longer in your setup."}));
            };
            let computer = json!({"key":peer_key,"name":peer.name,"kind":peer.kind});
            if memory_read::marketplace_sign_in_item(&act.item) {
                // The callback code exists only in the peer connection's encrypted memory lane.
                if act.method != "POST" || !view.advertises(&key, "marketplace.remote-sign-in") {
                    return (409, json!({"message":format!("You can sign in from here once Kuvo updates on {}.", peer.name)}));
                }
                return match self.memory.request(key, Read {
                    area: Some("marketplace".into()), item: act.item, kind: Kind::MarketplaceSignIn,
                    body: act.body.as_object().cloned(),
                }).await {
                    Ok(answer) => (answer.status, answer.value),
                    Err(memory_read::Error::Wake(error)) => (503, json!({"reason":"wakeFailed","message":error.to_string()})),
                    Err(_) => (503, json!({"message":format!("{} didn't answer the sign-in request. Try again.", peer.name)})),
                };
            }
            self.forward.call(key, computer, act).await
        })
    }
}
