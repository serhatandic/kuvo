//! What the stand-in box says for bringing bots over (`bots.import`, docs/architecture/bot-import.md):
//! the sources it found, a preview grouped by app (OpenClaw's Herald, Sage and Docs Keeper, brought
//! over before; Hermes Agent's Scout and Quill), an apply that answers each bot on its own, Still to
//! do merged across the bots brought over (each row ticked off as the test says it's done), and the
//! reminders an imported bot's page shows. All of it is invented, worded as the box words it
//! (box/crates/kuvo_work/src/bots/import/words.rs).

use std::collections::{BTreeSet, HashMap};

use base64::Engine as _;
use serde_json::{Value, json};

use super::HOME;

/// The export skill as the box bundles it (`kuvo/marketplace/skills/kuvo-export`).
const EXPORT_SKILL: &str = include_str!("../../../../catalog/skills/kuvo-export/SKILL.md");

/// A bot a preview can show: its source, its own words, and what it needs set up once brought over.
#[derive(Clone)]
pub struct Sample {
    pub source: String,
    pub bot: Value,
    /// (`key` or `channel`, name).
    pub needs: Vec<(String, String)>,
}

#[derive(Default)]
pub struct BotImport {
    /// It advertises `bots.import` (with its reminders and Still to do).
    pub on: bool,
    pub sources: Vec<Value>,
    /// The bots a preview can show, each with its source.
    pub bots: Vec<Sample>,
    /// What a preview shows from the next one on (the source changed meanwhile).
    pub next_bots: Option<Vec<Sample>>,
    /// The next apply finds its preview expired, as one past its 15 minutes.
    pub expire_next: bool,
    /// Bots whose apply fails, by key, with the box's reason.
    pub fail: HashMap<String, String>,
    /// Bots brought over (imported or updated): (key, bot id, name, needs).
    brought: Vec<(String, String, String, Vec<(String, String)>)>,
    /// Still to do's rows done (`key:NAME`, `channel:NAME`).
    done: BTreeSet<String>,
    /// Bots whose reminder was dismissed.
    dismissed: BTreeSet<String>,
    previews: u64,
    current: Option<String>,
}

fn item(id: &str, kind: &str, name: &str, state: &str, reason: &str) -> Value {
    json!({ "id": id, "kind": kind, "name": name, "state": state, "reason": reason })
}

fn ready(id: usize, kind: &str, name: &str) -> Value {
    item(&format!("item-{id}"), kind, name, "ready", "Ready to import.")
}

/// A bot as a preview says it, new.
fn new_bot(key: &str, name: &str, items: Vec<Value>, chips: &[&str], note: Option<&str>) -> Value {
    let mut bot = json!({ "key": key, "name": name, "state": "new", "selected": true, "chips": chips, "items": items });
    if let Some(note) = note {
        bot["note"] = json!(note);
    }
    bot
}

fn sample(source: &str, bot: Value, needs: &[(&str, &str)]) -> Sample {
    Sample { source: source.into(), bot, needs: needs.iter().map(|(kind, name)| ((*kind).into(), (*name).into())).collect() }
}

/// OpenClaw's Herald and Sage (new) and Docs Keeper (brought over before as `bot_docs`, with two
/// memories and a skill it hasn't yet); Hermes Agent's Scout and Quill (new).
pub fn sample_bots() -> Vec<Sample> {
    let mut herald = vec![ready(0, "persona", "SOUL.md"), ready(1, "memory", "MEMORY.md"), ready(2, "memory", "USER.md")];
    herald.extend((3..13).map(|ix| ready(ix, "memory", &format!("2026-11-{:02}.md", ix + 4))));
    herald.extend(["morning-brief", "inbox-sort", "link-check", "weekly-review"].iter().enumerate().map(|(ix, name)| ready(13 + ix, "skill", name)));
    let mut brief = ready(17, "wake", "Morning brief");
    brief["detail"] = json!("Every day at 08:00 · Send me a short digest of what changed overnight.");
    herald.push(brief);
    herald.push(item("item-18", "secret", "OPENAI_API_KEY", "skipped", "Add this key to your vault yourself."));
    herald.push(item("item-19", "channel", "Telegram", "skipped", "Connect again in Kuvo."));
    herald.push(item("item-20", "history", "Chat history", "skipped", "Past chats stay behind. Its memories keep what it learned."));

    let mut sage = vec![ready(0, "persona", "SOUL.md"), ready(1, "memory", "MEMORY.md"), ready(2, "memory", "USER.md"), ready(3, "memory", "2026-11-17.md")];
    sage.push(item("item-4", "skill", "garden-notes", "ready", "Comes over with its scripts."));
    let mut watering = item("item-5", "wake", "Watering check", "ready", "Repeats on this computer's clock.");
    watering["detail"] = json!("Weekdays at 07:30 · Check the watering plan.");
    sage.push(watering);
    let mut round = item("item-6", "wake", "Garden round", "ready", "Repeats on this computer's clock.");
    round["detail"] = json!("Every 2 hours · Review garden notes.");
    sage.push(round);
    sage.push(item("item-7", "secret", "OPENAI_API_KEY", "skipped", "Add this key to your vault yourself."));
    sage.push(item("item-8", "history", "Chat history", "skipped", "Past chats stay behind. Its memories keep what it learned."));

    let mut docs = vec![ready(0, "persona", "SOUL.md"), ready(1, "memory", "MEMORY.md"), ready(2, "memory", "USER.md"), ready(3, "memory", "2026-11-17.md"), ready(4, "memory", "2026-11-18.md"), ready(5, "skill", "docs-check"), ready(6, "skill", "link-audit")];
    for (ix, have) in [true, true, true, false, false, true, false].into_iter().enumerate() {
        docs[ix]["have"] = json!(have);
        if have {
            docs[ix]["reason"] = json!("Already in Kuvo.");
        }
    }
    let docs = json!({ "key": "open-claw-docs", "name": "Docs Keeper", "existingBot": "bot_docs", "badge": "Already in Kuvo", "state": "update", "selected": false, "chips": ["+2 memories", "+1 skill"], "items": docs });

    let scout = vec![ready(0, "persona", "SOUL.md"), ready(1, "memory", "MEMORY.md"), ready(2, "memory", "USER.md"), ready(3, "skill", "web-scan"), ready(4, "skill", "summarize"), item("item-5", "secret", "BRAVE_API_KEY", "skipped", "Add this key to your vault yourself.")];
    let quill = vec![ready(0, "persona", "SOUL.md"), ready(1, "memory", "MEMORY.md"), ready(2, "skill", "draft-post"), ready(3, "integration", "notes"), item("item-4", "channel", "Slack", "skipped", "Connect again in Kuvo.")];
    vec![
        sample("open-claw", new_bot("open-claw-herald", "Herald", herald, &["Persona", "12 memories", "4 skills", "1 schedule"], Some("1 Vault key · Telegram to reconnect")), &[("key", "OPENAI_API_KEY"), ("channel", "Telegram")]),
        sample("open-claw", new_bot("open-claw-sage", "Sage", sage, &["Persona", "3 memories", "1 skill", "2 schedules"], Some("1 Vault key")), &[("key", "OPENAI_API_KEY")]),
        sample("open-claw", docs, &[]),
        sample("hermes", new_bot("hermes-scout", "Scout", scout, &["Persona", "2 memories", "2 skills"], Some("1 Vault key")), &[("key", "BRAVE_API_KEY")]),
        sample("hermes", new_bot("hermes-quill", "Quill", quill, &["Persona", "1 memory", "1 skill", "1 integration"], Some("Slack to reconnect")), &[("channel", "Slack")]),
    ]
}

/// A Grok Bot export's one bot, and an OpenBot transfer's, whose chats come over.
pub fn file_bots() -> Vec<Sample> {
    let grok = vec![ready(0, "persona", "persona.md"), ready(1, "memory", "memory.md"), ready(2, "skill", "garden-notes"), item("item-3", "secret", "GARDEN_TOKEN", "skipped", "Add this key to your vault yourself.")];
    let mut patch = vec![ready(0, "persona", "Persona"), ready(1, "memory", "Memory 1"), ready(2, "memory", "Memory 2"), ready(3, "memory", "Memory 3")];
    patch.extend((0..8).map(|ix| item(&format!("item-{}", 4 + ix), "chat", &format!("Chat {}", ix + 1), "ready", "Comes over as a conversation.")));
    vec![
        sample("grok-bot", new_bot("grok-bot-garden", "Grok Garden", grok, &["Persona", "1 memory", "1 skill"], Some("1 Vault key")), &[("key", "GARDEN_TOKEN")]),
        sample("open-bot", new_bot("open-bot-patch", "Patch", patch, &["Persona", "3 memories", "8 chats"], None), &[]),
    ]
}

/// The sources found: OpenClaw and Hermes Agent at their usual folders.
pub fn sample_sources() -> Vec<Value> {
    vec![
        json!({ "source": "open-claw", "name": "OpenClaw", "path": format!("{HOME}/.openclaw") }),
        json!({ "source": "hermes", "name": "Hermes Agent", "path": format!("{HOME}/.hermes") }),
    ]
}

fn source_name(source: &str) -> &'static str {
    match source {
        "open-claw" => "OpenClaw",
        "hermes" => "Hermes Agent",
        "grok-bot" => "Grok Bot",
        "open-bot" => "OpenBot",
        _ => "OpenMausBot",
    }
}

/// A key or channel left to set up, as the box words its row.
fn need(kind: &str, name: &str, done: bool) -> Value {
    let state = if done { "done" } else { "todo" };
    if kind == "key" {
        json!({ "kind": "key", "name": name, "title": format!("Add {name} to Vault"), "action": "Add", "state": state })
    } else {
        json!({ "kind": "channel", "name": name, "title": format!("Reconnect {name}"), "action": "Connect", "state": state })
    }
}

/// A bot the import makes, as `kuvo/bots` lists it.
pub fn made_bot(id: &str, name: &str, now: f64) -> Value {
    let short = id.trim_start_matches("bot_");
    json!({
        "id": id, "session": format!("ses_{short}"), "name": name,
        "look": { "color": "mint", "shape": "round", "face": "calm" },
        "job": "Sends a short morning digest", "jobDetails": "Every morning, read what changed overnight and send a short digest: the few things that matter, a line each.\n\nImported skills live in your workspace at .opencode/skills.", "paused": false, "watching": 0, "agents": false,
        "model": { "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" },
        "folder": format!("{HOME}/.kuvo-code/bots/{short}"), "created": super::bots::made_at(now),
        "now": { "working": 0, "asking": 0, "state": "idle", "since": now },
    })
}

impl BotImport {
    /// OpenClaw's three bots and Hermes Agent's two, found at their usual folders.
    pub fn sample() -> BotImport {
        let mut bots = sample_bots();
        bots.extend(file_bots());
        BotImport { on: true, sources: sample_sources(), bots, ..BotImport::default() }
    }

    /// Still to do's row `id` is done now (`key:NAME`, `channel:NAME`).
    pub fn set_done(&mut self, id: &str) {
        self.done.insert(id.to_owned());
    }

    /// Each brought-over bot's needs, with whether each is done: (bot id, name, kind, need, done).
    fn needing(&self) -> Vec<(String, String, String, String, bool)> {
        self.brought
            .iter()
            .flat_map(|(_, id, name, needs)| {
                needs.iter().map(|(kind, need)| {
                    let done = self.done.contains(&format!("{kind}:{need}"));
                    (id.clone(), name.clone(), kind.clone(), need.clone(), done)
                })
            })
            .collect()
    }

    /// Lets go of every bot whose needs are all done, as the box does once it's said them.
    fn settle(&mut self) {
        let done = self.done.clone();
        self.brought.iter_mut().for_each(|(.., needs)| {
            if needs.iter().all(|(kind, need)| done.contains(&format!("{kind}:{need}"))) {
                needs.clear();
            }
        });
    }

    fn todo(&mut self) -> Value {
        let needing = self.needing();
        // Keys first, then channels; each once, naming every bot.
        let mut rows: Vec<((bool, String), Vec<String>, Vec<String>, bool)> = Vec::new();
        for (id, name, kind, need, done) in &needing {
            let at = (kind != "key", need.clone());
            match rows.iter_mut().find(|(each, ..)| *each == at) {
                Some((_, ids, names, all)) => {
                    ids.push(id.clone());
                    names.push(name.clone());
                    *all &= *done;
                }
                None => rows.push((at, vec![id.clone()], vec![name.clone()], *done)),
            }
        }
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        let items: Vec<Value> = rows
            .into_iter()
            .map(|((channel, name), ids, names, done)| {
                let kind = if channel { "channel" } else { "key" };
                let mut row = need(kind, &name, done);
                row["id"] = json!(format!("{kind}:{name}"));
                row["line"] = json!(names.join(", "));
                row["bots"] = json!(ids);
                row
            })
            .collect();
        if !needing.is_empty() && needing.iter().all(|(.., done)| *done) {
            self.settle();
        }
        let left = items.iter().filter(|row| row["state"] != "done").count();
        json!({ "items": items, "said": if left == 0 { "All done".to_owned() } else { format!("{left} left") } })
    }

    fn reminders(&mut self) -> Value {
        let done = self.done.clone();
        let reminders: Vec<Value> = self
            .brought
            .iter()
            .filter(|(_, id, _, needs)| !needs.is_empty() && !self.dismissed.contains(id))
            .map(|(_, id, name, needs)| {
                let items: Vec<Value> = needs.iter().map(|(kind, need)| self::need(kind, need, done.contains(&format!("{kind}:{need}")))).collect();
                json!({ "bot": id, "title": format!("Finish bringing {name} over"), "items": items })
            })
            .collect();
        self.settle();
        json!({ "reminders": reminders })
    }

    /// The asked sources' bots as a preview says them: each brought over here since says it's up
    /// to date.
    fn preview(&mut self, asked: Vec<String>) -> Value {
        let mut groups = Vec::new();
        let mut all = Vec::new();
        for source in &asked {
            let bots: Vec<Value> = self
                .bots
                .iter()
                .filter(|sample| sample.source == *source)
                .map(|sample| {
                    let mut bot = sample.bot.clone();
                    if let Some((_, id, ..)) = self.brought.iter().find(|(key, ..)| bot["key"] == key.as_str()) {
                        bot["existingBot"] = json!(id);
                        bot["badge"] = json!("Already in Kuvo");
                        bot["status"] = json!("Up to date");
                        bot["state"] = json!("upToDate");
                        bot["selected"] = json!(false);
                        bot["chips"] = json!([]);
                        bot.as_object_mut().map(|bot| bot.remove("note"));
                    }
                    bot
                })
                .collect();
            // New bots first.
            let mut bots = bots;
            bots.sort_by_key(|bot| match bot["state"].as_str() {
                Some("new") => 0,
                Some("update") => 1,
                _ => 2,
            });
            let name = source_name(source);
            let count = if bots.len() == 1 { "1 bot".to_owned() } else { format!("{} bots", bots.len()) };
            let chats = bots.iter().any(|bot| bot["items"].as_array().into_iter().flatten().any(|item| item["kind"] == "chat"));
            let history = if chats { "Past chats come over as conversations.".to_owned() } else { format!("Past chats stay in {name}. Its memories keep what it learned.") };
            all.extend(bots.clone());
            groups.push(json!({ "source": source, "name": name, "title": format!("{name} · {count}"), "history": history, "bots": bots }));
        }
        self.previews += 1;
        let token = format!("tok_{}", self.previews);
        self.current = Some(token.clone());
        let mut answer = json!({ "token": token, "groups": groups, "bots": all });
        if let [one] = asked.as_slice() {
            answer["source"] = json!(one);
            answer["sourceName"] = json!(source_name(one));
        }
        answer
    }

    /// Answers a bot-import route; the bots it made, to list (id and name).
    pub fn answer(&mut self, method: &str, route: &str, body: &Value) -> Option<((u16, Value), Vec<(String, String)>)> {
        if !self.on {
            return None;
        }
        let said = match (method, route) {
            ("GET", "kuvo/bot-import/sources") => (200, json!({ "sources": self.sources })),
            ("POST", "kuvo/bot-import/preview") => {
                let one = |asked: &Value| match asked["source"].as_str() {
                    // (A picked ZIP: Grok Bot's export, or an OpenBot transfer by its name.)
                    Some("file") if asked["path"].as_str().is_some_and(|path| path.contains("openbot")) => Some("open-bot".to_owned()),
                    Some("file") => Some(kuvo_box::bot_import::GROK.to_owned()),
                    Some(source) => Some(source.to_owned()),
                    None => None,
                };
                let asked: Option<Vec<String>> = match body["sources"].as_array() {
                    Some(several) => several.iter().map(one).collect(),
                    None => one(body).map(|one| vec![one]),
                };
                let Some(asked) = asked.filter(|asked| !asked.is_empty()) else {
                    return Some(((400, json!({ "message": "Choose a source and the items to import." })), Vec::new()));
                };
                if self.previews > 0
                    && let Some(next) = self.next_bots.take()
                {
                    self.bots = next;
                }
                (200, self.preview(asked))
            }
            ("POST", "kuvo/bot-import/apply") => {
                if std::mem::take(&mut self.expire_next) || self.current.as_deref() != body["token"].as_str() {
                    self.current = None;
                    return Some(((400, json!({ "message": "Preview the source again before importing.", "reason": "previewExpired" })), Vec::new()));
                }
                self.current = None;
                return Some(self.apply(body));
            }
            ("GET", "kuvo/bot-import/todo") => (200, self.todo()),
            ("GET", "kuvo/bot-import/reminders") => (200, self.reminders()),
            ("POST", "kuvo/bot-import/reminders/dismiss") => {
                self.dismissed.insert(body["bot"].as_str().unwrap_or_default().to_owned());
                (200, json!({ "ok": true }))
            }
            ("GET", "kuvo/marketplace/skills/kuvo-export") => {
                let data = base64::engine::general_purpose::STANDARD.encode(EXPORT_SKILL);
                (200, json!({ "id": "kuvo-export", "title": "Kuvo export", "files": [{ "path": "SKILL.md", "data": data, "sha256": "" }] }))
            }
            _ => return None,
        };
        Some((said, Vec::new()))
    }

    fn apply(&mut self, body: &Value) -> ((u16, Value), Vec<(String, String)>) {
        let choices = body["bots"].as_array().cloned().unwrap_or_default();
        let mut results = Vec::new();
        let mut made = Vec::new();
        for sample in self.bots.clone() {
            let bot = &sample.bot;
            let key = bot["key"].as_str().unwrap_or_default();
            let Some(choice) = choices.iter().find(|choice| choice["key"] == key) else { continue };
            let name = bot["name"].as_str().unwrap_or_default();
            let existing = bot["existingBot"].as_str().map(str::to_owned).or_else(|| self.brought.iter().find(|(each, ..)| each == key).map(|(_, id, ..)| id.clone()));
            let decision = choice["decision"].as_str().unwrap_or("leave");
            let result = match (decision, self.fail.get(key)) {
                ("leave", _) => {
                    let mut left = json!({ "key": key, "name": name, "state": "left" });
                    if let Some(existing) = &existing {
                        left["botId"] = json!(existing);
                    }
                    left
                }
                (_, Some(reason)) => json!({ "key": key, "name": name, "state": "failed", "reason": reason }),
                ("update", None) => json!({ "key": key, "name": name, "state": "updated", "botId": existing }),
                (_, None) => {
                    let id = format!("bot_{}", name.to_lowercase().replace(' ', "_"));
                    made.push((id.clone(), name.to_owned()));
                    json!({ "key": key, "name": name, "state": "imported", "botId": id })
                }
            };
            if let (Some("imported" | "updated"), Some(id)) = (result["state"].as_str(), result["botId"].as_str()) {
                self.brought.retain(|(each, ..)| each != key);
                self.dismissed.remove(id);
                self.brought.push((key.to_owned(), id.to_owned(), name.to_owned(), sample.needs.clone()));
            }
            results.push(result);
        }
        ((200, json!({ "bots": results })), made)
    }
}
