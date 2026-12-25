//! What changed in a record, and nothing else of it: how a list's change goes to the computers that
//! have it as it was before. What it takes grows with the change, never with the record.
//!
//! A patch says what a value is now, from what it was:
//! - a text, a number, true, false or null: that. An object: a patch for each field that changed.
//! - a list, whose first word says how to read it:
//!   - `["=", value]`: that value (a list, or an object in place of something else)
//!   - `["-"]`: the field is gone
//!   - `["+", start, from, to, [new…]]`: a list, now `was[start..from]`, the new entries, `was[to..]`
//!   - `["@", at, [patch…]]`: a list with these patches on its entries from `at` on
//!   - `["~", from, to, new, …]`: a text, each time with `new` in place of its bytes `from..to`

use kuvo_store::diff::{OpKind, edits};
use serde_json::{Map, Value, json};

/// A text of which less than this would be left out goes whole: saying where costs as much.
const WORTH: usize = 24;
/// What two changed places of a text have between them is looked for in a longer change than this.
const APART: usize = 200;

/// Whether they're the same value, however a number is written.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b)),
        (Value::Object(a), Value::Object(b)) => a.len() == b.len() && a.iter().all(|(name, a)| b.get(name).is_some_and(|b| same(a, b))),
        _ => a == b,
    }
}

/// None: nothing changed.
pub fn between(was: &Value, now: &Value) -> Option<Value> {
    if same(was, now) {
        return None;
    }
    Some(match (was, now) {
        (Value::Object(was), Value::Object(now)) => fields(was, now).into(),
        (Value::Array(was), Value::Array(now)) => entries(was, now),
        (Value::String(was), Value::String(now)) => text(was, now),
        _ => whole(now),
    })
}

/// `now`, for one that has nothing it was before.
pub fn whole(now: &Value) -> Value {
    if now.is_object() || now.is_array() { json!(["=", now]) } else { now.clone() }
}

fn fields(was: &Map<String, Value>, now: &Map<String, Value>) -> Map<String, Value> {
    let changed = now.iter().filter_map(|(name, now)| {
        let patch = match was.get(name) {
            Some(was) => between(was, now)?,
            None => whole(now),
        };
        Some((name.clone(), patch))
    });
    let gone = was.keys().filter(|name| !now.contains_key(*name)).map(|name| (name.clone(), json!(["-"])));
    changed.chain(gone).collect()
}

/// How many of these begin the same.
fn alike<T>(mut pairs: impl Iterator<Item = (T, T)>, same: impl Fn(T, T) -> bool) -> usize {
    let mut count = 0;
    while pairs.next().is_some_and(|(a, b)| same(a, b)) {
        count += 1;
    }
    count
}

fn entries(was: &[Value], now: &[Value]) -> Value {
    // (A list that keeps only its newest entries drops its first as one is added.)
    let start = now.first().and_then(|first| was.iter().position(|entry| same(entry, first))).unwrap_or(0);
    let from = start + alike(was[start..].iter().zip(now), same);
    let begin = from - start;
    let end = alike(was[from..].iter().rev().zip(now[begin..].iter().rev()), same);
    let (to, new) = (was.len() - end, &now[begin..now.len() - end]);
    if start == 0 && to - from == new.len() {
        let patches: Vec<_> = was[from..to].iter().zip(new).map(|(was, now)| between(was, now).unwrap_or_else(|| json!({}))).collect();
        return json!(["@", from, patches]);
    }
    let added = json!(["+", start, from, to, new]);
    if begin + end == 0 && start == 0 { json!(["=", now]) } else { added }
}

fn text(was: &str, now: &str) -> Value {
    let mut places = Vec::new();
    let (from, to, new) = narrowed(was, now);
    let between = &was[from..to];
    if between.len() > APART && new.len() > APART {
        // More than one place in it may have changed: each goes by itself.
        let (mut at, mut start, mut words) = (from, from, String::new());
        let mut end = |start: &mut usize, at: usize, words: &mut String| {
            if *start < at || !words.is_empty() {
                let (a, b, new) = narrowed(&was[*start..at], words);
                places.push((*start + a, *start + b, new.to_owned()));
            }
            words.clear();
        };
        for edit in edits(&split(between), &split(new)) {
            match edit.kind {
                OpKind::Same => {
                    end(&mut start, at, &mut words);
                    at += edit.line.len();
                    start = at;
                }
                OpKind::Removed => at += edit.line.len(),
                OpKind::Added => words.push_str(edit.line),
            }
        }
        end(&mut start, at, &mut words);
    } else {
        places.push((from, to, new.to_owned()));
    }
    let said: usize = places.iter().map(|(_, _, new)| new.len() + WORTH).sum();
    if said >= now.len() {
        return now.into();
    }
    let mut patch = vec![json!("~")];
    for (from, to, new) in places {
        patch.extend([json!(from), json!(to), json!(new)]);
    }
    patch.into()
}

/// Its lines, each with how it ends.
fn split(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// Where `now` differs from `was`: the part of it that's replaced, and what's there now.
fn narrowed<'a>(was: &str, now: &'a str) -> (usize, usize, &'a str) {
    let mut from = alike(was.bytes().zip(now.bytes()), |a, b| a == b);
    while !(was.is_char_boundary(from) && now.is_char_boundary(from)) { from -= 1; }
    let mut end = alike(was[from..].bytes().rev().zip(now[from..].bytes().rev()), |a, b| a == b);
    while !(was.is_char_boundary(was.len() - end) && now.is_char_boundary(now.len() - end)) { end -= 1; }
    (from, was.len() - end, &now[from..now.len() - end])
}

/// None: it isn't a patch of `was`.
pub fn apply(was: Option<&Value>, patch: &Value) -> Option<Value> {
    match patch {
        Value::Object(changed) => {
            let mut now = was?.as_object()?.clone();
            for (name, patch) in changed {
                if patch.as_array().is_some_and(|patch| patch.first().is_some_and(|how| how == "-")) {
                    now.remove(name);
                } else {
                    let value = apply(now.get(name), patch)?;
                    now.insert(name.clone(), value);
                }
            }
            Some(now.into())
        }
        Value::Array(patch) => {
            let at = |index: usize| usize::try_from(patch.get(index)?.as_u64()?).ok();
            match patch.first()?.as_str()? {
                "=" => patch.get(1).cloned(),
                "+" => {
                    let was = was?.as_array()?;
                    let mut now = was.get(at(1)?..at(2)?)?.to_vec();
                    now.extend_from_slice(patch.get(4)?.as_array()?);
                    now.extend_from_slice(was.get(at(3)?..)?);
                    Some(now.into())
                }
                "@" => {
                    let mut now = was?.as_array()?.clone();
                    let first = at(1)?;
                    for (index, patch) in patch.get(2)?.as_array()?.iter().enumerate() {
                        let entry = now.get_mut(first.checked_add(index)?)?;
                        *entry = apply(Some(entry), patch)?;
                    }
                    Some(now.into())
                }
                "~" => {
                    let was = was?.as_str()?;
                    let (mut now, mut kept) = (String::new(), 0);
                    let places = &patch[1..];
                    if places.len() % 3 != 0 { return None; }
                    for index in (1..patch.len()).step_by(3) {
                        let (from, to) = (at(index)?, at(index + 1)?);
                        if to < from { return None; }
                        now.push_str(was.get(kept..from)?);
                        now.push_str(patch[index + 2].as_str()?);
                        kept = to;
                    }
                    now.push_str(was.get(kept..)?);
                    Some(now.into())
                }
                _ => None,
            }
        }
        said => Some(said.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The patch, once it's proven to make `now` of `was`, on its way through mail too.
    fn patch(was: &Value, now: &Value) -> Value {
        let patch = between(was, now).unwrap_or_else(|| json!({}));
        let sent: Value = serde_json::from_str(&patch.to_string()).unwrap();
        assert_eq!(apply(Some(was), &sent).as_ref(), Some(now), "{patch}");
        patch
    }

    #[test]
    fn a_change_is_said_by_the_fields_it_changed() {
        let was = json!({"title":"Sow","status":"todo","by":{"user":true},"due":5,"order":1});
        assert_eq!(between(&was, &json!({"order":1.0,"title":"Sow","status":"todo","by":{"user":true},"due":5})), None, "the same");
        assert_eq!(patch(&was, &json!({"title":"Sow","status":"done","by":{"name":"A","user":true},"order":null,"labels":["a"]})),
            json!({"status":"done","by":{"name":"A"},"order":null,"labels":["=",["a"]],"due":["-"]}));
        assert_eq!(patch(&json!({"a":[1],"b":{"c":1}}), &json!({"a":{"c":1},"b":[]})), json!({"a":["=",{"c":1}],"b":["=",[]]}));
        // An object that looks like nothing but fields is told from a patch of one.
        patch(&json!({"a":1}), &json!({"a":{"=":["-"]}}));
    }

    /// A list of fifty, full, that takes one more: the same few bytes as for a list of two.
    #[test]
    fn a_list_says_what_is_new_in_it() {
        let event = |n: usize| json!({"at":1_700_000_000_000u64 + n as u64,"kind":"moved"});
        let list = |range: std::ops::Range<usize>| Value::from(range.map(event).collect::<Vec<_>>());
        assert_eq!(patch(&list(0..50), &list(1..51)), json!(["+",1,50,50,[event(50)]]));
        assert_eq!(patch(&list(0..2), &list(0..3)), json!(["+",0,2,2,[event(2)]]));
        assert_eq!(patch(&json!([1,2,3,4]), &json!([1,4])), json!(["+",0,1,3,[]]));
        assert_eq!(patch(&json!([1,2]), &json!([])), json!(["=",[]]));
        let mut links = json!([{"session":"a","at":1},{"session":"b","at":2},{"session":"c","at":3}]);
        let was = links.clone();
        links[1]["onIt"] = true.into();
        assert_eq!(patch(&was, &links), json!(["@",1,[{"onIt":true}]]));
        for (was, now) in [(json!([1,1,2]), json!([1,2])), (json!([1,2,1,2]), json!([2,1,2,2])), (json!([]), json!([1])), (json!([[1],2]), json!([[1,2],2])),
            (json!([1,2,3]), json!([3,2,1])), (json!([1,2,3]), json!([2]))] {
            patch(&was, &now);
        }
    }

    #[test]
    fn a_long_text_says_each_place_that_changed_in_it() {
        let lines: Vec<_> = (0..200).map(|n| format!("Line {n}, with some words of its own.")).collect();
        let was = lines.join("\n");
        let one = was.replace("Line 90,", "Line ninety,");
        assert!(patch(&json!(was), &json!(one)).to_string().len() < 40);
        let two = one.replace("Line 10,", "Line ten,").replace("Line 180,", "Liné 180,");
        assert!(patch(&json!(was), &json!(two)).to_string().len() < 90);
        assert_eq!(patch(&json!("Sow"), &json!("Sown")), "Sown", "a short one goes whole");
        // Bytes that begin or end the same within a letter.
        patch(&json!(format!("{}é{}", "a".repeat(50), "b".repeat(50))), &json!(format!("{}è{}", "a".repeat(50), "b".repeat(50))));
        patch(&json!(format!("{}é", "aé".repeat(40))), &json!("aé".repeat(40)));
        patch(&json!(was), &json!(""));
        patch(&json!(was), &json!(lines[20..180].join("\n") + "\nMore."));
    }

    #[test]
    fn what_is_no_patch_of_it_is_refused() {
        for wrong in [json!([]), json!(["?"]), json!(["+",0,9,9,[]]), json!(["+",2,1,1,[]]), json!(["@",1,[1]]), json!(["@",u64::MAX,[1,1]]), json!(["~",0,1,"a"]), json!({"a":1})] {
            assert_eq!(apply(Some(&json!([1])), &wrong), None, "{wrong}");
        }
        for wrong in [json!(["~",0,9,"a"]), json!(["~",1,0,"a",0]), json!(["~",1,2,"a"]), json!(["~",2,0,"a",0,0,""])] {
            assert_eq!(apply(Some(&json!("é")), &wrong), None, "{wrong}");
        }
        assert_eq!(apply(None, &json!({"a":1})), None, "there's nothing it changes");
        assert_eq!(apply(None, &json!(["=",{"a":1}])), Some(json!({"a":1})));
    }
}
