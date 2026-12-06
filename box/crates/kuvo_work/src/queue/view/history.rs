//! An item's history in words (#5622): what happened to it and what was said of it, oldest first,
//! as a client lists it on the item's page. Each line says who did what ("You moved it from Todo to
//! Done"); each comment stands with its replies (a reply whose comment is gone stands as a
//! comment), by its id among the item's `notes`.

use super::{
    Label,
    status::{PRIORITIES, STATUSES},
};
use jiff::civil::Date;
use serde_json::{Value, json};

/// What names what an event touched: the queue's labels, the other items it knows of, and today
/// (for a due day's words).
pub(super) struct Names<'a> {
    pub labels: &'a [Label],
    /// Another item by its id: its `#n`, else its title.
    pub item: &'a dyn Fn(&str) -> Option<String>,
    pub today: Date,
}

fn who(by: &Value) -> String {
    if by["user"].as_bool() == Some(true) {
        return "You".into();
    }
    by["name"].as_str().map(str::trim).filter(|name| !name.is_empty()).unwrap_or("Someone").to_owned()
}

fn status(id: &str) -> String {
    STATUSES.iter().find(|status| status.id == id).map_or_else(|| id.to_owned(), |status| status.name.to_owned())
}

/// What a link's kind says, from the item's side.
fn relation(kind: &str) -> &'static str {
    match kind {
        "related" => "related",
        "blocks" => "blocks",
        "blocked-by" => "blocked by",
        "duplicate-of" => "duplicate of",
        "duplicated-by" => "duplicated by",
        "sub-of" => "sub-item of",
        "parent-of" => "parent of",
        "mentions" => "mentions",
        "mentioned-in" => "mentioned in",
        _ => "linked to",
    }
}

/// A due day as the item's page says it: Today, Tomorrow, Yesterday, else its date (with its year
/// where it isn't this one's).
pub(super) fn due_words(due: &str, today: Date) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let Ok(day) = due.parse::<Date>() else { return due.to_owned() };
    match (day - today).get_days() {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        _ => {
            let month = MONTHS[(day.month() - 1) as usize];
            if day.year() == today.year() { format!("{month} {}", day.day()) } else { format!("{month} {}, {}", day.day(), day.year()) }
        }
    }
}

fn edit_words(field: &str, value: Option<&Value>, names: &Names<'_>) -> Option<String> {
    let unset = value.is_none_or(Value::is_null);
    Some(match field {
        "title" => "renamed it".into(),
        "body" => "changed the description".into(),
        "priority" if unset => "took its priority off".into(),
        "priority" => {
            let id = value?.as_str()?;
            let name = PRIORITIES.iter().find(|priority| priority.id == id).map_or(id, |priority| priority.name);
            format!("set priority to {name}")
        }
        "labels" if unset => "took its labels off".into(),
        "labels" => {
            let label = |id: &str| names.labels.iter().find(|label| label.id == id).map_or_else(|| id.to_owned(), |label| label.name.clone());
            let named: Vec<String> = value?.as_array()?.iter().filter_map(Value::as_str).map(label).collect();
            format!("set labels to {}", named.join(", "))
        }
        "assignee" if unset => "unassigned it".into(),
        "assignee" => {
            let value = value?;
            format!("assigned it to {}", value["name"].as_str().filter(|name| !name.is_empty()).or(value["id"].as_str())?)
        }
        "due" if unset => "took its due day off".into(),
        "due" => format!("set the due day to {}", due_words(value?.as_str()?, names.today)),
        "sessions" | "progress" => return None,
        other => format!("changed its {other}"),
    })
}

/// An event in words, as the box names what it changed; none for one that says nothing.
fn event_words(event: &Value, names: &Names<'_>) -> Option<String> {
    let text = |key: &str| event[key].as_str();
    let other = || text("item").map(|id| (names.item)(id).unwrap_or_else(|| "an item".into()));
    let said = match text("kind")? {
        "moved" if text("from") == text("to") => return None,
        "moved" => format!("moved it from {} to {}", status(text("from").unwrap_or_default()), status(text("to").unwrap_or_default())),
        "done" => "marked it Done".into(),
        "edited" => {
            let parts: Vec<String> = event["fields"].as_array().into_iter().flatten().filter_map(Value::as_str)
                .filter_map(|field| edit_words(field, event["values"].get(field), names)).collect();
            if parts.is_empty() {
                return None;
            }
            parts.join(", ")
        }
        "related" => {
            let other = other()?;
            match text("relation") {
                Some("parent-of") => format!("added {other} as a sub-item"),
                Some("sub-of") => format!("made it a sub-item of {other}"),
                Some(kind) => format!("linked {other} ({})", relation(kind)),
                None => format!("linked {other}"),
            }
        }
        "unrelated" => format!("took the link to {} off", other()?),
        "started" => "started working on it".into(),
        "stopped" => "stopped working on it".into(),
        "linked" => "linked a session to it".into(),
        "handed" => "handed it on".into(),
        "deleted" => "deleted it".into(),
        "note-edited" => "edited a comment".into(),
        "note-deleted" => "deleted a comment".into(),
        "restored" => "brought it back".into(),
        other => other.replace('-', " "),
    };
    Some(format!("{} {said}", who(&event["by"])))
}

/// The item's activity, oldest first: `{at, words}` for what happened, `{at, note, replies}` for a
/// comment and its replies, by their ids in `notes` (a note without one is left out).
pub(super) fn activity(row: &Value, names: &Names<'_>) -> Vec<Value> {
    let mut entries: Vec<(f64, Value)> = Vec::new();
    let created = row["created"]["at"].as_f64().unwrap_or_default();
    if created > 0.0 {
        entries.push((created, json!({"at": created, "words": format!("{} created it", who(&row["created"]["by"]))})));
    }
    for event in row["events"].as_array().into_iter().flatten() {
        if let Some(words) = event_words(event, names) {
            let at = event["at"].as_f64().unwrap_or_default();
            entries.push((at, json!({"at": at, "words": words})));
        }
    }
    let notes = row["notes"].as_array().map(Vec::as_slice).unwrap_or_default();
    let comment = |note: &Value| note["replyTo"].is_null() || note.get("replyTo").is_none();
    let answers = |note: &Value| note["replyTo"].as_f64().is_some_and(|at| notes.iter().any(|each| each["at"].as_f64() == Some(at) && comment(each)));
    for note in notes.iter().filter(|note| !answers(note)) {
        let Some(id) = note["id"].as_str() else { continue };
        let replies: Vec<&str> = notes.iter()
            .filter(|reply| comment(note) && reply["replyTo"].as_f64().is_some() && reply["replyTo"].as_f64() == note["at"].as_f64())
            .filter_map(|reply| reply["id"].as_str())
            .collect();
        let when = note["at"].as_f64().unwrap_or_default();
        entries.push((when, json!({"at": when, "note": id, "replies": replies})));
    }
    // (Stable: what happened at the same moment stays in the order it was kept.)
    entries.sort_by(|a, b| a.0.total_cmp(&b.0));
    entries.into_iter().map(|(_, entry)| entry).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names<'a>(labels: &'a [Label], item: &'a dyn Fn(&str) -> Option<String>) -> Names<'a> {
        Names { labels, item, today: "2026-12-06".parse().unwrap() }
    }

    #[test]
    fn a_history_is_said_in_words_with_its_comments_and_their_replies_in_order() {
        let labels = vec![Label { id: "lbl_a".into(), name: "Architecture".into(), color: "blue".into() }];
        let item = |id: &str| (id == "wqi_other").then(|| "#12".to_owned());
        let row = json!({
            "created": {"at": 1, "by": {"user": true}},
            "events": [
                {"at": 2, "by": {"session": "ses_1", "name": "Fixer"}, "kind": "moved", "from": "todo", "to": "in-progress"},
                {"at": 3, "by": {"user": true}, "kind": "moved", "from": "todo", "to": "todo"},
                {"at": 5, "by": {"user": true}, "kind": "edited", "fields": ["priority", "labels", "due", "progress"],
                 "values": {"priority": "high", "labels": ["lbl_a", "lbl_gone"], "due": "2026-12-07"}},
                {"at": 6, "by": {"user": true}, "kind": "related", "item": "wqi_other", "relation": "parent-of"},
                {"at": 7, "by": {}, "kind": "related", "item": "wqi_unknown", "relation": "blocks"},
                {"at": 8, "by": {"user": true}, "kind": "edited", "fields": ["sessions"]},
                {"at": 9, "by": {"user": true}, "kind": "some-new-thing"},
            ],
            "notes": [
                {"id": "n1", "at": 4, "by": {"user": true}, "text": "First"},
                {"id": "n2", "at": 4.5, "by": {"user": true}, "text": "A reply", "replyTo": 4},
                {"id": "n3", "at": 4.7, "by": {"user": true}, "text": "Its comment's gone", "replyTo": 3.9},
            ],
        });
        assert_eq!(activity(&row, &names(&labels, &item)), [
            json!({"at": 1.0, "words": "You created it"}),
            json!({"at": 2.0, "words": "Fixer moved it from Todo to In progress"}),
            json!({"at": 4.0, "note": "n1", "replies": ["n2"]}),
            json!({"at": 4.7, "note": "n3", "replies": []}),
            json!({"at": 5.0, "words": "You set priority to High, set labels to Architecture, lbl_gone, set the due day to Tomorrow"}),
            json!({"at": 6.0, "words": "You added #12 as a sub-item"}),
            json!({"at": 7.0, "words": "Someone linked an item (blocks)"}),
            json!({"at": 9.0, "words": "You some new thing"}),
        ]);
    }

    #[test]
    fn a_due_day_is_said_as_the_page_says_it() {
        let today: Date = "2026-12-06".parse().unwrap();
        assert_eq!(due_words("2026-12-06", today), "Today");
        assert_eq!(due_words("2026-12-05", today), "Yesterday");
        assert_eq!(due_words("2026-12-20", today), "Dec 20");
        assert_eq!(due_words("2027-01-02", today), "Jan 2, 2027");
        assert_eq!(due_words("soon", today), "soon");
    }
}
