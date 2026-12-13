//! The setup's bell, as the box keeps and words it (`notices.retained`): its own rows (`bell`)
//! beside the notices told on every computer (`kuvo/setup/notices/events`), each seen or dismissed
//! by the setup; seen, dismissed and Clear All asked by the rows' ids.

use std::collections::HashSet;

use serde_json::{Value, json};

#[derive(Default)]
pub struct Bell {
    /// The notices told, oldest first, each as the merged feed says it (with its `computer`): a
    /// conversation's news (`data.bell: "0"`) among them.
    pub notices: Vec<Value>,
    /// The bell's own rows, newest first, each as the box words it.
    pub rows: Vec<Value>,
    pub seen: HashSet<String>,
    pub dismissed: HashSet<String>,
    /// Its Update All (`updateAll`), as the box words it; none where it offers none.
    pub update_all: Option<Value>,
}

fn id(row: &Value) -> &str {
    row["id"].as_str().unwrap_or_default()
}

/// A notice that asks something, which the box keeps until it's answered.
fn asks(notice: &Value) -> bool {
    notice["notice"]["data"]["request"].as_str().is_some_and(|id| !id.is_empty())
}

impl Bell {
    /// Whether this row asks something, by its notice: no one's Clear All or Open takes it away.
    fn asks(&self, of: &str) -> bool {
        self.notices.iter().any(|notice| id(notice) == of && asks(notice))
    }

    /// Whether Clear All leaves this row: an ask until it's answered, an update still at work until
    /// it ends.
    fn stays(&self, row: &Value) -> bool {
        row["progress"]["state"] == "updating" || self.asks(id(row))
    }

    /// The bell as it is now: what's dismissed gone, what's seen marked so (and posted no more).
    pub fn frame(&self) -> Value {
        let kept = |row: &&Value| !self.dismissed.contains(id(row));
        let notices: Vec<Value> = self
            .notices
            .iter()
            .filter(kept)
            .map(|notice| {
                let mut notice = notice.clone();
                if notice["away"].is_null() {
                    notice["away"] = json!(false);
                }
                if self.seen.contains(id(&notice)) {
                    notice["notice"]["data"]["seen"] = json!("1");
                    notice["notice"]["data"]["system"] = json!("0");
                }
                notice
            })
            .collect();
        let rows: Vec<Value> = self
            .rows
            .iter()
            .filter(kept)
            .map(|row| {
                let mut row = row.clone();
                if self.seen.contains(id(&row)) {
                    row["seen"] = json!(true);
                }
                row
            })
            .collect();
        let mut frame = json!({
            "origins": [{ "computer": { "id": "here", "name": "This Mac" }, "telling": true, "away": false }],
            "notices": notices,
            "bellCount": rows.len(),
            "unseenCount": rows.iter().filter(|row| row["seen"] != json!(true)).count(),
            "clearable": rows.iter().filter(|row| !self.stays(row)).count(),
            "bell": rows,
        });
        if let Some(all) = &self.update_all {
            frame["updateAll"] = all.clone();
        }
        frame
    }

    /// Its answer to a POST of seen, dismiss or Clear All; none for another route.
    pub fn answer(&mut self, method: &str, route: &str, body: &Value) -> Option<(u16, Value)> {
        let ids = || body["ids"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>();
        match (method, route) {
            ("POST", "kuvo/setup/notices/seen") => self.seen.extend(ids()),
            ("POST", "kuvo/setup/notices/dismiss") => {
                let over: Vec<String> = ids().into_iter().filter(|id| !self.asks(id)).collect();
                self.dismissed.extend(over);
            }
            ("POST", "kuvo/setup/notices/clear") => {
                let all: Vec<String> = self.rows.iter().filter(|row| !self.stays(row)).map(|row| id(row).to_owned()).collect();
                self.dismissed.extend(all);
            }
            _ => return None,
        }
        Some((200, json!({})))
    }
}
