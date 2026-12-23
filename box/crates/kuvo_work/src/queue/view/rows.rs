//! The list's rows while they're counted, narrowed and put in order: what that takes of each item,
//! read from the item itself. A full row (`summary`) is made only for the ones the view sends, so a
//! long queue costs little more than the page of it a client shows.

use super::{Cow, Item, Label, References, STATUSES, Seen, Value, array, json, nesting::Spot};

/// What a full row is made from.
pub(super) enum Full<'a> {
    Of(&'a Item),
    /// A row of an older computer's, as it last told it.
    Told(Value),
}

/// The computer a row of an older computer's is on, and the words its rows are sorted by.
pub(super) struct Computer {
    pub key: String,
    pub words: String,
}

pub(super) struct Row<'a> {
    pub id: Cow<'a, str>,
    /// As it's shown: an issue closed on GitHub is Done.
    pub status: Cow<'a, str>,
    /// Where its status comes among the statuses.
    pub place: usize,
    pub order: f64,
    pub updated: f64,
    /// When it was closed, else last changed.
    pub closed: f64,
    pub priority: Cow<'a, str>,
    /// Of the labels there are.
    pub labels: Vec<Cow<'a, str>>,
    pub source: Option<Cow<'a, str>>,
    pub parent: Option<Cow<'a, str>>,
    pub computer: Option<Computer>,
    pub full: Full<'a>,
}

/// An item's status, when it was closed and its source's kind, with what was read from GitHub.
pub(super) struct Standing<'a> {
    pub status: Cow<'a, str>,
    done_at: Option<f64>,
    source: Option<Cow<'a, str>>,
}

pub(super) fn standing<'a>(item: &'a Item, references: &References, seen: &Seen) -> Standing<'a> {
    let done_at = item.saved.get("doneAt").filter(|done| done.is_number());
    let Some(source) = item.source() else {
        return Standing { status: item.status.as_str().into(), done_at: done_at.and_then(Value::as_f64), source: None };
    };
    let mut row = json!({"status": item.status, "source": source});
    if let Some(done) = done_at {
        row["doneAt"] = done.clone();
    }
    seen.apply(references, &mut row);
    Standing {
        status: text(&row["status"]).into(),
        done_at: row["doneAt"].as_f64(),
        source: row["source"]["kind"].as_str().map(|kind| kind.to_owned().into()),
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn place(status: &str) -> usize {
    STATUSES.iter().position(|known| known.id == status).unwrap_or(99)
}

impl<'a> Row<'a> {
    pub fn of(item: &'a Item, parent: Option<&'a str>, labels: &[Label], references: &References, seen: &Seen) -> Self {
        let Standing { status, done_at, source } = standing(item, references, seen);
        Self {
            id: item.id.as_str().into(),
            place: place(&status),
            status,
            order: item.order,
            updated: item.updated.at,
            closed: done_at.unwrap_or(item.updated.at),
            priority: item.priority.as_str().into(),
            labels: item.labels.iter().filter(|id| labels.iter().any(|label| label.id == **id))
                .map(|id| id.as_str().into()).collect(),
            source,
            parent: parent.map(Into::into),
            computer: None,
            full: Full::Of(item),
        }
    }

    pub fn told(row: Value) -> Self {
        let status = text(&row["status"]);
        let updated = row["updated"]["at"].as_f64().unwrap_or_default();
        Row {
            id: text(&row["id"]).into(),
            place: place(&status),
            status: status.into(),
            order: row["order"].as_f64().unwrap_or_default(),
            updated,
            closed: row["doneAt"].as_f64().unwrap_or(updated),
            priority: text(&row["priority"]).into(),
            labels: array(row.get("labels")).iter().filter_map(Value::as_str).map(|id| id.to_owned().into()).collect(),
            source: row["source"]["kind"].as_str().map(|kind| kind.to_owned().into()),
            parent: row["parent"].as_str().map(|parent| parent.to_owned().into()),
            computer: row.get("computer").map(|computer| {
                let key = text(&computer["key"]);
                Computer { words: format!("{} {key}", computer["name"].as_str().unwrap_or_default()), key }
            }),
            full: Full::Told(row),
        }
    }

    pub fn spot(&self) -> Spot<'_> {
        Spot { id: &self.id, parent: self.parent.as_deref(), status: &self.status }
    }

    /// The owner it's filed under, its conversations and who it's for.
    pub fn whose(&self) -> (&str, &[Value], &Value) {
        match &self.full {
            Full::Of(item) => (&item.owner, &item.sessions, item.saved.get("assignee").unwrap_or(&Value::Null)),
            Full::Told(row) => (row["owner"].as_str().unwrap_or_default(), array(row.get("sessions")), &row["assignee"]),
        }
    }
}

/// The lists built of each queue folder, and the full rows made for them.
#[cfg(test)]
static MADE: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, (usize, usize)>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

#[cfg(test)]
pub(in crate::queue) fn made(store: &super::Store, lists: usize, rows: usize) -> (usize, usize) {
    let mut made = MADE.lock().unwrap();
    let made = made.entry(store.root.clone()).or_default();
    *made = (made.0 + lists, made.1 + rows);
    *made
}
