//! Searching a box's sessions, for the sidebar's search: by their names, as the lists name them,
//! as you type; and by what was said in them, which the box searches (`kuvo/search`, PROTOCOL.md).
//! Work Queue items the box finds from its own copy (`kuvo/setup/find`): nothing goes to another
//! computer for those.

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

/// The Work Queue items the box finds, and how many there are.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Named {
    pub items: Vec<Item>,
    pub items_found: usize,
    /// The items the ids asked about name; one not in here is gone.
    #[serde(default)]
    pub places: Vec<Item>,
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
    /// Those that hadn't read all of theirs yet: asked again in a moment, they may find more.
    #[serde(default)]
    pub incomplete_computers: Vec<crate::areas::SetupComputer>,
    /// A saved search isn't complete and asking again now won't help.
    #[serde(default)]
    pub search_notes: Vec<String>,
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

    /// The Work Queue items that `query` finds. Without a query: the items waiting for you, and
    /// those `ids` name. None: an older box, which can't be asked.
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
