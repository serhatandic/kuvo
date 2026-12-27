//! Another computer's archive list, a row for each conversation in it (`PeerCopies`): a change of it
//! saves the rows it changed.
use super::*;
use kuvo_store::peer_copies::{ARCHIVE as NAME, PeerCopies};

const GROUPS: &str = "groups";
const ROWS: &str = "rows";

/// COMPAT(2027-03-11): where 0.7.2 and the betas of 0.8.0 kept it, with its changes beside it.
const OLD: &str = "archives-v1.json";

pub(super) fn read<T: Said>(run: &Path, roster: &Roster) -> BTreeMap<ComputerKey, Arc<Copy<T>>> {
    let mut old = copy_changes::CopyChanges::default().read::<T>(run, roster, OLD);
    let mut copies = kept::<T>(run, roster);
    // (Taken in where there's none yet, or that version made a later one after an update went back.
    // One that can't be is shown all the same.)
    old.retain(|key, copy| copies.get(key).is_none_or(|kept| kept.at < copy.at));
    for (key, copy) in &old {
        let kept = PeerCopies::open(&copy_path(run, key, "")).map_err(io::Error::other)
            .and_then(|mut copies| copies.keep_later(NAME, &apart(copy.whole()?), copy.at).map_err(io::Error::other));
        if let Err(error) = kept { eprintln!("Couldn't take in what's archived on another computer yet: {error}"); }
    }
    copies.extend(old);
    copies
}

fn kept<T: Said>(run: &Path, roster: &Roster) -> BTreeMap<ComputerKey, Arc<Copy<T>>> {
    roster.members.iter().filter_map(|peer| {
        let kept = PeerCopies::kept(&copy_path(run, &peer.key, ""))?.read(NAME).ok()??;
        Some((peer.key, Arc::new(Copy::of(together(kept)?)?)))
    }).collect()
}

pub(super) fn keep<T: Said>(run: &Path, key: ComputerKey, copy: &Copy<T>) -> io::Result<()> {
    let mut copies = PeerCopies::open(&copy_path(run, &key, "")).map_err(io::Error::other)?;
    copies.keep(NAME, &apart(copy.whole()?), None).map_err(io::Error::other)
}

/// What a group's conversations go by: its ID, or its place where it has none of its own.
fn part(groups: &[Value], at: usize) -> String {
    let id = |group: &Value| group["id"].as_str().map(str::to_owned);
    let own = id(&groups[at]).filter(|own| !groups[..at].iter().any(|group| id(group).as_ref() == Some(own)));
    own.map_or_else(|| format!("{ROWS}.{at}"), |id| format!("{ROWS}/{id}"))
}

/// Each group's conversations as a list of their own beside the groups.
fn apart(mut copy: Map<String, Value>) -> Value {
    let Some(Value::Array(groups)) = copy.get_mut(GROUPS) else { return Value::Object(copy) };
    let parts: Vec<_> = (0..groups.len()).map(|at| part(groups, at)).collect();
    let lists: Vec<_> = groups.iter_mut().zip(parts).filter_map(|(group, part)| {
        Some((part, Value::Array(std::mem::take(group.get_mut(ROWS)?.as_array_mut()?))))
    }).collect();
    copy.extend(lists);
    Value::Object(copy)
}

fn together(copy: Value) -> Option<Map<String, Value>> {
    let Value::Object(mut copy) = copy else { return None };
    let Some(Value::Array(mut groups)) = copy.get_mut(GROUPS).map(Value::take) else { return Some(copy) };
    let parts: Vec<_> = (0..groups.len()).map(|at| part(&groups, at)).collect();
    for (group, part) in groups.iter_mut().zip(parts) {
        if let Some(rows) = copy.shift_remove(&part) { *group.get_mut(ROWS)? = rows; }
    }
    copy.insert(GROUPS.into(), Value::Array(groups));
    Some(copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_groups_conversations_are_rows_and_come_back_as_they_were() {
        let of = |value: Value| match value { Value::Object(copy) => copy, _ => unreachable!() };
        let copy = json!({
            "z": 1,
            "groups": [
                {"name": "A", "rows": [{"id": "ses_1"}, {"id": "ses_2"}], "id": "a", "more": true},
                {"name": "None", "id": "b"},
                {"name": "Twice", "id": "a", "rows": [{"id": "ses_3"}]},
                {"id": "c", "rows": []},
            ],
            "at": 5, "seen": 6,
        });
        let rows = apart(of(copy.clone()));
        assert_eq!(rows["rows/a"].as_array().unwrap().len(), 2);
        assert_eq!(rows["rows.2"], json!([{"id": "ses_3"}]));
        assert_eq!(Value::Object(together(rows).unwrap()).to_string(), copy.to_string(), "in its order");
    }
}
