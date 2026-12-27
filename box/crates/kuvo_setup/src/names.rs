//! The one name each computer of a setup goes by. What a person chose (`SetupNames`) stands before
//! what the computer brought (its roster entry), and no two go by the same one: the main computer
//! numbers a computer that comes with a name in use, and refuses to rename one to it.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use crate::{
    model::{Link, Membership, Peer, SharedKind},
    preferences::{short_name, truncate},
};

const MOST: usize = 100;

/// The names people chose, by computer.
pub(crate) fn chosen(link: &Link) -> Map<String, Value> {
    link.value(SharedKind::SetupNames).and_then(Value::as_object).cloned().unwrap_or_default()
}

/// What `peer` goes by.
pub(crate) fn of(names: &Map<String, Value>, peer: &Peer) -> String {
    given(names, &peer.key).unwrap_or(&peer.name).to_owned()
}

fn given<'a>(names: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    names.get(key).and_then(Value::as_str).filter(|name| !name.is_empty())
}

/// Two names people would read as one.
pub(crate) fn alike(name: &str) -> String {
    short_name(name, MOST).to_lowercase()
}

/// What to say where `name` can't be given to `key`: another computer goes by it once `given` is too.
pub(crate) fn in_use(link: &Link, key: &str, name: &str, given: &Map<String, Value>) -> Option<String> {
    let mut names = chosen(link);
    names.extend(given.clone());
    let other = link.member_list().ok()?.boxes.into_iter().find(|peer| peer.key != key && alike(&of(&names, peer)) == alike(name))?;
    Some(format!("Another of your computers is called {}. Choose another name.", of(&names, &other)))
}

/// Gives each computer whose name another has a number: "MacBook Pro 2", or the next one free. The
/// one that came later gets it, never the main computer; a name a person chose stays over one a
/// computer brought, and `joining`, which has only just come, takes nobody's. Whether any changed.
///
/// (The number is kept as the name it brought, not as one a person chose: a computer that's removed
/// and comes back has its own name again, if that's free by then.)
pub(crate) fn number_doubles(roster: &mut Membership, names: &mut Map<String, Value>, main: &str, joining: Option<&str>) -> bool {
    let called: Vec<String> = roster.boxes.iter().map(|peer| of(names, peer)).collect();
    let mut order: Vec<usize> = (0..called.len()).collect();
    order.sort_by_key(|&at| {
        let key = roster.boxes[at].key.as_str();
        (joining == Some(key), key != main, given(names, key).is_none())
    });
    let mut taken: BTreeSet<String> = called.iter().map(|name| alike(name)).collect();
    let mut seen = BTreeSet::new();
    let mut changed = false;
    for at in order {
        let name = &called[at];
        if name.is_empty() || seen.insert(alike(name)) {
            continue;
        }
        let free = (2..)
            .map(|n| format!("{} {n}", truncate(name.trim(), MOST - 4).trim_end()))
            .find(|name| !taken.contains(&alike(name)))
            .expect("a free name");
        taken.insert(alike(&free));
        let peer = &mut roster.boxes[at];
        names.shift_remove(&peer.key);
        peer.name = free;
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The names after, the first computer being the main one.
    fn after(brought: &[&str], chose: &[(usize, &str)], joining: Option<usize>) -> (Vec<String>, bool) {
        let boxes: Vec<_> = brought.iter().enumerate().map(|(n, name)| json!({"key": n.to_string(), "address": "", "kind": "mac", "name": name})).collect();
        let mut roster: Membership = serde_json::from_value(json!({"boxes": boxes})).unwrap();
        let mut names = chose.iter().map(|(n, name)| (n.to_string(), json!(name))).collect();
        let joining = joining.map(|n| n.to_string());
        let changed = number_doubles(&mut roster, &mut names, "0", joining.as_deref());
        // (Done once: a second look finds nothing to do.)
        assert!(!number_doubles(&mut roster, &mut names, "0", None));
        (roster.boxes.iter().map(|peer| of(&names, peer)).collect(), changed)
    }

    #[test]
    fn a_double_that_came_later_gets_the_next_free_number() {
        assert_eq!(after(&["Studio", "Lab"], &[], None), (vec!["Studio".into(), "Lab".into()], false));
        assert_eq!(after(&["MacBook Pro", " macbook pro "], &[], None).0, ["MacBook Pro", "macbook pro 2"]);
        assert_eq!(after(&["Studio", "Sandbox", "Sandbox 2", "Sandbox", "Sandbox"], &[], None).0, ["Studio", "Sandbox", "Sandbox 2", "Sandbox 3", "Sandbox 4"]);
        let long = "a".repeat(100);
        assert!(after(&[&long, &long], &[], None).0.iter().all(|name| name.len() <= 100));
    }

    #[test]
    fn the_main_computer_and_a_chosen_name_keep_theirs() {
        assert_eq!(after(&["Lab", "x"], &[(1, "Lab")], None).0, ["Lab", "Lab 2"]);
        assert_eq!(after(&["Studio", "Lab", "x"], &[(2, "Lab")], None).0, ["Studio", "Lab 2", "Lab"]);
        assert_eq!(after(&["Studio", "x", "y"], &[(1, "Lab"), (2, "Lab")], None).0, ["Studio", "Lab", "Lab 2"]);
        // One that comes back under a name chosen for it before takes it from nobody.
        assert_eq!(after(&["Studio", "Lab", "x"], &[(2, "Lab")], Some(2)).0, ["Studio", "Lab", "Lab 2"]);
    }
}
