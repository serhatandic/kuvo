//! Searching a box's sessions, for the sidebar's search: by their names, as the lists name them,
//! as you type; and by what was said in them, which the box searches (`kuvo/search`, PROTOCOL.md).
//! What a client doesn't list itself (Work Queue items, the sessions bots started) the box finds by
//! name from its own copies (`kuvo/setup/find`): nothing goes to another computer for those.

use serde::Deserialize;

use crate::client::BoxClient;
use crate::error::Result;
use crate::sessions::{Listing, project_name};

/// The fewest characters the box's search of conversations is asked for (fewer find too much).
pub const SEARCHED_FROM: usize = 3;

/// A conversation whose words have the search: the words around where they were found, and the
/// subagent that said them, when it wasn't the conversation itself.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Found {
    pub session: String,
    pub snippet: String,
    pub computer: Option<crate::areas::SetupComputer>,
    #[serde(default, deserialize_with = "subagent_id")]
    pub subagent: Option<String>,
    /// Its row in the merged list, for one this client doesn't list itself (none from an older box).
    #[serde(default)]
    pub row: Option<Row>,
}

/// A session as a search shows it, whether or not this client lists it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Row {
    pub id: String,
    pub kind: crate::sessions::Kind,
    pub title: String,
    /// The name of its project.
    #[serde(default)]
    pub project: Option<String>,
    /// The bot that started it, or whose own conversation it is.
    #[serde(default)]
    pub bot: Option<String>,
    #[serde(default)]
    pub archived: bool,
    pub updated: f64,
    #[serde(default)]
    pub computer: Option<crate::areas::SetupComputer>,
}

/// A Work Queue item a search found; `line`, the words around those searched for, where they're
/// only in what it says.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Item {
    pub id: String,
    /// None: it has none yet.
    #[serde(default)]
    pub number: Option<u64>,
    pub title: String,
    #[serde(default)]
    pub line: Option<String>,
}

/// What the box finds by name in what this client doesn't list, and how many there are of each.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Named {
    pub sessions: Vec<Row>,
    pub sessions_found: usize,
    pub items: Vec<Item>,
    pub items_found: usize,
    /// What the ids asked about are; one not in here is gone.
    #[serde(default)]
    pub places: Option<Places>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Places {
    pub sessions: Vec<Row>,
    pub items: Vec<Item>,
}

/// The box's feature that [`BoxClient::find_named`] needs.
pub const NAMES: &str = "search.names";

fn subagent_id<'de, D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Option<String>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| value.get("id").and_then(|id| id.as_str()).map(str::to_owned)))
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchAnswer {
    pub results: Vec<Found>,
    #[serde(default)]
    pub away_computers: Vec<crate::areas::SetupComputer>,
    #[serde(default)]
    pub unavailable_computers: Vec<crate::areas::SetupComputer>,
}

impl BoxClient {
    /// Sessions whose conversation has `query`, the latest first (at most `limit`).
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Found>> {
        Ok(self.search_setup(query, limit)?.results)
    }

    /// What was found and which computers could not be searched. (`brief`: without the results' whole
    /// headers, which other computers then don't send either.)
    pub fn search_setup(&self, query: &str, limit: usize) -> Result<SearchAnswer> {
        self.setup_reader().get(&format!("kuvo/setup/search?q={}&limit={limit}&brief=1", crate::paths::query_value(query.trim())))
    }

    /// The Work Queue items and the sessions bots started that `query` names. Without a query: the
    /// items waiting for you, and what `ids` are. None: an older box, which can't be asked.
    pub fn find_named(&self, query: &str, ids: &[String]) -> Result<Option<Named>> {
        let reader = self.setup_reader();
        if !reader.has_feature(NAMES)? {
            return Ok(None);
        }
        let ids = ids.iter().map(|id| crate::paths::query_value(id)).collect::<Vec<_>>().join(",");
        reader.get(&format!("kuvo/setup/find?q={}&ids={ids}", crate::paths::query_value(query.trim()))).map(Some)
    }
}

impl Listing {
    /// The sessions the lists show (a project's or a chat, archived too) whose title or project's
    /// name has `query` (any case), newest first, as the Mac's sidebar finds them by name.
    pub fn named(&self, query: &str) -> Vec<String> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let mut found: Vec<(&String, f64)> = self
            .sessions()
            .iter()
            .filter(|(_, facts)| facts.kind.is_project() || facts.kind.is_chat())
            .filter(|(_, facts)| {
                let title = facts.shown_title();
                let project = facts.project.as_deref().map(|project| project_name(project, self.projects())).unwrap_or_default();
                title.to_lowercase().contains(&query) || project.to_lowercase().contains(&query)
            })
            .map(|(id, facts)| (id, facts.updated))
            .collect();
        found.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        found.into_iter().map(|(id, _)| id.clone()).collect()
    }
}
