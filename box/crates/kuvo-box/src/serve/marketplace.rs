//! Peer bridge for Marketplace routes inside `kuvo-box`: lists setup computers and forwards
//! shared mutations / agent queries to the setup primary or addressed peer.

use std::collections::HashMap;

use kuvo_peers::{directory::AgentKind, setup_lists::Reader};
use kuvo_services::marketplace::{
    bots::AgentBotRef,
    routes::{MarketplaceComputer, MarketplacePeers, PeerAct, PeerActFuture},
};
use kuvo_wire::keys::{decode_exact, encode};
use kuvo_work::queue::MarketplaceForward;
use serde_json::json;

pub struct PeerBridge {
    peers: Reader,
    forward: MarketplaceForward,
}

impl PeerBridge {
    pub fn new(peers: Reader, forward: MarketplaceForward) -> Self {
        Self { peers, forward }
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
            supports_skill_removal: true,
            supports_integrations: true,
            supports_fleet: true,
            supports_app_snapshot: true,
        }];
        for peer in &view.roster.members {
            let online = view.relay_connected && !view.standing(peer.key, now).away();
            list.push(MarketplaceComputer {
                key: encode(&peer.key),
                name: peer.name.clone(),
                here: false,
                available: online && view.advertises(&peer.key, "marketplace"),
                supports_skill_removal: view.advertises(&peer.key, "marketplace.skills.remove"),
                supports_integrations: view.advertises(&peer.key, "marketplace.integrations"),
                supports_fleet: view.advertises(&peer.key, "marketplace.sign-in-all"),
                supports_app_snapshot: view.advertises(&peer.key, "marketplace.app-snapshot"),
            });
        }
        list
    }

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
            self.forward.call(key, computer, act).await
        })
    }
}
