//! What a computer's agents asked the person most this week, as it tells your others: Settings ›
//! Permissions adds every computer's together.
use super::*;
use kuvo_store::asked::Asked;
use std::sync::Arc;

/// Whether a computer tells what was asked on it, and reads that of others.
pub const FEATURE: &str = "line.asked";

/// Never a whole command or address, only what a rule would name.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Week {
    #[serde(default)]
    pub asked: Vec<Asked>,
    /// Its counts can't be read there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unread: bool,
}

/// What was asked on another computer, as this one has it.
#[derive(Clone)]
pub struct Told {
    pub origin: Origin,
    /// None: not told yet, or its Kuvo is from before this was told (`older`).
    pub week: Option<Arc<Week>>,
    pub older: bool,
}

impl View {
    /// What was asked on each of your other computers, by name.
    pub fn asked(&self, now: Millis) -> Vec<Told> {
        self.roster.members_by_name().into_iter().map(|member| {
            let week = self.lists.get(&member.key).and_then(|copy| copy.value.asked.clone());
            Told {
                older: week.is_none() && self.lacks(&member.key, FEATURE),
                week,
                origin: Origin { computer: member.computer(), standing: self.standing(member.key, now), here: false, rental: self.wakes_by_itself(&member.key) },
            }
        }).collect()
    }
}
