//! The picture on Kuvo's GitHub page, made up: a small shop that posts house plants, run by one
//! person with bots on a Mac, a Windows PC and a Linux server. A customer's fern froze on its way,
//! and the bot that leads the shop's code settles with its person what the shop does about it.

use serde_json::{Value, json};

use super::landing::{computers, idle, session_facts, text, turn};
use super::{HOME, HOUR, MINUTE, StandIn};

/// The bot whose chat it is, and its conversation.
pub const LEAD: (&str, &str) = ("bot_shop", "ses_shop");
/// What the box suggests writing next.
pub const NEXT: &str = "which orders this week are going somewhere cold?";
/// This Mac's folder for the shop, and its other project; then the server's.
const SHOP: &str = "plant-shop";
const LETTER: &str = "newsletter";
const SERVER: (&str, &str) = ("key_linux_server", "linux-server");
const WINDOWS: (&str, &str) = ("key_windows_pc", "windows-pc");

/// Each bot: its id, name, look, computer (none: this Mac) and what it said last.
const BOTS: [(&str, &str, [&str; 3], Option<&str>, &str); 9] = [
    ("bot_planner", "Planner", ["indigo", "round", "bright"], None, "Everything for Monday is planned."),
    (LEAD.0, "Shop Lead", ["amber", "round", "bright"], None, "Good, that’s being built now."),
    ("bot_night", "Night Watch", ["violet", "bloom", "sleepy"], Some(SERVER.1), "A quiet night. Nothing broke."),
    ("bot_tester", "Checkout Tester", ["sky", "squircle", "curious"], Some(WINDOWS.1), "Bought a cactus five times. It works."),
    ("bot_support", "Support", ["mint", "pebble", "happy"], Some(SERVER.1), "The fern’s owner has her refund."),
    ("bot_growth", "Newsletter", ["coral", "dome", "bright"], None, "Friday’s letter is ready to read."),
    ("bot_books", "Bookkeeper", ["lime", "gem", "calm"], None, "November adds up, to the cent."),
    ("bot_server", "Server Keeper", ["orange", "loaf", "calm"], Some(SERVER.1), "Backups done, and one tried out."),
    ("bot_photos", "Photo Desk", ["pink", "capsule", "happy"], Some(WINDOWS.1), "All 48 plants have a new picture."),
];

const ASKED: &str = "a customer’s fern arrived frozen. can we stop that before the cold week?";
const ITEM: (u64, &str) = (214, "Never post a plant into frost");
const FIRST: &str = "**Hold the plant and say so (Recommended).** The order goes through, the plant waits for the first mild day, and one mail says why: “It’s freezing where you live, so your fern is staying warm with us until Thursday.” Pots and soil still leave today.";

fn answer() -> String {
    format!(
        "Yes, and poor fern. It’s on the list now: #{}.\n\n\
        **What happened:** the parcel spent a night in a van at −6 °C. The shop checks the weather where we pack, never where the plant is going.\n\n\
        **The fix:** it looks at the forecast for the customer’s address before anything living leaves. What should it do when that says frost?\n\n\
        1. {FIRST}\n\
        2. **Offer a heat pack at checkout:** quicker to build, but below −5 °C a heat pack only makes it a slower goodbye.",
        ITEM.0
    )
}

fn yes() -> String {
    let quote = kuvo_box::quoting::Quote::new(format!("1. {}", FIRST.replace("**", "")));
    kuvo_box::quoting::message(&[quote], "yes, and keep that mail exactly like this")
}

/// The conversation, oldest first, its last turn still at work.
pub fn conversation(now: f64) -> Vec<Value> {
    let yours = |id: &str, at: f64, words: &str| json!({ "type": "user", "id": id, "time": { "created": at }, "text": words, "metadata": { "kuvo": { "person": true, "parts": { "words": words } } } });
    let step = |id: &str, name: &str, input: Value| json!({ "type": "tool", "id": id, "name": name, "state": { "status": "completed", "input": input, "content": [text("ok")] } });
    vec![
        turn("msg_r_a0", now - 40. * MINUTE, Some(now - 39. * MINUTE), vec![text("31 orders came in overnight, and all of them are packed.")]),
        idle("msg_r_i0", now - 39. * MINUTE),
        yours("msg_r_u1", now - 6. * MINUTE, ASKED),
        turn("msg_r_a1", now - 5. * MINUTE, Some(now - 4.5 * MINUTE), vec![text(&answer())]),
        idle("msg_r_i1", now - 4.5 * MINUTE),
        yours("msg_r_u2", now - 2. * MINUTE, &yes()),
        turn("msg_r_a2", now - 1.5 * MINUTE, None, vec![
            text("Good, that’s being built now. Checkout Tester orders a fern to a very cold village before it goes live."),
            step("call_r1", "shell", json!({ "command": "npm test -- shipping" })),
        ]),
    ]
}

impl StandIn {
    /// The GitHub page's world, in place of the sample's.
    pub fn readme(&self, now: f64) {
        self.landing_world("readme", now);
        let folder = |name: &str| format!("{HOME}/Projects/{name}");
        {
            let mut state = self.state();
            state.areas.usage = super::areas::UsageSample::Readme;
            state.areas.queue_needs = 2;
            let mut listed = computers(&[], false);
            listed.truncate(3);
            for (row, (key, name), system) in [(1, SERVER, "Ubuntu 24.04.1 LTS"), (2, WINDOWS, "Windows 11")] {
                for (field, value) in [("key", key), ("name", name), ("system", system)] {
                    listed[row][field] = json!(value);
                }
            }
            state.areas.landing = Some(listed);
            state.projects.clear();
            state.sessions.clear();
            state.running.clear();
            state.models.clear();
            state.model_states.clear();
            for (name, title, ago) in [(SHOP, "Winter page", 2.), (LETTER, "Friday’s letter", 3.)] {
                state.projects.insert(folder(name), json!({ "name": name, "updated": now - ago * HOUR }));
                state.sessions.insert(format!("ses_{name}"), session_facts(&folder(name), title, now - (ago + 1.) * HOUR, now - ago * HOUR, false, None));
            }
            let made = super::bots::made_at(now - 90. * 24. * HOUR);
            state.bots.bots = BOTS.iter().map(|(id, name, [color, shape, face], ..)| {
                let short = id.trim_start_matches("bot_");
                json!({
                    "id": id, "session": format!("ses_{short}"), "name": name, "look": { "color": color, "shape": shape, "face": face },
                    "job": "", "jobDetails": "", "paused": false, "watching": 0, "agents": false, "model": { "providerID": "claude-code", "id": "opus" },
                    "folder": format!("{HOME}/.kuvo-code/bots/{short}"), "project": folder(SHOP), "created": made,
                    "now": { "working": 0, "asking": 0, "state": "idle", "since": now - 3. * HOUR },
                })
            }).collect();
            state.bots.pins = Some(BOTS[..3].iter().map(|(id, ..)| (*id).to_owned()).collect());
            state.messages.insert(LEAD.1.into(), conversation(now));
            state.running.insert(LEAD.1.into());
        }
        let server = StandIn::machine(self.inner.replies, SERVER.1);
        {
            let mut there = server.state();
            there.made = Some(now);
            there.projects.insert("/srv/plant-shop".into(), json!({ "name": SHOP, "updated": now - HOUR }));
            there.sessions.insert("ses_prices".into(), session_facts("/srv/plant-shop", "Prices with tax", now - 3. * HOUR, now - HOUR, false, None));
        }
        self.state().peers.clear();
        self.state().peers.insert(SERVER.0.into(), server);
        self.state().sync_bots();
        self.state().model_states.insert(LEAD.1.into(), json!({ "model": { "providerID": "claude-code", "id": "opus", "variant": "high" }, "name": "Opus 5.6", "provider": "claude-code", "runs": true }));
        self.state().models.insert(LEAD.1.into(), json!({ "providerID": "claude-code", "id": "opus", "variant": "high" }));
        for (id, .., computer, said) in BOTS {
            if let Some(computer) = computer {
                self.move_bot(id, computer);
                self.set_bot_now(id, json!({ "state": "idle", "since": now - 3. * HOUR }));
            }
            self.set_bot_reply(id, said);
        }
        self.set_bot_now(LEAD.0, json!({ "working": 3, "asking": 0, "state": "working", "since": now - MINUTE }));
        self.set_bot_wakes("bot_night", vec![json!({ "id": "wake_night", "due": (now + 9. * HOUR) / 1000., "every": "1d", "summary": "Tonight’s round", "cancelKey": "wake_night" })], Vec::new());
        self.readme_group_chats(now);
        self.readme_work(now);
        self.work_item_fixture("wqi_234", json!({ "owner": LEAD.1, "number": ITEM.0, "title": ITEM.1, "status": "in-progress" }), None);
        let said = answer();
        // (Counted as the box counts them: in UTF-16.)
        let start = said.split('#').next().expect("the words before it").encode_utf16().count();
        self.work_queue_mention_fixture(&said, json!([{ "start": start, "end": start + 4, "number": ITEM.0 }]));
    }

    fn readme_group_chats(&self, now: f64) {
        let row = |leader: &str, other: Value, agents: Value, said: &str, hours: f64| json!({ "leader": leader, "otherMembers": [other], "sessionProviders": agents, "activity": said, "state": "resting", "timeWords": format!("{}d", (hours / 24.) as u32), "activityAt": now - hours * HOUR, "createdAt": now - hours * HOUR, "unread": false, "waitsForYou": 0 });
        self.list_group_chats(&[
            ("chat_shipping", "Free shipping?", row(LEAD.0, json!({ "session": "ses_onyx" }), json!({ "ses_onyx": "codex" }), "Shop Lead: Yes, from €40.", 26.)),
            ("chat_search", "Search that forgives typos", row("bot_support", json!({ "session": "ses_neon" }), json!({ "ses_neon": "antigravity" }), "Support: “Monstera” has 11 spellings.", 28.)),
            ("chat_winter", "Winter sale", row("bot_growth", json!({ "bot": "bot_books" }), json!({}), "Bookkeeper: 15% still leaves us a profit.", 74.)),
        ]);
        self.state().live_group_chat = None;
    }

    /// What the lead has going: three sessions on three agents, and what's behind it.
    fn readme_work(&self, now: f64) {
        let sessions = [("Check the forecast before posting", "codex-cli", 6.), ("The “staying warm” mail", "claude-code", 9.), ("A winter page for the shop", "antigravity", 124.)];
        let rows: Vec<Value> = sessions.iter().enumerate().map(|(ix, (title, agent, minutes))| json!({ "session": format!("ses_r{ix}"), "title": title, "state": "working", "since": now - minutes * MINUTE, "provider": agent })).collect();
        self.set_bot_work(LEAD.0, (0..21).map(|ix| json!({
            "session": format!("ses_done{ix}"), "title": "Prices with tax", "state": "finished", "folder": format!("{HOME}/Projects/{SHOP}"), "startedBy": LEAD.0, "depth": 1, "acknowledged": true,
            "provider": "codex-cli", "started": now - (ix as f64 + 6.) * HOUR, "tokens": 0, "ended": now - (ix as f64 + 5.) * HOUR,
        })).collect());
        let command = |id: &str, title: &str, line: &str, minutes: f64| json!({ "id": id, "title": title, "command": line, "started": now - minutes * MINUTE });
        self.set_background(LEAD.1, json!({
            "commands": [command("sh_r1", "Run the shop", "npm run dev", 22.), command("sh_r2", "Watch the parcels", "npm run parcels", 4.)],
            "subagents": [], "activity": { "asking": 0, "working": rows.len(), "sessions": rows },
        }), &[]);
        self.set_subagents_done(LEAD.1, (0..8).map(|ix| json!({
            "session": format!("ses_sub{ix}"), "title": "Read the shipping rules", "started": now - (ix as f64 + 2.) * HOUR, "ended": now - (ix as f64 + 1.) * HOUR, "state": "finished", "provider": "claude-code",
        })).collect());
        let wake = |id: &str, minutes: f64, every: Option<&str>, summary: &str| {
            let mut wake = json!({ "id": id, "due": (now + minutes * MINUTE) / 1000., "summary": summary, "cancelKey": id });
            if let Some(every) = every {
                wake["every"] = json!(every);
            }
            wake
        };
        self.set_bot_wakes(LEAD.0, vec![wake("w1", 15., None, "Look at the frost map"), wake("w2", 1140., Some("1d"), "Morning summary")], vec![json!({ "letters": "c1", "next": (now + 40. * MINUTE) / 1000., "every": "1h", "summary": "Watch failed payments" })]);
        self.set_context(LEAD.1, json!({ "used": 148_000, "window": 1_000_000, "summarizeAt": 400_000 }));
    }
}
