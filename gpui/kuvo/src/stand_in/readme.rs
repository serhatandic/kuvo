//! The picture on Kuvo's GitHub page, made up: a small software team's day, run by one
//! person with bots on a Mac, a Windows PC and a Linux server. People want to import their contacts,
//! and the bot that leads the release settles with its person what a broken row does to an import.

use serde_json::{Value, json};

use super::landing::{computers, idle, session_facts, text, turn};
use super::{HOME, HOUR, MINUTE, StandIn};

/// The bot whose chat it is, and its conversation.
pub const LEAD: (&str, &str) = ("bot_shop", "ses_shop");
/// What the box suggests writing next.
pub const NEXT: &str = "what does the report say when every row is fine?";
/// This Mac's folder for the app, and its other project; then the server's.
const APP: &str = "app";
const WEBSITE: &str = "website";
const API: &str = "api";
const SERVER: (&str, &str) = ("key_linux_server", "linux-server");
const WINDOWS: (&str, &str) = ("key_windows_pc", "windows-pc");

/// Each bot: its id, name, look, computer (none: this Mac) and what it said last.
const BOTS: [(&str, &str, [&str; 3], Option<&str>, &str); 9] = [
    ("bot_planner", "Planner", ["indigo", "round", "bright"], None, "The next two weeks are planned."),
    (LEAD.0, "Release Lead", ["amber", "round", "bright"], None, "Good, that’s being built now."),
    ("bot_night", "Build Watch", ["violet", "bloom", "sleepy"], Some(SERVER.1), "A quiet night. Main stayed green."),
    ("bot_tester", "Test Keeper", ["sky", "squircle", "curious"], Some(WINDOWS.1), "The sync test passed 500 times."),
    ("bot_support", "Reviewer", ["mint", "pebble", "happy"], Some(SERVER.1), "#482 is good, with one small note."),
    ("bot_growth", "Crash Reports", ["coral", "dome", "bright"], None, "No new crash since Tuesday."),
    ("bot_books", "Docs Keeper", ["lime", "gem", "calm"], None, "The docs match the code again."),
    ("bot_server", "Server Keeper", ["orange", "loaf", "calm"], Some(SERVER.1), "Backups done, and one tried out."),
    ("bot_photos", "Package Keeper", ["pink", "capsule", "happy"], Some(WINDOWS.1), "12 packages updated, 1 left out."),
];

const ASKED: &str = "people want to import their contacts. can that go out on friday?";
const ITEM: (u64, &str) = (214, "Import 50,000 contacts");
const FIRST: &str = "**Skip the row and say so (Recommended).** Everyone else comes over, and a report lists each row it left out and why: “Row 1,731 has no email address.” You correct those in the file and import it again, and nobody comes in twice.";

fn answer() -> String {
    format!(
        "Yes, with one change. It’s on the list now: #{}.\n\n\
        **What happens today:** the whole file goes up in one request. With 50,000 contacts that takes 48 seconds, and the server gives up after 30.\n\n\
        **The fix:** the server takes the file and works through it in the background, 500 rows at a time. What should it do when a row is broken?\n\n\
        1. {FIRST}\n\
        2. **Stop and undo everything:** quicker to build, but then one empty cell in 50,000 rows means that nobody comes over.",
        ITEM.0
    )
}

fn yes() -> String {
    let quote = kuvo_box::quoting::Quote::new(format!("1. {}", FIRST.replace("**", "")));
    kuvo_box::quoting::message(&[quote], "yes, and keep that message exactly like this")
}

/// The conversation, oldest first, its last turn still at work.
pub fn conversation(now: f64) -> Vec<Value> {
    let yours = |id: &str, at: f64, words: &str| json!({ "type": "user", "id": id, "time": { "created": at }, "text": words, "metadata": { "kuvo": { "person": true, "parts": { "words": words } } } });
    let step = |id: &str, name: &str, input: Value| json!({ "type": "tool", "id": id, "name": name, "state": { "status": "completed", "input": input, "content": [text("ok")] } });
    vec![
        turn("msg_r_a0", now - 40. * MINUTE, Some(now - 39. * MINUTE), vec![text("Last night’s build is green, and all 2,318 tests passed.")]),
        idle("msg_r_i0", now - 39. * MINUTE),
        yours("msg_r_u1", now - 6. * MINUTE, ASKED),
        turn("msg_r_a1", now - 5. * MINUTE, Some(now - 4.5 * MINUTE), vec![text(&answer())]),
        idle("msg_r_i1", now - 4.5 * MINUTE),
        yours("msg_r_u2", now - 2. * MINUTE, &yes()),
        turn("msg_r_a2", now - 1.5 * MINUTE, None, vec![
            text("Good, that’s being built now. Test Keeper imports 50,000 rows, 40 of them broken, before it goes out."),
            step("call_r1", "shell", json!({ "command": "npm test -- import" })),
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
            for (name, title, ago) in [(APP, "Import in the background", 2.), (WEBSITE, "Link previews", 3.)] {
                state.projects.insert(folder(name), json!({ "name": name, "updated": now - ago * HOUR }));
                state.sessions.insert(format!("ses_{name}"), session_facts(&folder(name), title, now - (ago + 1.) * HOUR, now - ago * HOUR, false, None));
            }
            let made = super::bots::made_at(now - 90. * 24. * HOUR);
            state.bots.bots = BOTS.iter().map(|(id, name, [color, shape, face], ..)| {
                let short = id.trim_start_matches("bot_");
                json!({
                    "id": id, "session": format!("ses_{short}"), "name": name, "look": { "color": color, "shape": shape, "face": face, "material": "plush" },
                    "job": "", "jobDetails": "", "paused": false, "watching": 0, "agents": false, "model": { "providerID": "claude-code", "id": "opus" },
                    "folder": format!("{HOME}/.kuvo-code/bots/{short}"), "project": folder(APP), "created": made,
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
            there.projects.insert("/srv/api".into(), json!({ "name": API, "updated": now - HOUR }));
            there.sessions.insert("ses_prices".into(), session_facts("/srv/api", "Webhooks out of order", now - 3. * HOUR, now - HOUR, false, None));
        }
        self.state().peers.clear();
        self.add_peer(SERVER.0, server);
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
        let row = |leader: &str, other: &str, said: &str, hours: f64| json!({ "leader": leader, "otherMembers": [{ "bot": other }], "sessionProviders": {}, "activity": said, "state": "resting", "timeWords": format!("{}d", (hours / 24.) as u32), "activityAt": now - hours * HOUR, "createdAt": now - hours * HOUR, "unread": false, "waitsForYou": 0 });
        self.list_group_chats(&[
            ("chat_shipping", "Events out of order", row(LEAD.0, "bot_tester", "Release Lead: By event number.", 26.)),
            ("chat_search", "Leak in the PDF worker", row("bot_support", "bot_server", "Reviewer: It never closes a page.", 28.)),
            ("chat_winter", "Upload limit", row("bot_growth", "bot_books", "Docs Keeper: 25 MB is in the docs now.", 74.)),
        ]);
        self.state().live_group_chat = None;
    }

    /// What the lead has going: three sessions on three agents, and what's behind it.
    fn readme_work(&self, now: f64) {
        let sessions = [("Import in the background", "codex-cli", 1.), ("A report of skipped rows", "claude-code", 1.), ("Friday’s release notes", "grok-cli", 124.)];
        let rows: Vec<Value> = sessions.iter().enumerate().map(|(ix, (title, agent, minutes))| json!({ "session": format!("ses_r{ix}"), "title": title, "state": "working", "since": now - minutes * MINUTE, "provider": agent })).collect();
        self.set_bot_work(LEAD.0, (0..21).map(|ix| json!({
            "session": format!("ses_done{ix}"), "title": "Read files from other apps", "state": "finished", "folder": format!("{HOME}/Projects/{APP}"), "startedBy": LEAD.0, "depth": 1, "acknowledged": true,
            "provider": "codex-cli", "started": now - (ix as f64 + 6.) * HOUR, "tokens": 0, "ended": now - (ix as f64 + 5.) * HOUR,
        })).collect());
        let command = |id: &str, title: &str, line: &str, minutes: f64| json!({ "id": id, "title": title, "command": line, "started": now - minutes * MINUTE });
        self.set_background(LEAD.1, json!({
            "commands": [command("sh_r1", "Run the app", "npm run dev", 22.), command("sh_r2", "Run the worker", "npm run worker", 4.)],
            "subagents": [], "activity": { "asking": 0, "working": rows.len(), "sessions": rows },
        }), &[]);
        self.set_subagents_done(LEAD.1, (0..8).map(|ix| json!({
            "session": format!("ses_sub{ix}"), "title": "Read the import code", "started": now - (ix as f64 + 2.) * HOUR, "ended": now - (ix as f64 + 1.) * HOUR, "state": "finished", "provider": "claude-code",
        })).collect());
        let wake = |id: &str, minutes: f64, every: Option<&str>, summary: &str| {
            let mut wake = json!({ "id": id, "due": (now + minutes * MINUTE) / 1000., "summary": summary, "cancelKey": id });
            if let Some(every) = every {
                wake["every"] = json!(every);
            }
            wake
        };
        self.set_bot_wakes(LEAD.0, vec![wake("w1", 15., None, "Look at the build"), wake("w2", 1140., Some("1d"), "Morning summary")], vec![json!({ "letters": "c1", "next": (now + 40. * MINUTE) / 1000., "every": "1h", "summary": "Watch failed jobs" })]);
        self.set_context(LEAD.1, json!({ "used": 148_000, "window": 1_000_000, "summarizeAt": 400_000 }));
    }
}
