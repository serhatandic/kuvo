//! The order bots are listed in, the same on every computer: Chief, then the first made first,
//! wherever each lives. A bot keeps its place while it works and when it moves.
use serde_json::Value;

use super::elsewhere::Elsewhere;

#[derive(Default)]
pub(super) struct Order {
    /// Whether when the bot was made isn't known, when it was, and its id.
    rows: Vec<(bool, String, String)>,
}

impl Order {
    /// This computer's `bots`, as `kuvo/bots` says them.
    pub(super) fn here(bots: &Value) -> Self {
        let mut order = Self::default();
        for bot in bots.as_array().into_iter().flatten() {
            if let Some(id) = bot["id"].as_str() {
                order.add(id, bot["created"].as_str());
            }
        }
        order
    }

    /// The bots on the other computers. (One on an earlier Kuvo doesn't say when its were made:
    /// they come last.)
    pub(super) fn there(&mut self, elsewhere: &[Elsewhere]) {
        for bot in elsewhere {
            self.add(&bot.id, bot.activity.as_ref().and_then(|activity| activity.created.as_deref()));
        }
    }

    fn add(&mut self, id: &str, created: Option<&str>) {
        self.rows.push((created.is_none(), created.unwrap_or_default().to_owned(), id.to_owned()));
    }

    pub(super) fn ids(mut self, chief: Option<&str>) -> Vec<String> {
        self.rows.sort_by(|a, b| (Some(a.2.as_str()) != chief, a).cmp(&(Some(b.2.as_str()) != chief, b)));
        let mut seen = std::collections::BTreeSet::new();
        self.rows.into_iter().map(|(_, _, id)| id).filter(|id| seen.insert(id.clone())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_bot_keeps_its_place_on_whichever_computer_it_lives() {
        let bot = |id: &str, day: &str| json!({ "id": id, "created": format!("2026-10-{day}T09:00:00Z") });
        let ids = |here: Value, there: &[Value]| {
            let mut order = Order::here(&here);
            for bot in there {
                order.add(bot["id"].as_str().unwrap(), bot["created"].as_str());
            }
            order.ids(Some("bot_chief")).join(" ")
        };
        let (old, moves, new, chief) = (bot("bot_z", "01"), bot("bot_m", "02"), bot("bot_a", "03"), bot("bot_chief", "09"));
        let all = "bot_chief bot_z bot_m bot_a";
        assert_eq!(ids(json!([old, moves, chief]), &[new.clone()]), all);
        assert_eq!(ids(json!([old, chief]), &[new.clone(), moves.clone()]), all);
        // As both have it for a moment; and one an earlier Kuvo gives no time for comes last.
        assert_eq!(ids(json!([old, moves, chief]), &[moves.clone(), new.clone()]), all);
        assert_eq!(ids(json!([old, chief]), &[json!({ "id": "bot_0" }), new, moves]), format!("{all} bot_0"));
    }
}
