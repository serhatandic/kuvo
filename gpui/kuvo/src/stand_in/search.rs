//! The stand-in's search beside its own sessions (`kuvo/setup/find`, and what `kuvo/setup/search`
//! says of other computers), in a box's own shapes: at most 50 of each, and how many there are.

use serde_json::{Value, json};

use super::StandIn;

const MOST: usize = 50;

#[derive(Default)]
pub struct Search {
    /// Sessions its list leaves out, as rows (bots started them), each with something said in it.
    unlisted: Vec<(Value, String)>,
    /// Computers that don't answer a search.
    pub(super) away: Vec<String>,
    /// Conversations can't be searched.
    pub(super) fails: bool,
    /// How often names were asked for, and conversations.
    pub(super) asked: (usize, usize),
}

impl Search {
    /// The unlisted conversations with `wanted` (lowercase) in them, each with when it changed.
    pub(super) fn said(&self, wanted: &str) -> Vec<(f64, Value)> {
        self.unlisted
            .iter()
            .filter(|(_, said)| said.to_lowercase().contains(wanted))
            .map(|(row, said)| (row["updated"].as_f64().unwrap_or_default(), json!({ "session": row["id"], "snippet": super::snippet(said, wanted), "info": { "id": row["id"] }, "row": row })))
            .collect()
    }

    pub(super) fn find(&self, asked: &str, ids: &[String], items: &[Value]) -> Value {
        let words = asked.to_lowercase();
        let has = |text: &Value| text.as_str().is_some_and(|text| text.to_lowercase().contains(&words));
        let item = |item: &Value| json!({ "id": item["id"], "number": item["number"], "title": item["title"] });
        if words.is_empty() {
            let waiting: Vec<Value> = items.iter().filter(|each| each["status"] == "needs-you").map(item).collect();
            let named = |id: &Value| id.as_str().is_some_and(|id| ids.iter().any(|each| each == id));
            let sessions: Vec<&Value> = self.unlisted.iter().map(|(row, _)| row).filter(|row| named(&row["id"])).collect();
            let places = json!({ "sessions": sessions, "items": items.iter().filter(|each| named(&each["id"])).map(item).collect::<Vec<_>>() });
            return json!({ "sessions": [], "sessionsFound": 0, "itemsFound": waiting.len(), "items": waiting, "places": places });
        }
        let digits = words.trim_start_matches('#');
        let numbered = |each: &&Value| !digits.is_empty() && each["number"].to_string().starts_with(digits);
        let mut found: Vec<Value> = items.iter().filter(numbered).map(item).collect();
        if !words.starts_with('#') {
            found.extend(items.iter().filter(|each| !numbered(each) && has(&each["title"])).map(item));
            found.extend(items.iter().filter(|each| !numbered(each) && !has(&each["title"]) && has(&each["body"])).map(|each| {
                let mut row = item(each);
                row["line"] = json!(super::snippet(each["body"].as_str().unwrap_or_default(), &words));
                row
            }));
        }
        let sessions: Vec<&Value> = self.unlisted.iter().map(|(row, _)| row).filter(|row| has(&row["title"]) || has(&row["project"])).collect();
        json!({
            "sessionsFound": sessions.len(), "sessions": sessions.into_iter().take(MOST).collect::<Vec<_>>(),
            "itemsFound": found.len(), "items": found.into_iter().take(MOST).collect::<Vec<_>>(),
        })
    }
}

impl StandIn {
    /// A session `bot` started, which the client's own list doesn't have, with `said` in it.
    pub fn add_unlisted_session(&self, id: &str, title: &str, bot: &str, project: Option<&str>, updated: f64, said: &str) {
        let mut row = json!({ "id": id, "kind": if project.is_some() { "project" } else { "chat" }, "title": title, "bot": bot, "updated": updated });
        if let Some(project) = project {
            row["project"] = json!(project);
        }
        let mut state = self.state();
        state.models.insert(id.to_owned(), json!({ "providerID": "openai", "id": "gpt-6", "variant": "medium" }));
        state.search.unlisted.push((row, said.to_owned()));
    }

    pub fn remove_unlisted_session(&self, id: &str) {
        self.state().search.unlisted.retain(|(row, _)| row["id"] != id);
    }

    /// How often names were asked for since it started, and conversations.
    pub fn searched(&self) -> (usize, usize) {
        self.state().search.asked
    }

    pub fn rename_bot(&self, id: &str, name: &str) {
        self.state().bots.change_rows(|bots| bots.iter_mut().filter(|bot| bot["id"] == id).for_each(|bot| bot["name"] = json!(name)));
    }

    pub fn remove_bot(&self, id: &str) {
        self.state().bots.change_rows(|bots| bots.retain(|bot| bot["id"] != id));
    }

    /// The computers that don't answer when conversations are searched.
    pub fn set_search_away(&self, names: &[&str]) {
        self.state().search.away = names.iter().map(|name| (*name).to_owned()).collect();
    }

    pub fn set_search_fails(&self, fails: bool) {
        self.state().search.fails = fails;
    }
}
