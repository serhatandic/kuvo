//! One locally owned list of ordinary moves. The list is immutable once
//! accepted. Only a cursor, one outstanding ticket and the short outcome
//! belong to the parent journal. No list of conversations travels with it.

use std::{io, path::Path};

use http::StatusCode;
use http_body_util::BodyExt;
use kuvo_engine::Engine;
use kuvo_server::Refusal;
use kuvo_store::{files, format::ObjectFormat};
use kuvo_wire::keys::encode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Handle, Journal, Kind, background, driver, journals, listing};
use crate::setup_lists::Reader;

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

impl Plan {
    /// Like the bot's existing count, follow starts through intermediate
    /// sessions and exclude subagents, archived work and copies already away.
    pub async fn read(reader: &Reader, mover: &Handle, engine: &Engine, root: &str) -> Result<Self, Refusal> {
        let view = reader.view();
        let list = view.local.list.as_ref().filter(|_| !view.local.from_last_run).ok_or_else(changed)?;
        let live = journals(&reader.run).map_err(|_| changed())?;
        let mut ids = listing::started_here(&view, root);
        ids.sort_unstable();
        let mut items = Vec::with_capacity(ids.len());
        for id in ids {
            let title = list.sessions.get(&id).and_then(|s| s.facts.title.clone())
                .filter(|title| !title.is_empty()).unwrap_or_else(|| "New session".into());
            let mut item = Item { id, title, project: false, settings: None, why: None };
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
            items.push(item);
        }
        Ok(Self { root: root.into(), items })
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
