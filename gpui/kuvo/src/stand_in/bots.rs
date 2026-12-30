//! The stand-in box's bots, in a box's own shapes (PROTOCOL.md, `kuvo/bots`): the list with what
//! each is doing now, what it holds for another computer and what one refused; what New Bot offers
//! (`kuvo/bots/templates`); making, changing and deleting one; the bots of your other computers and
//! what deleting each takes with it, in its words; and a bot's sessions
//! (`kuvo/work?bot=`). As a box does, it decides what a bot may be: the app draws what it says.

use std::collections::HashMap;

use kuvo_protocol::bot_words;
use serde_json::{Map, Value, json};

use super::{HOME, HOUR};

/// When a bot was made, as the box writes it (an ISO 8601 time).
pub(crate) fn made_at(ms: f64) -> String {
    let seconds = (ms / 1000.).floor() as i64;
    let (year, month, day) = crate::time::civil(seconds.div_euclid(86_400));
    let of_day = seconds.rem_euclid(86_400);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000Z", of_day / 3600, of_day / 60 % 60, of_day % 60)
}

/// How many can be pinned.
const MOST_PINS: usize = 9;

const COLORS: &[&str] = &["mint", "sky", "indigo", "violet", "pink", "coral", "orange", "amber", "lime", "graphite", "black", "white"];
const SHAPES: &[&str] = &["round", "squircle", "pebble", "gem", "bloom", "loaf", "capsule", "dome"];
const FACES: &[&str] = &["calm", "happy", "sleepy", "wink", "curious", "bright"];
const MATERIALS: &[&str] = &["flat", "plush", "sticker", "matrix", "yarn"];

/// Every look in `value` that names no material gets one, by its colour.
pub fn mix_materials(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(mix_materials),
        Value::Object(fields) => {
            if let (Some(color), true, false) = (fields.get("color").and_then(Value::as_str), fields.contains_key("face"), fields.contains_key("material")) {
                let material = match color {
                    "sky" | "violet" | "amber" => "plush",
                    "coral" | "pink" => "sticker",
                    "lime" | "indigo" | "teal" => "matrix",
                    "mint" | "orange" => "yarn",
                    _ => return,
                };
                fields.insert("material".into(), material.into());
            } else {
                fields.values_mut().for_each(mix_materials);
            }
        }
        _ => {}
    }
}

/// The stand-in's bots.
#[derive(Default)]
pub struct Bots {
    stopped_work: std::collections::HashSet<String>,
    work_overrides: HashMap<String, Vec<Value>>,
    pub bots: Vec<Value>,
    pub last_replies: HashMap<String, String>,
    pub held: Vec<Value>,
    pub refused: Vec<Value>,
    /// The bots of your other computers, as each last told this box: a change to one is held for
    /// its computer.
    pub elsewhere: Vec<Value>,
    /// The order bots were in as one last moved: it keeps its place.
    placed: Vec<String>,
    pub(super) notes: super::bot_notes::BotNotes,
    /// New Bot requests answered, by their id.
    made: HashMap<String, Value>,
    edited_personality: Option<Value>,
    next: u64,
    /// Its list can't be read now (503).
    pub down: bool,
    /// Your other computers whose first copy of their bots is still coming (`pendingComputers`),
    /// by name: their bots aren't listed until it comes.
    pub pending: Vec<String>,
    /// The Work Queue as a bot's page reads it (`Null`: the read failed); none, an empty list.
    pub page_queue: Option<Value>,
    /// What a bot can be set to can't be read.
    pub offers_fail: bool,
    /// It's from before a bot's material could be picked.
    pub no_materials: bool,
    pub mixed_materials: bool,
    /// COMPAT(2027-06-22): it lists a bot's work whole, as a box from before `work=short`, with the
    /// bots it takes work from.
    pub lists_work_whole: bool,
    /// COMPAT(2027-06-25): its short page has the bots a bot takes work from, as before 0.8.0-beta.104.
    pub says_who_hands_work: bool,
    /// It can't check what it holds now: `held` and `refused` are left out of its list.
    pub unsealed: bool,
    /// Nothing can be made or changed now (503, as with its engine stopped).
    pub stopped: bool,
    /// It keeps New Bot's typed job over a template's and takes a null personality
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// (`bots.make.job`); without, it makes a bot as a box from before did.
    pub keeps_job: bool,
    /// It makes a bot without a name, which names itself (`bots.make.unnamed`).
    pub names_itself: bool,
    /// When a bot's job last changed, by its id (`jobChanged`).
    pub job_changed: HashMap<String, f64>,
    /// The bot that last changed each one's job, by name.
    pub job_by: HashMap<String, String>,
    /// Chief, the setup's main bot, where it names one (`bots.primary`).
    pub primary: Option<Primary>,
    /// The box says Chief is still on its way (`primaryComing`), while it names none.
    pub primary_coming: bool,
    /// What's pinned, by id; none, nothing was yet, so Chief is.
    pub pins: Option<Vec<String>>,
    /// The main computer that hasn't heard of a pin (`waiting`).
    pub pins_waiting: Option<Value>,
    /// Its pins can't be read now, and a change can't be saved (503).
    pub pins_down: bool,
    /// The changes to the pins, as they came.
    pub pin_changes: Vec<String>,
}

/// Chief, as a box keeps it: its id, and what it has to think with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Primary {
    pub bot: String,
    /// Chief's computer has a coding agent signed in.
    pub signed_in: bool,
    /// Who'll answer once it's here ("Claude Code"), while Chief has no model.
    pub comes: Option<String>,
    /// How it stands with a model that needs no account.
    pub free: Free,
    /// The computer Chief lives on, by its key, where it isn't this one.
    pub computer: Option<String>,
    /// A box from before the guide (`bots.primary` alone): it names Chief, nothing more.
    pub older: bool,
}

/// A model that needs no account, as the box has it (`free.model`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Free {
    #[default]
    Offered,
    Coming,
    Failed,
    Learns,
    None,
    Given,
}

impl Primary {
    /// Nothing answers him yet: what's sent to him waits, with this under it where it's known what
    /// for. None where something does (or his own computer's box says).
    pub(super) fn waits(&self) -> Option<Option<String>> {
        let answers = self.signed_in || self.free == Free::Given || self.older || self.computer.is_some();
        (!answers).then(|| self.guide()["comes"]["words"].as_str().map(str::to_owned))
    }

    /// What a box says to draw around its conversation (`primaryGuide`), in a box's words.
    fn guide(&self) -> Value {
        let mut guide = json!({});
        if self.signed_in {
            return guide;
        }
        if self.free != Free::Given {
            guide["signIn"] = json!({ "words": "I need one agent to start.", "agents": [{ "account": "claude-code", "name": "Claude Code" }], "more": "More agents…" });
        }
        if let Some(computer) = &self.computer {
            guide["signIn"]["computer"] = json!(computer);
            return guide;
        }
        guide["free"] = match self.free {
            Free::Offered => json!({ "state": "offered", "label": "Use a Free Model" }),
            Free::Coming => json!({ "state": "coming", "words": "Free models need no account. I’ll start on one that doesn’t learn from what you send.", "now": "Installing OpenCode, which runs them" }),
            Free::Failed => json!({ "state": "failed", "words": "OpenCode couldn’t be downloaded: there’s no connection.", "label": "Try Again" }),
            Free::Learns => json!({ "state": "learns", "words": "Every model that’s free right now may learn from what you send. This would be Big Pickle.", "model": "Big Pickle", "label": "Use It Anyway" }),
            Free::None => json!({ "state": "none", "words": "OpenCode has no free model right now." }),
            Free::Given => json!({ "state": "given", "words": "I’m on Hy4.1 flash. It’s free, and doesn’t learn from what you send.", "model": "Hy4.1 flash" }),
        };
        let comes = if self.free == Free::Coming { Some("a free model") } else { self.comes.as_deref() };
        if let Some(name) = comes {
            guide["comes"] = json!({ "name": name, "words": format!("Goes to {name} as soon as it’s ready") });
        }
        guide
    }
}

/// Chief's own conversation.
pub(super) const CHIEF: &str = "ses_chief";

/// Chief's greeting, as a fresh setup's box writes it.
pub const CHIEF_GREETING: &str = "Hi, I'm Chief. I run things for you in Kuvo: I can do quick things myself, hand bigger work to sessions and your other bots, keep track of it, and tell you when something needs you. What should we get done, or want a quick look around?";

impl Bots {
    /// The sample bots, as they'd be at `now`.
    pub fn sample(now: f64) -> Bots {
        let bot = |id: &str, name: &str, color: &str, shape: &str, job: &str, details: &str, personality: Option<&str>, now_: Value| {
            let short = id.trim_start_matches("bot_");
            let mut bot = json!({
                "id": id, "session": format!("ses_{short}"), "name": name,
                "look": { "color": color, "shape": shape, "face": "calm" },
                "job": job, "jobDetails": details, "paused": false, "watching": 0, "agents": false,
                "model": { "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" },
                "folder": format!("{HOME}/.kuvo-code/bots/{short}"), "created": made_at(now - 30.0 * 24.0 * HOUR),
                "now": now_,
            });
            if let Some(personality) = personality {
                bot["personality"] = json!(personality);
            }
            bot
        };
        let mut mira = bot(
            "bot_mira", "Mira", "sky", "round", "Looks after the website",
            "Keeps the sign-up flow working, reviews what changes on the site each morning, and starts a session for anything that breaks.",
            Some("preset.mentor"), json!({ "working": 1, "asking": 1, "state": "needsYou", "since": now - 60_000.0 }),
        );
        mira["project"] = json!(format!("{HOME}/Projects/website"));
        Bots {
            stopped_work: Default::default(),
            work_overrides: HashMap::new(),
            bots: vec![
                mira,
                bot("bot_inbox", "Inbox Helper", "coral", "squircle", "Drafts replies to support mail", "", Some("preset.cheerful"), json!({ "working": 0, "asking": 1, "state": "needsYou", "since": now - 600_000.0 })),
                // One with no session listed (its row shows its job), and one whose newest finished.
                bot("bot_release", "Release Captain", "lime", "pebble", "Ships a beta every Friday", "", None, json!({ "working": 0, "asking": 0, "state": "idle", "since": now - HOUR })),
                bot("bot_docs", "Docs Keeper", "violet", "gem", "Keeps the docs matching the code", "", Some("preset.perfectionist"), json!({ "working": 0, "asking": 0, "finished": now - 3.0 * HOUR, "state": "done", "since": now - 3.0 * HOUR })),
            ],
            // A rename made from another of your clients for a bot that lives on a Mac that's away.
            held: vec![json!({ "bot": "bot_scout", "box": "key_studio-mini", "computer": "studio-mini", "name": "Scout", "look": { "color": "amber", "shape": "gem", "face": "calm" }, "change": { "name": "Scout", "job": { "line": "Watches CI", "details": "" } }, "since": now - 2.0 * HOUR })],
            refused: Vec::new(),
            placed: Vec::new(),
            elsewhere: vec![
                // (On studio-mini, which is away: when it was last heard from, as the box says it.)
                {
                    let mut scout = elsewhere("bot_scout", "ses_scout", "Scout", json!({ "color": "amber", "shape": "gem", "face": "calm" }), "Watches the checks", ("studio-mini", "mac"));
                    scout["away"] = json!(true);
                    scout["lastSeen"] = json!(now - 3.0 * HOUR);
                    scout["now"] = json!({ "working": 0, "asking": 0, "finished": now - 5.0 * HOUR, "state": "idle", "since": now - 5.0 * HOUR });
                    scout
                },
                // (On lab, idle: what it did last, as lab last said.)
                {
                    let mut wren = elsewhere("bot_wren", "ses_wren", "Wren", json!({ "color": "mint", "shape": "bloom", "face": "calm" }), "Builds the nightly", ("lab", "machine"));
                    wren["now"] = json!({ "working": 0, "asking": 0, "finished": now - 40.0 * 60_000.0, "state": "idle", "since": now - 40.0 * 60_000.0 });
                    wren
                },
            ],
            last_replies: HashMap::new(),
            notes: Default::default(),
            made: HashMap::new(),
            edited_personality: None,
            next: 1,
            down: false,
            pending: Vec::new(),
            page_queue: None,
            offers_fail: false,
            no_materials: false,
            mixed_materials: false,
            lists_work_whole: false,
            says_who_hands_work: false,
            unsealed: false,
            stopped: false,
            keeps_job: true,
            names_itself: true,
            job_changed: HashMap::new(),
            job_by: HashMap::new(),
            primary: None,
            primary_coming: false,
            pins: None,
            pins_waiting: None,
            pins_down: false,
            pin_changes: Vec::new(),
        }
    }

    pub(super) fn set_job(&mut self, bot: &str, job: &str) {
        if let Some(bot) = self.bots.iter_mut().find(|each| each["id"] == bot) { bot["jobDetails"] = json!(job); }
    }

    /// Chief, made as a fresh setup makes it (its greeting there), first in its list.
    pub fn add_chief(&mut self, now: f64, signed_in: bool) {
        self.bots.retain(|bot| bot["id"] != json!("bot_chief"));
        self.bots.insert(0, json!({
            "id": "bot_chief", "session": CHIEF, "name": "Chief",
            "look": { "color": "indigo", "shape": "round", "face": "bright" },
            "job": "Your main bot",
            "jobDetails": "", "paused": false, "watching": 0, "agents": false, "personality": "preset.mentor",
            "folder": format!("{HOME}/.kuvo-code/bots/chief"), "created": made_at(now - 60_000.0),
            "now": { "working": 0, "asking": 0, "finished": now - 60_000.0, "state": "done", "since": now - 60_000.0 },
        }));
        self.primary = Some(Primary { bot: "bot_chief".into(), signed_in, ..Primary::default() });
    }

    /// What Chief runs on from now, the once he gets it: made before any sign-in he has no model,
    /// and the box gives him one as soon as there is one.
    pub(super) fn chief_gets_a_model(&mut self) -> Option<Value> {
        let chief = self.primary.as_ref().filter(|chief| chief.signed_in && chief.computer.is_none())?;
        let bot = self.bots.iter_mut().find(|bot| bot["id"] == json!(chief.bot) && bot["model"].is_null())?;
        let (model, _) = chiefs_model();
        bot["model"] = json!({ "providerID": model["providerID"], "id": model["id"], "variant": "high" });
        Some(bot["model"].clone())
    }

    /// One more bot, idle (the cost's measure fills a sidebar with them).
    pub(super) fn change_rows(&mut self, change: impl FnOnce(&mut Vec<Value>)) {
        change(&mut self.bots);
    }

    pub fn add(&mut self, id: &str, name: &str, look: Value, now: f64) {
        let short = id.trim_start_matches("bot_");
        self.bots.push(json!({
            "id": id, "session": format!("ses_{short}"), "name": name, "look": look,
            "job": "Keeps the docs in step", "jobDetails": "", "paused": false, "watching": 0, "agents": false,
            "folder": format!("{HOME}/.kuvo-code/bots/{short}"), "created": made_at(now - 30.0 * 24.0 * HOUR),
            "now": { "working": 0, "asking": 0, "state": "idle", "since": now },
        }));
    }

    fn pinned(&self) -> Vec<String> {
        self.pins.clone().unwrap_or_else(|| self.primary.iter().map(|primary| primary.bot.clone()).collect())
    }

    fn pins_said(&self) -> Value {
        let mut said = json!({ "order": self.pinned(), "most": MOST_PINS });
        if let Some(waiting) = &self.pins_waiting {
            said["waiting"] = waiting.clone();
        }
        said
    }

    /// Every bot as a box orders them: Chief, this computer's, then each other computer's by its name.
    fn order(&self) -> Vec<String> {
        let chief = self.primary.as_ref().map(|primary| primary.bot.as_str());
        let mut there: Vec<&Value> = self.elsewhere.iter().collect();
        there.sort_by_key(|bot| bot["computer"].as_str().unwrap_or_default().to_lowercase());
        let mut order: Vec<String> = self.bots.iter().chain(there).filter_map(|bot| bot["id"].as_str().map(str::to_owned)).collect();
        order.sort_by_key(|id| Some(id.as_str()) != chief);
        if self.placed.iter().all(|id| order.contains(id)) {
            order.retain(|id| !self.placed.contains(id));
            order.splice(0..0, self.placed.iter().cloned());
        }
        order
    }

    /// How many of its bots have a session waiting on you.
    pub fn asking(&self) -> usize {
        self.bots.iter().filter(|bot| bot["now"]["asking"].as_u64().unwrap_or(0) > 0).count()
    }

    /// `bot` moves to `computer` (a Mac): it no longer lists here but there, as that computer
    /// tells this box, and a change to it is held for there.
    pub fn move_away(&mut self, bot: &str, computer: &str) {
        let Some(at) = self.bots.iter().position(|each| each["id"] == json!(bot)) else { return };
        self.placed = self.order();
        let moved = self.bots.remove(at);
        self.elsewhere.retain(|each| each["id"] != json!(bot));
        self.elsewhere.push(elsewhere(bot, moved["session"].as_str().unwrap_or_default(), moved["name"].as_str().unwrap_or_default(), moved["look"].clone(), moved["job"].as_str().unwrap_or_default(), (computer, "mac")));
    }

    /// A bot that lives on another computer, as that computer last told this box.
    fn there(&self, bot: &str) -> Option<&Value> {
        self.elsewhere.iter().find(|each| each["id"] == json!(bot))
    }

    /// What `computer` refused of an edit held for `bot`, in its words.
    pub fn refuse(&mut self, bot: &str, computer: &str, message: &str, at: f64) {
        self.held.retain(|held| held["bot"] != json!(bot));
        let mut refused = json!({ "bot": bot, "box": format!("key_{computer}"), "computer": computer, "message": message, "at": at });
        if let Some(there) = self.there(bot) {
            refused["name"] = there["name"].clone();
            refused["look"] = there["look"].clone();
        }
        self.refused.push(refused);
    }

    /// The bots of your other computers as a box says them for drawing: those listed, each as you
    /// left it (a held change's name and look over its computer's) and marked waiting or
    /// refused; then any it only holds an edit for or heard a refusal of (`unlisted`).
    fn elsewhere_said(&self) -> Vec<Value> {
        let held = |id: &Value| self.held.iter().find(|held| &held["bot"] == id);
        let refused = |id: &Value| self.refused.iter().any(|refused| &refused["bot"] == id);
        let mark = |bot: &mut Value, id: &Value| {
            if let Some(held) = held(id) {
                bot["waiting"] = json!(true);
                for field in ["name", "look"] {
                    if !held["change"][field].is_null() {
                        bot[field] = held["change"][field].clone();
                    }
                }
            }
            if refused(id) {
                bot["refused"] = json!(true);
            }
        };
        let mut all: Vec<Value> = self
            .elsewhere
            .iter()
            .map(|listed| {
                let mut bot = listed.clone();
                mark(&mut bot, &listed["id"]);
                bot
            })
            .collect();
        for edit in self.held.iter().chain(&self.refused) {
            let id = &edit["bot"];
            if all.iter().any(|bot| &bot["id"] == id) || self.bots.iter().any(|bot| &bot["id"] == id) {
                continue;
            }
            let mut bot = json!({ "id": id, "box": edit["box"], "computer": edit["computer"], "unlisted": true });
            for field in ["name", "look"] {
                if !edit[field].is_null() {
                    bot[field] = edit[field].clone();
                }
            }
            mark(&mut bot, id);
            all.push(bot);
        }
        all
    }

    /// Its bots, each with what deleting it takes with it here (this Mac's box: with its wake-ups
    /// counted, and its folder on to the Trash).
    fn listed(&self) -> Vec<Value> {
        self.bots
            .iter()
            .map(said)
            .collect()
    }

    /// Its answer to `method route`, if it's one of the bots' routes. `projects`: the box's, as
    /// New Bot offers them (directory and name).
    pub fn answer(&mut self, method: &str, route: &str, query: &dyn Fn(&str) -> Option<String>, body: &Value, projects: &[(String, String)], market: &super::marketplace::Market, now: f64) -> Option<(u16, Value)> {
        let segments: Vec<&str> = route.split('/').collect();
        Some(match (method, segments.as_slice()) {
            // A model that needs no account (`free.model`), asked for or not any more.
            ("POST" | "DELETE", ["kuvo", "free-model"]) if let Some(primary) = &mut self.primary => {
                primary.free = if method == "DELETE" { Free::Offered } else if body["learns"] == json!(true) { Free::Given } else { Free::Coming };
                (200, json!({}))
            }
            ("GET", ["kuvo", "bots"]) if self.down => (503, json!({ "message": "Kuvo on this computer isn’t answering." })),
            ("GET", ["kuvo", "bots"]) => {
                // The lists, empty too; none of the three while it can't check its seals (as a box does).
                let mut said = if self.unsealed { json!({ "bots": self.listed() }) } else { json!({ "bots": self.listed(), "held": self.held, "refused": self.refused, "elsewhere": self.elsewhere_said() }) };
                for key in ["bots", "elsewhere"] {
                    for row in said.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
                        if let Some(reply) = row["id"].as_str().and_then(|id| self.last_replies.get(id)) {
                            row["lastReply"] = json!(reply);
                        }
                    }
                }
                if let Some(primary) = &self.primary {
                    said["primaryBot"] = json!(primary.bot);
                    if !primary.older {
                        said["primaryOnboardingDone"] = json!(primary.signed_in);
                        said["primaryGuide"] = primary.guide();
                    }
                }
                if self.primary.is_none() && self.primary_coming {
                    said["primaryComing"] = json!(true);
                }
                if !self.pending.is_empty() {
                    if let Some(elsewhere) = said["elsewhere"].as_array_mut() {
                        elsewhere.retain(|bot| !self.pending.iter().any(|computer| bot["computer"] == json!(computer)));
                    }
                    said["pendingComputers"] = json!(self.pending.iter().map(|computer| json!({ "id": format!("key_{computer}"), "name": computer })).collect::<Vec<_>>());
                }
                said["order"] = json!(self.order());
                if !self.pins_down {
                    said["pins"] = self.pins_said();
                }
                (200, said)
            }
            ("PUT" | "DELETE", ["kuvo", "pins", _]) if self.pins_down => (503, json!({ "message": "It couldn’t be saved: the disk is full." })),
            ("PUT" | "DELETE", ["kuvo", "pins", id]) => {
                let mut order = self.pinned();
                let there = order.iter().any(|each| each == id);
                if method == "PUT" && !there && order.len() >= MOST_PINS {
                    return Some((409, json!({ "message": "Nine are pinned. Unpin one first." })));
                }
                order.retain(|each| each != id);
                let before = body["before"].as_str();
                if method == "PUT" {
                    let at = before.and_then(|before| order.iter().position(|each| each == before)).unwrap_or(order.len());
                    order.insert(at, (*id).to_owned());
                }
                self.pin_changes.push(format!("{method} {id} {}", before.unwrap_or("-")));
                self.pins = Some(order);
                (200, self.pins_said())
            }
            ("GET", ["kuvo", "bots", id, "page"]) => {
                if self.down {return Some((503,json!({"message":"Offline"})));}
                let Some(bot)=self.listed().into_iter().find(|b|b["id"]==*id) else {
                    return Some((404,json!({"message":"Gone"})));
                };
                let (sessions,activity)=self.work(id,now);
                let mut answer=kuvo_protocol::bot_page::page(&bot,&json!({"sessions":sessions,"activity":activity}),&json!({"wakes":[],"watches":[],"paused":false}),self.page_queue.as_ref().unwrap_or(&json!({"items":[]})),now);
                let picker = || json!({"id":"choices","title":"Add Bot…","rows":[{"id":"bot_other","kind":"source","title":"Other","detail":"","meta":"","action":"add"}]});
                let before = self.lists_work_whole.then(|| [json!({"id":"sources","title":"Takes work from","note":"","rows":[]}), picker()]);
                let memory = self.notes.on_page(id, query("memory").as_deref() == Some("apart"), query("memoryFile"), now);
                answer["sections"].as_array_mut().unwrap().extend(before.into_iter().flatten().chain(memory));
                if !self.lists_work_whole && query("work").as_deref() == Some("short") {
                    let ended = sessions.iter().filter(|session| !matches!(session["state"].as_str(), Some("working" | "asking" | "idle"))).count();
                    kuvo_protocol::bot_page::short(&mut answer, Some(ended));
                    if self.says_who_hands_work {
                        let sections = answer["sections"].as_array_mut().unwrap();
                        let from = sections.iter_mut().find(|section| section["id"] == "from").unwrap();
                        from["rows"].as_array_mut().unwrap().push(json!({"id":"bots","kind":"bots","title":"Other bots","detail":"Can hand it work that fits its job","meta":"None","action":"bots"}));
                        sections.push(picker());
                    }
                }
                match self.job_changed.get(*id) {
                    Some(at) => answer["jobChanged"] = json!(at),
                    None => {}
                }
                if self.primary.as_ref().is_some_and(|primary| primary.bot == *id) {
                    answer["role"] = json!(format!("{} is your main bot: it does quick things itself, starts and follows sessions, hands work to your other bots, and tells you what needs you.", bot["name"].as_str().unwrap_or_default()));
                }
                (200,answer)
            }
            ("GET" | "PUT" | "DELETE", ["kuvo", "bots", id, "memory"]) | ("POST", ["kuvo", "bots", id, "memory", "restore"]) => self.notes_answer(method, id, query, body, now),
            ("GET", ["kuvo", "bots", "templates"]) if self.offers_fail => (503, json!({ "message": "Not now." })),
            ("GET", ["kuvo", "bots", "templates"]) => {
                let mut offered = templates(projects, market);
                if self.no_materials && let Some(looks) = offered["looks"].as_object_mut() {
                    looks.remove("materials");
                }
                if let Some(edited) = &self.edited_personality
                    && let Some(custom) = offered["personalities"].as_array_mut().and_then(|options| options.iter_mut().find(|option| option["id"] == edited["id"]))
                {
                    *custom = edited.clone();
                    custom["custom"] = json!(true);
                }
                (200, offered)
            }
            ("PATCH", ["kuvo", "personalities", "custom.pirate"]) => {
                match (body["name"].as_str(), body["description"].as_str()) {
                    (Some(name), Some(description)) if !name.is_empty() && !description.is_empty() => {
                        let changed = json!({ "id": "custom.pirate", "name": name, "description": description });
                        self.edited_personality = Some(changed.clone());
                        (200, json!({ "id": "custom.pirate", "name": name, "description": description, "symbol": "person.crop.circle", "updated": now }))
                    }
                    _ => (400, json!({ "message": "A personality needs a name and a description." })),
                }
            }
            ("POST", ["kuvo", "bots"]) => self.make(body, projects, market, now),
            ("PATCH", ["kuvo", "bots", id]) => self.change(id, body, now),
            // Seen: what it finished or stopped on is read, so it's idle again (`bots.state`).
            ("POST", ["kuvo", "bots", id, "seen"]) => match self.bots.iter_mut().find(|bot| bot["id"] == json!(id)) {
                None => (404, json!({ "message": "That bot isn’t there any more." })),
                Some(bot) => {
                    if matches!(bot["now"]["state"].as_str(), Some("done" | "blocked")) {
                        bot["now"]["state"] = json!("idle");
                        bot["now"]["since"] = json!(now);
                        if let Some(now) = bot["now"].as_object_mut() {
                            now.remove("blocked");
                            now.remove("blockedBy");
                        }
                    }
                    (200, json!({}))
                }
            },
            ("POST", ["kuvo", "bots", id, "stop-all"]) => {
                self.stopped_work.insert((*id).to_owned());
                let working = self.bots.iter().find(|bot| bot["id"] == json!(id)).and_then(|bot| bot["now"]["working"].as_u64()).unwrap_or(0);
                (200, json!({ "stopped": working }))
            }
            ("DELETE", ["kuvo", "bots", id]) => self.delete(id, now),
            ("GET", ["kuvo", "work"]) => match query("bot") {
                None => (400, json!({ "message": "Say whose work: bot=<id>." })),
                Some(bot) if !self.bots.iter().any(|each| each["id"] == json!(bot)) => (404, json!({ "message": "There’s no such bot here." })),
                Some(bot) => {
                    let (sessions, activity) = self.work(&bot, now);
                    let working = activity["working"].as_u64().unwrap_or(0) + activity["asking"].as_u64().unwrap_or(0);
                    let today = if bot == "bot_mira" { json!({ "started": sessions.len(), "answered": 1, "working": working, "tokens": 2_200_000 }) } else { json!({ "started": 0, "answered": 0, "working": 0, "tokens": 0 }) };
                    (200, json!({ "bot": bot, "activity": activity, "sessions": sessions, "answered": [], "today": today, "limits": null }))
                }
            },
            _ => return None,
        })
    }

    /// A bot's sessions (`kuvo/work?bot=`'s), and what's at work of them as its Activity lists it.
    fn work(&self, bot: &str, now: f64) -> (Vec<Value>, Value) {
        let mut sessions = self.work_overrides.get(bot).cloned().unwrap_or_else(|| work(bot, now));
        if self.stopped_work.contains(bot) {
            for session in &mut sessions {
                if matches!(session["state"].as_str(), Some("working" | "asking")) {
                    session["state"] = json!("stopped");
                }
            }
        }
        let active: Vec<_> = sessions.iter().filter(|row| matches!(row["state"].as_str(), Some("working" | "asking"))).collect();
        let asking = active.iter().filter(|row| row["state"] == "asking").count();
        // The box's activity rows are a separate, smaller projection of its work.
        let activity_rows: Vec<Value> = active.iter().map(|row| {
            let fields = ["session", "title", "state", "computer", "subagent", "provider", "asking"];
            Value::Object(fields.into_iter().filter_map(|key| row.get(key).map(|value| (key.to_owned(), value.clone()))).collect())
        }).collect();
        let activity = json!({ "working": active.len() - asking, "asking": asking, "sessions": activity_rows });
        (sessions, activity)
    }

    /// What a bot's own conversation's Activity feed (`kuvo/work/background/<session>`) carries of
    /// its work, as a box sends it (#5196): its sessions at work, and those that ended
    /// (`finished`). None for a conversation that isn't a bot's.
    pub fn conversation_work(&self, session: &str, now: f64) -> Option<(Vec<Value>, Vec<Value>)> {
        let bot = self.bots.iter().find(|bot| bot["session"] == json!(session))?["id"].as_str()?.to_owned();
        let (sessions, activity) = self.work(&bot, now);
        // (Each as `kuvo/work?bot=` lists it, but for the account the box names there alone.)
        let fields = ["session", "title", "folder", "project", "provider", "startedBy", "depth", "model", "mode", "state", "started", "ended", "acknowledged", "tokens", "cost", "group"];
        let finished = sessions.into_iter().filter(|row| row["session"] != json!(session)
            && matches!(row["state"].as_str(), Some("finished" | "failed" | "stopped")))
            .map(|row| Value::Object(fields.into_iter().filter_map(|key| row.get(key).map(|value| (key.to_owned(), value.clone()))).collect()))
            // (Which list it's in, where a test leaves it out: you looked since, but at one that failed.)
            .map(|mut row| {
                if row["group"].is_null() {
                    row["group"] = json!(if row["state"] == "failed" && row["acknowledged"] != true { "failed" } else { "earlier" });
                }
                row
            })
            .collect();
        Some((activity["sessions"].as_array().cloned().unwrap_or_default(), finished))
    }

    pub fn set_work(&mut self, bot: &str, mut sessions: Vec<Value>) {
        self.stopped_work.remove(bot);
        // (What the box says of every session, where a test leaves it out: one it started itself.)
        for session in sessions.iter_mut().filter_map(Value::as_object_mut) {
            for (field, value) in [("startedBy", json!(bot)), ("depth", json!(1)), ("tokens", json!(0))] {
                session.entry(field).or_insert(value);
            }
        }
        self.work_overrides.insert(bot.to_owned(), sessions);
    }

    fn make(&mut self, body: &Value, projects: &[(String, String)], market: &super::marketplace::Market, now: f64) -> (u16, Value) {
        if let Some(made) = body["request"].as_str().and_then(|request| self.made.get(request)) {
            return (201, made.clone());
        }
        if self.stopped {
            return (503, json!({ "message": "The bot couldn’t be made: the engine isn’t running." }));
        }
        let all = templates(projects, market);
        let named = body["name"].as_str().map(|name| name.trim().to_owned());
        let name = match named {
            Some(name) if !name.is_empty() => name,
            None if self.names_itself => {
                let offered = all["templates"].as_array().and_then(|list| list.iter().find(|template| template["id"] == body["template"]));
                offered.and_then(|template| template["name"].as_str()).map_or_else(|| kuvo_protocol::new_bot::name_from(body["firstWords"].as_str().or(body["job"]["details"].as_str()).unwrap_or_default()), str::to_owned)
            }
            _ => return (400, explained(bot_words::NEEDS_NAME)),
        };
        let template = match body["template"].as_str() {
            None => None,
            Some(id) => match all["templates"].as_array().and_then(|list| list.iter().find(|template| template["id"] == json!(id))) {
                Some(template) if body.get("digest").is_some_and(|shown| *shown != template["digest"]) => {
                    return (409, json!({ "message": "This bot changed. Open its details and review the new version." }));
                }
                Some(template) => Some(template.clone()),
                None => return (400, json!({ "message": format!("There’s no template “{id}”.") })),
            },
        };
        if let Some(refusal) = unknown(body, projects) {
            return refusal;
        }
        // Made at one of its model's own efforts, as the box checks it (none: the model's own).
        let model = match body["model"].get("variant") {
            Some(effort) => match at_effort(&body["model"], effort) {
                Ok(model) => model,
                Err(refused) => return refused,
            },
            None if body["model"].is_object() => body["model"].clone(),
            None => starting(),
        };
        let short = format!("new{}", self.next);
        self.next += 1;
        let look = if body["look"].is_object() { body["look"].clone() } else { template.as_ref().map(|template| template["look"].clone()).unwrap_or(json!({ "color": "mint", "shape": "round", "face": "calm" })) };
        let mut bot = json!({
            "id": format!("bot_{short}"), "session": format!("ses_{short}"), "name": name, "look": look,
            "job": "", "jobDetails": "", "paused": false, "watching": 0, "agents": false,
            "model": model,
            "folder": format!("{HOME}/.kuvo-code/bots/{short}"), "created": made_at(now),
        });
        let of_template = || template.as_ref().and_then(|template| template["personality"].as_str().map(str::to_owned));
        // (A null personality is the default tone where it keeps the typed job; before, the template's.)
        let personality = match body.get("personality") {
            Some(Value::Null) if self.keeps_job => None,
            Some(Value::String(personality)) => Some(personality.clone()),
            _ => of_template(),
        };
        if let Some(personality) = personality {
            bot["personality"] = json!(personality);
        }
        if let Some(project) = body["project"].as_str() {
            bot["project"] = json!(project);
        }
        // The job typed: its line (else the details' first line) and its details.
        let typed = body.get("job").filter(|job| job.is_object()).map(|job| {
            let details = job["details"].as_str().unwrap_or_default().trim().to_owned();
            let line = job["line"].as_str().map(str::to_owned).filter(|line| !line.trim().is_empty())
                .unwrap_or_else(|| details.lines().next().unwrap_or_default().chars().take(200).collect());
            (line, details)
        });
        if self.keeps_job && let Some((line, details)) = &typed {
            bot["job"] = json!(line);
            bot["jobDetails"] = json!(details);
        }
        let first = typed.map(|(_, details)| details).filter(|details| !details.is_empty());
        let made = json!({ "bot": said(&bot), "firstMessage": first });
        bot["now"] = json!({ "working": 0, "asking": 0, "state": "idle", "since": now });
        self.bots.push(bot);
        if let Some(request) = body["request"].as_str() {
            self.made.insert(request.to_owned(), made.clone());
        }
        (201, made)
    }

    fn change(&mut self, id: &str, body: &Value, now: f64) -> (u16, Value) {
        let Some(mut change) = body.as_object().filter(|change| !change.is_empty()).cloned() else {
            return (400, json!({ "message": "Say what to change." }));
        };
        let base = change.remove("jobBase");
        if body.get("name").is_some_and(|name| name.as_str().is_none_or(|name| name.trim().is_empty())) {
            return (400, explained(bot_words::NEEDS_NAME));
        }
        if let Some(refusal) = unknown(body, &[]) {
            return refusal;
        }
        if body.get("effort").is_some_and(|effort| !effort.is_null() && !effort.is_string()) {
            return (400, json!({ "message": "That isn’t an effort." }));
        }
        if body["jobLine"].as_str().is_some_and(|line| line.chars().count() > 200) {
            return (400, explained(bot_words::SHORTEN_JOB));
        }
        if body["jobDetails"].as_str().is_some_and(|details| details.chars().count() > 8000) {
            return (400, explained(bot_words::SHORTEN_INSTRUCTIONS));
        }
        // One that lives on another computer: held for it, a later change on top.
        if let Some(computer) = self.there(id).map(|there| there["computer"].as_str().unwrap_or_default().to_owned()) {
            if base.is_some() {
                return (409, json!({ "message": "Open the bot on its current computer to edit its job." }));
            }
            return (202, json!({ "held": self.hold(id, &computer, Some(&change), false, now) }));
        }
        if self.stopped {
            return (503, json!({ "message": "The bot couldn’t be changed: the engine isn’t running." }));
        }
        let Some(bot) = self.bots.iter_mut().find(|bot| bot["id"] == json!(id)) else {
            return (404, json!({ "message": "There’s no such bot here." }));
        };
        if let Some(edit) = change.get("memory") {
            if let Err(refused) = self.notes.save_on_page(id, edit, now) {
                return refused;
            }
            return (200, json!({"bot":said(bot),"memorySaved":edit["file"]}));
        }
        // An effort is one of its model's own (the one it has, or the one the change names).
        if let Some(effort) = change.get("effort") {
            let model = change.get("model").unwrap_or(&bot["model"]).clone();
            match at_effort(&model, effort) {
                Ok(model) => bot["model"] = model,
                Err(refused) => return refused,
            }
        }
        // (Its old model's words go with it.)
        if change.contains_key("model") || change.contains_key("effort") {
            bot.as_object_mut().map(|bot| bot.remove("modelWords"));
        }
        if let Some(base) = base.as_ref().and_then(Value::as_str) {
            let job = bot["jobDetails"].as_str().unwrap_or_default().to_owned();
            match kuvo_protocol::bot_memory::over_job(base, change["jobDetails"].as_str().unwrap_or_default(), &job) {
                Ok(both) => change["jobDetails"] = json!(both),
                Err((theirs, yours)) => {
                    let by = self.job_by.get(id);
                    let mut changed = json!({ "message": format!("{} changed this job while you were editing.", by.map_or("Someone", String::as_str)), "text": job, "theirs": theirs, "yours": yours });
                    if let Some(by) = by {
                        changed["by"] = json!(by);
                    }
                    return (409, changed);
                }
            }
        }
        if change.get("jobDetails").is_some_and(|details| *details != bot["jobDetails"]) {
            self.job_changed.insert(id.to_owned(), now);
            self.job_by.remove(id);
        }
        for (field, value) in &change {
            match field.as_str() {
                // (Done above: it's its model's variant.)
                "effort" => {}
                "model" if change.contains_key("effort") => {}
                // (A look that names no material leaves it, and flat colour is none.)
                "look" => {
                    let material = value.get("material").or(bot["look"].get("material")).filter(|material| **material != json!("flat")).cloned();
                    bot["look"] = json!({ "color": value["color"], "shape": value["shape"], "face": value["face"] });
                    if value["color"] == "graphite" && matches!(value["paint"].as_str(), Some("black" | "white")) {
                        bot["look"]["paint"] = value["paint"].clone();
                    }
                    if let Some(material) = material {
                        bot["look"]["material"] = material;
                    }
                }
                "jobLine" => bot["job"] = value.clone(),
                "job" => {
                    bot["job"] = value["line"].clone();
                    bot["jobDetails"] = value["details"].clone();
                }
                "personality" if value.is_null() => {
                    bot.as_object_mut().map(|bot| bot.remove("personality"));
                }
                _ => bot[field.as_str()] = value.clone(),
            }
        }
        let mut answered = said(bot);
        // (Only the list says what it's doing, and its model in words.)
        for field in ["now", "modelWords"] {
            answered.as_object_mut().map(|bot| bot.remove(field));
        }
        (200, json!({ "bot": answered }))
    }

    fn delete(&mut self, id: &str, now: f64) -> (u16, Value) {
        if let Some(computer) = self.there(id).map(|there| there["computer"].as_str().unwrap_or_default().to_owned()) {
            return (202, json!({ "held": self.hold(id, &computer, None, true, now) }));
        }
        let before = self.bots.len();
        self.bots.retain(|bot| bot["id"] != json!(id));
        if self.bots.len() == before { (404, json!({ "message": "There’s no such bot here." })) } else { (200, json!({})) }
    }

    /// Holds a change (a field at a time, on top of what waits) or a delete (over all of it).
    fn hold(&mut self, id: &str, computer: &str, change: Option<&Map<String, Value>>, delete: bool, now: f64) -> Value {
        let at = self.held.iter().position(|held| held["bot"] == json!(id));
        let mut held = at.map(|at| self.held.remove(at)).unwrap_or(json!({ "bot": id, "box": format!("key_{computer}"), "computer": computer, "since": now }));
        // (Who it is, as its computer says now.)
        if let Some(there) = self.there(id).cloned() {
            held["name"] = there["name"].clone();
            held["look"] = there["look"].clone();
        }
        if delete {
            held.as_object_mut().map(|held| held.remove("change"));
            held["delete"] = json!(true);
        } else if let Some(change) = change {
            let mut all = held["change"].as_object().cloned().unwrap_or_default();
            all.extend(change.clone());
            held["change"] = Value::Object(all);
        }
        self.held.push(held.clone());
        held
    }
}

/// What a body names that there isn't: a look, a personality, a model that can't run, a project.
fn unknown(body: &Value, projects: &[(String, String)]) -> Option<(u16, Value)> {
    let look = &body["look"];
    if look.is_object() && (!COLORS.contains(&look["color"].as_str().unwrap_or_default()) || !SHAPES.contains(&look["shape"].as_str().unwrap_or_default()) || !FACES.contains(&look["face"].as_str().unwrap_or_default())) {
        return Some((400, json!({ "message": "There’s no such look." })));
    }
    if let Some(personality) = body["personality"].as_str()
        && !personalities().iter().any(|each| each["id"] == json!(personality))
    {
        return Some((400, json!({ "message": format!("There’s no personality “{personality}”.") })));
    }
    // (As a box turns down a model whose account isn't signed in where the bot lives.)
    if let Some(provider) = body["model"]["providerID"].as_str()
        && !super::models().iter().chain(super::agents_models().iter()).any(|(model, _)| model["providerID"] == json!(provider))
    {
        return Some((422, json!({ "message": "That model can’t run here: its account isn’t signed in on this computer." })));
    }
    if let Some(project) = body["project"].as_str()
        && !projects.is_empty()
        && !projects.iter().any(|(directory, _)| directory == project)
    {
        return Some((400, json!({ "message": "There’s no such project here." })));
    }
    None
}

/// A bot on another computer, as that computer last told this box.
fn elsewhere(id: &str, session: &str, name: &str, look: Value, job: &str, (computer, kind): (&str, &str)) -> Value {
    let mut bot = json!({ "id": id, "session": session, "name": name, "look": look, "box": format!("key_{computer}"), "computer": computer, "kind": kind, "deletes": deletes(computer, kind == "mac", None) });
    if !job.is_empty() {
        bot["job"] = json!(job);
    }
    bot
}

/// One of its bots as it says it: with what deleting it takes with it here (this Mac's box: with
/// its wake-ups counted, and its folder on to the Trash).
fn said(bot: &Value) -> Value {
    let mut bot = bot.clone();
    bot["deletes"] = deletes("this Mac", true, Some(bot["watching"].as_u64().unwrap_or(0)));
    bot
}

/// A refusal whose message says what's wrong and what to do, as the box marks one.
fn explained(message: &str) -> Value {
    json!({ "message": message, "reason": bot_words::EXPLAINED })
}

/// What deleting a bot takes with it, in a box's words (PROTOCOL.md, `bots.deletes`): on
/// `computer`, a Mac whose folder goes on to the Trash or a machine that keeps it in Kuvo's
/// trash folder; `watching`, how many things it watches where the box asked knows (its own bots).
fn deletes(computer: &str, mac: bool, watching: Option<u64>) -> Value {
    let mut lines = vec![json!({ "what": "conversation", "words": "Its conversation is deleted." })];
    lines.push(json!({ "what": "folder", "words": if mac { format!("Its folder, with its memory and what it made there, goes to the Trash on {computer}.") } else { format!("Its folder, with its memory and what it made there, goes to Kuvo’s trash folder on {computer}.") } }));
    match watching {
        None => lines.push(json!({ "what": "wakes", "words": "Its wake-ups and watches are cancelled." })),
        Some(0) => {}
        Some(1) => lines.push(json!({ "what": "wakes", "words": "Its watch is cancelled." })),
        Some(count) => lines.push(json!({ "what": "wakes", "words": format!("Its {count} watches are cancelled.") })),
    }
    lines.push(json!({ "what": "groups", "words": format!("It leaves the group chats on {computer}.") }));
    lines.push(json!({ "what": "sessions", "words": "The sessions it started stay.", "kept": true }));
    Value::Array(lines)
}

/// What Chief runs on once someone is signed in: offered only where he is.
pub(super) fn chiefs_model() -> (Value, Vec<&'static str>) {
    (json!({ "providerID": "anthropic", "id": "claude-opus-5-6", "name": "Claude Opus 5.6" }), vec!["low", "medium", "high", "max"])
}

fn starting() -> Value {
    json!({ "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" })
}

/// `model` at `effort`, one of its own as the box lists them (null or "": the model's own), or
/// why not in the box's words.
fn at_effort(model: &Value, effort: &Value) -> Result<Value, (u16, Value)> {
    if !effort.is_null() && !effort.is_string() {
        return Err((400, json!({ "message": "That isn’t an effort." })));
    }
    let Some((listed, efforts)) = super::models().into_iter().chain(super::agents_models()).find(|(each, _)| each["providerID"] == model["providerID"] && each["id"] == model["id"]) else {
        return Err((400, json!({ "message": "It has no model to set an effort for." })));
    };
    let name = listed["name"].as_str().unwrap_or_default().to_owned();
    match effort.as_str().filter(|effort| !effort.is_empty()) {
        Some(_) if efforts.is_empty() => Err((400, json!({ "message": format!("{name} has no efforts to choose from.") }))),
        Some(effort) if !efforts.contains(&effort) => Err((400, json!({ "message": format!("{name} has no “{effort}” effort: its efforts are {}.", efforts.join(", ")) }))),
        Some(effort) => Ok(json!({ "providerID": model["providerID"], "id": model["id"], "variant": effort })),
        None => Ok(json!({ "providerID": model["providerID"], "id": model["id"] })),
    }
}

fn personalities() -> Vec<Value> {
    [
        ("preset.straight", "Straight Shooter", "Says it plainly, and says what it would do."),
        ("preset.cheerful", "Cheerleader", "Warm and encouraging, glad to help."),
        ("preset.mentor", "Mentor", "Explains its thinking so you learn as it goes."),
        ("preset.perfectionist", "Perfectionist", "Checks twice and sweats the details."),
    ]
    .into_iter()
    .map(|(id, name, description)| json!({ "id": id, "name": name, "description": description, "custom": false }))
    .chain([json!({ "id": "custom.pirate", "name": "Ship’s Cook", "description": "Brings a little galley humor to everyday work. Gives the short answer first, then explains the trade-offs in plain language. When a task has several steps, calls out what is ready, what needs a decision, and what can wait. Keeps the jokes out of urgent updates and ends each handoff with the next thing to do.", "custom": true })])
    .collect()
}

fn templates(projects: &[(String, String)], market: &super::marketplace::Market) -> Value {
    let templates: Vec<Value> = market.agents().into_iter().map(|agent| {
        let mut template = json!({ "id": agent["id"], "name": agent["title"], "job": agent["summary"], "instructions": agent["instructions"] });
        for key in ["look", "personality", "wantsProject"] {
            if let Some(value) = agent.get(key) {
                template[key] = value.clone();
            }
        }
        template["digest"] = json!(super::marketplace::Market::digest(&agent));
        template
    }).collect();
    json!({
        "templates": templates,
        "personalities": personalities(),
        "looks": { "colors": COLORS, "shapes": SHAPES, "faces": FACES, "materials": MATERIALS },
        "startingModel": { "mac": starting() },
        "projects": projects.iter().map(|(directory, name)| json!({ "directory": directory, "name": name })).collect::<Vec<_>>(),
    })
}

/// A bot's sessions, the latest first: the stand-in's own project sessions, working for it.
fn work(bot: &str, now: f64) -> Vec<Value> {
    let session = |id: &str, title: &str, project: &str, state: &str, ago: f64| {
        let mut session = json!({ "session": id, "title": title, "folder": format!("{HOME}/Projects/{project}"), "project": project, "startedBy": bot, "depth": 1, "state": state, "started": now - ago, "tokens": 48_210, "provider": "claude", "model": { "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" }, "account": { "name": "Claude Code", "title": "Claude" } });
        if state == "asking" {
            session["asks"] = json!("Wants to run a command: npm run migrate");
        }
        session
    };
    match bot {
        "bot_mira" => vec![
            session("ses_signup", "Fix the sign-up form wiping on a taken email", "website", "working", 0.5 * HOUR),
            session("ses_cms", "Move the blog to the new CMS", "website", "asking", 26.0 * HOUR),
            session("ses_dark", "Dark mode for the settings page", "website", "finished", 3.0 * HOUR),
            session("ses_lighthouse", "Get the Lighthouse score above 90", "website", "stopped", 73.0 * HOUR),
        ],
        "bot_docs" => vec![session("ses_webhook", "Flaky webhook retry test", "api", "finished", 5.0 * HOUR)],
        _ => Vec::new(),
    }
}

/// What a bot's own conversation holds, for those the samples give one.
pub fn conversation(session: &str, now: f64) -> Option<Vec<Value>> {
    let t = now - 26.0 * HOUR;
    match session {
        CHIEF => Some(vec![
            json!({ "type": "assistant", "id": "msg_chief", "time": { "created": now - 60_000.0, "completed": now - 60_000.0 }, "agent": "build", "finish": "stop", "content": [
                { "type": "text", "text": CHIEF_GREETING }
            ] }),
        ]),
        "ses_mira" => Some(vec![
            super::user("msg_m1", t, "Morning. Anything on the site I should know about?"),
            json!({ "type": "assistant", "id": "msg_m2", "time": { "created": t + 1000.0, "completed": t + 12_000.0 }, "agent": "build", "finish": "stop", "content": [
                { "type": "text", "text": "Two things:\n\n- **Sign-up** wipes the form when the email is already taken. I’ve started a session on it.\n- **The blog’s move** to the new CMS is waiting on you: should the old URLs keep working?\n\nEverything else is as you left it." }
            ] }),
            json!({ "type": "idle", "id": "msg_m3", "time": { "created": t + 12_000.0 }, "outcome": "succeeded" }),
        ]),
        _ => None,
    }
}
