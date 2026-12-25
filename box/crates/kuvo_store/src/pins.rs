//! The bots and group chats pinned on top of the sidebar, in their order (`box/pins.json`). They're
//! the same on every computer: `kuvo_setup::choices` keeps each apart, so two changed at once on two
//! computers both stay, and what was pinned while the main computer was away gets there later.
use std::{collections::BTreeMap, io, path::Path};

use serde_json::{Map, Value};

use crate::format::ObjectFormat;

pub const FILE: &str = "box/pins.json";
const FORMAT: ObjectFormat = ObjectFormat::additive("Pinned bots and group chats");

/// How many can be pinned: three rows of three.
pub const MOST: usize = 9;

/// Between two neighbours, so one is moved without saying anything of the others.
const STEP: i64 = 1 << 20;

/// Whether `id` is a bot's or a group chat's.
pub fn can_be_pinned(id: &str) -> bool {
    id.len() <= 100
        && ["bot_", "grp_", "group_chat_"].iter().any(|kind| {
            id.strip_prefix(kind).is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        })
}

/// `value` as a pin's place; `Some(None)` where it says that it isn't pinned.
pub fn place_of(value: &Value) -> Option<Option<i64>> {
    match value {
        Value::Bool(false) => Some(None),
        value => value.as_i64().map(Some),
    }
}

/// Nine are pinned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Full;

/// Who counts among the pinned now.
pub struct Now<'a> {
    /// Chief: pinned from the start, for as long as nobody pinned or unpinned anything.
    pub chief: Option<&'a str>,
    /// Whether it's still there. A deleted one takes no place, and has its own again once it's back.
    pub there: &'a dyn Fn(&str) -> bool,
}

/// Each one's place, or none for one that was unpinned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pins(BTreeMap<String, Option<i64>>);

impl Pins {
    /// Whether nobody has pinned or unpinned anything yet, on any computer this one heard of.
    pub fn untouched(&self) -> bool {
        self.0.is_empty()
    }

    /// Every pinned one in order, however many two computers came to together.
    fn all(&self, chief: Option<&str>) -> Vec<String> {
        if self.0.is_empty() {
            return chief.map(str::to_owned).into_iter().collect();
        }
        let mut all: Vec<_> = self.0.iter().filter_map(|(id, place)| Some(((*place)?, id))).collect();
        all.sort();
        all.into_iter().map(|(_, id)| id.clone()).collect()
    }

    /// The pinned ones as they show: those that are there, nine at most.
    pub fn order(&self, now: &Now<'_>) -> Vec<String> {
        self.all(now.chief).into_iter().filter(|id| (now.there)(id)).take(MOST).collect()
    }

    /// Chief's place is said once anything else is.
    fn say_chief(&mut self, chief: Option<&str>) {
        if self.0.is_empty() && let Some(chief) = chief {
            self.0.insert(chief.to_owned(), Some(0));
        }
    }

    /// Pins `id`, or moves it: in front of `before`, or last.
    pub fn pin(&mut self, id: &str, before: Option<&str>, now: &Now<'_>) -> Result<(), Full> {
        let mut shown = self.order(now);
        if !shown.iter().any(|pinned| pinned == id) && shown.len() >= MOST {
            return Err(Full);
        }
        if before == Some(id) {
            return Ok(());
        }
        self.say_chief(now.chief);
        let was = shown.iter().position(|pinned| pinned == id);
        if let Some(was) = was {
            shown.remove(was);
        }
        let at = before.and_then(|before| shown.iter().position(|pinned| pinned == before)).unwrap_or(shown.len());
        // (Put where it is already: nothing to say.)
        if was == Some(at) {
            return Ok(());
        }
        let place = |id: &String| self.0.get(id).copied().flatten().unwrap_or_default();
        let place = match (at.checked_sub(1).map(|left| place(&shown[left])), shown.get(at).map(place)) {
            (None, None) => Some(0),
            (Some(left), None) => left.checked_add(STEP),
            (None, Some(right)) => right.checked_sub(STEP),
            (Some(left), Some(right)) => (right.saturating_sub(left) > 1).then(|| left + (right - left) / 2),
        };
        if let Some(place) = place {
            self.0.insert(id.to_owned(), Some(place));
            return Ok(());
        }
        // No room between the two: all get places of their own again.
        let mut all = self.all(None);
        all.retain(|pinned| pinned != id);
        let at = shown.get(at).and_then(|right| all.iter().position(|pinned| pinned == right)).unwrap_or(all.len());
        all.insert(at, id.to_owned());
        for (nth, id) in (0i64..).zip(all) {
            self.0.insert(id, Some(nth * STEP));
        }
        Ok(())
    }

    pub fn unpin(&mut self, id: &str, now: &Now<'_>) {
        if !self.all(now.chief).iter().any(|pinned| pinned == id) {
            return;
        }
        self.say_chief(now.chief);
        self.0.insert(id.to_owned(), None);
    }

    /// What was `old` is `new` from now on, in the same place.
    pub fn renamed(&mut self, old: &str, new: &str) {
        if !self.0.contains_key(new) && let Some(place) = self.0.get(old).copied().flatten() {
            self.0.insert(new.to_owned(), Some(place));
            self.0.insert(old.to_owned(), None);
        }
    }

    /// Each as it goes to the other computers.
    pub fn said(&self) -> impl Iterator<Item = (&str, Value)> {
        self.0.iter().map(|(id, place)| (id.as_str(), place.map_or(Value::Bool(false), Value::from)))
    }

    /// Takes what another computer said of `id` over `was`. One changed here meanwhile stays.
    pub fn take(&mut self, id: &str, said: &Value, was: &Value) {
        let now = self.0.get(id).map(|place| place.map_or(Value::Bool(false), Value::from)).unwrap_or_default();
        if let Some(place) = place_of(said).filter(|_| &now == was) {
            self.0.insert(id.to_owned(), place);
        }
    }
}

fn read_fields(home: &Path) -> io::Result<Map<String, Value>> {
    FORMAT.read(&home.join(FILE)).map(|record| record.map(|record| record.fields).unwrap_or_default()).map_err(|error| io::Error::other(error.to_string()))
}

fn of(fields: &Map<String, Value>) -> io::Result<Pins> {
    let Some(pins) = fields.get("pins") else { return Ok(Pins::default()) };
    let pins = pins.as_object().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "The pins aren't an object"))?;
    // (What a newer Kuvo pins beside these stays in the file.)
    Ok(Pins(pins.iter().filter(|(id, _)| can_be_pinned(id)).filter_map(|(id, value)| Some((id.clone(), place_of(value)?))).collect()))
}

/// As kept here. One that can't be read is an error: it's never taken for nothing pinned.
pub fn read(home: &Path) -> io::Result<Pins> {
    of(&read_fields(home)?)
}

/// Changes what's kept, one at a time.
pub fn change<T>(home: &Path, change: impl FnOnce(&mut Pins) -> T) -> io::Result<T> {
    crate::files::create_private_dirs(&home.join("box"))?;
    let _lock = crate::locks::file_lock(&home.join("box/.pins.lock"))?;
    let mut fields = read_fields(home)?;
    let before = of(&fields)?;
    let mut pins = before.clone();
    let made = change(&mut pins);
    if pins != before {
        let kept = fields.entry("pins").or_insert_with(|| Value::Object(Map::new()));
        for (id, place) in pins.said() {
            kept[id] = place;
        }
        crate::files::write_atomic(&home.join(FILE), FORMAT.encode(fields).to_string().as_bytes())?;
    }
    Ok(made)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ALL: &dyn Fn(&str) -> bool = &|_| true;
    const NOW: Now<'static> = Now { chief: Some("bot_chief"), there: ALL };

    fn order(home: &Path) -> Vec<String> {
        read(home).unwrap().order(&NOW)
    }

    fn pin(home: &Path, id: &str, before: Option<&str>) {
        change(home, |pins| pins.pin(id, before, &NOW)).unwrap().unwrap();
    }

    #[test]
    fn chief_is_pinned_until_somebody_changes_the_pins_and_never_again_once_unpinned() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(order(home.path()), ["bot_chief"]);
        assert!(!home.path().join(FILE).exists(), "nothing is kept that nobody chose");
        pin(home.path(), "bot_mira", None);
        assert_eq!(order(home.path()), ["bot_chief", "bot_mira"]);
        change(home.path(), |pins| pins.unpin("bot_chief", &NOW)).unwrap();
        assert_eq!(order(home.path()), ["bot_mira"]);
        change(home.path(), |pins| pins.unpin("bot_mira", &NOW)).unwrap();
        assert_eq!(order(home.path()), Vec::<String>::new());

        let alone = tempfile::tempdir().unwrap();
        change(alone.path(), |pins| pins.unpin("bot_chief", &NOW)).unwrap();
        assert_eq!(order(alone.path()), Vec::<String>::new());
    }

    #[test]
    fn a_pin_goes_where_its_put_however_often_and_only_it_is_said() {
        let home = tempfile::tempdir().unwrap();
        for id in ["bot_a", "bot_b", "grp_c"] {
            pin(home.path(), id, None);
        }
        let before = read(home.path()).unwrap();
        pin(home.path(), "grp_c", Some("bot_a"));
        assert_eq!(order(home.path()), ["bot_chief", "grp_c", "bot_a", "bot_b"]);
        let after = read(home.path()).unwrap();
        let said = |pins: &Pins| pins.said().map(|(id, value)| (id.to_owned(), value)).collect::<BTreeMap<_, _>>();
        let (before, after) = (said(&before), said(&after));
        assert_eq!(after.iter().filter(|(id, value)| before.get(*id) != Some(*value)).map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["grp_c"]);
        // (Long after no room is left between two.)
        for nth in 0..60 {
            let (id, before) = if nth % 2 == 0 { ("bot_b", "bot_a") } else { ("grp_c", "bot_b") };
            pin(home.path(), id, Some(before));
            let order = order(home.path());
            assert_eq!(order.iter().position(|pinned| pinned == id).unwrap() + 1, order.iter().position(|pinned| pinned == before).unwrap(), "{order:?}");
            pin(home.path(), "bot_a", None);
            pin(home.path(), "bot_chief", Some(&order[1].clone()));
        }
        assert_eq!(order(home.path()).len(), 4);
    }

    #[test]
    fn nine_are_pinned_at_most_and_a_deleted_one_takes_no_place() {
        let home = tempfile::tempdir().unwrap();
        for nth in 1..MOST {
            pin(home.path(), &format!("bot_{nth}"), None);
        }
        assert_eq!(change(home.path(), |pins| pins.pin("bot_more", None, &NOW)).unwrap(), Err(Full));
        // (One that's pinned already still moves.)
        pin(home.path(), "bot_8", Some("bot_chief"));
        let deleted = |id: &str| id != "bot_3";
        let now = Now { chief: NOW.chief, there: &deleted };
        change(home.path(), |pins| pins.pin("bot_more", None, &now)).unwrap().unwrap();
        assert_eq!(read(home.path()).unwrap().order(&now), ["bot_8", "bot_chief", "bot_1", "bot_2", "bot_4", "bot_5", "bot_6", "bot_7", "bot_more"]);
    }

    #[test]
    fn what_a_newer_kuvo_pins_stays_and_an_unreadable_file_is_never_written_over() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let file = home.path().join(FILE);
        std::fs::write(&file, json!({ "formatVersion": 1, "kept": true, "pins": { "bot_a": 5, "folder_x": 3, "bot_b": "soon" } }).to_string()).unwrap();
        pin(home.path(), "bot_c", None);
        let kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!((&kept["kept"], &kept["pins"]["folder_x"], &kept["pins"]["bot_b"]), (&json!(true), &json!(3), &json!("soon")));
        assert_eq!(order(home.path()), ["bot_a", "bot_c"]);
        std::fs::write(&file, "{").unwrap();
        assert!(read(home.path()).is_err());
        assert!(change(home.path(), |pins| pins.pin("bot_c", None, &NOW)).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"{");
    }
}
