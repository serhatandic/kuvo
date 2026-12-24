//! The clock: the time zone a setup's bots' wake-ups and times of day go by, or the computer's own
//! clock where none is set.

use serde_json::{Value, json};

use super::{page as made, titled};

/// Every time zone offered, by its IANA name, one a line.
pub const ZONES: &str = include_str!("../../data/time-zones.txt");

/// The choice that's no time zone set: the computer's own clock.
pub const OWN_CLOCK: &str = "own-clock";

/// A time zone's city, as people name it ("New York").
fn city(zone: &str) -> String {
    zone.rsplit('/').next().unwrap_or(zone).replace('_', " ")
}

/// Every zone offered with its name, by name; one whose city another has too says where it is.
fn zones() -> Vec<(&'static str, String)> {
    let mut zones: Vec<(&str, String)> = ZONES.lines().map(|id| (id, city(id))).collect();
    zones.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(b.0)));
    let twice: Vec<bool> = (0..zones.len()).map(|ix| (ix > 0 && zones[ix - 1].1 == zones[ix].1) || zones.get(ix + 1).is_some_and(|next| next.1 == zones[ix].1)).collect();
    for ((id, name), twice) in zones.iter_mut().zip(twice) {
        if twice && let Some((place, _)) = id.rsplit_once('/') {
            *name = format!("{name}, {}", place.replace('_', " ").replace('/', ", "));
        }
    }
    zones
}

/// No zone chosen: the computer's own, as `computer` is named there ("Amsterdam, like This Mac").
pub fn own_title(zone: &str, computer: &str) -> String {
    format!("{}, like {computer}", city(zone))
}

/// What the page is made from: the computer's name, the zone in use (the one set, else the
/// computer's own), whether one is set, and whether this computer lacks its rules.
pub struct Clock<'a> {
    pub name: &'a str,
    pub zone: &'a str,
    pub set: bool,
    pub missing_rules: bool,
}

/// The page (its row's revision is the answerer's).
pub fn page(clock: &Clock) -> Value {
    let Clock { name, zone, set, missing_rules } = *clock;
    let mut choices: Vec<Value> = zones().into_iter().map(|(id, title)| json!({ "id": id, "title": title })).collect();
    if !set {
        choices.insert(0, json!({ "id": OWN_CLOCK, "title": own_title(zone, name) }));
    } else if !choices.iter().any(|choice| choice["id"] == zone) {
        choices.insert(0, json!({ "id": zone, "title": city(zone) }));
    }
    let line = if set && missing_rules {
        format!("{name} has no rules for this time zone, so its wake-ups go by UTC. Install its time zone data (tzdata) to fix it.")
    } else {
        "For bots’ schedules, on every computer.".to_owned()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zone_is_named_by_its_city_and_no_two_are_named_alike() {
        let zones = zones();
        let named = |id: &str| zones.iter().find(|zone| zone.0 == id).unwrap().1.clone();
        assert_eq!((named("America/New_York"), named("Europe/Amsterdam")), ("New York".into(), "Amsterdam".into()));
        let mut names: Vec<_> = zones.iter().map(|zone| &zone.1).collect();
        names.sort();
        names.dedup();
        assert_eq!((names.len(), zones.len()), (ZONES.lines().count(), ZONES.lines().count()));
    }

    #[test]
    fn the_computers_own_zone_is_offered_until_one_is_chosen() {
        let row = |set| page(&Clock { name: "This Mac", zone: "Europe/Amsterdam", set, missing_rules: false })["groups"][0]["rows"][0].clone();
        assert_eq!(row(false)["choices"][0], json!({ "id": OWN_CLOCK, "title": "Amsterdam, like This Mac" }));
        assert_eq!((row(true)["value"].clone(), row(true)["choices"].as_array().unwrap().iter().any(|choice| choice["id"] == OWN_CLOCK)), (json!("Europe/Amsterdam"), false));
    }
}
