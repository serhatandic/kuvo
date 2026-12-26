//! The website's pictures of Kuvo at work (kuvo.run's landing page), made up: one demo world,
//! the repo `acorn` (Rust and TypeScript) on four computers (this MacBook Pro, studio-mini,
//! build-server and linux-desktop), and four bots (Chief, Keeper, Lens and Courier). Each scene
//! shows one moment a section's heading promises:
//!
//! - `hero`: Chief splitting a job across three computers and three coding agents.
//! - `bots`: the "Release 2.4" group chat's night: you ask at 23:40, Chief hands the work to
//!   Keeper and Lens, their fixes land by 02:41, and Chief says it's ready at 07:30.
//! - `computers`: Computers, each at work, build-server's page open.
//! - `plans`: a session held at Max's limit, going on by itself when it resets.
//!
//! Only what the app draws, with made-up names and numbers.

use serde_json::{Value, json};

use super::{HOME, HOUR, MINUTE, StandIn};

/// The repo every picture works in.
pub fn acorn() -> String {
    format!("{HOME}/Projects/acorn")
}

/// Where build-server keeps it.
const SERVER_ACORN: &str = "/srv/acorn";
/// Where linux-desktop keeps it.
const DESKTOP_ACORN: &str = "/home/sam/acorn";

pub const BUILD_SERVER: (&str, &str) = ("key_build_server", "build-server");
pub const LINUX_DESKTOP: (&str, &str) = ("key_linux_desktop", "linux-desktop");
pub const STUDIO_MINI: (&str, &str) = ("key_studio_mini", "studio-mini");

/// A message you sent.
fn yours(id: &str, at: f64, words: &str) -> Value {
    json!({ "type": "user", "id": id, "time": { "created": at }, "text": words, "metadata": { "kuvo": { "parts": { "words": words } } } })
}

/// The agent's turn, finished (`completed`) or still going (none).
pub(super) fn turn(id: &str, at: f64, completed: Option<f64>, content: Vec<Value>) -> Value {
    let mut turn = json!({ "type": "assistant", "id": id, "time": { "created": at }, "agent": "build", "content": content });
    if let Some(completed) = completed {
        turn["time"]["completed"] = json!(completed);
        turn["finish"] = json!("stop");
    }
    turn
}

pub(super) fn idle(id: &str, at: f64) -> Value {
    json!({ "type": "idle", "id": id, "time": { "created": at }, "outcome": "succeeded" })
}

pub(super) fn text(words: &str) -> Value {
    json!({ "type": "text", "text": words })
}

/// A tool step, done, with what more its state says.
fn step(id: &str, name: &str, input: Value, more: Value) -> Value {
    let mut state = json!({ "status": "completed", "input": input });
    if let (Some(state), Some(more)) = (state.as_object_mut(), more.as_object()) {
        state.extend(more.clone());
    }
    json!({ "type": "tool", "id": id, "name": name, "state": state })
}

/// A command it ran, and what it printed.
fn ran(id: &str, command: &str, printed: &str) -> Value {
    step(id, "shell", json!({ "command": command }), json!({ "content": [{ "type": "text", "text": printed }], "metadata": { "exit": 0 } }))
}

/// A session a bot started, on `computer`.
fn started(id: &str, session: &str, title: &str, (key, computer): (&str, &str), task: &str) -> Value {
    json!({
        "type": "tool", "id": id, "name": "kuvo-browser_start_session", "title": "Started a session", "doing": "Starting a session",
        "startedSession": { "session": session, "title": title, "computer": { "id": key, "name": computer } },
        "state": { "status": "completed", "input": { "task": task, "computer": computer }, "content": [{ "type": "text", "text": "Started a session. It's on it now." }] }
    })
}

/// A coding agent's model, as a session's state says it.
fn agent_model(agent: Agent) -> Value {
    let (provider, id, name) = agent.model();
    json!({ "model": { "providerID": provider, "id": id }, "name": name, "provider": agent.provider(), "runs": true })
}

#[derive(Clone, Copy)]
pub enum Agent {
    ClaudeCode,
    Codex,
    OpenCode,
}

impl Agent {
    fn model(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Agent::ClaudeCode => ("claude-code", "opus", "Opus 5.5"),
            Agent::Codex => ("codex-cli", "gpt-6.2-sol", "GPT-6.2-Sol"),
            Agent::OpenCode => ("google", "gemini-4-neon", "Gemini 4 Neon"),
        }
    }

    fn provider(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "claude-code",
            Agent::Codex => "codex-cli",
            Agent::OpenCode => "opencode",
        }
    }
}

/// The four bots, each with a face of its own, as `kuvo/bots` lists them.
fn bots(now: f64) -> Vec<Value> {
    let bot = |id: &str, name: &str, color: &str, shape: &str, face: &str, job: &str, state: Value| {
        let short = id.trim_start_matches("bot_");
        json!({
            "id": id, "session": format!("ses_{short}"), "name": name,
            "look": { "color": color, "shape": shape, "face": face },
            "job": job, "jobDetails": "", "paused": false, "watching": 0, "agents": false,
            "model": { "providerID": "claude-code", "id": "opus" },
            "folder": format!("{HOME}/.kuvo-code/bots/{short}"), "project": acorn(), "created": super::bots::made_at(now - 30.0 * 24.0 * HOUR),
            "now": state,
        })
    };
    let idle = |since: f64| json!({ "working": 0, "asking": 0, "state": "idle", "since": since });
    vec![
        bot("bot_chief", "Chief", "indigo", "squircle", "happy", "Plans the release and hands out the work", idle(now - 5.0 * HOUR)),
        bot("bot_keeper", "Keeper", "mint", "round", "calm", "Keeps CI green", idle(now - 10.0 * HOUR)),
        bot("bot_lens", "Lens", "amber", "gem", "curious", "Reviews every change", idle(now - 10.0 * HOUR)),
        bot("bot_courier", "Courier", "sky", "pebble", "bright", "Sorts new issues", idle(now - 2.0 * HOUR)),
    ]
}

/// Your computers as `kuvo/computers` lists them, each with what's at work on it (`studio_away`:
/// studio-mini is asleep).
pub(super) fn computers(at_work: &[(&str, Vec<(&str, &str, &str)>)], studio_away: bool) -> Vec<Value> {
    let computer = |key: &str, name: &str, kind: &str, system: &str| {
        let work: Vec<Value> = at_work
            .iter()
            .find(|(each, _)| *each == key)
            .map(|(_, rows)| rows.iter().map(|(id, title, agent)| json!({ "id": id, "title": title, "agent": agent, "project": "acorn" })).collect())
            .unwrap_or_default();
        let working = work.len();
        let away = studio_away && key == STUDIO_MINI.0;
        let mut computer = json!({
            "key": key, "name": name, "kind": kind, "reach": if away { "away" } else { "connected" },
            "version": "0.8.0", "kuvo": "0.8.0", "engine": "2.3.0", "system": system,
            "working": working, "atWork": work, "limits": ["claude", "codex"], "features": kuvo_box::gate::REQUIRED, "actions": [],
            "title": if away { "Offline" } else { "Connected" },
            "workingTitle": format!("{working} {} at work", if working == 1 { "session" } else { "sessions" }),
            "reachTitles": { "connecting": "Connecting…", "held": "Needs an update", "away": "Offline", "notPaired": "Hasn’t taken this app yet", "unreached": "Can’t be reached from this app" },
        });
        if key == "key_stand_in" {
            computer["here"] = json!(true);
        }
        if away {
            computer["lastSeen"] = json!(0);
            computer["detail"] = json!(format!("{name} is asleep. It shows here again by itself once it wakes, with what it runs."));
        }
        computer
    };
    vec![
        computer("key_stand_in", "MacBook Pro", "mac", "macOS 15.1"),
        computer(BUILD_SERVER.0, BUILD_SERVER.1, "machine", "Ubuntu 24.04.1 LTS"),
        computer(LINUX_DESKTOP.0, LINUX_DESKTOP.1, "machine", "Fedora 41"),
        computer(STUDIO_MINI.0, STUDIO_MINI.1, "mac", "macOS 15.1"),
    ]
}

/// A session as a box lists it.
pub(super) fn session_facts(folder: &str, title: &str, created: f64, updated: f64, running: bool, branch: Option<&str>) -> Value {
    let mut facts = json!({ "kind": "project", "directory": folder, "project": folder, "title": title, "created": created, "updated": updated });
    if running {
        facts["running"] = json!(true);
    }
    if let Some(branch) = branch {
        facts["branch"] = json!(branch);
    }
    facts
}

impl StandIn {
    /// The landing page's demo world, in place of the sample's, as `scene` shows it at `now`.
    pub fn landing(&self, scene: &str, now: f64) {
        self.landing_world(scene, now);
        match scene {
            "hero" => self.landing_hero(now),
            "bots" => self.landing_group_night(),
            "plans" => self.landing_limit(now),
            _ => {}
        }
    }

    /// What every scene shares: this computer, the repo, the bots, the other computers.
    pub(super) fn landing_world(&self, scene: &str, now: f64) {
        let mut state = self.state();
        state.name = Some("MacBook Pro".into());
        state.projects.clear();
        state.sessions.clear();
        state.messages.clear();
        state.running.clear();
        state.asks.clear();
        state.queues.clear();
        state.models.clear();
        state.projects.insert(acorn(), json!({ "name": "acorn", "updated": now - 2.0 * MINUTE }));
        let mut bots = super::bots::Bots::sample(now);
        bots.bots = self::bots(now);
        bots.held.clear();
        bots.elsewhere.clear();
        state.bots = bots;
        state.group_chat_rows.clear();
        // (Agents that work on their own: Full Access, confirmed here.)
        state.settings.approval.full_access = true;
        state.settings.approval.default = "fullAccess".into();
        state.areas.usage = if scene == "plans" { super::areas::UsageSample::LandingOut } else { super::areas::UsageSample::Landing };
        // (Your computers, each with its work; studio-mini asleep where Computers shows it.)
        let at_work = vec![
            ("key_stand_in", vec![("ses_retries", "Retry queue", "Claude Code")]),
            (BUILD_SERVER.0, vec![
                ("ses_pg17", "Postgres 17", "Codex"),
                ("ses_load", "Load test", "Claude Code"),
                ("ses_docker", "Docker image", "Codex"),
            ]),
            (LINUX_DESKTOP.0, vec![("ses_search", "Admin search", "OpenCode")]),
        ];
        state.areas.landing = Some(computers(&at_work, scene == "computers"));
        state.peers.clear();
        drop(state);
        // build-server and linux-desktop, each with acorn and its sessions at work.
        let machine = |(key, name): (&str, &str), folder: &str, sessions: &[(&str, &str, f64, bool, Agent)]| {
            let peer = StandIn::machine(self.inner.replies, name);
            {
                let mut there = peer.state();
                there.made = Some(now);
                there.projects.insert(folder.to_owned(), json!({ "name": "acorn", "updated": now - 3.0 * MINUTE }));
                for (id, title, ago, at_work, agent) in sessions {
                    there.sessions.insert((*id).to_owned(), session_facts(folder, title, now - ago - HOUR, now - ago, *at_work, None));
                    if *at_work {
                        there.running.insert((*id).to_owned());
                    }
                    let (provider, model, _) = agent.model();
                    there.models.insert((*id).to_owned(), json!({ "providerID": provider, "id": model }));
                    there.model_states.insert((*id).to_owned(), agent_model(*agent));
                }
            }
            self.state().peers.insert(key.to_owned(), peer);
        };
        machine(BUILD_SERVER, SERVER_ACORN, &[
            ("ses_pg17", "Postgres 17", 1.0 * MINUTE, true, Agent::Codex),
            ("ses_load", "Load test", 6.0 * MINUTE, true, Agent::ClaudeCode),
            ("ses_docker", "Docker image", 9.0 * MINUTE, true, Agent::Codex),
        ]);
        machine(LINUX_DESKTOP, DESKTOP_ACORN, &[("ses_search", "Admin search", 2.0 * MINUTE, true, Agent::OpenCode)]);
        let mut state = self.state();
        state.setup_lists = true;
        // This MacBook's own: the feature at work here, and yesterday's fixes, finished.
        let folder = acorn();
        for (id, title, ago, at_work, branch) in [
            ("ses_retries", "Retry queue", 1.0 * MINUTE, true, Some("feat/webhook-retries")),
            ("ses_flake", "Retry race", 10.0 * HOUR, false, Some("fix/webhook-retry")),
            ("ses_idem", "Checkout key", 10.0 * HOUR + 20.0 * MINUTE, false, Some("fix/checkout-idempotency")),
            ("ses_notes", "Release notes", if scene == "plans" { 9.0 * MINUTE } else { 5.0 * HOUR }, false, None),
        ] {
            state.sessions.insert(id.to_owned(), session_facts(&folder, title, now - ago - HOUR, now - ago, at_work, branch));
            if at_work {
                state.running.insert(id.to_owned());
            }
            state.models.insert(id.to_owned(), json!({ "providerID": "claude-code", "id": "opus" }));
            state.model_states.insert(id.to_owned(), agent_model(Agent::ClaudeCode));
        }
        state.sync_bots();
    }

    /// The hero: Chief splits the release across three computers and three coding agents.
    fn landing_hero(&self, now: f64) {
        let t = now - 14.0 * MINUTE;
        let here = ("key_stand_in", "MacBook Pro");
        let sessions = [
            ("ses_retries", "Retry queue", here, Agent::ClaudeCode, "working"),
            ("ses_pg17", "Postgres 17", BUILD_SERVER, Agent::Codex, "working"),
            ("ses_search", "Admin search", LINUX_DESKTOP, Agent::OpenCode, "working"),
        ];
        self.state().messages.insert("ses_chief".into(), vec![
            yours("msg_c_u1", t, "Let’s get 2.4 done today: webhook retries, orders on Postgres 17, and search in the admin dashboard."),
            turn("msg_c_a1", t + 2_000.0, Some(t + 45_000.0), vec![
                text("On it. Three sessions, one on each computer, so they don’t wait on each other:"),
                started("call_c1", sessions[0].0, sessions[0].1, here, "Webhook retries with backoff."),
                started("call_c2", sessions[1].0, sessions[1].1, BUILD_SERVER, "Orders tables onto Postgres 17."),
                started("call_c3", sessions[2].0, sessions[2].1, LINUX_DESKTOP, "Search on the admin’s orders page."),
                text("**Opus 5.5** has the retries here, **GPT-6.2-Sol** the migration on **build-server**, and **Gemini 4 Neon** the search on **linux-desktop**. I’ll tell you as each one lands."),
            ]),
            idle("msg_c_i1", t + 45_000.0),
        ]);
        self.set_bot_work("bot_chief", sessions.iter().map(|(session, title, _, agent, state)| {
            let (provider, model, _) = agent.model();
            json!({
                "session": session, "title": title, "folder": acorn(), "project": acorn(), "startedBy": "bot_chief", "depth": 1, "tokens": 48_210,
                "state": state, "started": t + 45_000.0, "provider": agent.provider(), "model": { "providerID": provider, "id": model },
            })
        }).collect());
        self.set_bot_now("bot_chief", json!({ "working": 3, "asking": 0, "state": "working", "since": t }));
    }

    /// Bots: the "Release 2.4" group chat, overnight.
    fn landing_group_night(&self) {
        self.live_group_chat();
        let bot = |id: &str, name: &str| json!({ "person": { "member": { "bot": id }, "name": name, "conversation": format!("ses_{}", id.trim_start_matches("bot_")), "computer": { "key": "keyA", "name": "Studio", "freshness": "fresh" } }, "admission": "joined", "available": true });
        let said = |sequence: u64, author: Option<&str>, time: &str, words: &str| {
            let mut message = json!({ "sequence": sequence, "at": 120 + sequence, "timeWords": time, "kind": if author.is_some() { "speech" } else { "user" }, "text": words });
            if let Some(author) = author {
                message["author"] = json!({ "bot": author });
            }
            message
        };
        let messages = vec![
            said(1, None, "23:40", "Prep 2.4 for the morning: fix the webhook flake and audit the billing diff."),
            said(2, Some("bot_chief"), "23:41", "On it. Keeper, take the webhook flake on build-server. Lens, review the billing diff since 2.3. I’ll pull it together for the morning."),
            said(3, Some("bot_keeper"), "02:14", "Fixed: a race in `retry.rs:84` let two retries take the same delivery. It’s on `fix/webhook-retry`, and **148/148** tests are green, 200 runs in a row."),
            said(4, Some("bot_lens"), "02:41", "Billing diff reviewed. `checkout.rs:112` charged without an idempotency key, so a retried request could charge twice. Patched and verified on `fix/checkout-idempotency`."),
            said(5, Some("bot_chief"), "07:30", "Good morning. **2.4 is green and ready to tag.** Both fixes are merged, CI passed on main at 07:12, and the release notes are drafted."),
        ];
        self.change_group_chat(|detail| {
            detail["purpose"] = "Ship 2.4 by Friday".into();
            detail["members"] = json!([bot("bot_chief", "Chief"), bot("bot_keeper", "Keeper"), bot("bot_lens", "Lens")]);
            for (field, value) in [("name", json!("Release 2.4")), ("leader", json!("bot_chief")), ("otherMembers", json!([{ "bot": "bot_keeper" }, { "bot": "bot_lens" }])), ("sessionProviders", json!({})), ("state", json!("resting")), ("timeWords", json!("07:30")), ("activity", json!("Chief: Good morning. 2.4 is green and ready to tag."))] {
                detail["summary"][field] = value;
            }
            for over in ["speaker", "line"] {
                detail.as_object_mut().unwrap().remove(over);
            }
            detail["status"] = "".into();
            detail["actions"]["stop"] = false.into();
            detail["page"] = json!({ "after": 0, "through": messages.len(), "more": false, "messages": messages });
        });
    }

    /// Plans: the release notes, held at Max's 5-hour limit until it resets, your messages waiting.
    fn landing_limit(&self, now: f64) {
        let session = "ses_notes";
        let account = "Claude Code · Max";
        let notice = "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 2 hours, 18 minutes.";
        let mut state = self.state();
        state.messages.insert(session.into(), vec![
            yours("msg_n_u1", now - 600_000.0, "Draft the 2.4 release notes from what merged since 2.3."),
            json!({ "type": "assistant", "id": "msg_n_a1", "time": { "created": now - 590_000.0, "completed": now - 560_000.0 }, "agent": "build", "finish": "stop",
                "metadata": { "kuvo": { "limitWords": [3] } },
                "content": [
                    text("Reading what merged since 2.3."),
                    ran("call_n1", "git log --oneline v2.3..main", "27 commits"),
                    text("Drafted **New** and **Fixed**. Starting **Changed**."),
                    text(notice),
                ] }),
            json!({ "type": "idle", "id": "msg_n_i1", "time": { "created": now - 559_000.0 }, "outcome": "failed", "line": "The turn didn’t finish", "tone": "danger",
                "metadata": { "kuvo": { "limit": { "scope": "plan", "said": { "title": "Usage limit reached", "account": account, "live": true } } } } }),
        ]);
        drop(state);
        let said = json!({ "title": "Usage limit", "account": account, "row": "goes on at 15:11", "status": "Goes on at 15:11", "countdown": "in 2h 18m" });
        self.pause_queue(session, true);
        self.queue_line(session, Some("You've hit your limit. It resets at 3:11 PM."));
        self.queue_limit(session, Some(json!({ "since": now - 559_000.0, "resetsAt": now + 8_280_000.0, "goesOn": "reset", "scope": "plan", "account": account, "said": said })));
        self.queue_bar(session, json!({ "running": {}, "idle": { "go": { "id": "resume", "title": "Send All Now", "tooltip": "Send the waiting messages now, one after another" } } }));
        let actions = json!({ "running": { "go": { "id": "now", "title": "Send Now" }, "menu": [{ "id": "now", "title": "Send Now" }, { "id": "remove", "title": "Remove" }] },
            "idle": { "go": { "id": "now", "title": "Send Now", "tooltip": "Send it now" }, "menu": [{ "id": "now", "title": "Send Now" }, { "id": "remove", "title": "Remove" }] } });
        let item = |id: &str, words: &str, from: Option<(&str, &str)>| {
            let mut item = json!({ "id": id, "words": words, "files": [], "from": from.map(|(name, _)| name), "on": "box", "delivery": "queue", "held": false, "shownIn": "composer", "actions": actions });
            if let Some((_, session)) = from {
                item["fromSession"] = json!(session);
            }
            item
        };
        self.set_queue(session, vec![
            item("msg_n_w1", "Put the Postgres 17 note first", None),
            item("msg_n_w2", "Add the checkout fix", Some(("Lens", "ses_lens"))),
            item("msg_n_w3", "Keep it under 200 words", None),
        ]);
    }
}
