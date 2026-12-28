//! The stand-in's search beside its conversations (`kuvo/setup/find`, and what `kuvo/setup/search`
//! says of other computers), in a box's own shapes: at most 50, and how many there are.

use serde_json::{Value, json};

use super::StandIn;

const MOST: usize = 50;

#[derive(Default)]
pub struct Search {
    /// Computers that don't answer a search.
    pub(super) away: Vec<String>,
    pub(super) notes: Vec<String>,
    /// Computers that haven't read all their conversations yet.
    pub(super) incomplete: Vec<String>,
    /// Conversations can't be searched.
    pub(super) fails: bool,
    /// The Work Queue can't be searched.
    pub(super) names_fail: bool,
    /// The group chats can't be read.
    pub(super) chats_fail: bool,
    pub(super) chats_unreadable: bool,
    /// How often the Work Queue was asked for, and conversations.
    pub(super) asked: (usize, usize),
}

impl Search {
    pub(super) fn find(&self, asked: &str, ids: &[String], items: &[Value]) -> Value {
        let words = asked.to_lowercase();
        let has = |text: &Value| text.as_str().is_some_and(|text| text.to_lowercase().contains(&words));
        let item = |item: &Value| json!({ "id": item["id"], "number": item["number"], "title": item["title"] });
        if words.is_empty() {
            let waiting: Vec<Value> = items.iter().filter(|each| each["status"] == "needs-you").map(item).collect();
            let named = |id: &Value| id.as_str().is_some_and(|id| ids.iter().any(|each| each == id));
            let places: Vec<Value> = items.iter().filter(|each| named(&each["id"])).map(item).collect();
            return json!({ "itemsFound": waiting.len(), "items": waiting, "places": places });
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
        json!({ "itemsFound": found.len(), "items": found.into_iter().take(MOST).collect::<Vec<_>>() })
    }
}

impl StandIn {
    /// A session `bot` started, in project `project` (none: a chat), with `said` in it.
    pub fn add_bots_session(&self, id: &str, title: &str, bot: &str, project: Option<&str>, updated: f64, said: &str) {
        let mut state = self.state();
        let folder = project.map(|name| format!("{}/Projects/{name}", super::HOME));
        let mut facts = json!({ "kind": "chat", "directory": super::HOME, "title": title, "bot": bot, "created": updated, "updated": updated });
        if let Some(folder) = folder {
            (facts["kind"], facts["directory"], facts["project"]) = (json!("project"), json!(folder), json!(folder));
        }
        state.sessions.insert(id.to_owned(), facts);
        state.models.insert(id.to_owned(), json!({ "providerID": "openai", "id": "gpt-6", "variant": "medium" }));
        if !said.is_empty() {
            state.messages.insert(id.to_owned(), vec![super::user(&format!("msg_{id}"), updated, said)]);
        }
        state.list_changed();
    }

    pub fn remove_session(&self, id: &str) {
        let mut state = self.state();
        state.sessions.remove(id);
        state.messages.remove(id);
        state.list_changed();
    }

    /// How often the Work Queue was asked for since it started, and conversations.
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

    pub fn set_search_notes(&self, notes: &[&str]) {
        self.state().search.notes = notes.iter().map(|note| (*note).to_owned()).collect();
    }

    /// The computers still reading their conversations when they're searched.
    pub fn set_search_incomplete(&self, names: &[&str]) {
        self.state().search.incomplete = names.iter().map(|name| (*name).to_owned()).collect();
    }

    pub fn set_group_chats_fail(&self, fail: bool) {
        self.state().search.chats_fail = fail;
    }

    /// Its group chat, changed as `change` does.
    pub fn change_group_chat(&self, change: impl FnOnce(&mut serde_json::Value)) {
        self.state().live_group_chat.as_mut().map(change).expect("a group chat");
    }

    /// The group chats answered as only a newer app reads them.
    pub fn set_group_chats_unreadable(&self) {
        let mut state = self.state();
        state.newer = true;
        state.search.chats_unreadable = true;
    }

    pub fn set_names_fail(&self, fails: bool) {
        self.state().search.names_fail = fails;
    }

    pub fn set_search_fails(&self, fails: bool) {
        self.state().search.fails = fails;
    }
}
