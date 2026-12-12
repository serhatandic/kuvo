//! The setup's bell, as a box that keeps it serves it (`notices.retained`): its notices from every
//! computer (`kuvo/setup/notices/events`), each seen or dismissed by the setup; seen, dismissed
//! and Clear All asked by the merged rows' ids.

use std::collections::HashSet;

use serde_json::{Value, json};

#[derive(Default)]
pub struct Bell {
    /// Its notices, oldest first, each as the merged feed says it (with its `computer`); none:
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// a box from before it kept the bell.
    pub rows: Option<Vec<Value>>,
    pub seen: HashSet<String>,
    pub dismissed: HashSet<String>,
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// The bell's own rows as the box words them, newest first (`bell`); none: a box from before
    /// it listed them.
    pub said: Option<Vec<Value>>,
    /// Its Update All (`updateAll`), as the box words it; none where it offers none.
    pub update_all: Option<Value>,
}

fn id(row: &Value) -> &str {
    row["id"].as_str().unwrap_or_default()
}

fn in_bell(row: &Value) -> bool {
    row["notice"]["data"]["bell"] != json!("0")
}

/// What Clear All leaves, as the box keeps it: an ask until it's answered, an update still at work
/// until it ends.
fn stays(row: &Value) -> bool {
    let data = &row["notice"]["data"];
    data["request"].as_str().is_some_and(|id| !id.is_empty()) || data["updateState"] == "updating" || row["progress"]["state"] == "updating"
}

impl Bell {
    /// Whether Clear All leaves this row (a merged notice, or a row the box words, by its notice).
    fn stays(&self, row: &Value) -> bool {
        stays(row) || self.rows.iter().flatten().any(|notice| id(notice) == id(row) && stays(notice))
    }

    /// The bell as it is now: what's dismissed gone, what's seen marked so (and posted no more).
    pub fn frame(&self) -> Value {
        let notices: Vec<Value> = self
            .rows
            .iter()
            .flatten()
            .filter(|row| !self.dismissed.contains(id(row)))
            .map(|row| {
                let mut row = row.clone();
                if self.seen.contains(id(&row)) {
                    row["notice"]["data"]["seen"] = json!("1");
                    row["notice"]["data"]["system"] = json!("0");
                }
                row
            })
            .collect();
        let bell = notices.iter().filter(|row| in_bell(row)).count();
        let unseen = notices.iter().filter(|row| in_bell(row) && row["notice"]["data"]["seen"] != json!("1")).count();
        let mut frame = json!({
            "origins": [{ "computer": { "id": "here", "name": "This Mac" }, "telling": true, "away": false }],
            "notices": notices,
            "bellCount": bell,
            "unseenCount": unseen,
        });
        if let Some(said) = &self.said {
            let rows: Vec<Value> = said
                .iter()
                .filter(|row| !self.dismissed.contains(id(row)))
                .map(|row| {
                    let mut row = row.clone();
                    if self.seen.contains(id(&row)) {
                        row["seen"] = json!(true);
                    }
                    row
                })
                .collect();
            frame["bellCount"] = json!(rows.len());
            frame["unseenCount"] = json!(rows.iter().filter(|row| row["seen"] != json!(true)).count());
            frame["clearable"] = json!(rows.iter().filter(|row| !self.stays(row)).count());
            frame["bell"] = json!(rows);
            if let Some(all) = &self.update_all {
                frame["updateAll"] = all.clone();
            }
        }
        frame
    }

    /// Its answer to a POST of seen, dismiss or Clear All; none for another route.
    pub fn answer(&mut self, method: &str, route: &str, body: &Value) -> Option<(u16, Value)> {
        let ids = || body["ids"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>();
        match (method, route) {
            ("POST", "kuvo/setup/notices/seen") if self.rows.is_some() => self.seen.extend(ids()),
            ("POST", "kuvo/setup/notices/dismiss") if self.rows.is_some() => self.dismissed.extend(ids()),
            ("POST", "kuvo/setup/notices/clear") if self.rows.is_some() => {
                let all: Vec<String> = self.rows.iter().flatten().filter(|row| in_bell(row)).chain(self.said.iter().flatten()).filter(|row| !self.stays(row)).map(|row| id(row).to_owned()).collect();
                self.dismissed.extend(all);
            }
            _ => return None,
        }
        Some((200, json!({})))
    }
}
