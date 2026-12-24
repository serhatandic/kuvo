//! Sessions as a search shows them, from this computer's own copy of every computer's list:
//! nothing is asked of another computer for them.

use serde::Serialize;
use serde_json::Number;

use crate::{
    lists::{Computer, Facts, Kind},
    reach::Millis,
    setup_lists::View,
};

type Line = kuvo_protocol::routes::get_kuvo_setup_sessions_list_events::Status200;

/// A session's row in a search: what names it, whose it is and where it lives.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SessionRow {
    pub id: String,
    pub kind: Kind,
    pub title: String,
    /// The name of its project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The bot that started it, or whose own conversation it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
    pub updated: Number,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub computer: Option<Computer>,
}

/// The merged list, read once for one search.
pub struct SessionRows(Option<Line>);

impl SessionRows {
    pub fn of(view: &View, now: Millis) -> Self {
        Self(view.sidebar(now))
    }

    pub fn row(&self, id: &str) -> Option<SessionRow> {
        self.0.as_ref()?.sessions.get(id).map(|facts| self.shown(id, facts))
    }

    /// The sessions a bot started whose title or project has `words` (any case), newest first and
    /// at most `most`, and how many there are. The rest are in a client's own list, which finds
    /// them as they're typed.
    pub fn bots_named(&self, words: &str, most: usize) -> (Vec<SessionRow>, usize) {
        let words = words.trim().to_lowercase();
        let Some(line) = self.0.as_ref().filter(|_| !words.is_empty()) else {
            return (Vec::new(), 0);
        };
        let mut found: Vec<_> = line
            .sessions
            .iter()
            .filter(|(_, facts)| facts.bot.is_some() && matches!(facts.kind, Kind::Project | Kind::Chat) && facts.side_of.is_none())
            .map(|(id, facts)| self.shown(id, facts))
            .filter(|row| {
                let named = |text: &str| text.to_lowercase().contains(&words);
                named(&row.title) || row.project.as_deref().is_some_and(named)
            })
            .collect();
        let count = found.len();
        found.sort_by(|a, b| at(b).total_cmp(&at(a)).then_with(|| a.id.cmp(&b.id)));
        found.truncate(most);
        (found, count)
    }

    fn shown(&self, id: &str, facts: &Facts) -> SessionRow {
        let project = facts.project.as_deref().map(|project| {
            self.0
                .as_ref()
                .and_then(|line| line.projects.get(project)?.display_name.clone())
                .unwrap_or_else(|| project.rsplit(['/', '\\']).next().unwrap_or(project).to_owned())
        });
        SessionRow {
            id: id.to_owned(),
            kind: facts.kind.clone(),
            title: facts.display_title.clone().unwrap_or_else(|| kuvo_protocol::display_words::session_title(facts.title.as_deref()).to_owned()),
            project,
            bot: facts.bot.clone(),
            archived: facts.archived == Some(true),
            updated: facts.updated.clone(),
            computer: facts.computer.clone(),
        }
    }
}

fn at(row: &SessionRow) -> f64 {
    row.updated.as_f64().unwrap_or_default()
}
