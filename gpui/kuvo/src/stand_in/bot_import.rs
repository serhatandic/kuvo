//! What the stand-in box says for bringing bots over (`bots.import`, docs/architecture/bot-import.md):
//! the sources it found, a preview grouped by app (OpenClaw's Herald, Sage and Docs Keeper, brought
//! over before; Hermes Agent's Scout and Quill), a background run that tracks waiting/working/done/
//! updated/failed per bot with live Vault key needs, per-bot Try Again, and reminders for
//! each imported bot's chat. All of it is invented, worded as the box words it
//! (box/crates/kuvo_work/src/bots/import/words.rs).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use base64::Engine as _;
use serde_json::{Value, json};

use super::HOME;

/// The export skill as the box bundles it (`kuvo/marketplace/skills/kuvo-export`).
const EXPORT_SKILL: &str = include_str!("../../../../catalog/skills/kuvo-export/SKILL.md");

/// A bot a preview can show: its source, its own words, its job line, and what it needs set up
/// once brought over.
#[derive(Clone)]
pub struct Sample {
    pub source: String,
    pub bot: Value,
    pub job: String,
    /// (`key`, name).
    pub needs: Vec<(String, String)>,
}

/// One bot inside an active or finished stand-in run.
#[derive(Clone)]
struct RunBot {
    key: String,
    name: String,
    look: Value,
    source: String,
    source_name: String,
    decision: String,
    state: String,
    bot_id: Option<String>,
    session: Option<String>,
    reason: Option<String>,
    needs: Vec<(String, String)>,
}

#[derive(Clone)]
struct StandInRun {
    id: String,
    state: String,
    seen: bool,
    bots: Vec<RunBot>,
}

#[derive(Default)]
pub struct BotImport {
    /// It advertises `bots.import` (with its reminders).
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
    /// If `Some(finished_count)`, `apply` stops mid-run: first `finished_count` bots done,
    /// `finished_count` working, rest waiting, `run.state = "running"`.
    pub hold_at: Option<usize>,
    /// Bots brought over (imported or updated): (key, bot id, name, look, needs).
    brought: Vec<(String, String, String, Value, Vec<(String, String)>)>,
    /// Keys that are satisfied (`key:NAME`).
    done: BTreeSet<String>,
    /// Bots whose reminder was dismissed.
    dismissed: BTreeSet<String>,
    previews: u64,
    runs: u64,
    current: Option<String>,
    run: Option<StandInRun>,
}

fn item(id: &str, kind: &str, name: &str, state: &str, reason: &str) -> Value {
    json!({ "id": id, "kind": kind, "name": name, "state": state, "reason": reason })
}

fn ready(id: usize, kind: &str, name: &str) -> Value {
    item(&format!("item-{id}"), kind, name, "ready", "Ready to import.")
}

fn look(color: &str, shape: &str) -> Value {
    json!({ "color": color, "shape": shape, "face": "calm" })
}

/// A bot as a preview says it, new.
fn new_bot(key: &str, name: &str, face: Value, items: Vec<Value>, chips: &[&str], note: Option<&str>) -> Value {
    let mut bot = json!({ "key": key, "name": name, "look": face, "state": "new", "selected": true, "chips": chips, "items": items });
    if let Some(note) = note {
        bot["note"] = json!(note);
    }
    bot
}

fn sample(source: &str, bot: Value, job: &str, needs: &[(&str, &str)]) -> Sample {
    Sample {
        source: source.into(),
        bot,
        job: job.into(),
        needs: needs.iter().map(|(kind, name)| ((*kind).into(), (*name).into())).collect(),
    }
}

/// OpenClaw's Herald and Sage (new) and Docs Keeper (brought over before as `bot_docs`, with two
/// memories and a skill it hasn't yet, ON by default); Hermes Agent's Scout and Quill (new).
/// Faces match the approved flow drafts.
pub fn sample_bots() -> Vec<Sample> {
    let mut herald = vec![ready(0, "persona", "SOUL.md"), ready(1, "memory", "MEMORY.md"), ready(2, "memory", "USER.md")];
    herald.extend((3..13).map(|ix| ready(ix, "memory", &format!("2026-11-{:02}.md", ix + 4))));
    herald.extend(["morning-brief", "inbox-sort", "link-check", "weekly-review"].iter().enumerate().map(|(ix, name)| ready(13 + ix, "skill", name)));
    let mut brief = ready(17, "wake", "Morning brief");
    brief["detail"] = json!("Every day at 08:00 · Send me a short digest of what changed overnight.");
    herald.push(brief);
    herald.push(item("item-18", "secret", "OPENAI_API_KEY", "skipped", "Add this key to your vault yourself."));
    herald.push(item("item-19", "channel", "Telegram", "skipped", "Channels don’t come over yet."));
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
    let docs = json!({
        "key": "open-claw-docs",
        "name": "Docs Keeper",
        "look": look("violet", "gem"),
        "existingBot": "bot_docs",
        "badge": "Already in Kuvo",
        "state": "update",
        "selected": true,
        "chips": ["+2 memories", "+1 skill"],
        "items": docs
    });

    let scout = vec![ready(0, "persona", "SOUL.md"), ready(1, "memory", "MEMORY.md"), ready(2, "memory", "USER.md"), ready(3, "skill", "web-scan"), ready(4, "skill", "summarize")];
    let quill = vec![ready(0, "persona", "SOUL.md"), ready(1, "memory", "MEMORY.md"), ready(2, "skill", "draft-post"), ready(3, "integration", "notes"), item("item-4", "channel", "Slack", "skipped", "Channels don’t come over yet.")];
    vec![
        sample("open-claw", new_bot("open-claw-herald", "Herald", look("orange", "round"), herald, &["Persona", "12 memories", "4 skills", "1 schedule"], Some("1 Vault key")), "Sends a short morning digest", &[("key", "OPENAI_API_KEY")]),
        sample("open-claw", new_bot("open-claw-sage", "Sage", look("sky", "pebble"), sage, &["Persona", "3 memories", "1 skill", "2 schedules"], Some("1 Vault key")), "Summarizes weekly notes", &[("key", "OPENAI_API_KEY")]),
        sample("open-claw", docs, "Last active 3h ago", &[]),
        sample("hermes", new_bot("hermes-scout", "Scout", look("amber", "gem"), scout, &["Persona", "2 memories", "2 skills"], None), "Checks links and release notes", &[]),
        sample("hermes", new_bot("hermes-quill", "Quill", look("pink", "squircle"), quill, &["Persona", "1 memory", "1 skill", "1 integration"], None), "Drafts changelogs and updates", &[]),
    ]
}

/// First-run bots: all 5 are new (Docs Keeper isn't in Kuvo yet on first run).
pub fn first_run_bots() -> Vec<Sample> {
    let mut bots = sample_bots();
    let docs_items = vec![ready(0, "persona", "SOUL.md"), ready(1, "memory", "MEMORY.md"), ready(2, "skill", "docs-check")];
    bots[2] = sample(
        "open-claw",
        new_bot("open-claw-docs", "Docs Keeper", look("violet", "gem"), docs_items, &["Persona", "8 memories", "2 skills"], None),
        "Last active 3h ago",
        &[],
    );
    bots
}

/// Month-later scenario (draft 08a): Herald has +2 memories, the other 4 are up to date.
pub fn month_later_bots(all_up_to_date: bool) -> Vec<Sample> {
    let mut bots = sample_bots();
    for (ix, sample) in bots.iter_mut().enumerate() {
        let id = format!("bot_{}", sample.bot["name"].as_str().unwrap_or_default().to_lowercase().replace(' ', "_"));
        sample.bot["existingBot"] = json!(if ix == 2 { "bot_docs".to_owned() } else { id });
        sample.bot["badge"] = json!("Already in Kuvo");
        sample.bot.as_object_mut().map(|o| o.remove("note"));
        if ix == 0 && !all_up_to_date {
            sample.bot["state"] = json!("update");
            sample.bot["selected"] = json!(true);
            sample.bot["chips"] = json!(["+2 memories"]);
            sample.bot.as_object_mut().map(|o| o.remove("status"));
        } else {
            sample.bot["state"] = json!("upToDate");
            sample.bot["selected"] = json!(false);
            sample.bot["status"] = json!("Up to date");
            sample.bot["chips"] = json!([]);
        }
    }
    bots
}

/// A Grok Bot export's one bot, and an OpenBot transfer's, whose chats come over.
pub fn file_bots() -> Vec<Sample> {
    let grok = vec![ready(0, "persona", "persona.md"), ready(1, "memory", "memory.md"), ready(2, "skill", "garden-notes"), item("item-3", "secret", "GARDEN_TOKEN", "skipped", "Add this key to your vault yourself.")];
    let mut patch = vec![ready(0, "persona", "Persona"), ready(1, "memory", "Memory 1"), ready(2, "memory", "Memory 2"), ready(3, "memory", "Memory 3")];
    patch.extend((0..8).map(|ix| item(&format!("item-{}", 4 + ix), "chat", &format!("Chat {}", ix + 1), "ready", "Comes over as a conversation.")));
    vec![
        sample("grok-bot", new_bot("grok-bot-garden", "Grok Garden", look("mint", "round"), grok, &["Persona", "1 memory", "1 skill"], Some("1 Vault key")), "Tends garden notes", &[("key", "GARDEN_TOKEN")]),
        sample("open-bot", new_bot("open-bot-patch", "Patch", look("lime", "bloom"), patch, &["Persona", "3 memories", "8 chats"], None), "Keeps notes tidy", &[]),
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

fn counted(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

fn need_label(_kind: &str, name: &str) -> String {
    format!("Add {name}")
}

/// A Vault API key left to set up, as the box words its reminder item.
fn need(kind: &str, name: &str, done: bool, shared: Vec<Value>) -> Value {
    let state = if done { "done" } else { "todo" };
    let label = need_label(kind, name);
    let mut out = json!({ "kind": "key", "name": name, "title": format!("Add {name} to Vault"), "action": "Add", "label": label, "state": state });
    if !shared.is_empty() {
        out["bots"] = json!(shared);
    }
    out
}

/// A bot the import makes, as `kuvo/bots` lists it (using its exact previewed look and job).
pub fn made_bot(id: &str, name: &str, face: Value, job: &str, now: f64) -> Value {
    let short = id.trim_start_matches("bot_");
    json!({
        "id": id,
        "session": format!("ses_{short}"),
        "name": name,
        "look": face,
        "job": job,
        "jobDetails": "Every morning, read what changed overnight and send a short digest: the few things that matter, a line each.\n\nImported skills live in your workspace at .opencode/skills.",
        "paused": false,
        "watching": 0,
        "agents": false,
        "model": { "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" },
        "folder": format!("{HOME}/.kuvo-code/bots/{short}"),
        "created": super::bots::made_at(now),
        "now": { "working": 0, "asking": 0, "state": "idle", "since": now },
    })
}

/// A bot created during stand-in apply: (id, name, look, job).
pub type MadeBot = (String, String, Value, String);

impl BotImport {
    /// OpenClaw's three bots and Hermes Agent's two, found at their usual folders.
    pub fn sample() -> BotImport {
        let mut bots = sample_bots();
        bots.extend(file_bots());
        BotImport { on: true, sources: sample_sources(), bots, ..BotImport::default() }
    }

    /// Vault key `id` (`key:NAME`) is satisfied now.
    pub fn set_done(&mut self, id: &str) {
        self.done.insert(id.to_owned());
    }

    /// Finishes a held running run, returning newly created bots.
    pub fn finish_held(&mut self) -> Vec<MadeBot> {
        let Some(mut run) = self.run.take() else { return Vec::new() };
        let mut made = Vec::new();
        for bot in &mut run.bots {
            if matches!(bot.state.as_str(), "working" | "waiting") {
                if let Some(reason) = self.fail.get(&bot.key).cloned() {
                    bot.state = "failed".into();
                    bot.reason = Some(reason);
                } else if bot.decision == "update" {
                    bot.state = "updated".into();
                    let id = bot.bot_id.clone().unwrap_or_else(|| format!("bot_{}", bot.name.to_lowercase().replace(' ', "_")));
                    bot.bot_id = Some(id.clone());
                    bot.session = Some(format!("ses_{}", id.trim_start_matches("bot_")));
                } else {
                    let id = format!("bot_{}", bot.name.to_lowercase().replace(' ', "_"));
                    let job = self.bots.iter().find(|s| s.bot["key"] == bot.key.as_str()).map(|s| s.job.clone()).unwrap_or_default();
                    bot.state = "imported".into();
                    bot.bot_id = Some(id.clone());
                    bot.session = Some(format!("ses_{}", id.trim_start_matches("bot_")));
                    made.push((id.clone(), bot.name.clone(), bot.look.clone(), job));
                    self.brought.retain(|(each, ..)| each != &bot.key);
                    self.dismissed.remove(&id);
                    self.brought.push((bot.key.clone(), id, bot.name.clone(), bot.look.clone(), bot.needs.clone()));
                }
            }
        }
        run.state = "done".into();
        self.run = Some(run);
        made
    }

    /// Marks the current run as unseen (as if it finished while the user was away).
    pub fn set_unseen(&mut self) {
        if let Some(run) = &mut self.run {
            run.seen = false;
        }
    }

    /// Clears the current run.
    pub fn clear_run(&mut self) {
        self.run = None;
    }

    /// Lets go of every bot whose needs are all done.
    fn settle(&mut self) {
        let done = self.done.clone();
        self.brought.iter_mut().for_each(|(.., needs)| {
            if needs.iter().all(|(kind, need)| done.contains(&format!("{kind}:{need}"))) {
                needs.clear();
            }
        });
    }

    fn reminders(&mut self) -> Value {
        let done = self.done.clone();
        let mut shared: BTreeMap<(String, String), Vec<Value>> = BTreeMap::new();
        for (_, id, name, face, needs) in &self.brought {
            if self.dismissed.contains(id) {
                continue;
            }
            for (kind, need_name) in needs {
                if !done.contains(&format!("{kind}:{need_name}")) {
                    shared.entry((kind.clone(), need_name.clone())).or_default().push(json!({ "id": id, "name": name, "look": face }));
                }
            }
        }
        let reminders: Vec<Value> = self
            .brought
            .iter()
            .filter(|(_, id, _, _, needs)| !needs.is_empty() && !self.dismissed.contains(id))
            .filter_map(|(_, id, name, face, needs)| {
                let items: Vec<Value> = needs
                    .iter()
                    .filter(|(kind, need_name)| !done.contains(&format!("{kind}:{need_name}")))
                    .map(|(kind, need_name)| {
                        let bots = shared.get(&(kind.clone(), need_name.clone())).cloned().unwrap_or_default();
                        self::need(kind, need_name, false, bots)
                    })
                    .collect();
                if items.is_empty() {
                    return None;
                }
                Some(json!({ "bot": id, "name": name, "look": face, "title": format!("Finish bringing {name} over"), "items": items }))
            })
            .collect();
        self.settle();
        json!({ "reminders": reminders })
    }

    fn run_snapshot(&self, run: &StandInRun) -> Value {
        let mut shared: BTreeMap<(String, String), Vec<Value>> = BTreeMap::new();
        for bot in &run.bots {
            if !matches!(bot.state.as_str(), "imported" | "updated") {
                continue;
            }
            for (kind, name) in &bot.needs {
                if !self.done.contains(&format!("{kind}:{name}")) {
                    let mut entry = json!({ "name": bot.name, "look": bot.look });
                    if let Some(id) = &bot.bot_id {
                        entry["id"] = json!(id);
                    }
                    shared.entry((kind.clone(), name.clone())).or_default().push(entry);
                }
            }
        }

        let mut bots_json = Vec::new();
        let mut groups: Vec<(String, String, Vec<Value>)> = Vec::new();
        let mut ok = 0usize;
        let mut failed_names = Vec::new();
        let mut has_needs = false;

        for bot in &run.bots {
            let finished = matches!(bot.state.as_str(), "imported" | "updated");
            if finished {
                ok += 1;
            } else if bot.state == "failed" {
                failed_names.push(bot.name.clone());
            }
            let needs: Vec<Value> = if finished {
                bot.needs
                    .iter()
                    .filter(|(kind, name)| !self.done.contains(&format!("{kind}:{name}")))
                    .map(|(kind, name)| {
                        let bots = shared.get(&(kind.clone(), name.clone())).cloned().unwrap_or_default();
                        let mut out = json!({ "kind": kind, "name": name, "label": need_label(kind, name) });
                        if !bots.is_empty() {
                            out["bots"] = json!(bots);
                        }
                        out
                    })
                    .collect()
            } else {
                Vec::new()
            };
            if !needs.is_empty() {
                has_needs = true;
            }
            let status = match bot.state.as_str() {
                "waiting" => Some("Waiting"),
                "working" => Some("Working…"),
                "updated" => Some("Updated"),
                _ => None,
            };
            let mut v = json!({
                "key": bot.key,
                "name": bot.name,
                "look": bot.look,
                "source": bot.source,
                "sourceName": bot.source_name,
                "decision": bot.decision,
                "state": bot.state,
                "needs": needs,
            });
            if let Some(status) = status {
                v["status"] = json!(status);
            }
            if let Some(id) = &bot.bot_id {
                v["botId"] = json!(id);
            }
            if let Some(session) = &bot.session {
                v["session"] = json!(session);
            }
            if let Some(reason) = &bot.reason {
                v["reason"] = json!(reason);
            }
            bots_json.push(v.clone());
            if let Some((_, _, list)) = groups.iter_mut().find(|(s, n, _)| *s == bot.source && *n == bot.source_name) {
                list.push(v);
            } else {
                groups.push((bot.source.clone(), bot.source_name.clone(), vec![v]));
            }
        }

        let total = run.bots.len();
        let all_updates = !run.bots.is_empty() && run.bots.iter().all(|b| b.decision == "update");
        let single_name = (total == 1).then(|| run.bots[0].name.as_str()).unwrap_or("Your bot");
        let (title, subtitle, first_run_subtitle, first_run_note) = if run.state == "running" {
            let title = if total == 1 {
                if all_updates { format!("Updating {single_name}…") } else { format!("Bringing {single_name} over…") }
            } else if all_updates {
                format!("Updating {}…", counted(total, "bot", "bots"))
            } else {
                format!("Bringing {} over…", counted(total, "bot", "bots"))
            };
            let subtitle = if total == 1 {
                format!("You can keep using Kuvo — {single_name} will appear in your sidebar.")
            } else {
                "You can keep using Kuvo. Bots appear in your sidebar as they finish.".to_owned()
            };
            (title, subtitle, "Copying their personas, memories and skills to Kuvo.".to_owned(), None)
        } else {
            let note = (has_needs && ok > 0).then(|| "Some still need a key. You’ll see it in their chat.".to_owned());
            if failed_names.is_empty() {
                let title = if total == 1 { format!("{single_name} is in Kuvo") } else { format!("All {total} bots are in Kuvo") };
                let subtitle = if has_needs {
                    "Open a bot to start talking, or add what’s still needed below.".to_owned()
                } else {
                    "Open a bot to start talking.".to_owned()
                };
                let fr = if total == 1 { "It’ll be waiting in Bots when setup finishes.".to_owned() } else { "They’ll be waiting in Bots when setup finishes.".to_owned() };
                (title, subtitle, fr, note)
            } else if ok > 0 {
                let title = format!("{ok} of {total} bots are in Kuvo");
                let subtitle = if failed_names.len() == 1 {
                    format!("{} didn’t come over. You can try it again below.", failed_names[0])
                } else {
                    format!("{} bots didn’t come over. You can try them again below.", failed_names.len())
                };
                (title, subtitle.clone(), subtitle, note)
            } else {
                let title = if total == 1 { format!("{single_name} didn’t come over") } else { format!("0 of {total} bots are in Kuvo") };
                let subtitle = if failed_names.len() == 1 {
                    format!("{} didn’t come over. You can try it again below.", failed_names[0])
                } else {
                    "You can try them again below.".to_owned()
                };
                (title, subtitle.clone(), subtitle, note)
            }
        };

        let groups_json: Vec<Value> = groups.into_iter().map(|(source, name, bots)| json!({ "source": source, "name": name, "bots": bots })).collect();
        let mut out = json!({
            "id": run.id,
            "state": run.state,
            "title": title,
            "subtitle": subtitle,
            "firstRunSubtitle": first_run_subtitle,
            "oneBot": total == 1,
            "groups": groups_json,
            "bots": bots_json,
        });
        if let Some(note) = first_run_note {
            out["firstRunNote"] = json!(note);
        }
        out
    }

    /// The asked sources' bots as a preview says them: each brought over here since says it's up
    /// to date.
    fn preview(&mut self, asked: Vec<String>) -> Value {
        let mut groups = Vec::new();
        let mut all = Vec::new();
        let mut folded = Vec::new();
        for source in &asked {
            let mut bots: Vec<Value> = self
                .bots
                .iter()
                .filter(|sample| sample.source == *source)
                .map(|sample| {
                    let mut bot = sample.bot.clone();
                    if let Some((_, id, _, face, _)) = self.brought.iter().find(|(key, ..)| bot["key"] == key.as_str()) {
                        bot["existingBot"] = json!(id);
                        bot["look"] = face.clone();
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
            bots.sort_by_key(|bot| match bot["state"].as_str() {
                Some("new") => 0,
                Some("update") => 1,
                _ => 2,
            });
            let name = source_name(source);
            for bot in &bots {
                if bot["state"] == "upToDate" {
                    folded.push(json!({
                        "key": bot["key"],
                        "name": bot["name"],
                        "look": bot["look"],
                        "sourceName": name,
                    }));
                }
            }
            let active: Vec<&Value> = bots.iter().filter(|b| b["state"] != "upToDate").collect();
            let has_new = active.iter().any(|b| b["state"] == "new");
            let count = counted(bots.len(), "bot", "bots");
            let chats = bots.iter().any(|bot| bot["items"].as_array().into_iter().flatten().any(|item| item["kind"] == "chat"));
            let history = if chats { "Past chats come over as conversations.".to_owned() } else { format!("Past chats stay in {name}. Its memories keep what it learned.") };
            let choose_title = if has_new { format!("{name} · {}", counted(active.len(), "bot", "bots")) } else { name.to_owned() };
            all.extend(bots.clone());
            let mut g = json!({
                "source": source,
                "name": name,
                "title": format!("{name} · {count}"),
                "chooseTitle": choose_title,
                "history": history,
                "bots": bots
            });
            if has_new {
                g["chooseHistory"] = json!(history);
            }
            groups.push(g);
        }
        self.previews += 1;
        let token = format!("tok_{}", self.previews);
        self.current = Some(token.clone());
        let mut answer = json!({ "token": token, "groups": groups, "bots": all });
        if !folded.is_empty() {
            let n = folded.len();
            answer["upToDate"] = json!({
                "count": n,
                "label": format!("{} already in Kuvo", counted(n, "bot", "bots")),
                "bots": folded,
            });
        }
        if !all.is_empty() && all.iter().all(|b| b["state"] == "upToDate") {
            let n = all.len();
            answer["nothingNew"] = json!(if n == 1 {
                format!("Nothing new to bring over. {} on this Mac is up to date.", all[0]["name"].as_str().unwrap_or("Your bot"))
            } else {
                format!("Nothing new to bring over. All {n} bots on this Mac are up to date.")
            });
        }
        if let [one] = asked.as_slice() {
            answer["source"] = json!(one);
            answer["sourceName"] = json!(source_name(one));
        }
        answer
    }

    /// Current run frame for `kuvo/bot-import/run/events`.
    pub fn run_event_frame(&self) -> Value {
        let run = self.run.as_ref().map(|r| self.run_snapshot(r));
        json!({ "run": run })
    }

    /// Answers a bot-import route; the bots it made, to list.
    pub fn answer(&mut self, method: &str, path: &str, body: &Value) -> Option<((u16, Value), Vec<MadeBot>)> {
        if !self.on {
            return None;
        }
        let (route, query) = path.split_once('?').unwrap_or((path, ""));
        let said = match (method, route) {
            ("GET", "kuvo/bot-import/sources") => (200, json!({ "sources": self.sources })),
            ("POST", "kuvo/bot-import/preview") => {
                let one = |asked: &Value| match asked["source"].as_str() {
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
                if self.run.as_ref().is_some_and(|r| r.state == "running") {
                    return Some(((409, json!({ "message": "An import is already running." })), Vec::new()));
                }
                if std::mem::take(&mut self.expire_next) || self.current.as_deref() != body["token"].as_str() {
                    self.current = None;
                    return Some(((400, json!({ "message": "Preview the source again before importing.", "reason": "previewExpired" })), Vec::new()));
                }
                self.current = None;
                return Some(self.apply(body));
            }
            ("GET", "kuvo/bot-import/run") => {
                let open = query.split('&').any(|p| p == "open=1");
                if open && let Some(run) = &mut self.run && run.state == "done" {
                    if run.seen {
                        self.run = None;
                    } else {
                        run.seen = true;
                    }
                }
                let snap = self.run.as_ref().map(|r| self.run_snapshot(r));
                (200, json!({ "run": snap }))
            }
            ("POST", "kuvo/bot-import/run/retry") => {
                let key = body["key"].as_str().unwrap_or_default().to_owned();
                return Some(self.retry(&key));
            }
            ("POST", "kuvo/bot-import/run/done") => {
                if self.run.as_ref().is_some_and(|r| r.state == "running") {
                    return Some(((409, json!({ "message": "An import is still running." })), Vec::new()));
                }
                self.run = None;
                (200, json!({ "ok": true }))
            }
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

    fn apply(&mut self, body: &Value) -> ((u16, Value), Vec<MadeBot>) {
        let choices = body["bots"].as_array().cloned().unwrap_or_default();
        let mut run_bots = Vec::new();
        let mut made = Vec::new();
        let mut ix = 0usize;
        for sample in self.bots.clone() {
            let bot = &sample.bot;
            let key = bot["key"].as_str().unwrap_or_default();
            let Some(choice) = choices.iter().find(|choice| choice["key"] == key) else { continue };
            let decision = choice["decision"].as_str().unwrap_or("leave");
            if decision == "leave" {
                continue;
            }
            let name = bot["name"].as_str().unwrap_or_default().to_owned();
            let face = bot["look"].clone();
            let existing = bot["existingBot"].as_str().map(str::to_owned).or_else(|| self.brought.iter().find(|(each, ..)| each == key).map(|(_, id, ..)| id.clone()));
            let (state, bot_id, session, reason) = match self.hold_at {
                Some(limit) if ix == limit => ("working".to_owned(), existing, None, None),
                Some(limit) if ix > limit => ("waiting".to_owned(), existing, None, None),
                _ => match (decision, self.fail.get(key)) {
                    (_, Some(reason)) => ("failed".to_owned(), None, None, Some(reason.clone())),
                    ("update", None) => {
                        let id = existing.unwrap_or_else(|| format!("bot_{}", name.to_lowercase().replace(' ', "_")));
                        let ses = format!("ses_{}", id.trim_start_matches("bot_"));
                        ("updated".to_owned(), Some(id), Some(ses), None)
                    }
                    (_, None) => {
                        let id = format!("bot_{}", name.to_lowercase().replace(' ', "_"));
                        let ses = format!("ses_{}", id.trim_start_matches("bot_"));
                        made.push((id.clone(), name.clone(), face.clone(), sample.job.clone()));
                        ("imported".to_owned(), Some(id), Some(ses), None)
                    }
                },
            };
            if matches!(state.as_str(), "imported" | "updated")
                && let Some(id) = &bot_id
            {
                self.brought.retain(|(each, ..)| each != key);
                self.dismissed.remove(id);
                self.brought.push((key.to_owned(), id.clone(), name.clone(), face.clone(), sample.needs.clone()));
            }
            run_bots.push(RunBot {
                key: key.to_owned(),
                name,
                look: face,
                source: sample.source.clone(),
                source_name: source_name(&sample.source).to_owned(),
                decision: decision.to_owned(),
                state,
                bot_id,
                session,
                reason,
                needs: sample.needs.clone(),
            });
            ix += 1;
        }
        if run_bots.is_empty() {
            return ((400, json!({ "message": "Choose at least one bot to bring over." })), Vec::new());
        }
        self.runs += 1;
        let running = self.hold_at.is_some_and(|limit| limit < run_bots.len());
        let run = StandInRun {
            id: format!("run_{}", self.runs),
            state: if running { "running".into() } else { "done".into() },
            seen: !running,
            bots: run_bots,
        };
        let snap = self.run_snapshot(&run);
        let bots = snap["bots"].clone();
        self.run = Some(run);
        ((200, json!({ "run": snap, "bots": bots })), made)
    }

    fn retry(&mut self, key: &str) -> ((u16, Value), Vec<MadeBot>) {
        let Some(mut run) = self.run.take() else {
            return ((404, json!({ "message": "There is no import to try again." })), Vec::new());
        };
        if run.state == "running" {
            self.run = Some(run);
            return ((409, json!({ "message": "An import is already running." })), Vec::new());
        }
        let mut made = Vec::new();
        let Some(bot) = run.bots.iter_mut().find(|b| b.key == key) else {
            self.run = Some(run);
            return ((404, json!({ "message": "That bot wasn’t in this import." })), Vec::new());
        };
        if bot.state != "failed" {
            self.run = Some(run);
            return ((400, json!({ "message": "That bot didn’t fail." })), Vec::new());
        }
        // Retry succeeds unless still marked failing.
        if let Some(reason) = self.fail.get(key).cloned() {
            bot.reason = Some(reason);
        } else if bot.decision == "update" {
            let id = bot.bot_id.clone().unwrap_or_else(|| format!("bot_{}", bot.name.to_lowercase().replace(' ', "_")));
            bot.state = "updated".into();
            bot.bot_id = Some(id.clone());
            bot.session = Some(format!("ses_{}", id.trim_start_matches("bot_")));
            bot.reason = None;
        } else {
            let id = format!("bot_{}", bot.name.to_lowercase().replace(' ', "_"));
            let job = self.bots.iter().find(|s| s.bot["key"] == key).map(|s| s.job.clone()).unwrap_or_default();
            bot.state = "imported".into();
            bot.bot_id = Some(id.clone());
            bot.session = Some(format!("ses_{}", id.trim_start_matches("bot_")));
            bot.reason = None;
            made.push((id.clone(), bot.name.clone(), bot.look.clone(), job));
            self.brought.retain(|(each, ..)| each != key);
            self.dismissed.remove(&id);
            self.brought.push((key.to_owned(), id, bot.name.clone(), bot.look.clone(), bot.needs.clone()));
        }
        let snap = self.run_snapshot(&run);
        self.run = Some(run);
        ((200, json!({ "run": snap })), made)
    }
}
