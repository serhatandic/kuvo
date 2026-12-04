//! What completed and active subagents the owning computer already lists.
use super::Listed;
use kuvo_protocol::routes::{
    get_kuvo_work_subagents_session as panel,
    types::{
        GetKuvoWorkSubagentsSessionStatus200ActiveItem as Active,
        GetKuvoWorkSubagentsSessionStatus200DoneItem as Done,
        GetKuvoWorkSubagentsSessionStatus200DoneItemState as State,
    },
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashSet, io, path::Path};

const DEPTH: usize = 3;
const MOST: usize = 200;
const DONE_MOST: usize = 100;

/// The inventory fields the panel uses, read from the published list only for the rows it shows.
#[derive(Deserialize)]
struct Row {
    facts: Facts,
    #[serde(default)]
    work: Option<Work>,
    #[serde(default)]
    provider: Option<String>,
}
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Facts {
    title: Option<String>,
    #[serde(default)]
    created: u64,
    #[serde(default)]
    updated: u64,
    asked: Option<u64>,
    unread: Option<u64>,
    #[serde(default)]
    running: bool,
    #[serde(default)]
    away: bool,
    #[serde(default)]
    review_part: bool,
    #[serde(default)]
    subagents: Vec<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Work {
    idle: Option<u64>,
    outcome: Option<Outcome>,
    model: Option<Model>,
    ran_on: Option<String>,
    requested_model: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Failed,
    Interrupted,
    Succeeded,
    #[serde(other)]
    Other,
}
#[derive(Deserialize)]
struct Model {
    #[serde(rename = "providerID")]
    provider: String,
    id: String,
}

fn display_model(id: &str) -> String {
    let name = kuvo_services::usage::insights::display_model_name(id);
    let lower = id.to_lowercase();
    let claude = lower.match_indices("claude").any(|(at, _)| {
        (at == 0 || lower[..at].ends_with(['.', '/', '-']))
            && (at + 6 == lower.len() || lower[at + 6..].starts_with('-'))
    });
    if claude && !name.starts_with("Claude") {
        format!("Claude {name}")
    } else {
        name
    }
}
struct Models(Vec<(String, String, String)>);
impl Models {
    fn read(home: &Path) -> Self {
        let value: Value = std::fs::read(home.join("box/model-names.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self(
            value["names"]
                .as_array()
                .into_iter()
                .flatten()
                .rev()
                .take(2000)
                .filter_map(|row| serde_json::from_value(row.clone()).ok())
                .collect(),
        )
    }
    fn shown(&self, work: Option<&Work>) -> Option<String> {
        let work = work?;
        if let Some(id) = work.ran_on.as_deref().filter(|id| !id.is_empty()) {
            return Some(display_model(id));
        }
        if let Some(id) = work.requested_model.as_deref().filter(|id| !id.is_empty()) {
            return Some(format!("{} (requested)", display_model(id)));
        }
        let model = work.model.as_ref()?;
        Some(
            self.0
                .iter()
                .find(|(p, m, _)| p == &model.provider && m == &model.id)
                .map(|(_, _, name)| name.clone())
                .unwrap_or_else(|| display_model(&model.id)),
        )
    }
}
impl Facts {
    fn title(&self) -> String {
        self.title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .unwrap_or("Subagent")
            .to_owned()
    }
}
impl Row {
    fn provider(&self) -> Option<String> {
        let work = self.work.as_ref();
        let model = work.and_then(|w| w.model.as_ref());
        let provider = kuvo_engine::session_provider::resolve_session_provider(self.provider.as_deref(), None, None);
        provider.or_else(|| kuvo_engine::session_provider::work_provider(&serde_json::json!({
            "ranOn": work.and_then(|w| w.ran_on.as_deref()),
            "requestedModel": work.and_then(|w| w.requested_model.as_deref()),
            "model": model.map(|m| serde_json::json!({"providerID": m.provider, "id": m.id})),
        })))
    }
    fn idle(&self) -> Option<u64> {
        self.work
            .as_ref()
            .and_then(|work| work.idle)
            .or(self.facts.unread)
    }
    fn finished(&self) -> Option<State> {
        match self.work.as_ref().and_then(|work| work.outcome.as_ref()) {
            Some(Outcome::Failed) => Some(State::Failed),
            Some(Outcome::Interrupted) => Some(State::Stopped),
            Some(Outcome::Succeeded) => Some(State::Finished),
            _ if self.idle().is_some_and(|at| at != 0) => Some(State::Finished),
            _ => None,
        }
    }
}
impl Listed {
    pub(super) fn subagents(&self, file: &Path, session: &str) -> io::Result<panel::Status200> {
        let list = self.sessions.catalog();
        let listed = |id: &str| list.row(id).and_then(|row| Row::deserialize(row.record()).ok());
        let models = Models::read(self.bots.parent().unwrap_or(&self.bots));
        let background: Vec<_> = super::kept(file)
            .into_values()
            .filter_map(|mut place| place.sessions.remove(session))
            .flat_map(|work| work.subagents)
            .collect();
        let at_work: HashSet<_> = background.iter().map(|helper| helper.id.as_str()).collect();
        let mut active: Vec<Active> = background
            .iter()
            .map(|helper| {
                let row = listed(&helper.id);
                let row = row.as_ref();
                Active {
                    session: helper.id.clone(),
                    title: row.map_or_else(|| "Subagent".into(), |row| row.facts.title()),
                    since: helper.since.into(),
                    asking: row.is_some_and(|row| row.facts.asked.is_some()),
                    model: models.shown(row.and_then(|row| row.work.as_ref())),
                    provider: row.and_then(Row::provider),
                }
            })
            .collect();
        active.sort_by(|a, b| {
            b.since
                .as_u64()
                .cmp(&a.since.as_u64())
                .then_with(|| b.session.cmp(&a.session))
        });
        let mut seen: HashSet<String> = HashSet::from([session.to_owned()]);
        let mut above = vec![session.to_owned()];
        let mut done: Vec<Done> = Vec::new();
        for _ in 0..DEPTH {
            if above.is_empty() || seen.len() > MOST {
                break;
            }
            let parents = std::mem::take(&mut above);
            for id in parents
                .iter()
                .filter_map(|parent| listed(parent))
                .flat_map(|parent| parent.facts.subagents.into_iter().take(100))
            {
                if seen.len() > MOST {
                    break;
                }
                let Some(row) = listed(&id) else {
                    continue;
                };
                if !seen.insert(id.clone()) {
                    continue;
                }
                above.push(id.clone());
                let facts = &row.facts;
                // The inventory keeps children of retired review/engine
                // sessions without work fields. They are not subagent work.
                if at_work.contains(id.as_str())
                    || facts.running
                    || facts.away
                    || facts.review_part
                    || row.work.is_none()
                {
                    continue;
                }
                let Some(state) = row.finished() else {
                    continue;
                };
                done.push(Done {
                    session: id,
                    title: facts.title(),
                    started: facts.created.into(),
                    ended: row.idle().unwrap_or(facts.updated).into(),
                    state,
                    model: models.shown(row.work.as_ref()),
                    provider: row.provider(),
                });
            }
        }
        done.sort_by(|a, b| {
            b.ended
                .as_u64()
                .cmp(&a.ended.as_u64())
                .then_with(|| b.session.cmp(&a.session))
        });
        done.truncate(DONE_MOST);
        Ok(panel::Status200 { active, done })
    }
}
