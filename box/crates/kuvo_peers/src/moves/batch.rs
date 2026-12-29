//! One locally owned list of ordinary moves. The list is immutable once
//! accepted. Only a cursor, one outstanding ticket and the short outcome
//! belong to the parent journal. No list of conversations travels with it.

use std::{collections::BTreeMap, io, path::Path, sync::Arc};

use http::StatusCode;
use http_body_util::BodyExt;
use kuvo_engine::Engine;
use kuvo_server::Refusal;
use kuvo_store::{files, format::ObjectFormat};
use kuvo_wire::keys::encode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Handle, Journal, Kind, background, driver, journals};
use crate::{
    lists::{self, Facts, LocalList, Session},
    setup_lists::Reader,
};

const PLAN: ObjectFormat = ObjectFormat::additive("Selected moves");
const FILE: &str = "companions.json";
const PREVIEW_BYTES: usize = 8192;

#[derive(Serialize, Deserialize)]
pub(super) struct Settings {
    pub files: Vec<String>,
    pub identity: String,
    pub take: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Item {
    pub id: String,
    pub title: String,
    pub project: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<Settings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Plan {
    root: String,
    pub items: Vec<Item>,
}

pub(super) fn changed() -> Refusal {
    Refusal::new(StatusCode::CONFLICT, "The bot’s sessions changed. Check which ones can go and try again.")
}

pub(super) async fn words(error: Refusal) -> String {
    let bytes = error.reply().body.collect().await.map(|body| body.to_bytes()).unwrap_or_default();
    serde_json::from_slice::<Value>(&bytes).ok().and_then(|v| v["message"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "Kuvo couldn’t check this session.".into())
}

// A list can carry either a complete line of starters or just the nearest
// one. Walk both the published facts and the local facts the same way.
fn started_by<'a>(root: &str, id: &str, get: impl Fn(&str) -> Option<&'a Facts>) -> bool {
    if id == root { return false; }
    let mut row = get(id);
    for _ in 0..20 {
        let Some(facts) = row else { break };
        if facts.parent.is_some() || facts.archived == Some(true) || facts.away == Some(true) { break; }
        let Some(line) = &facts.line else { break };
        if line.iter().any(|id| id == root) { return true; }
        let Some(starter) = line.last() else { break };
        row = get(starter);
    }
    false
}

pub(super) fn started_here<'a>(
    list: &'a LocalList, root: &'a str,
) -> impl Iterator<Item = (&'a String, &'a Facts)> {
    list.sessions.iter().filter_map(move |(id, row)| {
        started_by(root, id, |key| list.sessions.get(key).map(|row| &row.facts))
            .then_some((id, &row.facts))
    })
}

impl Item {
    fn listed(id: &str, facts: &Facts) -> Self {
        let title = facts.title.as_deref().filter(|title| !title.is_empty()).unwrap_or("New session");
        Self {
            id: id.into(), title: title.into(), project: facts.kind == lists::Kind::Project,
            settings: None, why: None,
        }
    }
}

impl Plan {
    fn local(root: &str, list: &LocalList) -> Self {
        let mut items: Vec<_> = started_here(list, root)
            .map(|(id, facts)| Item::listed(id, facts))
            .collect();
        items.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        Self { root: root.into(), items }
    }

    /// No peer calls or file inspection. The source will check what it can
    /// actually carry when awake. Any exception or settings choice changes
    /// the same revision that guards the list of session ids.
    pub fn kept(root: &str, sessions: &[Arc<Session>]) -> Self {
        let rows: BTreeMap<_, _> = sessions.iter()
            .filter(|row| row.facts.line.is_some())
            .map(|row| (row.id.as_str(), &row.facts))
            .collect();
        let items = rows.iter().filter_map(|(&id, &facts)| {
            started_by(root, id, |key| rows.get(key).copied()).then(|| Item::listed(id, facts))
        }).collect();
        Self { root: root.into(), items }
    }

    pub async fn read(reader: &Reader, mover: &Handle, engine: &Engine, root: &str) -> Result<Self, Refusal> {
        let view = reader.view();
        let list = view.local.list.as_ref().filter(|_| view.local.knows_its_own()).ok_or_else(changed)?;
        let live = journals(&reader.run).map_err(|_| changed())?;
        let mut plan = Self::local(root, list);
        for item in &mut plan.items {
            item.why = if live.iter().any(|row| row.live() && row.covers(&item.id)) {
                Some(driver::MOVING.into())
            } else {
                match mover.subject(engine, &reader.run, Kind::Chat, &item.id).await {
                    Err(error) => Some(words(error).await),
                    Ok(subject) => {
                        item.project = subject.folder.is_some();
                        let family = std::iter::once(item.id.as_str()).chain(subject.sides.iter().map(|side| side.id.as_str()));
                        let reason = if let Some(folder) = &subject.folder {
                            let trips = engine.project_places().ok_or_else(changed)?.trips();
                            match trips.inspect(folder, Vec::new()).await {
                                Ok(preview) => {
                                    if !preview.env.is_empty() {
                                        item.settings = Some(Settings { files: preview.env, identity: preview.identity, take: false });
                                    }
                                    None
                                }
                                Err(error) => Some(error.to_string()),
                            }
                        } else {
                            background::refusal(&reader.run, family, &subject.name, reader.now())
                        };
                        if reason.is_some() {
                            reason
                        } else {
                            let sessions = mover.family(std::slice::from_ref(&item.id)).await?;
                            engine.agent_move().ok_or_else(changed)?.preflight_waits(sessions, true).await.err()
                                .map(|(_, error)| error.to_string())
                        }
                    }
                }
            };
        }
        Ok(plan)
    }

    // The selection is immutable. Keep the same numbering after a restart
    // even if an earlier transfer had to stay behind after it started.
    pub fn progress(&self, index: usize) -> String {
        let going = |items: &[Item]| items.iter().filter(|item| item.why.is_none()).count();
        let number = going(&self.items[..index]) + 1;
        let total = going(&self.items);
        let title = crate::calls::plain(&self.items[index].title, 80);
        let title = if title.is_empty() { "New session" } else { title.trim_end() };
        format!("Moving “{title}”, {number} of {total}")
    }

    pub fn revision(&self, to: &str) -> String {
        let mut hash = Sha256::new();
        hash.update(to);
        hash.update(serde_json::to_vec(self).expect("selected sessions"));
        encode(&hash.finalize())
    }

    pub fn preview(&self, to: &str) -> Value {
        let mut staying = Vec::new();
        let mut bytes = 0;
        let mut count = 0;
        for item in &self.items {
            if let Some(why) = &item.why {
                count += 1;
                let row = json!({"id": item.id, "title": item.title, "why": why});
                bytes += row.to_string().len() + 1;
                if bytes <= PREVIEW_BYTES { staying.push(row); }
            }
        }
        let mut look = json!({"count":self.items.len(), "staying":staying, "stayingCount":count, "revision":self.revision(to)});
        let mut choices = Vec::new();
        let mut bytes = 0;
        for item in &self.items {
            if item.why.is_some() { continue; }
            if let Some(settings) = &item.settings {
                let choice = json!({"id":item.id, "title":item.title, "files":settings.files});
                bytes += choice.to_string().len() + 1;
                if bytes <= PREVIEW_BYTES { choices.push(choice); }
            }
        }
        if !choices.is_empty() { look["settings"] = choices.into(); }
        look
    }

    pub fn approve(&mut self, to: &str, ids: &[String]) -> Result<(), Refusal> {
        if ids.is_empty() { return Ok(()); }
        let look = self.preview(to);
        for id in ids {
            if !look["settings"].as_array().is_some_and(|rows| rows.iter().any(|row| row["id"] == id.as_str())) {
                return Err(changed());
            }
            let item = self.items.iter_mut().find(|item| item.id == *id).ok_or_else(changed)?;
            item.settings.as_mut().ok_or_else(changed)?.take = true;
        }
        Ok(())
    }

    pub fn save(self, run: &Path, row: &mut Journal) -> io::Result<()> {
        if row.sessions.first() != Some(&self.root) || self.items.is_empty() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let stage = run.join("moves").join(&row.id);
        files::create_private_dirs(&stage)?;
        row.extra.insert("selection".into(), self.revision(&row.peer).into());
        row.extra.insert("cursor".into(), 0.into());
        let Value::Object(fields) = serde_json::to_value(self)? else { unreachable!() };
        files::write_atomic_through(&stage.join(FILE), &serde_json::to_vec(&PLAN.encode(fields))?, run)
    }

    pub fn load(run: &Path, row: &Journal) -> io::Result<Self> {
        let path = run.join("moves").join(&row.id).join(FILE);
        let stored = PLAN.read(&path).map_err(io::Error::other)?.ok_or(io::ErrorKind::NotFound)?;
        let plan: Plan = serde_json::from_value(stored.fields.into())?;
        if row.sessions.first() != Some(&plan.root) || row.extra["selection"] != plan.revision(&row.peer) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(plan)
    }
}

pub(super) fn record(row: &mut Journal, index: usize, item: &Item, reason: Option<&str>) {
    if let Some(why) = reason {
        let mut left = row.extra.get("stayed").and_then(Value::as_str).unwrap_or_default().to_owned();
        let line = format!(" “{}” stayed. {why}", item.title);
        if left.len() + line.len() <= PREVIEW_BYTES {
            left.push_str(&line);
        } else if !left.ends_with('…') {
            left.push('…');
        }
        row.extra.insert("stayed".into(), left.into());
    } else {
        let done = row.extra.get("taken").and_then(Value::as_u64).unwrap_or_default();
        row.extra.insert("taken".into(), (done + 1).into());
    }
    row.extra.shift_remove("child");
    row.extra.shift_remove("movingSession");
    row.extra.insert("cursor".into(), (index + 1).into());
}

pub(super) fn finish(row: &mut Journal) {
    let count = row.extra.get("taken").and_then(Value::as_u64).unwrap_or_default();
    let stayed = row.extra.get("stayed").and_then(Value::as_str).unwrap_or_default();
    let text = if count == 1 { "One session moved with the bot.".into() }
        else { format!("{count} sessions moved with the bot.") };
    let note = format!("{text}{stayed}");
    row.extra.insert("companions".into(), note.clone().into());
    row.note = Some(note);
    for key in ["selection", "cursor", "taken", "stayed"] { row.extra.shift_remove(key); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_and_live_use_the_same_starters_even_in_a_large_list() {
        let root = "ses_bot";
        let mut list = LocalList { needs_you: Some(vec![]), ..LocalList::default() };
        let mut add = |id: &str, fields: Value| {
            let mut facts = json!({"kind":"chat", "directory":"/work", "created":1, "updated":2});
            facts.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
            let row = serde_json::from_value::<lists::LocalSession>(json!({"facts":facts})).unwrap();
            list.sessions.insert(id.into(), Arc::new(row));
        };
        for n in 0..3000 {
            add(&format!("ses_{n}"), json!({"line":["ses_other"]}));
        }
        add(root, json!({"bot":"bot_demo"}));
        add("ses_a", json!({"line":[root]}));
        add("ses_b", json!({"line":["ses_a"], "kind":"project", "project":"/work", "title":"Website header"}));
        add("ses_c", json!({"line":[root, "ses_a"]}));
        add("ses_d", json!({"line":[root], "archived":true}));
        add("ses_e", json!({"line":[root], "away":true}));
        add("ses_f", json!({"line":[root], "parent":"ses_a", "kind":"subagent"}));
        let mut live = Plan::local(root, &list);
        let mut published = lists::Local { list: Some(list), ..Default::default() }.publication().unwrap();
        published.sessions.reverse();
        let kept = Plan::kept(root, &published.sessions);
        assert_eq!(kept.preview("Desk"), live.preview("Desk"));
        assert_eq!(kept.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["ses_a", "ses_b", "ses_c"]);
        assert!(kept.items[1].project);
        live.items[1].settings = Some(Settings { files: vec![".env".into()], identity: "one".into(), take: false });
        assert_ne!(kept.revision("Desk"), live.revision("Desk"));
        assert!(kept.preview("Desk").get("settings").is_none());
    }

    #[test]
    fn progress_skips_known_exceptions_and_bounds_the_title() {
        let mut plan = Plan { root: "ses_bot".into(), items: (0..4).map(|n| Item {
            id: format!("ses_{n}"), title: "Website\n\u{202e}header".into(), project: false,
            settings: None, why: (n == 1).then(|| "Already moving".into()),
        }).collect() };
        assert_eq!(plan.progress(2), "Moving “Website header”, 2 of 3");
        plan.items[3].title = "a".repeat(3000);
        assert_eq!(plan.progress(3), format!("Moving “{}”, 3 of 3", "a".repeat(80)));
    }

    #[test]
    fn a_large_selection_sends_no_inventory_and_a_changed_choice_is_stale() {
        let mut plan = Plan { root:"ses_bot".into(), items:(0..3000).map(|i| Item {
            id:format!("ses_{i}"), title:format!("Work {i}"), project:true, settings:None, why:None,
        }).collect() };
        let before = plan.preview("Lab");
        assert_eq!(before["count"], 3000);
        assert!(before.to_string().len() < 120);
        assert_ne!(before["revision"], plan.revision("Studio"));
        for item in &mut plan.items { item.why = Some("A command is running.".into()); }
        let after = plan.preview("Lab");
        assert_ne!(before["revision"], after["revision"]);
        assert_eq!(after["stayingCount"], 3000);
        assert!(after.to_string().len() < PREVIEW_BYTES + 128);
    }
}
