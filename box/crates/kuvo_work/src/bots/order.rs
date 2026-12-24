//! The order bots are listed in, the same on every computer: Chief, then each computer's by its name,
//! the first made first. Nothing in it changes because a bot works.
use kuvo_peers::directory::Roster;
use serde_json::Value;

use super::elsewhere::Elsewhere;

pub(super) struct Order {
    /// The computer's name and key, when the bot was made, and its id.
    rows: Vec<(String, String, String, String)>,
}

impl Order {
    /// This computer's `bots`, as `kuvo/bots` says them.
    pub(super) fn here(bots: &Value, roster: &Roster) -> Self {
        let key = roster.here.map(|key| kuvo_wire::keys::encode(&key)).unwrap_or_default();
        let rows = bots.as_array().into_iter().flatten().filter_map(|bot| {
            let created = bot["created"].as_str().unwrap_or_default().to_owned();
            Some((roster.name.to_lowercase(), key.clone(), created, bot["id"].as_str()?.to_owned()))
        });
        Self { rows: rows.collect() }
    }

    /// The bots on the other computers. (One on an earlier Kuvo doesn't say when its were made.)
    pub(super) fn there(&mut self, elsewhere: &[Elsewhere]) {
        self.rows.extend(elsewhere.iter().map(|bot| {
            let created = bot.activity.as_ref().and_then(|activity| activity.created.clone()).unwrap_or_default();
            (bot.computer.to_lowercase(), bot.key.clone(), created, bot.id.clone())
        }));
    }

    pub(super) fn ids(mut self, chief: Option<&str>) -> Vec<String> {
        self.rows.sort_by(|a, b| (Some(a.3.as_str()) != chief, a).cmp(&(Some(b.3.as_str()) != chief, b)));
        let mut ids: Vec<String> = self.rows.into_iter().map(|(_, _, _, id)| id).collect();
        let mut seen = std::collections::BTreeSet::new();
        ids.retain(|id| seen.insert(id.clone()));
        ids
    }
}
