//! The clock: the time zone a setup's bots' wake-ups and times of day go by, or the computer's own
//! clock where none is set.

use serde_json::{Value, json};

use super::{page as made, titled};

/// Every time zone offered, by its IANA name, one a line.
pub const ZONES: &str = include_str!("../../data/time-zones.txt");

/// The choice that's no time zone set: the computer's own clock.
pub const OWN_CLOCK: &str = "own-clock";

/// A time zone as a choice names it ("America › New York").
pub fn zone_title(zone: &str) -> String {
    zone.replace('_', " ").replace('/', " › ")
}

/// What the page is made from: the computer's name as a sentence says it, the zone in use (the one
/// set, else the computer's own), whether one is set, its offset now where it's known
/// ("GMT+3"), whether it came from another computer of the setup, and whether this computer
/// lacks its rules.
pub struct Clock<'a> {
    pub name: &'a str,
    pub zone: &'a str,
    pub set: bool,
    pub offset: Option<&'a str>,
    pub carried: bool,
    pub missing_rules: bool,
}

/// The page (its row's revision is the answerer's).
pub fn page(clock: &Clock) -> Value {
    let Clock { name, zone, set, offset, carried, missing_rules } = *clock;
    let mut choices: Vec<Value> = ZONES.lines().map(|id| json!({ "id": id, "title": zone_title(id) })).collect();
    if !set {
        choices.insert(0, json!({ "id": OWN_CLOCK, "title": format!("{name}’s clock ({})", zone_title(zone)) }));
    } else if !choices.iter().any(|choice| choice["id"] == zone) {
        choices.insert(0, json!({ "id": zone, "title": zone_title(zone) }));
    }
    let line = match (set, offset) {
        (true, _) if missing_rules => format!("{name} has no rules for this time zone, so its wake-ups go by UTC. Install its time zone data (tzdata) to fix it."),
        (false, _) => format!("None set yet: {name} goes by its own clock."),
        (true, Some(offset)) if !carried => format!("Bots’ wake-ups and times of day go by it. It’s {offset} now."),
        (true, _) => "Bots’ wake-ups and times of day go by it.".to_owned(),
    };
    let mut row = json!({ "id": "time-zone", "title": "Time zone", "line": line, "kind": "choice", "value": if set { zone } else { OWN_CLOCK }, "choices": choices, "can": true });
    if set && missing_rules {
        row["tone"] = json!("warning");
    }
    made("clock", "Clock", vec![titled("clock", "Clock", vec![row])])
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::does("time-zone", None),
];
